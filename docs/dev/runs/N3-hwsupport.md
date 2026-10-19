# N3 hardware support card (HW-SUPPORT)

Summary: progress record of the user's request of 2026-10-15 (Perfy names its limits on unsupported or partly
supported hardware and invites an issue on its GitHub project page), decided as DEC-151 and specified in
[ui.md](../../design/ui.md) §3.8.1. Worktree `..\Perfy-wt-n14-hwsupport`, branch `wt/n14-hwsupport`, commits
prefixed `HW-SUPPORT`.

Status: done, 2026-10-15 (five commits on `wt/n14-hwsupport`, not merged; the orchestrator integrates them).

## Plan

1. Design: ui.md §3.8.1 (states, source classes, per-component rules, Now line, invitation) and DEC-151.
2. `perfy_model::board::intel_msr::LISTED_MODELS`, the Intel model list the window reads (the broker keeps its own
   function; a broker test checks that both agree).
3. `ui::support`: the assessment, a pure function of the sources' statuses, the catalogue's series and the inventory
   facts, with unit tests (this machine, Intel without PawnIO, no discrete GPU, absurd facts, wording).
4. The "Hardware support" card at the top of Sensors & coverage, with egui_kittest tests in both themes.
5. The Now line (shown while something is Partial or Not supported), its link to the card and its dismissal, kept in
   `ui.toml` (`[support] dismissed`), with tests.
6. One CHANGELOG Unreleased bullet.

## Done

- Worktree created from `main` at 28220584.
- Live check (non-elevated, the installed service through `perfy report`): every listed source Ok (pdh-cpu, pdh-mem,
  emi, nt-proc, pdh, d3dkmt, nvme, ata, volume, iphlp, collector, agent, kraken, adlx, adl, rmsdk, pawnio,
  presentmon). The installed service lists neither `wlan` nor `nvml` (an older build than this branch).
- `perfy report --hardware` does not exist; `perfy report [--out <file>]` exists, is redacted by default and lists
  every source's status, but not the inventory items (only the snapshot's time). The invitation names
  `perfy report --out perfy-report.md`.
- Step 1, commit 7d65f64e: ui.md §3.8.1 and DEC-151.
- Steps 2 and 3, commit 7d884f37: `ui::support` (`assess`, 25 unit tests in its inline `tests` module: the UI
  source scans stop at `#[cfg(test)]`, so a separate `_tests.rs` file under `src/ui` fails them) and
  `perfy_model::board::intel_msr::LISTED_MODELS` with the broker test
  `the_window_names_the_models_the_broker_reads_in_full`.
- Step 4: the card (`pages::support::card`, first on Sensors & coverage) and `tests/ui_support.rs` (5 tests:
  this machine, Intel without PawnIO, no discrete GPU, absurd input, no service). Checked by eye in the gallery
  (`cargo run -p perfy --example gallery -- --out target/screens/hwsupport --only sensors`), dark and light, 1024 to
  2560 points: the synthetic machine's CPU reads Not supported because its inventory names no vendor.
  The card pushed the rest of the page down, which showed two test artefacts: `ui_sensors_cost` read text shapes
  below the fold (its harness is now `tall`), and `common::layout` compared a wrapping label outside the window by
  its box (egui gives a label its text rows only while it is visible), which flagged the "Sources that differ" rows
  below the fold; leaves outside the window are no longer compared (`unseen`). The report command now has a line of
  its own, the copy button under it. Commit e99cabd4.
- Step 5: the Now line (`pages::support::now_line`, after the no-agent banner), `ViewState::support_dismissed`
  (`[support] dismissed` in `ui.toml`, keys checked on read), `App::dismiss_support` (saves at once), tests:
  `ui_support` (no line on this machine or without a service, the line and its button to the card, the dismissal
  kept across windows, hidden when a limitation goes, shown again for a new one) and
  `prefs::tests::the_dismissed_hardware_support_lines_round_trip`. Checked by eye in the gallery's `now-full` scene:
  the synthetic machine shows the line (CPU not supported: no vendor in its inventory; board partial). Commit
  205973ee.
- Step 6: one CHANGELOG Unreleased bullet (`cargo test -p xtask --locked changelog` passes).
- This machine, live (non-elevated, 0.1.333 service): `perfy report` lists every source Ok, and
  `perfy export` of one minute shows each series the rules need from its source (rmsdk `cpu.ppt` and `cpu.tctl`,
  pawnio `cpu.tctl`, the CCD temperatures, `board.*` and `mem.dimm.temp`, adlx `gpu.temp`, adl
  `gpu.util.memory`, kraken `cooler.*`, emi `cpu.power.package`, nvme `disk.temp`, iphlp, pdh, pdh-mem): every
  component Supported. The inventory facts could not be read live (a window built from this branch is refused by
  the installed service, another build id), so they come from the known hardware (family 1Ah model 44h, the
  checked Zen 5 layout, the checked 9950X3D facts row, MS-7E49). The installed service lists no `wlan`, so Network
  carries the weak note "not reported by this version of the service" until a service of this branch runs.

## Next

- Nothing open in this task. Proposed follow-ups (not done):
  1. `perfy report --hardware` (compatibility.md §5): the inventory and the Hardware support card's rows in the
     redacted report, so an issue carries the hardware identity; today `perfy report` has the source statuses
     only.
  2. A "Copy these lines" button on the card (plain text of the rows, for the issue).
  3. The gallery's synthetic inventory (`examples/gallery/machine.rs`) names no CPU vendor: its README images
     will show "CPU Not supported" and the Now line until it gets `cpu.vendor`, `cpu.family` and `cpu.model`.

## Open questions

- The 9950X3D row of the CPU facts table counts as checked (cpu-support.md §3.1 says it is the one row not from
  offline knowledge); every other row makes the CPU Partial ("offline knowledge, not checked at the vendor page").
- An older service that does not list a source (`wlan` on the installed build) gives a weak note, not a limitation.
