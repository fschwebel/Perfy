# Measurements and Bottlenecks: revamp options

Options and one recommendation for four reported problems of Measurements (the time axis differs between its
graphs, "Power (estimated)" is pinned at the top, the timeline strip is unclear, a large block of text precedes the
charts) and for the question whether Measurements and Bottlenecks should become one page. Recommended: option B in
stages, no merge now; four defects found on the way come first.

Status: decided 2026-11-16 (DEC-214): questions 11-16 answered with the defaults ("the timeline" is the navigator);
implemented as items 288-299 (section 8), done 2026-11-17.

## 1. Method

- Captures (2026-11-15) of a scratch copy of the 0.2.5 window, with a scratch copy
  of the window preferences: window 3 840 x 2 054 px at 150 % display scaling, text size 115 %, page area 2 213 x
  1 158 pt, side bar 197 pt, 42 days of stored data. Five states: B (Overview, 6 h, Power open), E ("What limited my
  machine?", 6 h), C-top and C-scroll2 (Overview, 7 days, top and scrolled), D (Bottlenecks, Details on, its own 1 h
  range). The captures hold personal activity and are not committed.
- A first proposal recommended option C (merge in two phases). A challenger checked every finding and code claim
  against the code and the captures and raised 20 challenges (1 blocking, 11 major, 8 minor); a judge checked the
  disputed facts and ruled (appendix). This document is the judged result. Positions in points are measured on
  half-size captures, about ±2 pt.
- Code as of main ec10706f (item 277 integrated); branch wt-explain holds items 279-283 (Explain rewrite, raw
  retention, saturation rows in Explain, saturation heat lanes on Bottlenecks).

## 2. Evidence

| ID | Finding | Source |
|---|---|---|
| E1 | At 6 h one clock time is at x = 1 438 pt on the Power plot and at x = 953 pt on the CPU load chart. The Power plot is its own `Plot` over the full page width, not linked; the navigator spans the whole retained span (42 days) over the full width. | B; `power.rs:192-211`; `navigator.rs:358-466` |
| E2 | The charts' own plot column moves with scrolling: at the same 7-day range its left edge is at 287.5 pt at the top of the page and at 310.7 pt further down. BC-601 shares the widest axis among the charts drawn, and egui_plot 0.37.0 reports width 0 for an axis outside the visible area. | C-top, C-scroll2; egui_plot `axis.rs:209-211`; `chart.rs:926-931`, `chart.rs:1006-1019` |
| E3 | The first chart starts at 363 pt of 1 158 (31 %) on the Overview with Power closed, 548 pt (47 %) with Power open and 558 pt (48 %) on "What limited my machine?" (nine lines of limiter shares and notes, ten at most). Before it: heading, range row, View row, "Add series", range line, Power header, navigator, gap lane, gap line, cursor line. | C-top, B, E; `mod.rs:332-427`; `limiters.rs:153-186` |
| E4 | The navigator shows 42 days on 1 962 pt: a 6 h range is a 12-pt brush (a 15-min range is drawn 2 pt wide); no time marks between its ends; its two date labels are painted over the bars; each bar is the column maximum of Load, so most bars are full height. | B; `navigator.rs:210-225`, `navigator.rs:425-442`, `navigator.rs:516-517` |
| E5 | A gap line sits under the navigator and under each chart; at 7 days 3 of 6 chart lines repeat the page's line. A chart's line counts every series' gaps, limit series included; the page's line depends on the charts shown (at 6 h, "1 no data (5 s)" on the Overview, "2 no data (24 min 54 s)" on "What limited my machine?"). | C-top, B, E; `gaps.rs:143-195` |
| E6 | Legend tables stand beside charts only on pages wider than 1 500 pt with charts of at least 760 pt. A 1 920-px screen at 125 % or 150 % gives a page of about 1 340 or 1 084 pt (estimated). | `mod.rs:191-204` |
| E7 | Explain is 360 pt wide and stands beside the lanes from 900 pt. Lane names take 96-200 pt (188 pt with Details on); the charts' axis gutter is 64-87 pt. | D; `timeline.rs:64-73`; `lanes.rs:19-26` |
| E8 | The Timeline request covers at most 31 days (per second up to 6 h); Measurements reaches 366 days ("All"). Measurements already sends it, on view 1 only. | `timeline.rs:55-58`; `range.rs:65`; `limiters.rs:132-152` |
| E9 | Orange means the GPU in the Bottlenecks lanes (DEC-130) and CCD 1, committed memory or drive C: in the charts (UIR-29). | D, B, C-scroll2 |
| E10 | Bottlenecks keeps its own range, follow-live and cursor (`TimelineState`); only Measurements' "What limited this?" opens Bottlenecks; Advice opens Measurements. | `timeline.rs:494-529`; `readout.rs:41-59`; `advice.rs` |

Defects in the current code, independent of the option chosen:

- D1 A Timeline request superseded in the session queue gets no answer (`session.rs:210-213`, `superseded`,
  `session.rs:431-435`). Measurements' limiter shares and Bottlenecks are two owners of such requests; the limiter
  state sends only while none is pending and clears it only on an answer (`limiters.rs:45-48`, `limiters.rs:138-142`),
  so it can wait until the window restarts. Verified in the code, not reproduced.
- D2 A chart's min-max band is drawn across spans without data: `envelope_lines` builds one band over all columns
  (`chart.rs:384-404`) drawn as one `FilledArea` (`chart.rs:1377-1383`), while the line splits at gaps and the CPU
  band splits too (`cpu.rs:536-560`). Visible on Frame rate at 7 days (6 d 11 h without data).
- D3 Measurements draws the saturation scores on a 0-100 % axis, while its own note (`limiters.rs:128`) and the
  Explain panel's "Saturation" block (item 282, `pages/timeline/scores.rs`) give them as a score from 0 to 1, not a
  utilisation.
- D4 At 7 days the Tctl minimum reads 0.0 °C and the CPU temperature axis starts at 0 °C (C-top). Cause unknown:
  a stored zero reading or a rollup.

## 3. Options

| | A. Fix Measurements | B. A, then lanes and one range | C. B, then one page |
|---|---|---|---|
| Reported problems | all four (1) | all four (1) | all four (1) |
| Adds | nothing else | Workload, Limited-by and Not-recorded lanes on Measurements (UIR-46, ui-review-2026-10-06.md); one range, follow-live and selected second for both pages; the lanes replace the limiter text | Bottlenecks retired; lanes, Explain and details on one page |
| Risks | low: renamed nodes in `ui_history*`, `ui_power`, `ui_tiles`, `ui_two_sockets` | frame cost of lanes and charts on one page; the 31-day limit; lane names against the axis gutter; two colour codes on one page | those of B; no place for Explain on pages under 1 500 pt (E6, E7); the page name against N25; churn in `ui_timeline`, 17 lessons, the glossary and the screenshots |
| Size (estimated) | 4 items, S to M | A + 3 items, M each | B + 4 items, M to L |
| Waits for | nothing (2) | Stage 2 waits for wt-explain (items 279-283) | also a revision of N25 |

(1) If "the timeline" is the navigator (question 12). (2) wt-explain does not change `pages/history/`, `ui_history*`,
`ui_power.rs` or `lanes.rs`.

## 4. Recommendation: B in stages, no merge now

Stage 0, now; each fix has a regression test and a bug-class search ([bug-classes.md](../../dev/bug-classes.md)):

1. D1: the session answers or clears a superseded Timeline request; a session test with two Timeline owners.
2. D2: split each series' band at its gaps; search the navigator bars, the power line and the per-core charts.
3. D3: Measurements shows the saturation scores on the 0-1 scale of the Explain panel, without a percent sign.
4. D4: find whether the 0.0 °C comes from a reading or a rollup, then fix it at its source.

Stage 1, Measurements only (the reported problems):

5. Time column: one left gutter and one right edge for the page, computed from every chart's labels, in view or not
   (E2); used by the charts, the heat strip and the power chart; the per-core small charts exempt. Kittests on a
   scrolled page at 640, 1 090 and 2 213 pt in both themes, with no data and with absurd values.
6. Power (estimated) becomes a chart added from the picker (SD2), with legend rows for energy, cost and coverage, its
   notes (assumed supply, missing input, left out) under it and the energy per day in a fold. An open section in
   `ui.toml` (`[sections] history_power = true`) becomes such a chart once.
7. The navigator moves into the range control, with day marks (SD1).
8. Header: one status line (range, zone, tier, the collector's own gaps, cursor with "What limited this?"), in fixed
   cells; limiter shares on one line; chart gap lines counted over value series only and shown only where they differ
   from the page's line; the header's height checked at 1 090 and 1 350 pt.

Stage 2, after wt-explain is integrated:

9. Lanes (Workload, Limited by, Not recorded) as an item of the chart list: first by default, movable, collapsible,
   removable, stored with the charts, with its own fault boundary (`PageFaults` is keyed by page today,
   `guard.rs:53-94`). One Timeline cache serves the lanes, the shares and Bottlenecks. Bottlenecks shares the range,
   follow-live and the clicked second, not the geometry. Rules SD6-SD10 apply.
10. Acceptance before integration: frame time on the live window in a release build (item 256's method) against a
    stated budget (proposed: 4 ms per frame on the Overview at 6 h), and the number of queries per range change.
    Amended 2026-11-17 (DEC-214): the lanes may add at most 1 ms per frame to the Overview at 6 h, measured in a
    release build on an idle PC; met (3.7 ms without the lanes, 3.9 ms with them, 4.1 ms with the pointer over them;
    ui.md §3.2, "Frame time"). The Overview's own cost against 4 ms is a separate performance item.

Merge: examined again only if Bottlenecks still repeats Measurements after Stage 2. Entry criteria: an Explain
placement chosen from captures at 1 090, 1 350 and 1 990 pt; a page name with a revision of N25; step 10 met.

## 5. Sub-decisions (default first)

| ID | Decision | Default | Alternatives |
|---|---|---|---|
| SD1 | Navigator | moved into the range control, with day marks | redesigned strip kept on the page; removed |
| SD2 | Power estimate | chart added from the picker; an open section migrated | in the Overview by default; section moved under the charts |
| SD3 | "What limited my machine?" | Stage 1: shares on one line. Stage 2: lanes plus CPU, GPU, memory and disk load charts; scores in the picker and on Bottlenecks (items 282, 283) | scores chart kept under the lanes |
| SD4 | Page name after a merge | deferred with the merge | "Measurements" plus a Bottlenecks entry opening its view; a new name |
| SD5 | Explain placement | unchanged while there are two pages | for a merge: side panel, inline block or window, chosen from captures |
| SD6 | Pointer (Stage 2) | hover moves one cursor; a click on a lane run holds its second ("What limited this?"); a click on a session zooms to it (UIR-46); charts and heat strip keep their clicks (heat-strip rows add or remove a line, a double-click goes Back) | a click selects a second everywhere and explains it |
| SD7 | Lane names and gutter | one gutter: the wider of the axis labels and the lane names (about 96 pt for the default lanes), at most 200 pt, longer names elided with the full name on hover | names elided to the axis gutter; names inside the lane |
| SD8 | Colours | the lane keeps the family hues, its legend beside it and names in its runs; charts keep positional colours | a neutral lane with names only |
| SD9 | Range past 31 days | lanes cover the last 31 days, the rest hatched with a note; Bottlenecks shows the last 31 days; the lanes' end not yet answered while following live is drawn as pending | Bottlenecks keeps its own range there |
| SD10 | Links between the pages | switch page on the shared range, with the second selected | today's zooms (30 min and 5 min either side), applied to both pages |

## 6. Questions

11. Merge Measurements and Bottlenecks? Recommended: not now; B in stages (section 4).
12. Which element is "the timeline": (a) the strip under the range line on Measurements (the navigator), (b) the
    Bottlenecks lanes, or (c) both? (a) is handled by step 7; (b) or (c) adds a Bottlenecks item to Stage 1: the
    colour legend beside the lanes, the visible-period block folded, one-second runs readable.
13. Power (estimated): a chart added from the picker (recommended: queried only when wanted, as ui.md §3.2 specifies
    for DEC-144), a chart in the Overview by default (one more query per range change, and an estimate on an assumed
    supply until one is set), or the section moved under the charts (smallest change)?
14. Navigator: moved into the range control (recommended), or a redesigned strip kept on the page?
15. Stage 2: replace the scores chart of "What limited my machine?" with the lanes and load charts (recommended; this
    changes the view chosen in DEC-134), or keep the scores chart under the lanes?
16. Stage 2 rules SD6-SD10: accept as listed (recommended), or review them when Stage 2 starts?

## 7. Residual risks

- Frame time: Bottlenecks clones its reply and rebuilds its lanes every frame (`timeline.rs:2402`), and the CPU chart
  needed caching to meet a 4 ms budget (`cpu.rs:482-484`). Step 10 is accepted under the budget amended on
  2026-11-17 (DEC-214): at 6 h with 4 096 runs, in a release build on an idle PC, the lanes add 0.2 to 0.4 ms per
  frame to the Overview (3.7 ms without them, 3.9 ms with them, 4.1 ms with the pointer over them; ui.md §3.2,
  "Frame time"). Bringing the Overview itself under 4 ms is a separate performance item.
- The collector's cost of a 31-day per-minute Timeline request at each range change of Measurements is not measured.
- Measuring every chart's axis labels, in view or not, adds text layout each frame (step 5); not measured.
- An opt-in power chart is less visible than today's closed section header.
- D1's frequency in use is unknown; D4's cause may lie in the collector's rollups.
- The captures were taken on a 2 213-pt page; the layout at 1 090-1 350 pt (header wrapping, legend tables under
  the charts) is estimated.
- Test churn: Stage 1 renames nodes named in `ui_history*`, `ui_power`, `ui_tiles` and `ui_two_sockets`; Stage 2
  changes `ui_timeline.rs`, which wt-explain rewrites.

## 8. Plan

Decided 2026-11-16 (DEC-214) with the defaults of section 5 and question 12 answered (a). Items 288-299:

| Item | ID | Step | Content |
|---|---|---|---|
| 288 | MEAS-REVAMP | - | this note and DEC-214 |
| 289 | TIMELINE-SUPERSEDED | 1 | D1 |
| 290 | BAND-GAPS | 2 | D2 |
| 291 | SCORES-SCALE | 3 | D3 |
| 292 | TCTL-ZERO | 4 | D4 |
| 293 | TIME-COLUMN | 5 | one time column for every time element of Measurements |
| 294 | POWER-CHART | 6 | Power (estimated) as a chart added from the picker |
| 295 | NAV-RANGE | 7 | the navigator in the range control |
| 296 | STATUS-LINE | 8 | one status line; limiter shares on one line; gap lines where they differ |
| 297 | SHARED-TIME | 9 | one range, follow-live and selected second for both pages; one Timeline cache; SD9, SD10 |
| 298 | CONTEXT-LANES | 9, 10 | the lanes item (SD6-SD8), accepted on the frame budget of step 10 |
| 299 | VIEW-LIMITED | 9 | "What limited my machine?" as the lanes with the load charts (SD3, changes DEC-134's view) |

## Appendix: challenges and rulings

| ID | Severity | Challenge | Ruling |
|---|---|---|---|
| CH1 | blocking | Explain "in the legend column" has no column below 1 500 pt, while it stands beside the lanes from 900 pt today | upheld; the merge is deferred |
| CH2 | major | The charts' plot column moves with scrolling (E2); the planned test could pass with the problem left | upheld; step 5 |
| CH3 | major | Lane names (up to 188 pt) and the axis gutter (64-87 pt) cannot share one column at no cost | upheld; SD7 |
| CH4 | major | "The timeline" may mean the Bottlenecks lanes (named Timeline until N25) | partly upheld; question 12 |
| CH5 | major | Superseded Timeline requests get no answer | upheld; D1 |
| CH6 | major | The shared range is undefined past 31 days; the two links zoom on purpose | upheld; SD9, SD10 |
| CH7 | major | Power in the Overview by default reverses the ui.md specification of DEC-144 and breaks view recognition | upheld; SD2, question 13 |
| CH8 | major | A view whose charts follow the Timeline answer breaks the rule that views use stored metrics | upheld; SD3 |
| CH9 | major | Family hues and positional colours would share one page | upheld; SD8 |
| CH10 | major | The frame-cost risk arrives with the lanes on Measurements, not with the merge | upheld; step 10 |
| CH11 | major | A merged page named Measurements contradicts N25; links and texts naming Bottlenecks exist beyond `ui.toml` | upheld; SD4 |
| CH12 | major | The option table listed B's risks under C only | partly upheld; section 3 |
| CH13 | minor | A lanes group pinned above the charts repeats the pinned-section pattern | upheld; step 9 |
| CH14 | minor | Chart gap lines count limit series' gaps; the page's line depends on the charts shown | upheld; step 8 |
| CH15 | minor | "Click selects a second everywhere" collides with heat-strip clicks, double-click Back and UIR-46 | upheld; SD6 |
| CH16 | minor | Sequencing named item 279 only; one claimed link does not exist | upheld; sections 3 and 4 |
| CH17 | minor | Counts corrected (nine scores, nine limiter lines, the 2-pt brush, Power's lines per day) | upheld; section 2 |
| CH18 | minor | The per-core small charts cannot share one x | upheld; step 5 |
| CH19 | minor | The band across gaps is a correctness defect, not incidental | upheld; D2 |
| CH20 | minor | Lanes have no live tail while charts have one | upheld; SD9 |
