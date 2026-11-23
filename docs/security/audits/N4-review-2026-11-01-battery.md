# N4 self-review, 2026-11-01: laptop power and battery sources, NPU exclusion, adapter diagnostics, OS facts

Self-review of the collector side of hardware compatibility wave 2 (track w2collect of the n31 night run): the
`power` and `battery` sources (LAP-03, LAP-04), the battery, chassis, lid, Modern Standby and Windows version facts
(LAP-05, PG-11, PG-02 item 1), the placement that keeps compute-only adapters out of the GPU paths (NPU-EXCLUDE) and
the `doctor` adapter lines (ADAPTER-DOCTOR). No High or Medium finding; two Low and five Info findings, none
blocking. The independent review that follows this track decides whether the diff may run as a service.

Status: done, 2026-11-01; review of `wt/n31-w2collect` from 2489143f to the LAP-08 commit (738a5988, a42f0d66,
3563d45a, 0d176660, 3c0424d8, 7238a1cd, 4cadcea5 and LAP-08). Written by the author of the diff: it is not
an independent review (LAP-D11 asks for one before the release that ships LAP-01 to LAP-05). Severity follows
[report-style.md](../../dev/report-style.md#6-findings-and-severity). A finding is inferred from the code unless it
says measured. The findings are numbered N4-W2C-S01 to S07 (renamed on 2026-11-01, N4-W2C-13): the independent
review of the track uses N4-W2C-01 to 13 for its own findings, and confirmed S02 and S03.

## 1. Scope and method

| Area | Files |
|---|---|
| Sources (service code) | `crates/perfy-collect/src/providers/power_mode.rs`, `providers/battery.rs`; registration in `crates/perfy-collector/src/runtime.rs` (`NATIVE`, 15 entries) |
| GPU placement (service code) | `crates/perfy-collect/src/providers/gpu.rs` (`place`, `inventory`, `Inventory::non_gpu_luids`, `GpuPdh::adopt` and `remap`), `providers/process_gpu.rs` (`Adapters::adopt`) |
| Inventory (service code) | `crates/perfy-collect/src/inventory.rs` (`wait_for`, `gpu_facts`, `snapshot`), `inventory_battery.rs`, `inventory_platform.rs` (`chassis_name`, `os_items`, `os_values`) |
| Diagnostics (user CLI) | `crates/perfy-collect/src/providers/gpu.rs` (`adapter_rows`, `engine_names`), `crates/perfy-collector/src/doctor.rs` (`adapter_lines`, `Report::adapters`) |
| Test code | the `*_tests.rs` files, `runtime_fault_tests.rs`, `npu_shift_tests.rs`, `tests/machines/profile.rs` |
| OS calls used (perfy-win, the win track's LAP-01, NPU-EXCLUDE and PG-11 code, unchanged here) | `power::{ModeWatch, system_status}`, `battery::{battery_state, capabilities, interface_paths, Battery}`, `d3dkmt::classify`, `pci::{base_class, power_state, locate}`, `nt::os_version`, `reg::{hklm_strings, hklm_dword}` |

Method: the diff was read in full against AGENTS.md §6, §8 and §15, sensors.md §1 and the plan's rules (read-only
access, no new privilege, crate, DLL or windows-sys feature). Measured on this desktop (no battery, no NPU): the
`hw` tier of `perfy-collect` and `perfy-agent`; `perfy-collector doctor` on a console store; the inventory snapshot
(155 items in 7.9 ms, with `battery.count` 0, `system.chassis` `desktop`, `system.lid` `no`, `sleep.modern_standby`
`no`, `os.build` a Windows 11 build); mutation checks of each regression test (§4).

## 2. Privilege, hardware and data access

- No new privilege: every call is documented as needing none (`GetSystemPowerStatus`, `CallNtPowerInformation`
  without input, the effective-power-mode registration, configuration-manager property reads, `RtlGetVersion`, HKLM
  reads). The battery device's DACL for `NT SERVICE\Perfy` is not measured (no battery here): an open refused leaves
  the power manager's series and no capacity series (§18 of sensors.md), never an error that stops the source.
- No hardware write: battery handles are `GENERIC_READ`; the two control codes are perfy-win's read-only
  `BatteryQueryTag` (wait 0 ms) and `BatteryQueryInformation`, whose private `Level` type cannot name the unique ID,
  the serial number or the manufacture date; `IOCTL_BATTERY_SET_INFORMATION` stays refused by the device allow-list
  test. DEC-107 and `pawnio_calls.rs` are unchanged.
- No new DLL: `powrprof.dll`, `cfgmgr32.dll`, `gdi32.dll` and `pdh.dll` are already on the collector's allow-list
  (`xtask/src/hardening.rs`); the manifests step of every gate passed. New functions of those DLLs reach the
  collector's import table (`CallNtPowerInformation`, the power-mode registration pair); the release import list
  (`cargo xtask hardening --list-imports`) was not rebuilt for this review.
- No `unsafe`: `perfy-collect` and `perfy-collector` keep `#![forbid(unsafe_code)]`; the new modules also deny
  indexing, unchecked arithmetic and `unwrap`.
- Privacy: no LUID, PnP instance part or serial number in the `doctor` adapter lines (test
  `the_adapter_lines_carry_no_identifier_beyond_the_pci_ids`; the measured output holds the PCI ids only); battery
  names and makers are the driver's strings, escaped and cut to 64 bytes; no string of the SMBIOS type 3 structure
  is read; `ProductName` is never read; the registry values read are HKLM, writable by administrators only.

## 3. Failure isolation (AGENTS.md §15)

- One failure, one source: `power` and `battery` each run on a slow lane of their own; every battery query runs in
  `sample()` under the lane's watchdog (N4-WIN-09), never in a factory or `on_event`. A blocking static read is
  given up after 10 s (`Unavailable{Hung}`), and the other sources write every frame (runtime fault battery). Both
  factories return `Ok` on every PC.
- One failure, one value: a failing composite state leaves only the energy and the rate as source errors
  (N4-WIN-06); a failing power status keeps the composite's values; a failing static read keeps the information read
  before; an adapter whose facts cannot be read is ignored and the GPUs next to it are placed as without it.
- The inventory's battery reads run under the bounded wait (5 s; `battery.error` = `timed out`, the snapshot
  completes), and the shared count of waiting reads now survives a read that panics (BC-2700, fixed in LAP-05).
- Garbage: values are written as read and flagged by the catalogue's ranges; adapter placement, engine names and
  the Windows version texts have seeded campaigns or hostile fixtures; nothing indexes or does unchecked arithmetic
  on OS data.

## 4. Regression tests checked against their bug (mutations, restored afterwards)

| Test | Mutation | Result |
|---|---|---|
| `place_tests::an_mcdm_display_class_gpu_stays_a_gpu` and the placement campaign | the MCDM exception removed | both fail |
| `process_gpu::tests::a_compute_only_adapter_adds_nothing_to_a_process` | compute LUIDs left out of the ignored ones | fails |
| `battery::tests::sentinels_are_absent_without_a_flag_and_a_drained_battery_is_0_j` | 0 mWh read as absent (the old accessor) | fails |
| `battery::tests::a_query_that_fails_after_the_open_is_tried_once_on_a_new_open` | no retry on a new open | fails |
| `inventory::tests::a_read_that_panics_frees_its_place_among_the_waiting_reads` | the count decremented after the call | fails |
| `inventory::tests::hw_this_machines_inventory`, `perfy-agent` `hw_adlx_values_are_in_this_machines_ranges` | the profile's integrated GPU set to on | both fail |

## 5. Findings

### N4-W2C-S01 A battery interface that always fails keeps the capacities undescribed (Low)

- Location: `crates/perfy-collect/src/providers/battery.rs` (`read_statics`).
- Finding: a static read with an error on any interface is not used (no partial sums); on a PC with two batteries
  where one interface always fails (a broken UPS driver next to a working laptop battery), `battery.capacity.*` and
  `battery.cycles` are never described, and the read is tried again every minute for as long as it fails, at most
  eight interfaces with one retry each.
- Note: chosen so that a sum never misses a battery. A tester's capture shows whether this happens; a doubling retry
  delay would bound the queries further.

### N4-W2C-S02 A failing power-mode registration leaks 4 bytes per retry (Low)

- Location: `crates/perfy-collect/src/providers/power_mode.rs` (retry every 60 ticks) over
  `perfy_win::power::ModeWatch::start`, which leaks its `AtomicI32` before it registers.
- Finding: where the power service refuses the registration for good, each retry leaks 4 bytes: 1 440 a day, about
  5.6 KiB a day of a service that runs for weeks. That counts the 4-byte payloads only; each heap block is larger
  (*inferred*). The leak is by design for a registration that succeeded (a callback may outlive the
  unregistration); a failed registration has no callback.
- Note: for the win track: leak the slot only after a successful registration.

### N4-W2C-S03 The upgrade records a `battery.count` change event on every PC (Info)

- The first snapshot after the upgrade adds `battery.count` = `0` on desktops; perfy-store keeps the events of a
  device count's first appearance (`new_key` excludes `.count` keys), so one change event "absent to 0" is
  recorded once per PC. The other new keys (`system.chassis`, `system.lid`, `sleep.modern_standby`, `os.*`) appear
  without an event.

### N4-W2C-S04 The upgrade shifts `gpu.N` once on PCs whose NPU passed the old filter (Info)

- NPU-EXCLUDE drops such an NPU from the GPU facts; the GPUs after it in entity order move down one index, with
  their change events. Advice's post-BIOS checks and stability watch pair devices by identity and raise no alert
  across the shift (`npu_shift_tests`); seconds stored before keep the NPU as a GPU instance.

### N4-W2C-S05 Battery names are the driver's strings (Info)

- `battery.<i>.name` and `.maker` keep the driver's model strings (LAP-T8: model names kept, report-style.md §7). A
  driver that put a serial number into its device name would bring it into the inventory *(unverified: no battery
  here)*; the tester's capture shows real names before a release reads them.

### N4-W2C-S06 The effective mode in session 0 is not measured (Info)

- The `power` source runs in the service; whether session 0 receives Game Mode as effective mode 5 is unknown
  (LAP-T16). The next staged virtual-account probe (LAP-07's entries) reads it.

### N4-W2C-S07 Catalogue rows stay planned (Info)

- The nine power and battery rows of `perfy_model::metrics` still say `Planned("LAP-03")` and `Planned("LAP-04")`;
  the providers write them now. perfy-model belongs to another track: the integration changes the rows to
  `Implemented` and regenerates docs/design/metrics.md.

## 6. Evidence

- `perfy-collector doctor` on this desktop (2026-11-01): adapter 0 (the graphics card's ids), flags 0x342, class
  `indirect_display`, placed `ignored`, PCI class 0x03, power D0; adapter 1 (the same ids), flags 0x230B, class `gpu`,
  placed `gpu`, PCI class 0x03, power D0, seven engine names; adapter 2 `-`, flags 0x105, class `software`, placed
  `ignored`, power D0, engine `3D`.
- `hw` tier: `perfy-collect` 20 passed and `perfy-agent` 8 passed (item 1); after LAP-05 and PG-02, `perfy-collect` and
  `perfy-collector` 24 passed, the inventory battery hw test against the profile's `[power]` among them.
- Slow campaign: `slow_placement_campaign_of_a_million_cases` passed in 24 s.
