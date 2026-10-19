# N3 track D: window labels (CPU support)

Summary: progress record of track D of [cpu-support.md](../../design/cpu-support.md) §9.4 (items CS-D-1 to CS-D-5),
worktree `..\Perfy-wt-n12-d`, branch `wt/n12-d`. Updated as items finish.

Status: items D-1 to D-5 committed together (they share `cpu_view` and the same files); gate `cargo xtask check` passed, 13 steps (2026-10-15).

## Done

- CS-D-1: `cpu_view::CpuFacts` (vendor, group kind, L3 size from the inventory items), `GroupKind`, `Vendor`;
  fallback: no vendor and no kind read as AMD with CCDs (today's labels); a `ccd` kind on GenuineIntel is "Core group N".
- CS-D-2: labels and hovers per family through `Topology::{label, kind, core_name, position, tooltip,
  group_cores_label}` at every CCD-naming place (Now table, per-core table, summary tile, heat strip, History
  legend/strip/hover, Components, inventory rows, expected-source line, tag names for the new tags).
- CS-D-3: V-Cache mark by L3 >= 64 MiB on AMD ("All cores (V-Cache, 96 MiB L3)" for one group), relative rule without
  a vendor.
- CS-D-4: one-group layout ("All cores", no group column, no strip label, no duplicate History line), five group
  colours (palette already has six), Intel package temperature row, hottest-core group temperature, throttle reasons.
- CS-D-5: `crates/perfy/tests/ui_cpu_families.rs` (11 tests), unit tests in `cpu_view`, ui.md paragraph.

## Next

- Nothing open. The dark-theme screenshot of the 13900K fixture was not produced: the gallery (`crates/perfy/examples/gallery`, not a track D file) renders one synthetic AMD machine and has no Intel scene.

## Facts read (names from cpu-support.md §5.2)

`cpu.vendor`, `cpu.pkgP.ccdC.kind`, `cpu.pkgP.ccdC.l3_bytes`; labels (Components rows) for `cpu.pkgP.ccdC.{l2_bytes,
cores, lps, efficiency_class}` and `cpu.{family, model, stepping, hybrid, smt}`. `cpu.hybrid` and `cpu.smt` values
are not interpreted (only `cpu.smt`'s label depends on the vendor).

## Open questions

- `crates/perfy/src/ui/pages/history/mod.rs` (not in the brief's file list) changes one line: the call
  `CpuChart::of(ui, &infos, &app.model)` passes the model instead of the V-Cache CCD, because the chart needs the
  facts. Also touched outside the list: `pages/now/cards.rs` (expected-source line "CCD temperatures"),
  `pages/now/cpu_card.rs` is on the list; unit tests of `history/cpu.rs` call `CpuChart::of(.., &Model::default())`
  and `sensors.rs` calls `cpu_fact_label` instead of `l3_label` (mechanical signature changes).
