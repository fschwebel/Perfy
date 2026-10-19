# N3 advice fixes: findings of the N3 advice review

Fixes of [N3-review-2026-10-15-advice.md](../../security/audits/N3-review-2026-10-15-advice.md) (N3A-F01 to N3A-F09)
and the Advice page's "To act on" count (ADVICE-BADGE), in the worktree `..\Perfy-wt-n17-advfix` (branch
`wt/n17-advfix`, from main at 7d4956ca). One commit per finding, each after `cargo xtask check` exits 0.

Status: done (2026-10-15): N3A-F01 to N3A-F09 committed on `wt/n17-advfix`; ADVICE-BADGE moved to another agent by
the orchestrator (not started here); N3A-F04 was committed (0a4935ab) before that move. The report's Status lines are
updated in the N3A-F08 commit (a copy of the untracked report at the same path, for the orchestrator to reconcile).

## User decisions (2026-10-15)

- N3A-F03: X.power stays when no temperature was read, worded "a power or temperature limit probably held the
  all-core clock", confidence Low.
- N3A-F04: a socket per row of the CPU facts table; BUILD.cpu names more cores only when the table lists a part with
  more cores on the same socket, else says the socket's largest part is installed and advises no CPU purchase.
- ADVICE-BADGE: the side bar's "Advice (n)" counts Alert, Advised and early signals; the page's "To act on (n)" counts
  the same items.
- N3A-F10 to N3A-F12 (Info): left open.

## Done

| Item | Commit | Bug class | Tests |
|---|---|---|---|
| N3A-F09 D2's step for a kit of unknown profile kind: "the modules' rated profile (XMP)" on Intel, "(EXPO or XMP)" on AMD, no doubled article; `words::problems` reports a doubled short word | 93c2012d | BC-1660 (new) | `a_kit_of_unknown_profile_kind_is_named_once_and_per_vendor` (failed before), two new goldens; no change on this machine (its kit is a decoded EXPO kit) |
| N3A-F06 the value check reads a clause: a setting by any of its names, a number with a unit or a sign, an imperative verb, not a description | 13ecc1e1 | BC-1640 (new) | `values_for_the_settings_the_user_decides_are_found_and_descriptions_pass` with the review's D4 phrasings (failed before); every scenario and golden text still passes; no shown text changes |
| N3A-F05 `advice::family_title` for the cards and AI.membw's queue ("Memory profile (XMP)" on Intel); X.power's evidence names the vendor's limits that held; never-say tests read the evidence and the queued titles | ccaabe9c | BC-1630 (new) | `a_purchase_queued_behind_the_memory_profile_names_the_intel_card_on_intel`, `workload_texts_on_other_cpus_never_name_what_the_family_lacks` (both failed before); goldens intel-hybrid-week and ryzen-9-7950x-week: X.power's evidence line only; this machine: X.power's evidence names PPT only, when the item fires |
| N3A-F04 a socket per row of the CPU facts table (and the Ryzen 9 5950X for AM4); BUILD.cpu names more cores only when the table lists them for the same socket, else a note and no purchase | 0a4935ab | BC-1620 (new) | `a_cpu_purchase_is_named_only_when_the_socket_has_more_cores`, `the_larger_processors_of_a_socket_share_its_vendor_and_socket`; goldens intel-hybrid-week and ryzen-9-7950x-week lose the purchase and gain the note and the row's source; this machine unchanged (its 9950X3D line-up fact applies first) |
| N3A-F01 X.power counts a second at several limits once: the cross scan reads power-limit hours and counts each second once, the hours not read count per minute bucket max(PL1, PL2) + PPT + inferred, the day's tags the same bound without the scan; class search: VRAM and network ON-seconds use the busiest resource | 805621f6 | BC-1600 (new) | `a_second_at_pl1_and_pl2_counts_once_in_x_power`, `the_vram_of_two_gpus_full_in_the_same_seconds_counts_once`, collector `a_second_at_pl1_and_pl2_counts_once_in_the_scan`, `the_power_limit_seconds_of_an_unread_hour_count_once`; no golden changes; this machine: PPT seconds were never double-counted (PPT holds alone), the scan now also reads hours with PPT seconds |
| N3A-F07 X.cooling's rollup bound takes off, per minute bucket of the hours not read, min(thermal, deficit, largest single limit), never the day's sum; Inputs line names the time | 9bdbdc35 | BC-1600 (instance) | `the_cooling_bound_takes_a_second_at_several_limits_off_once`, `the_cooling_bound_of_an_unread_hour_takes_a_limit_off_once_within_the_thermal_seconds`; no golden changes; this machine: only hours beyond the 48 h scan bound or unreadable use the bound, where X.cooling no longer loses the lost-clock seconds of minutes without PPT, TDC or EDC seconds |
| N3A-F02 X.power leaves stress seconds out of its numerator as of its denominator: the scan counts their X.power tags (`CrossDay::stress_power`) and leaves them out of `power_read`; `cross_days` takes them off each tag | cba8e681 | BC-990 (instance) | `power_limit_seconds_under_a_stress_tool_are_not_a_power_item` (replayed store, failed before: X.power), `x_power_names_the_limit_seconds_without_the_stress_seconds`; no golden changes; this machine: a stress test at PPT (prime95, OCCT) no longer makes X.power |
| N3A-F03 the scan counts the inferred seconds with a package temperature; below 90 % (or without the scan) X.power says "a power or temperature limit probably held the all-core clock", confidence Low, ceiling with more cooling, a note on the temperature sources | a6835523 | BC-1610 (new) | `an_inferred_limit_without_a_temperature_says_power_or_temperature_at_low_confidence`, collector `an_inferred_limit_without_a_temperature_reading_names_power_or_temperature` (replayed store without the SDK; both failed before); no golden changes; this machine: the SDK gives PPT, so the inferred limit (and this wording) appears only when the SDK helper stops while PawnIO's Tctl may still be read |

| N3A-F08 the workload rules receive the broker's limits (`WorkloadInputs::power_limits`); X.power names a higher PL1 (or PL2) only below Intel's figure for the model (default profile, else maximum turbo power), says it is already at or above it otherwise, and gives no ceiling without the reading; the stability clause only on rows with a default profile | the N3A-F08 commit | BC-1650 (new) | `x_power_names_a_higher_pl1_only_below_intels_figure`; golden intel-hybrid-week loses the ceiling (no broker reading in the fixture); this machine unchanged (AMD: PPT ceiling) |

## Next

1. Integration by the orchestrator (merge or cherry-pick; N3A-F04 overlaps the agent that took it over, and
   `docs/dev/bug-classes.md` may overlap the classifier track's entries).
2. Open (Info, user decision): N3A-F10, N3A-F11, N3A-F12.

## How to resume

`git -C ..\Perfy-wt-n17-advfix log --oneline main..` lists the committed items; the first item of "Next" without a
commit is the current one. Uncommitted changes in the worktree belong to it.
