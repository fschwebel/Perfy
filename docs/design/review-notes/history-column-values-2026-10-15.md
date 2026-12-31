# History column values

History draws each series as a line through the `last` value of every pixel column. On the raw tier that is the last
raw sample of the column; on the minute and hour tiers it is the mean of the last rollup bucket that starts in the
column, not the column mean. Column boundaries are placed relative to the query's `from`, which follows the wall clock
to the microsecond, so every follow-live refresh re-bins the past. Measured on 24 h of this machine's 1 Hz data: on
bursty series 10-27 % of 6 h columns and 14-52 % of 7-30 day columns are more than 10 points (or 10 % of p99) away from
the column mean, and each follow-live refresh changes the drawn value of 19-83 % of past instants. The column mean
and sample count are already on the wire (`QuerySeriesMeans` since protocol 3, `QuerySeriesCoverage` since protocol
6); History never adopted them. Recommendation: option (e), History asks the existing means on an epoch-aligned column
grid. It is a UI-only change: no wire change, no protocol 7.

Status: review note, findings HC-01 to HC-11 open as of 2026-12-31 (PROGRESS next step 75, parked).

As of: 2026-10-15 (code at 97c71cd1; data window 2026-10-14T18:27Z to 2026-10-15T18:27Z UTC)

## 1. Scope and method

- Code read at 97c71cd1: the M4 envelope (`crates/perfy-store/src/m4.rs`), the tiered query
  (`crates/perfy-store/src/query.rs`), the collector handler (`crates/perfy-collector/src/ipc/handlers.rs`), the wire
  column types (`crates/perfy-wire/src/ui.rs`), the History page (`crates/perfy/src/ui/pages/history/`: `query.rs`,
  `range.rs`, `chart.rs`, `legend.rs`, `cpu.rs`, `navigator.rs`, `picker.rs`, `power.rs`), the UI sources
  (`source/mod.rs`, `pipe.rs`, `trace.rs`), the CSV export (`crates/perfy/src/cli/export.rs`) and every other reader of
  a column's `last` (search for `c.last`, `col.last`, `.query_series(` and `Command::Query` across `crates/`).
- Data: `C:\Program Files\Perfy\perfy.exe export` against the installed service, read-only, redaction on, into the
  session scratchpad (not the repository): 19 series over 24 h (`disk.busy`, `disk.write.bytes`, `net.rx`, `net.tx`,
  `cpu.power.package`, `gpu.util`; 1 062 061 rows), of which 13 were analysed (series that share metric, entity and
  source after redaction were left out), and 35 `cpu.busy` series over 6 h (2026-10-15T12:27Z to 18:27Z; 755 580
  rows). All are 1 Hz series. Series are named here by class: "SSD" is the system NVMe drive, "HDD" the mostly
  idle data drive, "LP" a logical processor.
- Simulation: a throwaway Python script ported the column rule of `m4.rs:135-142` (column
  `floor((ts - from) * px / (to - from))`, last item wins), the rollup items of `query.rs:274-299` (1-minute buckets
  with their mean, minimum, maximum and count, entered at their start), the tier rule of `query.rs:138-148` and the
  follow-live interval of `range.rs:85-87`. The query end is a wall-clock time with a sub-second part, as
  `App::range_end` gives (`app.rs:631-637`).
- Plot widths: 1 536 columns ("about 1 500"), 1 088 columns (a 1 080-point plot at scale 1.0), 1 792 columns (any plot
  at least 1 728 px wide, where 24 h stays raw). The live audit of the same day ran the window at 1 600 px and scale
  1.5 (`live-audit-0.1.352-2026-10-15.md`), so the History plot on this machine is probably wider than 1 728 px
  *(inferred, not measured)*.
- Units: fractions (`cpu.busy`, `disk.busy`, `gpu.util`) in percentage points (pp); rates and power in percent of the
  series' 99th percentile over the window (% p99). "Share > 10" is the share of columns holding at least two samples
  or buckets where |last - mean| exceeds 10 pp or 10 % p99.
- Not measured: the hour tier (24 h of data hold too few hour buckets); `All` over a year; series slower than 1 Hz.

## 2. What the service puts in a column

`QuerySeries` (`handlers.rs:479-485`) is `QuerySeriesCoverage` with the mean and count dropped; all three run the same
M4 builder over the same items (`handlers.rs:499-568`).

| Field | Raw tier | Minute tier (L1) and hour tier (L2) |
|---|---|---|
| `first` | first raw sample of the column | mean of the first bucket that starts in the column (`m4.rs:67-78`) |
| `min`, `max` | extremes of the raw samples | extremes of the buckets' minimums and maximums, so the raw extremes |
| `last` | last raw sample of the column (`m4.rs:165`) | mean of the last bucket that starts in the column |
| `mean` (v3, unused by History) | mean of the raw samples | count-weighted mean of the bucket means, so the mean of all samples (`m4.rs:166-168`) |
| `samples` (v6, unused by History) | number of raw samples | sum of the buckets' counts |

`last` is therefore an arbitrary sample on the raw tier, and one bucket mean out of several on the rollup tiers as
soon as a column holds more than one bucket. It is neither the column mean nor a rollup of the column.

Tier per range, 1 Hz series (rule `query.rs:138-148`: raw while range / period <= 50 x px, then minute while
range / 60 s <= 50 x px, else hour; raw kept 30 days, minute rollups 365 days, `storage.md:448-450`):

| Range | 1 088 columns | 1 536 columns | 1 792 columns |
|---|---|---|---|
| 15 min | raw, 0.83 s per column, at most 1 sample | raw, 0.59 s, at most 1 | raw, 0.50 s, at most 1 |
| 1 h | raw, 3.3 s, 3-4 samples | raw, 2.3 s, 2-3 | raw, 2.0 s, 2-3 |
| 6 h | raw, 19.9 s, 16-20 (measured) | raw, 14.1 s, 10-15 (measured) | raw, 12.1 s, 12-13 |
| 24 h | minute, 79.4 s, 1-2 buckets | minute, 56.3 s, at most 1 bucket | raw, 48.2 s, up to 49 samples (measured) |
| 7 days | minute, 556 s, 9.3 buckets | minute, 394 s, 6.6 buckets | minute, 338 s, 5.6 buckets |
| 30 days | minute, 2 382 s, 39.7 buckets | minute, 1 688 s, 28.1 buckets | minute, 1 446 s, 24.1 buckets |
| All (1 year) | hour, 8.1 h, 8.1 buckets | hour, 5.7 h, 5.7 buckets | hour, 4.9 h, 4.9 buckets |

Column placement: relative to the query's `from`, never to absolute time. History sends `from = now - range`,
`to = now` with `now` the wall clock in microseconds (`history/query.rs:189-201`, `app.rs:631-637`); while following
live it keeps the length and moves the end to `now` (`history/query.rs:165-173`). Presets of 24 h or less follow live
(`range.rs:69-72`) and query again every range / 60, at least 10 s and at most 600 s (`range.rs:75-87`): 15 s, 60 s,
360 s and 600 s. Each refresh shifts every boundary by a fraction of a column, so the samples of every past column
change. The same happens on every navigation ("Earlier", "Later", "Now", F5) for the ranges that do not follow.

## 3. Findings

### HC-01 The History line runs through an arbitrary sample or bucket of each column (Major)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/chart.rs:399` (line through `c.last`), `chart.rs:246-250` (drawn at the
  column middle); the value comes from `crates/perfy-store/src/m4.rs:165`.
- Finding: the line value of an aggregated column is its last raw sample (raw tier) or its last bucket's mean (rollup
  tiers). On bursty series it is often far from the column's mean, while the band shows only the extremes.
- Evidence (measured, section 1, details in appendix A): raw 1 h at 1 536 columns: 2-3 samples per column, share > 10
  0.6-12.1 % (`net.tx` 12.1 %, SSD busy 4.4 %, maximum 66.5 pp). Raw 6 h: 14 samples per column, share > 10
  9.6-27.2 % (LP load p95 23.5-37.0 pp, SSD busy p95 42.8 pp). Raw 24 h at 1 792 columns: 48 samples per column,
  share > 10 17-25 % (SSD busy p95 61.4 pp). Minute 7 days: share > 10 13.6-49.1 % (SSD busy p95 52.4 pp, package
  power 36.4 %). Minute 30 days: 17.3-51.9 %. 15 min holds at most one sample per column: no error. Idle series
  (HDD, GPU at 0) show none.
- Impact: on 6 h and longer ranges a user reads a level the series did not have during that column, for example a
  disk at 0 % in a column where it was busy for most of the time, or the reverse. The min-max band does not
  correct this: it shows the extremes, not where the time was spent.
- Fix: draw the line through the column mean that the service already computes (HC-06), with the band kept.
- Regression test: `history::chart` unit test: a column of samples `[0, 0, 0, 100]` draws 25, not 100; kittest on the
  replay source.
- Bug class: new, "the value of an aggregated bin taken from its last item". Other instances: HC-03, HC-04, HC-05, and
  the Now tile sparklines (`crates/perfy/src/ui/widgets.rs:386-400`, `widgets/tile.rs:123-125`), which the tiles track
  is changing.

### HC-02 Column boundaries follow the range end, so past columns change on every refresh (Major)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/query.rs:165-173`, `query.rs:189-201`; column rule
  `crates/perfy-store/src/m4.rs:135-142`.
- Finding: `from` is `now - range` at microsecond precision, and the columns are cut from `from`. Each follow-live
  refresh moves every boundary, so every past column receives a different set of samples and a different `last`.
  This is the same sliding fault as the Now tiles.
- Evidence (measured; share of instants in the overlap of two consecutive answers whose drawn value changes by more
  than 1 pp or 1 % p99, 20 pairs per series; appendix B): 1 h at 1 536 columns, refresh every 60 s: 19-40 % with
  `last`. 6 h, refresh every 360 s: 55-83 % (SSD busy p95 79.5 pp). 24 h on the minute tier at 1 088 columns, refresh
  every 600 s: 25-30 %. With the column mean instead of `last` on the same moving columns: 15-34 %, 33-72 % and
  39-52 %. With columns aligned on whole multiples of the width since the epoch: 0 % in every case. At 24 h and 1 536
  columns (at most one bucket per column) values do not change; points move sideways by less than one column.
- Impact: while following live, the line of a 1 h or 6 h chart redraws differently once a minute or every 6 min,
  over its whole length, not only at the live edge.
- Fix: an epoch-aligned grid (section 5, option (e)). Switching to the mean alone does not fix this.
- Regression test: `history::query` unit test: two follow-live rounds 60.3 s apart give identical completed columns
  (indexes shifted by a whole number); property test over random `now`.
- Bug class: new, "bins placed relative to a moving range end".

### HC-03 The CPU heat strip shows one bucket's mean on the minute and hour tiers (Major)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/cpu.rs:597-600` (`c.max` on raw, `c.last` on rollups), caption
  `cpu.rs:567-575` ("bucket mean, 1-minute rollups").
- Finding: on rollup tiers a cell is the mean of the last 1-minute (or 1-hour) bucket of its column, one bucket out of
  6.6 at 7 days and 28 at 30 days (1 536 columns). The caption is true for that one bucket only. The cell rule also
  changes meaning at the tier switch: peak on raw, one sample of means on rollups.
- Evidence (measured over 6 h of the 32 logical processors, columns of the 7-day width, 55 columns each): cells more
  than 10 pp from the column mean in 23.6-69.1 % of cells per LP; median distance 1.7-16.3 pp, p95 22.0-61.1 pp.
  The same cells lie a median 35-74 pp below the column maximum.
- Impact: the 7-day and 30-day strips show which logical processor was busy in the last minute of each column, not
  over the column; neighbouring cells flicker between busy and idle without a matching change in load.
- Fix: per open question Q1 (recommended: the column mean on every tier).
- Regression test: `history::cpu` test with a rollup column of buckets `[0.9, 0.1]` and counts `[60, 60]`: cell 50 %.
- Bug class: as HC-01.

### HC-04 The cursor value and the "Highest at" tooltip read `last` (Minor)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/legend.rs:199` (at cursor: `last (min-max)`), `chart.rs:950-975`
  (`top_at` ranks the five highest lines by `last`), `legend.rs:601-604` (collapsed cursor row).
- Finding: the leading number of the value at the cursor is the column's last sample; the "Highest at" list ranks
  series by it.
- Evidence: inferred from HC-01's measurements, which apply to the same values (13-27 % of 6 h LP columns differ from
  their mean by more than 10 pp).
- Impact: the cursor value and the ranking of a 32-line CPU chart can name a logical processor that was not the
  busiest over the column.
- Fix: the column mean, with the range kept in brackets; rank by mean.
- Regression test: `legend::at_cursor` unit test on a column `[0, 0, 0, 100]`.
- Bug class: as HC-01.

### HC-05 The legend's range mean is an unweighted mean of column `last` values (Minor)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/legend.rs:213-251`.
- Finding: the "mean" column is the mean of the columns' `last` values, unweighted by sample count. It is marked
  "≈" on the raw tier only. On rollup tiers it is the mean of one bucket per column, a subsample, while the doc
  comment calls it "bucket means".
- Evidence (measured, raw tier, 24 windows of 1 h and 4 of 6 h): |legend - sample mean| median at most 0.95 % p99 or
  0.07 pp; maximum 42.6 % p99 (`net.rx`, one 1-h window) and 12.6 pp (`gpu.util`, 1 h). Rollup tiers not measured.
- Impact: usually small; on bursty network series one window in 24 was off by 43 % of p99.
- Fix: sum of mean x count over sum of count from the coverage reply; exact, so the "≈" goes.
- Regression test: `legend::row_values` unit test with unequal counts.
- Bug class: as HC-01.

### HC-06 The column mean and count are on the wire since protocols 3 and 6, but History does not ask them (Minor)

- Status: open.
- Location: `crates/perfy-wire/src/ui.rs:1128-1162` (`MeanColumn`, v3), `ui.rs:1243-1271` (`CountColumn`, v6);
  `crates/perfy/src/ui/source/pipe.rs:324-340` (coverage on protocol 6, means on 3-5);
  `crates/perfy/src/ui/pages/history/query.rs:263-270` (History sends `Command::Query`).
- Finding: UIR-D16 (`docs/design/ui-review-2026-10-06.md:1122`) chose "(iii) keep `last` and explain it on hover now,
  (i) add a mean with the next wire change". Wire v3 added the mean and v6 the sample count. The History power section
  (`history/power.rs:83-91`), the Now power tile and Sessions use them; the History charts, legend and heat strip
  were never switched.
- Evidence: `Command::QueryMeans` is sent from `history/power.rs:90`, `now/power_tile.rs:124` and `sessions.rs:395`
  only (search for `Command::Query`).
- Impact: root cause of HC-01, HC-03, HC-04 and HC-05; it also makes option (a) of the brief unnecessary.
- Fix: section 6, actions 1 and 3-5.

### HC-07 The follow-live tail draws raw samples next to aggregated columns (Minor)

- Status: open.
- Location: `crates/perfy/src/ui/pages/history/chart.rs:486-501`, used at `chart.rs:747`.
- Finding: after the latest answer, the chart draws the live ring sample by sample. At each refresh this tail is
  replaced by columns. Once the columns carry means, the tail and the columns would differ in kind.
- Impact: a visible change at the right edge at each refresh; it remains after HC-02 is fixed unless the tail uses
  the same columns.
- Fix: aggregate the ring samples after the answer into the same aligned columns (mean, minimum, maximum), so the open
  column updates in place and closed columns stay as they are.
- Regression test: unit test: the tail's columns equal the next answer's columns for the same samples.

### HC-08 The replay source averages rollup items without their counts (Minor)

- Status: open.
- Location: `crates/perfy/src/ui/source/trace.rs:495-502` (one weight per item) against
  `crates/perfy-store/src/m4.rs:166-168` (weight = sample count).
- Finding: `TraceSource::query_series_means` gives every rollup item weight 1; the store weights by sample count. Means
  of columns with partial buckets (range edges, gaps) differ from the service's.
- Impact: replay-based tests and gallery images of History would not match the service once History uses means.
- Fix: weight by count, as the store does. Bug class: BC-139 (fixture diverging from the product's rule).

### HC-09 The first partial rollup bucket carries samples from before `from` (Info)

- Status: open; resolved by option (e).
- Location: `crates/perfy-store/src/query.rs:282-299`.
- Finding: a bucket that starts before `from` enters the first column at `from` with the statistics of the whole
  bucket. With columns aligned on whole buckets (option (e)) no bucket straddles `from`. No action beyond option (e).

### HC-10 Places that do not use `last` as a representative value (Info)

Status: no action. Checked with the searches of section 1; no change needed:

- CSV export (`crates/perfy/src/cli/export.rs:289-320`): one column per whole second; every group period is a whole
  number of seconds (`crates/perfy-collect/src/groups.rs:21-31`, enforced by
  `ids_names_and_periods_are_unique_and_whole_seconds`, `groups.rs:77-87`) and ticks lie on whole multiples of the
  period (`crates/perfy-model/src/time.rs:115-119`), so each column holds one sample and `last` is that sample.
- Compare (`crates/perfy-collector/src/compare_cmd.rs:7-8`: means over each unit), Timeline and Explain (no M4
  envelope), the service's advice (`advice_drive.rs:66-97`, `116-144`: `min`, `mean`, `max`).
- History navigator (`navigator.rs:417`: `max`), series picker (`picker.rs:89`: column presence only), the legend
  summary's "last" at the range end (`legend.rs:56`) and the collapsed row's "Last" (`legend.rs:601-604`): the newest
  value, which is what they name. On rollup tiers it is the newest minute's mean; option (e) can take the live value
  instead.
- `first` is read by no UI view.

### HC-11 Developer commands print `last` per column (Info)

- Status: open, optional.
- Location: `crates/perfy-collector/src/query.rs:332-344` (`perfy-collector query`), `client_cmd.rs:236-251`.
- Finding: both print `min`, `max` and `last` per column under a "last" heading, which is accurate. Adding the mean
  would make them match the History line after the fix. Optional.

## 4. Answers to the brief

1. Meaning per tier: section 2. `last` is the last raw sample of the column (raw) or the mean of the last bucket
   starting in the column (minute, hour). It is a rollup mean only when the column holds exactly one bucket (24 h at
   1 536 columns). Boundaries are relative to the range end, not absolute; past columns change on every follow-live
   refresh (HC-02).
2. Readers: the line (HC-01), the cursor value and "Highest at" (HC-04), the legend mean (HC-05), the heat strip on
   rollup tiers (HC-03). CSV export, Compare, Timeline and the service's advice are not affected (HC-10). A 1 h range at
   1 536 columns has 2-3 samples per column; |last - mean| median 0.0-0.8 pp or 0.0-0.6 % p99, p95 up to 7.6 pp (SSD
   busy) and 58.7 % p99 (`net.tx`), maximum 66.5 pp; the larger effect at 1 h is the sliding: 19-40 % of past instants
   change value each minute.
3. Options: section 5. Recommendation: option (e).

## 5. Options

| Option | What it takes | Wire | Cost | Risk | Line value correct | Sliding fixed |
|---|---|---|---|---|---|---|
| (a) Add a mean and a count to the wire column, protocol 7 | already done: `QuerySeriesMeans` (v3) and `QuerySeriesCoverage` (v6) carry both (HC-06) | none needed | none | none | not by itself | no |
| (a') History asks the existing `QueryMeans` (coverage on protocol 6, means on 3-5) and draws the mean | History query, event routing (`app.rs:474`), `HistoryData`, line, legend, strip; protocol 2 services keep `last` with the UIR-D16 (iii) hover | none | S-M | low: same path as the power section; reply about 18 to 26 B per column (+40 %), 64 series x 2 048 columns about 3.4 MB of the 16 MiB limit (`frame.rs:16`) | yes | no (HC-02: 15-72 % of instants still move) |
| (b) Mean only where the tier is a rollup, raw stays `last` | subset of (a'); the store already computes the mean on every tier | none | S | low | rollup tiers only; the worst measured raw cases (6 h, wide 24 h) stay | no |
| (c) One column per sample for short ranges, averaged in the window | 1 h: 3 600 columns per series; 6 h: 21 600 (3 parts); 24 h: 86 400 (11 parts); replies 2.3 to 56 times larger; the window repeats the service's mean | none | M | medium: reply size and query-pool time-outs under load (STRESS-Q, `storage.md:561-564`) | yes | only if the window also aligns its bins |
| (d) Band only, no line, for aggregated columns | `chart.rs:377-408` | none | S | low | removes the wrong line; the cursor and legend still need a value; on bursty series the band spans most of the axis | no (band edges move too) |
| (e) (a') plus an epoch-aligned grid and a live tail in the same columns | (a'), plus `from` rounded down to a whole column of a width taken from a fixed list, at least one bucket on rollup tiers (port `power::Grid`, `crates/perfy/src/ui/power.rs:384-440`, with its N6 F3 floor); tail of HC-07 | none | M | low: UI only, the power estimate already queries this way; the column count is 50-100 % of the plot pixels | yes | yes (measured 0 %) |

None of the options changes privileged code, the wire format, permissions, the installer or dependencies, so no
`security-review` is required (AGENTS.md section 6).

## 6. Recommendation and actions

Recommended: option (e). It fixes both faults the tiles had (the arbitrary sample and the sliding bins) with data the
service already sends, and gives History the same column semantics as the reworked Now tiles.

1. History display rounds send `Command::QueryMeans`; `app.rs:474` routes the answers to History; `HistoryData` keeps
   the means and counts. The fitting passes of "All" and the navigator keep `Command::Query` (they need column indexes
   or the maximum only).
2. Aligned grid: width = the smallest entry of a fixed list (1, 2, 3, 5, 10, 15, 20, 30 s; 1, 2, 3, 5, 10, 15, 20,
   30 min; 1, 2, 3, 4, 6, 12 h; 1 d) that is at least range / plot px and at least the bucket of the tier the store
   answered (re-ask on a coarser answer, as `history/power.rs:81-84` does). `from` = `now - range` rounded down to a
   whole width; `px` = whole columns up to `now`. The x axis keeps showing `[now - range, now]`.
3. Line through the column mean; band from minimum to maximum where a column aggregates (`chart.rs:399-404`).
4. Legend: at cursor "mean (min-max)"; range mean = sum of mean x count over sum of count (unweighted on protocol 3-5);
   `top_at` ranks by mean; "Last" shows the newest live value.
5. Heat strip per Q1.
6. Live tail in the same aligned columns (HC-07).
7. `TraceSource` weights rollup means by count (HC-08, BC-139).
8. Protocol 2 service: keep `Command::Query` and `last` with the UIR-D16 (iii) hover text.
9. Tests: the regression tests named in HC-01 to HC-08; a follow-live property test (completed columns identical
   across rounds); a replay end-to-end test (`ui_console_host`) that History asks `QuerySeriesCoverage`; kittests of
   the cursor and legend texts.
10. Documents: the UIR-27 hover text ("line = last sample of each column", `ui-review-2026-10-06.md:653-654`) becomes
    "line = column mean"; record the two new bug classes in `docs/dev/bug-classes.md`.

## 7. Open questions

- Q1 Heat strip cell value. (i) The column mean on every tier: consistent with the line and the tiles; short bursts
  are diluted on long ranges. (ii) The column maximum on every tier: shows every burst; on 7-day cells the maximum
  lies a median 35-74 pp above the value shown today (measured, HC-03), so long-range strips would turn mostly hot
  *(inferred)*. (iii) Maximum on raw, mean on rollups: keeps today's raw
  behaviour, but the meaning changes at the tier switch (24 h). Recommendation: (i).
- Q2 History line style. (i) Line through the mean with the min-max band, as today with the corrected value. (ii) A
  filled area through the mean, as the reworked Now tiles. Charts hold up to 64 series, and filled areas would hide
  each other. Recommendation: (i).

## Appendix A. Last against mean per column (measured)

Columns holding at least two samples or buckets. Format: share > 10; p95 of |last - mean|.

| Tier, range, columns | Samples or buckets per column | LP load (4 LPs) | Package load | SSD busy | SSD write | `net.rx` | `net.tx` | Package power |
|---|---|---|---|---|---|---|---|---|
| raw, 1 h, 1 536 | 1-3 (2.34) | 1.2-1.7 %; 4.0-4.5 pp | 0.6 %; 3.4 pp | 4.4 %; 7.6 pp | 1.2 %; 4.4 % p99 | 2.4 %; 5.2 % p99 | 12.1 %; 58.7 % p99 | 1.2 %; 6.1 % p99 |
| raw, 6 h, 1 536 | 10-15 (14.1) | 13.4-27.2 %; 23.5-37.0 pp | 15.0 %; 19.7 pp | 20.4 %; 42.8 pp | 11.6 %; 20.0 % p99 | 9.6 %; 50.1 % p99 | 20.4 %; 54.6 % p99 | 16.3 %; 20.9 % p99 |
| raw, 6 h, 1 088 | 16-20 (19.8) | 14.7-27.1 %; 23.7-39.1 pp | 17.7 %; 23.3 pp | - | - | - | - | - |
| raw, 24 h, 1 792 | up to 49 (48.2) | - | - | 24.5 %; 61.4 pp | 17.0 %; 28.9 % p99 | 16.9 %; 22.5 % p99 | 20.2 %; 40.2 % p99 | 24.1 %; 25.3 % p99 |
| minute, 24 h, 1 088 | 1-2 (1.32) | - | - | 27.6 %; 32.9 pp | 12.0 %; 16.0 % p99 | 6.3 %; 11.9 % p99 | 6.6 %; 12.4 % p99 | 13.1 %; 14.0 % p99 |
| minute, 7 days, 1 536 | 6.56 | 23.6-69.1 % (32 LPs); 22.0-61.1 pp | - | 49.1 %; 52.4 pp | 23.2 %; 24.1 % p99 | 13.6 %; 198 % p99 | 14.1 %; 19.6 % p99 | 36.4 %; 24.9 % p99 |
| minute, 30 days, 1 536 | 28.1 | - | - | 51.9 %; 55.3 pp | 34.6 %; 39.2 % p99 | 17.3 %; 438 % p99 | 19.2 %; 26.7 % p99 | 42.3 %; 33.3 % p99 |

Raw 15 min at 1 536 columns: no column holds two samples. Minute 24 h at 1 536 columns: no column holds two buckets.
The 7-day and 30-day rows tile columns of that width over the exported day (220 and 52 columns per series; the LP row
55 columns over 6 h). HDD busy and write, and both GPUs' load (PDH), stay at or below 1.4 % share > 10, except
`gpu.util` of one GPU at 30 days (7.7 %).

## Appendix B. Follow live (measured)

Share of instants in the overlap of two consecutive answers whose drawn value changes by more than 1 pp or 1 % p99
(20 pairs per series, answer ends at random sub-second times, second answer one interval plus up to 1 s later).
Bursty series (package power, SSD busy and write, `net.rx`, `net.tx`; package and two LP loads at 1 h); the HDD
series stay at 0-1 % in every row. GPU series were not part of this run.

| Range, columns, interval | `last` (today) | Mean, columns from the range end | Mean, epoch-aligned columns |
|---|---|---|---|
| raw 1 h, 1 536, 60 s | 19-40 % (p95 up to 19.9 pp, LP load) | 15-34 % | 0 % |
| raw 6 h, 1 536, 360 s | 55-83 % (p95 up to 79.5 pp, SSD busy) | 33-72 % | 0 % |
| minute 24 h, 1 088, 600 s | 25-30 % (p95 up to 54.5 pp, SSD busy) | 39-52 % | 0 % |
| minute 24 h, 1 536, 600 s | 0 % | 0 % | 0 % |
