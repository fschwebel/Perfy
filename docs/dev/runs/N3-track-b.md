# N3 track B: Intel broker reads and AMD SMN layouts

Resume notes of track B of [cpu-support.md](../../design/cpu-support.md) §9.2 (items CS-B1 to CS-B6), worked in the
worktree `..\Perfy-wt-n12-b` on branch `wt/n12-b`. Nothing in this track runs elevated or as a service.

Status: done, 2026-10-15 (CS-B1 to CS-B6 committed on `wt/n12-b`; not integrated, not reviewed, nothing run elevated).

## Done

| Item | Commit subject |
|---|---|
| CS-B1 | `CPU-SUPPORT B1 Decode the seven Intel MSRs read through IntelMSR` |
| CS-B2 | `CPU-SUPPORT B2 Allow-list IntelMSR reads of seven MSRs, without a bus mutex and without a pin` |
| CS-B4 | `CPU-SUPPORT B4 Carry the Intel groups 7-9 on the broker wire and map them to the CS series` |
| CS-B3 | `CPU-SUPPORT B3 Read the Intel MSRs per core in an IntelMSR lane of the PawnIO helper` |
| CS-B5 | `CPU-SUPPORT B5 List the Zen 2 to Zen 4 CCD layouts behind a checked flag that stays off` |
| CS-B6 | `CPU-SUPPORT B6 Add the IntelMSR elevated-test entry, compiled and not run` |

## Next

Integration by the orchestrator (cherry-pick and combined gate), then before any staged run: a security-review of
the whole diff (allow-list, helper lane, `perfy_win::affinity`, wire groups 7-9), the IntelMSR pin from the official
release file, and the CP.2 gate items. Fault tests: helper `a_failing_or_garbage_msr_module_leaves_the_other_buses_working`,
`intel_msr::tests::*`, collector `the_pawnio_provider_maps_the_intel_groups_to_their_series`; their rows in the fault
battery table (testing.md §18.1) are the orchestrator's (not this track's file).

## Gate

- The `powershell` step fails on `scripts/admin/tests/ProbeBatch.Tests.ps1` in `powershell.exe` 5.1 (line 496:
  `Kill` on a wrapper process that has already exited), identically on `main` at 7811c584, three runs in a row;
  `pwsh` passes. This track does not touch PowerShell files. Every other gate step passes; the commits of this
  track say so in their body. The orchestrator's combined gate decides.
- Never edit the worktree while the gate runs (a broker source newer than the built `perfy-broker.exe` fails
  `broker_e2e`).

## Open questions

- The AMD golden `crates/perfy-broker/tests/fixtures/pawnio-amd-run.txt` was recorded on the helper of 28d39f27
  (before B2) and must stay unchanged by every later item.
- Catalogue rows: the eight pawnio rows of §4.3 stay `Planned("CS")`. Flipping them to Implemented makes the UI
  fixture-coverage test require Intel series in the 9950X3D fixture (`crates/perfy/src/ui/fixture.rs`, used by
  most UI tests and the gallery), which would put Intel series on an AMD machine's views; better done with track
  D's Intel fixtures at integration. `metrics::desc` accepts planned rows, so the mapping works either way.
- Core entities: `PawnioProvider` maps an Intel core rank to `cpu/pkgP/ccdC/coreK` through `CoreEntities`
  (`BrokerClient::pawnio_with_cores`). The collector's layout (`perfy_collect::providers::cpu::Layout`, track A)
  is crate-private, so `service_providers()` and `main.rs` still call `pawnio()` (no core entities: the Intel
  package series map, the per-core ones do not). Integration: a public accessor of the layout's core entities
  in rank order (track A's file), passed to `pawnio_with_cores` at both call sites.
- §4.5 reason names (`VendorNotSupported`, `ModelNotChecked`, `CcdLayoutNotChecked`, `NotPinned`) are not
  `ReasonCode` values (`perfy-model/src/status.rs`, not this track's file, append-only codes): the helper says them
  in its detail texts and the devices line (`msr=none`). New codes need a decision.
- `perfy_win::affinity::current_processor` reads the group from the thread's affinity and the number from
  `GetCurrentProcessorNumber` (the windows-sys feature of `GetCurrentProcessorNumberEx`, `Win32_System_Kernel`,
  is not enabled in perfy-win's manifest, which this track does not own).
- Discarded per-core reads and cores held back are counted in the helper (`IntelCpu::discarded`, `held_back`) but
  not reported to `doctor` yet (no channel for it).
