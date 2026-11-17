# Bug classes

Known classes of bugs for Perfy, each with how to search for further instances and the regression test that keeps the
class from coming back. Every bug fix names its class, searches the whole codebase for the same mistake, fixes every
instance and adds regression tests (execution rule; [conventions.md](conventions.md#1-commits)).

Status: v1, condensed 2026-11-07: one line per instance; the earlier narratives are in git history
(`git show e850e0fc:docs/dev/bug-classes.md`)

## 1. Procedure

1. Classify the bug: pick the matching `BC-nn` below, or add a new class with the next free number (IDs are never
   reused or renumbered; the one exception is an ID taken twice by parallel tracks, where the later class gets a new
   number with a "Numbering" line, as BC-155 and BC-156). A class recorded twice keeps both IDs: the later one
   becomes a one-line pointer (BC-138, BC-141, BC-142). `ui_shell` `bug_class_ids_are_unique` fails on an ID
   heading used twice.
2. Search the whole repository for the same mistake: Rust code, PowerShell scripts, `xtask`, fixtures, installer
   sources and documentation examples. Use the "Search" line of the class and extend it if it missed the bug.
3. Fix every instance found, or record why an instance is not a bug.
4. Add a regression test for each instance that mattered, in the lowest tier that can show it
   ([testing.md](testing.md#3-test-tiers-v2)).
5. In the commit body, name the class, the search scope and the tests (`Bug class: BC-nn`, `Searched: ...`,
   `Test: ...`), and append the instance to the class below as `- <commit> <date>: <one line>`.

## 2. Template

```markdown

### BC-nn Short name

- **Class**: what goes wrong, in one sentence.
- **Seen in**: where it was found (component, source ID or commit, date).
- **Search**: commands or review steps that find other instances.
- **Prevention**: the rule, helper or lint that rules it out.
- **Regression test**: test kind, crate and tier.
- **Instances**: one line per instance found in Perfy (commit, date, summary).
```

## 3. Catalogue

Classes BC-01 to BC-19 come from the planning research and reviews (journals `wf_79bd1fb9-077`, `wf_e72bb429-52a`,
`wf_e7219b8e-765`, `wf_fb9cc75b-d0d`). BC-20 and later come from implementation. Instances are appended
when found. Search commands assume ripgrep (`rg`) at the repository root.

### BC-01 Localized text and decimal-comma parsing

- **Class**: code parses text formatted with the user's locale, or uses localized names, and breaks or misreads values
  on this machine.
- **Seen in**: research (windows-native): a custom format (en-US base) with decimal comma and space grouping (`typeperf`,
  `Get-Counter` print `35 136,00`); a localized language pack may be installed; the list separator equals the decimal
  separator, so a locale-formatted CSV is ambiguous.
- **Search**: `rg -n 'Get-Counter|typeperf|::Parse\(|ToString\(' scripts xtask`;
  `rg -n 'PdhAddCounterW|parse::<f' crates xtask`;
  `rg -n -i 'Administrators|Performance (Monitor|Log) Users|Authenticated Users' scripts` (allowed only in comments
  next to a SID).
- **Prevention**: `PdhAddEnglishCounterW` and binary values only; well-known SIDs instead of group names; invariant
  culture for numbers, dates and CSV; `FormatProfile` for display only; parsers of external CSV (HWiNFO) accept either
  decimal separator explicitly.
- **Regression test**: formatting tests for three profiles (custom, day-first, en-US); CSV export invariant test;
  parser tests with comma decimals (default tier).

### BC-02 PDH first collect returns invalid data

- **Class**: the first `PdhCollectQueryData` of a query has no previous value, so rate counters return an error
  status that is taken as a value or as a provider failure.
- **Seen in**: research (windows-native): first collect returns `0xC0000BBA` for wildcard arrays and `0xC0000BC6` for
  single counters; the second collect is OK.
- **Search**: `rg -n 'PdhCollectQueryData|PdhOpenQuery' crates`; check that every query creation and re-creation
  (after resume, device change or instance re-expansion) handles a baseline collect.
- **Prevention**: the `perfy-win` PDH wrapper performs the baseline collect and marks the first sample as invalid;
  re-baseline after resume (RESET flag).
- **Regression test**: PDH wrapper unit test of first-collect handling on captured status values (default tier).

### BC-03 Per-item PDH status ignored

- **Class**: values from a PDH counter array are used without checking each item's `CStatus`, so vanished or new
  instances produce zeros or garbage.
- **Seen in**: research (windows-native): 2-5 non-OK items per sample from processes appearing and disappearing.
- **Search**: `rg -n 'PdhGetFormattedCounterArray|PdhGetRawCounterArray' crates`; each loop over items checks the
  item status before using the value.
- **Prevention**: the wrapper returns per-item results (`Ok(value)` or a status), never bare numbers.
- **Regression test**: parser test on a captured array containing non-OK items (default tier).

### BC-04 Unstable identities

- **Class**: a per-boot or per-enumeration number is used as a stored identity, or devices are paired across times by
  an index or a weak identity, so history splits or merges the wrong devices after a reboot, driver reset or
  renumbering.
- **Seen in**: research (gpu-amd, windows-native, critic): GPU LUIDs change across reboots, TDRs and driver restarts;
  a VR runtime's virtual monitor adapter (flags `0x342`) aliases the discrete card's IDs; the Basic Render adapter (`0x105`)
  exposes 33 3D engines; PDH disk numbers renumber; PIDs are reused; M2b (track O): the D3DKMT PnP key kept a
  `\DEVICE%20PARAMETERS` suffix.
- **Search**: `rg -n -i 'luid|ifindex|disk_number|instance_name' crates`; no entity key in the schema or catalogue may
  contain a LUID, `ifIndex`, PDH disk number or bare PID; `rg -n 'instance_id_from_key|\\enum' crates` for identities
  cut out of registry paths (exactly enumerator, device id, instance id). Inventory indices (`gpu.<i>`, `memory.<i>`,
  `disk.<i>`, `net.<i>`, `display.<i>`, `path.<nnn>`) are positions in one snapshot: every reader that compares a key
  at two times (`rg -n 'value_before|indexed_keys|\.old\b|ChangeEvent' crates`, the change rows of the window) must
  pair devices by identity (`advice::devices`).
- **Prevention**: stable keys (`gpu/<PnP instance id>`, `disk/<model>/<serial>`, `net/<InterfaceGuid>`, processes by
  `(PID, CreateTime)`); LUIDs only as per-boot join keys, remapped at start, on an unknown LUID and after a TDR;
  adapters filtered by type flags, never by size. Checks over inventory history pair devices by a serial-free
  identity (`advice::devices::pairs`), never by index alone; a device without a partner is gone or new, never "off".
  An identity built from optional keys is compared on the keys read on both sides (N4-ANL-01). The last pass's index
  fallback needs a field that names the hardware read on both sides with one value, or a side without any identity
  or naming key; any other field read on both sides with another value vetoes it, slot labels aside (a BIOS update
  can rewrite them). The absence of a difference is no evidence (N4-DSR-D-01) and a placeholder string names nothing
  (BC-08, N4-AFX-01). Devices without an identity on both sides pair by index in the first pass, a guess:
  `devices::index_pair_differs` stops a check that compares one device with itself when a field read on both sides
  differs (N4-AFX-05), while the stability watch keeps the pair. A field that a driver, BIOS or Windows rewrites in
  place (a GPU's name) is no identity alone, and an identity that changed at one index without a partner on either
  side is a change of that index, not a removal plus an addition (N4-UI-01).
- **Regression test**: a new LUID with the same PnP key maps to the same entity; adapters with flags `0x342` and
  `0x105` are dropped; disk renumbering keeps series; an `ifIndex` change keeps identity; PID reuse with a new
  CreateTime gives a new process instance (default tier, captured inputs). `perfy-analyze` `watch::tests`:
  `post_bios_pairs_gpus_by_identity_after_the_integrated_gpu_is_turned_off`,
  `post_bios_alerts_on_a_moved_gpu_whose_bar_is_off_now`, `post_bios_does_not_read_an_unknown_bar_state_as_off`,
  `post_bios_pairs_memory_modules_by_slot`, `a_shift_of_modules_starts_no_watch_but_a_new_module_in_a_slot_does`,
  `post_bios_pairs_modules_by_locator_when_the_bank_key_appeared_later`,
  `post_bios_pairs_modules_whose_slot_labels_the_flash_rewrote`,
  `post_bios_pairs_a_gpu_by_name_when_its_device_id_is_not_read_now`,
  `a_profile_enabled_in_the_snapshot_that_added_the_bank_key_starts_the_watch`,
  `post_bios_never_pairs_another_part_number_or_device_id_at_one_index`,
  `post_bios_does_not_compare_modules_in_other_slots_without_part_numbers`,
  `post_bios_does_not_compare_kits_of_two_sizes_that_report_one_placeholder_part_number`,
  `post_bios_pairs_relabelled_modules_whose_reported_speed_followed_the_profile`,
  `post_bios_does_not_compare_another_module_at_the_index_of_a_module_without_a_slot`,
  `a_module_replaced_at_the_index_of_a_module_without_a_slot_starts_the_watch`,
  `only_a_higher_speed_or_voltage_or_new_modules_start_the_watch`; `rules::tests`
  `d3_cites_the_discrete_gpu_s_own_bar_change_after_it_moved`; `devices::tests`
  `identity_fields_read_on_one_side_only_are_not_compared`,
  `devices_left_pair_by_equal_index_unless_the_hardware_differs`,
  `modules_left_pair_by_index_only_on_one_part_number_and_no_other_difference`,
  `a_pair_by_index_alone_differs_only_on_a_field_read_on_both_sides`; golden `advice-after-bios-igpu-off.txt`.
  `perfy` `glossary::tests`: `change_events_of_one_second_are_grouped_by_subject_newest_first`,
  `a_device_that_moves_is_named_by_identity_and_only_its_real_changes_are_rows`,
  `two_devices_of_one_model_pair_in_index_order`, `garbage_change_lines_give_rows_in_any_order`,
  `a_gpu_renamed_at_its_pci_id_is_one_change_of_its_name`,
  `a_driver_install_at_a_gpu_s_pci_id_is_one_change_of_that_gpu`,
  `an_identity_rewritten_at_one_index_is_a_change_of_that_index`; `ui_advice`
  `the_change_list_is_grouped_newest_first_collapsed_and_filtered_in_both_themes`,
  `a_gpu_driver_install_is_one_change_row_in_both_themes`; `ui_compare`
  `a_gpu_renamed_at_its_pci_id_is_one_change_anchor_in_both_themes`.
- **Instances**:
  - `9f5ca2b` 2026-10-04: GPU entities kept the `Device Parameters` subkey of the D3DKMT PnP key.
  - `42adff8` 2026-10-04: a second serial-less disk of one model was skipped; now keyed by a digest of its device key.
  - SG3A-F14 2026-10-05: ADLX values mapped to GPUs by list index at open; each read now carries PnP ids.
  - SG4-F02 2026-10-05: PresentMon filtered by bare PID, so a reused PID could be traced; target is now
    (PID, CreateTime) plus session, confirmed by a fresh snapshot before each start and before rows are handed over.
  - #85a 2026-11-01 (live audit LE-03): post-BIOS Resizable BAR check compared `gpu.<i>` by index; fixed by
    `advice::devices` pairing (hunt H1-H4: `watch.rs` BAR and memory-speed loops, stability watch, D3 evidence).
  - N4-ANL-01 2026-11-01: identity built from optional fields (`device` else `name`) missed the EXPO reset.
  - N4-DSR-D-01 2026-11-01: last-pass index fallback paired kits with no part numbers on no evidence.
  - N4-AFX-05 2026-11-01: first-pass index pairing of modules without a locator compared two different kits.
  - #85b 2026-11-01: Advice and Compare change rows grouped by index; `glossary::identity_rows` pairs by identity.
  - N4-UI-01 2026-11-01: a GPU renamed at an unchanged PCI id read as removed plus added; identity is the PCI id only.
- **Note**: standing exceptions left to the collector (not observed): `perfy-collect` `disk::entity_of` (serial read
  in a second query) and `disk::serial_part` (placeholder serials) could key two disks as one or one disk as two.

### BC-05 Counter wrap, reset and resume deltas

- **Class**: deltas of cumulative counters are computed without handling wrap, counter reset, instance change or
  sleep, giving huge or negative rates.
- **Seen in**: research (storage, sensors-thirdparty, critic): the AMD energy MSR is 32-bit and wraps after about
  65 kJ; counters restart after resume; QPC and `std::time::Instant` keep counting during S3 sleep.
- **Search**: `rg -n 'wrapping_sub|checked_sub|saturating_sub|prev_' crates/perfy-collect crates/perfy-win`; review
  every delta computation for `counter_bits`, decrease and instance-change handling.
- **Prevention**: one delta helper using the series' counter bits; a decrease or an instance change sets RESET and
  invalidates the delta; resume re-baselines all cumulative counters.
- **Regression test**: oracle tests of wrap and reset handling against a naive implementation; resume test via the
  console host's stdin commands (default tier).

### BC-06 Unit and scale confusion

- **Class**: a value is stored or compared in the wrong unit, scale or meaning.
- **Seen in**: research and critic: ADLX "MB" is MiB (settled at M0b.6); Energy Meter units are pWh, mW and ms;
  D3DKMT temperature is in 0.1 °C; VRAM is 17 095 983 104 B in the registry and 16 974 905 344 B as the D3DKMT
  dedicated segment (both correct); RAPL package power is not PPT; `% Processor Utility` exceeds 100 % (needs
  `NOCAP100`); summed GPU engine utilisation is clamped at 100 %.
- **Search**: `rg -n -i 'pwh|mib|1024|1_000|/ 1000|\* 1000|percent' crates`; every conversion names the source unit in
  a comment or type.
- **Prevention**: conversion to SI at the source through `perfy-model` unit helpers and the storage resolution table;
  memory kept in bytes; each metric documents which quantity it is (for example dedicated segment vs physical size).
- **Regression test**: property tests of the conversion helpers against f64 references; `hw` cross-source checks (VRAM
  from three sources within 1 %); `pages::timeline` `resource_lanes_draw_dominant_on_and_off_as_roles` (UIR-40).
- **Instances**:
  - UIR-40 2026-10-06: Timeline resource lanes passed fractions to `widgets::heat_strip::colour`, which takes percent;
    the test was `resource_lanes_shade_dominant_on_and_off_seconds_apart` until M5.270 (LUI-32).

### BC-07 FFI layout and size mismatch

- **Class**: a hand-written FFI structure or buffer size differs from what the OS or vendor expects, so calls fail or
  every later field is read at the wrong offset.
- **Seen in**: research and execution review: D3DKMT validates exact sizes (`ADAPTER_PERFDATA` 64 B, `NODE_PERFDATA`
  56 B, `NODEMETADATA` 78 B packed); NtQuerySystemInformation class 8 needs exactly 48 × 32 bytes; Ryzen Master
  `EffectiveFreqData` differs between SDK header flavours (24, 32 or 40 B; A1), shifting every later `CPUParameters`
  field; an SMBIOS parse read the module manufacturer ID at `0x2B` instead of `0x2C`.
- **Search**: `rg -n 'repr\(C|repr\(packed|size_of::<' crates`; every `#[repr(C)]` mirror has a size assertion and
  a source reference; every NtQSI and SDK call checks the OS-build or SDK-version allow-list.
- **Prevention**: compile-time size assertions; `static_assert(sizeof(EffectiveFreqData) == 40)`,
  `sizeof(CPUParameters) == 192` and the offsets in the shim; OS-build and SDK-version allow-lists; bounds-checked
  readers for firmware tables.
- **Regression test**: size and offset tests against `perfy_rm_abi_info`; parser tests on scrubbed captured buffers
  (default tier).

### BC-08 Sentinel and implausible vendor values

- **Class**: a "not available" sentinel, a placeholder string or an unusable vendor field is stored as a real
  measurement, or absent data is written as zero.
- **Seen in**: research and critic: Ryzen Master `CPUParameters` fields are -1 when not available; D3DKMT perf data on
  RDNA 4 returns zero or implausible power, clock and voltage; a fan at 0 rpm is valid; PDH `Output Queue Length` is
  always 0; SMBIOS reports the JEDEC speed, the manufacturer string "Unknown" and unreliable slot flags.
- **Search**: `rg -n '== -1|-1\.0|0xFFFF' crates/perfy-win crates/perfy-gpu-amd crates/perfy-broker`; review each
  vendor field against capabilities.md (supported, sentinel, plausible range). Absent data as zero:
  `rg -n 'put\([^)]*0\.0\)|=> 0\.0' crates/perfy-collect/src/providers`; check every provider for rows that exist but
  never report (down interfaces, absent engine classes, idle devices). Placeholder strings as values:
  `rg -n 'part_number|manufacturer|"Unknown"' crates/perfy-analyze crates/perfy/src`; every reader that compares an
  SMBIOS string across time, or takes one as naming the hardware, treats a firmware placeholder as not read
  (`advice::devices::placeholder`, N4-AFX-01).
- **Prevention**: sentinels map to invalid samples or `Unavailable`; plausibility ranges per metric; one designated
  source per metric, with others as fallback or cross-check only. A device or interface that is absent, down or
  not reporting gets no series or invalid samples, never zeros (no data is not a zero measurement).
- **Regression test**: unit tests with sentinel inputs; `hw` physical-range checks against the machine profile.
  `board::tests::nct`: `an_all_ones_image_is_refused_not_decoded`,
  `inputs_that_turn_to_all_ones_mid_cycle_are_absent`,
  `one_all_ones_input_leaves_only_itself_and_the_full_duties_out`; the `spd` temperature test;
  `pawnio_helper::tests`: `an_all_ones_register_image_is_an_error_and_the_chip_is_detected_again`,
  `a_busy_ec_skips_the_rest_of_the_cycle`, `a_controller_busy_mid_cycle_sends_what_it_read`; `watch::tests`
  `post_bios_pairs_relabelled_modules_whose_manufacturer_string_the_flash_changed`,
  `post_bios_does_not_compare_kits_that_report_placeholder_part_numbers_and_makers`,
  `a_part_number_that_reads_a_placeholder_on_one_side_starts_no_watch`; `devices::tests`
  `placeholder_part_numbers_and_makers_are_not_read`.
- **Instances**:
  - `ae9b1d6` 2026-10-04: always-down Wi-Fi ports were described and wrote zero traffic; now invalid samples.
  - `fdfd21d` 2026-10-04: GPU engine classes without an engine on the adapter were described and read 0.
  - SG5-F05 2026-10-05: an all-0xFF NCT6687D image decoded to in-range values; `nct6687::is_floating` refuses it.
  - SG5-F17 2026-10-05: a Super I/O cycle with the EC busy from the first register sent samples under Running;
    now sent as contended.
  - R3-F01 2026-10-06: an NCT6687D image turning all ones mid-cycle still decoded; each all-ones input is absent.
  - N4-AFX-01, N4-AFX-02 2026-11-01 (with BC-04): SMBIOS placeholders ("Unknown", "Undefined", "NOT AVAILABLE") read
    as values; `devices::PLACEHOLDERS`; `watch::starts_watch` treats a placeholder as a key not read.
  - Item 292 (D4) 2026-11-16 (with BC-2909): the shim zeroes the Ryzen Master `CPUParameters` before each call, so
    0 is its "not filled"; Tctl 0 °C, PPT 0 W, TDC and EDC 0 A and core voltage 0 V were stored as readings.
    `rmsdk_helper::judge` drops each reading and clock setting of exactly 0 and refuses a record whose readings are
    all 0 (`rmsdk_helper` tests `a_record_whose_every_reading_is_0_is_refused`,
    `each_reading_of_exactly_0_is_dropped_and_any_other_kept`, `the_helper_sends_no_reading_of_0`).

### BC-09 Blocking calls on the 1 Hz path

- **Class**: a slow or blocking call runs on the fast lane and delays every sample, or hangs the collector.
- **Seen in**: research (windows-native, cpu-ryzen-master): HDD temperature and SMART commands block 22-77 ms; any
  `\System` PDH counter costs 2-8 ms; the first PDH query setup took 131 ms; vendor calls cannot be cancelled. M2a
  (track O): EMI measurement IOCTLs stall 8-214 ms under load.
- **Search**: `rg -n 'DeviceIoControl|PdhCollectQueryData|GetCPUParameters|PREDICT_FAILURE' crates`; check the lane
  of every provider (`cadence()`) against its measured cost.
- **Prevention**: slow lanes on their own threads; fast-lane soft budget 20 ms and hard timeout 2 s; slow-lane hard
  limit twice the period; watchdog marks `Unavailable{Hung}` and abandons the thread; no `\System` counters.
- **Regression test**: runtime tests with a slow and a hung test provider (the fast lane is never delayed; hung →
  `Unavailable{Hung}`, lane restarted; a hung 1 s slow-lane provider is abandoned after 2 s) (default tier); `hw_`
  budget checks per fast-lane provider; overhead test (V5, `slow` tier).
- **Instances**:
  - `4137140` 2026-10-04: EMI reads on the fast lane; slow lanes had a flat 60 s hard limit; power moved to its own
    lane.

### BC-10 Contention on shared hardware and global names

- **Class**: Perfy touches a bus or global object that other tools use without the shared lock, or collides with
  their names, causing wrong readings or a denial of service.
- **Seen in**: research and security review: `Global\Access_ISABUS.HTP.Method`, `Global\Access_SMBUS.HTP.Method` and
  `Global\Access_EC` may exist (board vendors' utilities create them); `Global\Access_PCI` may not, and any user can create
  or hold it (ADV-11); AMD Software runs its own PresentMon session `RSXTraceSession`; ETW allows 8 sessions per
  manifest provider.
- **Search**: `rg -n 'Access_|session_name|Perfy_PM' crates scripts`; review every bus access for its mutex and every
  global name for injection in tests.
- **Prevention**: bounded waits on the `Global\Access_*` mutexes (timeout → `Contended`, skip the cycle); missing
  mutexes pre-created by the broker with `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)`; Perfy's own session names; test
  groups with `max-threads = 1`; injected names only with a fake bus.
- **Regression test**: contention tests with a held mutex (fake bus, default tier); `hw` tests in the exclusive groups;
  `pawnio_helper::tests` `every_executor_closes_under_its_bus_mutex`,
  `an_executor_whose_mutex_stays_held_is_closed_anyway_and_reported`; `rmsdk_helper::tests`
  `os_each_read_holds_the_pci_mutex`, `os_a_held_pci_mutex_skips_the_sample_and_retries`; `host::tests`
  `the_rmsdk_helper_gets_the_pci_mutex_without_pawnio`.
- **Instances**:
  - R1-F01 2026-10-06: the PawnIO helper closed its executors (module unload code) without their bus mutex;
    `close_under_mutex` closes under it, at most 10 waits.
  - SG5-F06 2026-10-06 (DEC-107 D3 B): the rmsdk helper called `GetCPUParameters` (SMU/SMN via the PCI pair) without
    `Global\Access_PCI`; each call holds it (100 ms wait), the broker also creates it; kernel drivers cannot take it
    (TM-57); SDK initialisation is outside the mutex.

### BC-11 Clock steps, sleep and DST

- **Class**: code mixes wall-clock time, local time and interval time, so ordering, rates, rollups or daily jobs go
  wrong when the clock steps, the machine sleeps or DST changes.
- **Seen in**: research and reviews (A2, A4, VR-07): backward clock steps would write into sealed blocks; QPC keeps
  counting during sleep (catch-up ticks, bogus deltas); DST ends 2026-10-25 (local 02:00-03:00 occurs twice); HWiNFO
  logs local time; ADLX timestamps are in ms on their own clock.
- **Search**:
  `rg -n 'SystemTime::now|Instant::now|GetSystemTime|GetLocalTime|GetTickCount|QueryPerformanceCounter' crates`
  outside the `Clock` implementations; review any local-time arithmetic and any schedule expressed in local time.
- **Prevention**: UTC microseconds for storage; injected `Clock` (QPC for intervals); `TimeStep` events; missed ticks
  skipped; strictly increasing timestamps per group; local time only for display; external local times converted with
  time-zone rules ([conventions.md](conventions.md#7-units-time-and-locale)).
- **Regression test**: manual-clock tests: forward and backward steps, an 8 h QPC jump (one gap, no catch-up), ±1 h
  wall-clock jumps, DST 2026-10-25 00:00-04:00 Europe/Berlin with daily jobs run exactly once (default tier).

### BC-12 Pipe squatting and unauthenticated servers

- **Class**: a pipe client talks to whoever owns the pipe name, or a server lets clients create instances, so another
  account can impersonate the server, collect data or obtain the client's token.
- **Seen in**: security review (ADV-02, LP-6): names are free while a server is down; `FILE_FLAG_FIRST_PIPE_INSTANCE`
  only stops the legitimate server; `GENERIC_WRITE` grants instance creation; the default pipe DACL gives Everyone and
  Anonymous read; without SQOS a squatter with SeImpersonatePrivilege obtains an impersonation-level token.
- **Search**:
  `rg -n 'CreateNamedPipeW|SECURITY_SQOS_PRESENT|GENERIC_WRITE|GetNamedPipeServerProcessId|Perfy\.(Ui|Agent|Broker)'
  crates`;
  every client open sets SQOS Identification and checks the owner SID (and the service PID in production) before its
  first write; every server sets an explicit owner and DACL and keeps a listening instance.
- **Prevention**: the `perfy-ipc` client and server types are the only way to open pipes; explicit SDDL with owner;
  exact access masks (`0x0012008B` for clients).
- **Regression test**: restricted-token DACL tests, squat-before-start and churn tests
  ([testing.md](testing.md#8-security-tests)).
- **Instances**:
  - SG3A-F01 2026-10-04: the agent ended for the session on an access-denied open of `Perfy.Agent.v1`, so a squatter
    stopped it; the start check now repeats (retry after 60 s doubling to 10 min).

### BC-13 Path-based loading of DLLs and executables

- **Class**: code verifies a file by path and then loads or runs it by path, or lets the loader search for it, so a
  planted or swapped file runs with Perfy's privileges.
- **Seen in**: security review (ADV-06, LP-7, DEP-6): check-then-load by path is a TOCTOU window; checking only the
  containing folder misses ancestor renames, owner WRITE_DAC and junctions; `amd-adlx`'s `AdlxHelper` calls
  `LoadLibraryW("amdadlx64.dll")` by bare name; the application folder is searched before System32; a machine PATH
  entry can be writable by Authenticated Users; static imports resolve before
  `SetDefaultDllDirectories`; WinVerifyTrust may fetch revocation online and does not check who signed.
- **Search**: `rg -n 'LoadLibrary|AddDllDirectory|CreateProcess|ShellExecute|WinExec|AdlxHelper' crates xtask`;
  `cargo xtask hardening` import and delay-import lists; review every vendor path for the full loader sequence.
- **Prevention**: the verified loader (held share-read handle, final-path check, ancestor owner and DACL checks,
  SHA-256 and version allow-list, signer subject with cache-only WinVerifyTrust, load while the handle is held,
  post-load module audit); `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` first in `main()`; import
  allow-lists; staged payloads never run from `target\`.
- **Regression test**: vendor-loader tests (planted DLL, reparse point, hard link, ancestor ACL, share mode, hash,
  version and signer mismatch); staged-flow test with `VCRUNTIME140.dll` planted in `target\` (SG1).
- **Instances**:
  - SG1-F04 2026-10-04: vendor DLL imports resolved from the SDK folder; now System32 only, plus module audit.
  - SG1-F10 2026-10-04: raw-dylib static imports resolved before main(); all binaries use `/DEPENDENTLOADFLAG:0x800`,
    checked by `cargo xtask hardening`.

### BC-14 Pre-created folders, junctions and hard links

- **Class**: privileged code creates, re-ACLs, renames or deletes files in a location another account can prepare in
  advance, and follows a junction or hard link the attacker planted.
- **Seen in**: security review and MSI research (ADV-04, LP-4): any user can pre-create `C:\ProgramData\Perfy` and keep
  WRITE_DAC; changing a descriptor does not affect handles opened earlier; admin recursion follows junctions and hard
  links; users here can create junctions and hard links, not symbolic links; MSI rollback can turn a SYSTEM delete
  into code execution; WiX `RemoveFolderEx` followed junctions (CVE-2024-29188).
- **Search**:
  `rg -n 'CreateDirectory|create_dir|remove_dir|rename|SetNamedSecurityInfo|SetSecurityInfo|ProgramData' crates`;
  `rg -n -i 'Remove-Item|Set-Acl|icacls|takeown|New-Item' scripts`; review each hit that runs as admin, SYSTEM or the
  service account. For file reads that a service-stop join waits on:
  `rg -n "File::open|fs::read\(|fs::metadata|read_to_end" crates/perfy-collect/src crates/perfy-collector/src`.
  Standing exceptions: `config_file::read`, `capture::file_sha256`, `replay` and `metadata` on the service's own files
  are not instances; `driver_version` keeps its open by path (inbox images have a second link in WinSxS).
- **Prevention**: create with a protected security descriptor at creation (no inheritance window); atomic create that
  fails on `ERROR_ALREADY_EXISTS`; handles opened with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`
  plus a final-path check (`fsobj::open_file`); quarantine by rename without touching contents; never recurse into
  untrusted content; purge with `std::fs::remove_dir_all`; ProcessRedirectionTrustPolicy enforced. Reads of files a
  user can lock run on a worker with a wait (`inventory::read_with_wait`, `FILE_WAIT` 5 s, at most
  `MAX_WAITING_READS` 2).
- **Regression test**: planting fixtures (pre-created root with a held handle, junction, hard link, planted
  `config.toml`, re-creation race loop); purge with a junction in `data\`; results-path junction for the staged flow
  (MSI-T10 to T13, SG1); `vendor::tests` `the_held_handle_blocks_writes_through_every_name_but_not_new_names`;
  `os_a_tool_behind_a_junction_or_with_a_second_link_is_not_read`,
  `os_a_wslconfig_behind_a_junction_or_with_a_second_link_is_not_read`,
  `a_blocked_file_read_is_given_up_and_waiting_reads_are_bounded`; `MsiStep.Tests.ps1` (both shells).
- **Instances**:
  - SG1-F05 2026-10-04: perfy-probe `--out` wrote with `std::fs::write`; now `perfy_win::outfile::create_new`.
  - SG1-F07 2026-10-04: CreateDirectory with a descriptor succeeds on an existing folder; now random name plus
    rename (New-PerfyProtectedFolder).
  - SG3A-F05 2026-10-05: a comment overstated the held share-read handle (it refuses writes and the rename of the
    held name, not new names); DEC-93's wording needs the same correction.
  - CR-R14-F01 2026-10-07: the service's inventory read OEM tool executables and `.wslconfig` through links; now via
    `fsobj::open_file`.
  - R14-F01 variant 2026-10-07: an open of a user-readable file waits on that user's oplock and a service stop joins
    the waiting thread; the three inventory reads now use `read_with_wait`.
  - d548748a review L1, L2, 2026-10-13: `perfy-collector migrate` renamed store files unchecked; fixed, extended to
    the other store commands as BC-847.
  - N4-PS-01 2026-11-01: `std-account-remove` copied and deleted a case folder item by item while the temporary
    account's processes could still plant junctions; now only after `Remove-PerfyStandardAccountState` reads back
    gone, otherwise the folder is kept. It is the only step deleting a tree another account writes into.

### BC-15 Elevated code consuming user-controlled input

- **Class**: code running as admin or SYSTEM reads paths, environment variables, modules or properties that a
  standard user or medium-integrity code can influence.
- **Seen in**: security review and MSI research (ADV-01): elevated steps that ran scripts from the repo, executables
  next to plantable DLLs in `target\`, cargo-nextest from the user profile; MSI custom actions resolving `[%VAR]`,
  per-user folder properties or temp folders during a repair by a standard user; under Administrator protection the
  elevated session's `UserSID` and profile are a different account.
- **Search**: `rg -n -i '\$env:|TEMP|USERPROFILE|APPDATA|RepoPath|target' scripts/admin`;
  `rg -n 'env::var|temp_dir|current_dir|Command::new' crates` for code that runs elevated or in a custom action; the
  MSI lint of formatted columns.
- **Prevention**: the staged admin flow (admin-only staging folder, hash check, no execution from user-writable
  paths); custom actions read only CustomActionData and never use environment variables, the current directory, temp
  folders, child processes or windows; `READER_SID` passed explicitly, never derived from the elevated session.
- **Regression test**: staged-flow tests (payload swapped after audit, planted DLL, results junction); MSI lint and
  MSI-T6, T7 and T15.

### BC-16 Output injection

- **Class**: a string that another user, device or program controls reaches CSV, Markdown, the terminal or a log
  without escaping.
- **Seen in**: security review (ADV-10, DEP-8): process names may contain commas; annotation text, USB, SMBIOS, EDID
  and disk strings are external; risks are CSV formula injection, Markdown links, terminal control sequences, forged
  log lines through CR/LF, bidi spoofing and shifted PresentMon columns; the Application event log is writable by any
  interactive user; RUSTSEC-2025-0055 is an instance in another project.
- **Search**: `rg -n 'println!|eprintln!|writeln!|write!\(' crates`; review each writer of CSV, Markdown, CLI or log
  output: every external string passes through `sanitize`; `rg -n 'ShellExecute|Application' crates` for URL opening
  and event-log reads. Also `rg -n "is_control\(\)|needs_escape" crates` for validators that check only Cc
  (`perfy-collect` inventory values and `perfy-replay` trace names record data as found and are escaped on output:
  not instances).
- **Prevention**: one fuzzed `sanitize` module for all outputs (`perfy_model::sanitize`); URLs only from the
  compiled-in `https` allow-list; WHEA, Kernel-Power and BugCheck events read from the System log only;
  Application-log signals advisory.
- **Regression test**: injection corpus tests per output kind (default tier); sanitize fuzz campaign ≥ 10^6 cases
  (`slow` tier); `top_prints_hostile_image_names_escaped_on_one_line`, `os_store_errors_reach_the_client_redacted`;
  property `markdown_safe`.
- **Instances**:
  - M3a.8 2026-10-04: `query top` escaped only C0/C1 and bidi controls; pipe store errors and CLI server text were
    unredacted; all now use `perfy_model::sanitize`.
  - SG3A-F09, SG3A-F15 2026-10-04: variation selectors and U+2800 passed `needs_escape`, so an annotation looked
    empty; every Default_Ignorable_Code_Point is escaped, `AnnotationText` needs an `is_visible` character.
  - SG3A-F10 2026-10-05: `sanitize::markdown` missed a leading `-`, `+`, `=`, list number, leading spaces and `$`
    (SG3A-F19 added the start check).

### BC-17 Unbounded or lenient decoding of untrusted input

- **Class**: a decoder trusts lengths or structure from its input, allocates before checking, recurses, or accepts
  several encodings of the same value.
- **Seen in**: design and security reviews (A5, ADV-09, DEP-8): the wire codec, agent messages, broker records, replay
  traces, the TOML subset, CLI arguments, PresentMon output, HID reports and MSI CustomActionData all come from outside
  the decoding process.
- **Search**: parsers missing
  `#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::unwrap_used)]`;
  `rg -n 'with_capacity\(|vec!\[0' crates` where the length comes from input.
- **Prevention**: the parser lints ([conventions.md](conventions.md#24-parsers-of-external-input)); size caps before
  allocation; no recursion; rejection of trailing bytes, overlong varints, unknown tags and non-0/1 bools; differential
  tests of the TOML subset against the `toml` crate; campaigns must reach the accepting paths (seed mutations from
  valid inputs).
- **Regression test**: `encode(decode(b)) == b` property tests; arbitrary-bytes campaigns ≥ 10^6 cases per parser
  (`slow` tier); golden byte dumps per message; `perfy-broker`
  `data::tests::mutated_setter_texts_parse_exactly_or_not_at_all`,
  `jobs::tests::the_reader_shape_matches_its_reference_on_generated_sids`, `slow_*`;
  `frametiming::reduce::tests::the_fps_is_bounded`, `mapper::tests::implausible_frame_values_are_left_out`,
  `mapper::tests::the_fallback_frame_rate_is_bounded`.
- **Instances**:
  - SG1-F13 2026-10-04: the probe JSON writer printed `inf` when rounding a finite value overflowed.
  - SG2 C2-F07 2026-10-04: CustomActionData campaign rarely formed valid text; added mutation campaigns (10^5
    default, 10^6 slow) seeded from valid setter text and of `valid_reader_shape` against a reference.
  - SG3A-F08 2026-10-05: UI decoder campaigns never started with protocol 2 tags (0x0A-0x0D, 0x89, 0x8A); v2-only
    campaigns added.
  - SG4-F24 2026-10-05: PresentMon `frame.fps` unbounded for near-0 intervals and stored `frame.time.p99` unfiltered;
    clamped to `perfy_model::metrics::MAX_FRAME_FPS` (10 000).
  - R3-F02 2026-10-06: the mapper's fallback rate `1 / frame.time.p50` had no bound; bounded by `MAX_FRAME_FPS`.

### BC-18 Panics crossing an FFI boundary

- **Class**: a panic unwinds out of an `extern "system"` function, which aborts the process (Rust 1.81 and later), or
  leaves a callback's caller in an inconsistent state.
- **Seen in**: execution review (A13) and MSI research: service control handlers, power and WinEvent callbacks,
  window procedures, the Ryzen Master shim exports (C++ exceptions and SEH) and MSI custom-action exports.
- **Search**: `rg -n 'extern "system" fn|extern "C" fn|no_mangle' crates`; every body is wrapped in `catch_unwind`
  (Rust) or try/catch plus SEH (C++ shim).
- **Prevention**: one wrapper per callback kind that catches the panic, logs it and returns a defined error value
  (for example 1603 for a custom action); user callbacks are caught inside any lock they run under, and the lock
  ignores poisoning.
- **Regression test**: a test callback that panics is contained and logged (default tier);
  `a_panicking_callback_does_not_stop_later_*` in `suspend.rs` and `devnotify.rs`.
- **Instances**:
  - SG1-F17 2026-10-04: the new service main and control handler (`perfy_win::service`) catch panics from the start.
  - SG1A-F12 2026-10-04: suspend/resume and device-interface callbacks caught a panic outside their lock, poisoning
    it; now caught inside. `power.rs` and `service.rs` call no user code under a lock.

### BC-19 Identifier leakage

- **Class**: a personal or machine identifier leaves the machine or enters the repository: in committed files,
  outbound requests, logs, exports, reports or build artefacts.
- **Seen in**: critic journal: during planning research, 15 crates.io API requests carried a User-Agent containing a
  personal e-mail address (later requests used a generic agent); reviews (A11, VR-04): fixtures carry SMBIOS UUID and
  serials, disk serials, MAC addresses, interface GUIDs, SIDs and user names in paths; `.wixpdb` files and Rust panic
  paths embed local paths; .NET CLI telemetry sends a hashed MAC address.
- **Search**: `cargo xtask leakcheck`; `rg -n -i 'User-Agent|Invoke-WebRequest|Invoke-RestMethod|curl ' scripts xtask`;
  review logs and goldens for paths and serials. For a scanner or check of identifiers, ask what it does with a part
  it cannot read (another encoding, U+0000 between characters) and with a second document appended to the first
  (N4-TLS-01). The two profile-folder rules, `perfy_model::sanitize` (`users_root_at`, `users_folder_at`) and the
  report scrub (`xtask/src/reportscrub.rs`, `users_root` and `name_end`), accept the same roots and the same
  name characters, the apostrophe inside a name included, and read a host, share or volume name of a root
  (`component_end` in both) through apostrophes before a name character or a separator: change them together
  (N4-TLS-02, N4-TLS-05, N4-W2P-04). Where one matcher can stop inside a name that another would take further,
  ask which runs first (`Redaction::apply`: a given profile and the `\Users\<name>` folder, the longer wins).
  Standing exceptions: two apostrophes or an apostrophe before a space still end a profile folder's name in both
  scanners (an open question, with SG2-B1-F06); `rg -n SilentlyContinue scripts/dev` hits in
  `process-mitigations.ps1` and `render-icon.ps1` are not instances.
- **Prevention**: scrub before commit; leakcheck in V1; redaction by default in reports and exports; generic
  User-Agent; telemetry opt-outs (`DOTNET_CLI_TELEMETRY_OPTOUT=1`); identifiers read at run time and never stored
  ([conventions.md](conventions.md#4-fixtures-captures-and-redaction)). Release builds add `--remap-path-prefix` and
  `/PDBALTPATH:%_PDB%` (`xtask/src/remap.rs`, D1) and `cargo xtask msi` runs the artefact leak check in step 7 on the
  package and its bound files, never the release folder (N3-SG6R-01, N3-SG6R-05). `cargo xtask snapshot` refuses a
  commit identity that is not an `@users.noreply.github.com` address.
- **Regression test**: leakcheck (V1); redaction tests with fixture inventories containing fake identifiers (M7).
  `sanitize::tests`: `profile_folder_names_with_spaces_are_redacted_whole`,
  `profile_and_data_paths_never_survive_redaction`,
  `nt_device_and_unc_profile_paths_are_redacted`, `long_unc_mup_and_volume_profile_paths_are_redacted`,
  `profile_folder_names_with_an_apostrophe_are_redacted_whole`,
  `a_given_profile_that_starts_a_longer_folder_name_is_redacted_with_it`,
  `a_given_profile_outside_users_that_starts_a_longer_folder_name_is_redacted_with_it`,
  `redaction_keeps_other_folders_and_names`, golden `tests/golden/sanitize-corpus.txt`. `remap::tests`
  (`a_root_in_another_case_than_the_profile_is_kept`), `msi::tests`
  `the_release_build_is_stamped_with_the_version_and_the_commit`,
  `the_leak_check_reads_the_package_and_its_bound_files_not_the_build_folder`. `snapshot::tests`
  `a_previous_snapshot_without_noreply_addresses_is_refused`, `the_identity_must_be_github_noreply_addresses`.
  `reportscrub::tests`: `a_part_that_the_writer_did_not_write_is_refused`,
  `random_reports_with_a_raw_control_are_refused`,
  `the_refused_raw_characters_are_the_ones_the_writer_escapes`,
  `profile_folders_under_every_root_and_with_any_name_are_replaced`,
  `a_profile_folder_under_a_volume_root_is_replaced_with_its_guid`, `the_documented_limits_hold`;
  `leak::tests` `a_report_with_a_part_appended_is_refused_and_left_unchanged`,
  `a_utf16_report_is_refused_with_its_encoding_named`; `cli/redact.rs`
  `identifiers_next_to_an_underscore_or_a_non_ascii_character_are_replaced`.
- **Instances**:
  - SG1-F14 2026-10-04: in a SYSTEM or service-account run the probe redacted that account's names, not the user's;
    the staged step passes `--redact`.
  - SG2-B1-F06 2026-10-04: `sanitize` ended `C:\Users\a b` at the first space, leaving ` b`; names now run through
    spaces (at most 3).
  - SG3A-F04 2026-10-04: the collector logged an agent image path in NT form (`\Device\HarddiskVolume3\Users\...`),
    which `Redaction` did not match; `\Device\<volume>` and UNC roots added.
  - SG3AR-F04 2026-10-05: long UNC and volume roots (`\\?\UNC\`, `\??\UNC\`, `\Device\Mup\`, `\\?\Volume{GUID}\`)
    were not matched.
  - SG6D-F11 2026-10-16: `leakcheck --artefacts` on 0.1.361 found the build account's profile name in the binaries
    (std panic locations, registry crates, PDB path); fixed with `remap.rs` (decision D1).
  - N4-LIC-03 2026-11-01: `cargo xtask snapshot` copied the previous snapshot's author and committer unchecked, which
    could publish a local e-mail after an amend; both must now be GitHub noreply addresses.
  - N4-TLS-01 2026-11-01: `scrub --report --check` read only the header, so UTF-16LE notes or a second `--no-redact`
    report appended to a redacted one passed; `reportscrub::refusal` refuses them (N4-TLS-11).
  - N4-TLS-02, N4-TLS-03, N4-TLS-05 2026-11-01: the scrub's profile rule missed the `sanitize` roots, read `\_` in
    `/` paths as a separator, and ended names at an apostrophe or at the first space.
  - N4-TLS-04 2026-11-01: serial numbers were found only in top-level `- serial: value` items; now any depth,
    two-cell rows, `s/n`, `service tag` (`reportscrub::named_serial`, `says_serial`).
  - N4-TLS-07, N4-TLS-08 2026-11-01: the scrub kept a SID, default computer name or disk key next to `_` or a
    non-ASCII character, and a non-ASCII e-mail local part; `is_word` is ASCII-only.
  - N4-TLS-07, N4-TLS-08 2026-11-03: same fix in `cli/redact.rs` (`is_word`, `email_len`).
  - N4-TLS-05 2026-11-01: `sanitize` ended a profile name at an apostrophe (`O'Brien`); `name_continues_at` now
    follows the scrub's rule, also in host, share and volume components.
  - N4-W2P-04 2026-11-01: a host or share ending in apostrophes left the path unredacted, and a given profile that
    only starts a longer folder name left the rest; `component_end` and `Redaction::apply` fixed.
  - W2PR-F04 2026-11-02: a given profile outside `\Users\` (`D:\Profiles\Mary`) matched without a boundary;
    `given_profile_at` runs it to the end of the name.
  - EXPORT-PRIVACY 2026-11-09: `perfy export` named an interface by the first 8 hex digits of its GUID, a stable
    per-machine token the UUID class does not catch, also with `--no-redact`; now `net/<position>` (`export.rs`
    `an_export_carries_no_part_of_an_interface_guid`). Same prefix in the collector's held-out warning log, now the
    kind alone (`analytics_tests.rs` `the_held_out_warning_names_no_part_of_an_interface_guid_or_disk_serial`).
    Searched: `rg -n 'get\(\.\.8\)|first group|take\(8\)' crates`. Not changed: the classifier trace header
    (`timeline::entity_label`, shown in the window, which names the adapter from it, LE-17) and the window's
    shortened inventory values (`glossary::inventory_value`); neither reaches a report or export.

### BC-20 Gate result does not match the commit

- **Class**: the per-commit gate checks the working tree, but the commit contains only the index, so an unstaged edit
  or an untracked file makes the committed tree differ from what passed (unformatted code, a module file missing from
  the commit, a stale lock file).
- **Seen in**: `xtask/src/powershell.rs`, committed at M0.5 (`4489dff`) without rustfmt's layout while the formatted
  copy stayed unstaged; found and fixed on 2026-10-03.
- **Search**: `git status --porcelain=v1 --untracked-files=all` before each commit; every line whose second column is
  not a space belongs to the commit or is explained.
- **Prevention**: `cargo xtask check` ends with a note listing every path that differs from the index; stage the
  commit's paths before running the gate and read the note before committing
  ([AGENTS.md](../../AGENTS.md#2-build-and-check)). Commit only when `cargo xtask check` itself exits 0 (AGENTS.md
  section 4), never on the exit status of a filter over its output.
- **Regression test**: `xtask` unit test `unstaged_and_untracked_paths_are_drift_but_staged_ones_are_not` (default
  tier).
- **Instances**:
  - `895caeb` 2026-10-03: `xtask/src/powershell.rs` formatting; the note was added in the same commit.
  - `dc499d5` 2026-10-03: committed although the gate had failed; `git commit` was chained on the exit status of
    `grep` over the gate output.

### BC-21 Checks that pass without checking

- **Class**: a gate step or scanner reports success although it inspected nothing or the wrong thing: a missing
  tool, settings file or input, an empty list, a failed sub-query, stale files at a fixed path, a flag that turns
  "nothing selected" into success, or an empty allow-list that the tool reads as "allow everything".
- **Seen in**: SG0 review, 2026-10-03 (R-03, R-05, R-10, R-11, R-12, R-14, R-15 in
  [../security/audits/SG0-2026-10-03.md](../security/audits/SG0-2026-10-03.md)).
- **Search**: for every step in `xtask/src/check.rs` and every scanner, ask what happens when its input list is
  empty, a command fails or prints nothing, a file is missing, or a path points to an old build; `rg -n
  'is_empty\(\)|unwrap_or_default|SilentlyContinue|--no-tests|allow = \[\]' xtask deny.toml scripts`. Also
  `rg -n "disagree|cross.check" crates` (the only run-time cross-check is the agent GPU one),
  `rg -n "\.reading\(|\.readings" crates/perfy-collector/src` (only `agent_gpu.rs`),
  `rg -i '"[^"]*(verified|accepted|signed|checked|trusted)' crates/*/src` for diagnostic texts that state a check,
  `rg -n "Get-PerfyLeftFolder|Restore-PerfyQuarantine" scripts/admin` for leftover checks after a restore, and
  `let _ = ` on stop, terminate and cleanup calls.
- **Prevention**: fail closed: count what was checked and fail on zero; treat every query or tool error as a
  failure; take build outputs from cargo's messages; make each check prove itself once with a negative test
  (`docs/security/gate-checklists.md`); fuzz campaigns must reach the code behind the first check.
- **Regression test**: the negative tests of the SG0 report (env pins, graph, hardening, deny allow-list, analyzer,
  zero tests, leak probe) and the unit tests named there. `perfy-msi-lint` `rules::tests`
  `streams_and_storages_are_an_exact_set`, `per_user_folders_and_the_current_directory_are_refused_in_text`;
  `perfy-broker` lib `the_guard_runs_no_default_hook_even_with_rust_backtrace_set`; `msi::tests`
  `the_setup_dll_imports_are_checked_function_by_function`; `MsiUpgrade.Tests.ps1`; `supervisor::tests`
  `a_healthy_helper_runs_and_its_samples_are_published`, `gates_hold_the_helper_back`; `server::tests`
  `os_an_admitted_client_is_an_information_event`; `rmsdk_helper::tests`
  `running_carries_the_evidence_of_its_initialisation`; console
  `the_console_host_writes_the_state_and_client_events`; `perfy-wire` `broker::tests`
  `decoders_survive_structured_mutations_and_reach_the_bodies`, `slow_broker_decoder_campaign`; `agent_gpu::tests`
  `a_gpu_declared_with_the_adl_metric_only_is_judged`, `values_without_a_recent_verdict_are_a_source_error`;
  `doctor::tests::amd_runtimes_flag_unaudited_builds_and_refusals`; `perfy-collect`
  `a_failed_session_stop_is_counted_and_reported`; `scripts/dev/tests/NetworkWatch.Tests.ps1`; `snapshot::tests`
  `the_command_checks_the_published_tree_with_the_leak_check_and_the_licence_scan`; `leak::tests`
  `a_file_scan_without_identifiers_is_a_problem`, `artefact_files_and_folders_are_checked_without_printing_values`;
  `ProbeBatch.Tests.ps1` (both shells).
- **Instances**:
  - `8330851`, `2cccfb8`, `93db2ae`, `e2d4a74`, `252fb95`, `d9c5cbb`, `d9d659c` 2026-10-03: the SG0 findings above.
  - `276259d` 2026-10-03: the leak and licence scans passed on an empty git index; the graph check on an empty tree.
  - SG1-F03 2026-10-04: the stage-time image check skipped the per-binary DLL list and the manifest check.
  - SG1-F06 2026-10-04: "the fake SDK is dead code in the release broker" was not a check; fake is now a test-only
    library and hardening refuses its names.
  - M2a.22 2026-10-04: the import allow-list ran only in release `hardening`, outside the gate; the manifests step
    now checks every binary's imports.
  - SG1 staging 2026-10-04: `rm_probe` built without `rmsdk` hid `vcruntime140_1.dll`; allowed for `rm_probe` only,
    the stage check stays the authority for feature builds.
  - SG1A-F14 2026-10-04: the `-NoProfile` checks accepted the switch anywhere on the command line; it must be first.
  - SG2 C1-F07 2026-10-04: MSI lint missed extra streams or storages and some per-user folders in formatted text;
    C1-F07 (c, d) remain open.
  - SG2 C2-F02 2026-10-04: SG2-34 checks could not see linked std code (default panic hook loads `dbghelp.dll`);
    every export installs a quiet hook and `msi` checks imported functions.
  - SG3B-F05 2026-10-04: the staged `msi-upgrade` step passed with no rmsdk helper running and counted pipe
    instances, not an accepted `Hello`; the broker now writes events 1 and 2 and the step fails without them.
  - SG3B-F06 2026-10-04: the 10^6 slow broker decoder campaign almost never reached the body decoders; now mutates
    valid `Record`, `Hello`, `Command` seeds and fails below 5 % decoded.
  - SG3A-F02 2026-10-04: the agent GPU cross-check reset its disagreement count on a missing temperature; a missing
    temperature now disagrees when D3DKMT has one.
  - SG3AR-F01 2026-10-05: the `adlx` provider judged only GPUs with series; now every declared GPU, and a GPU
    without a verdict of the last 2.5 s is SOURCE_ERROR.
  - SG3AR-F05 2026-10-05: `perfy-collector doctor` claimed a signer check it did not make; text and comments fixed.
  - SG4-F07 2026-10-05: the PresentMon supervisor ignored the ETW session stop result; counted in
    `Totals::session_stop_failures` (startup stop: SG4-F05).
  - N3-F07R-07 2026-10-19 (SG6D-F08): `network-watch.ps1` read endpoint errors as "no endpoint" and could not see
    DNS log overwrites; now `endpointerror`, `dnslost`, `dnserror` rows fail the summary.
  - N4-LIC-01 2026-11-01: no test ran the snapshot's real tree check; `run` passes only the identifier query and an
    empty identifier set is a problem in the leak scans.
  - N4-PS-05 2026-11-01: probe parts checked the path of the restored `C:\ProgramData\Perfy`, not the folder they
    created; `Invoke-PerfyProbeFolderCleanup` and `Get-PerfyLeftFolder -Restored` fix it.

### BC-22 Counter semantics assumed across device classes

- **Class**: a utilisation counter is read with the meaning it has on one kind of device and applied to all, for
  example "time with a request outstanding" as "busy" on a device that serves many requests in parallel.
- **Seen in**: M2b (track O), 2026-10-04: `disk.busy` = 1 − `% Idle Time` read 0.92-0.96 on the NVMe disk for one
  synchronous writer keeping 0.17-0.53 transfers in flight.
- **Search**: `rg -n -i 'idle time|disk time|1.0 - idle|utilization|busy' crates docs/design`; for each busy or
  utilisation value, check whether the device can serve several requests at once (NVMe, GPU engines, multi-queue
  NICs) and whether the counter counts non-transfer commands.
- **Prevention**: derive the value per device class (seek penalty, engine type) and document the rule with a
  measured comparison in the design document.
- **Regression test**: `disk::tests::busy_without_seek_penalty_is_the_average_number_of_transfers_in_flight`
  (default tier, constructed counter values).
- **Instances**:
  - `69e18db` 2026-10-04: disk busy on disks without a seek penalty.

### BC-23 Readings lost on idle hardware

- **Class**: a source rejects or leaves out readings of idle hardware (a formatted PDH rate outside its range is
  marked invalid, an idle processor reports 0 % performance), and derived values that need every input become
  invalid, so idle devices and their aggregates read as errors.
- **Seen in**: M2a (track O), 2026-10-04: `% Processor Time` of nearly idle processors came back
  `PDH_CSTATUS_INVALID_DATA`, so `cpu.busy` was SOURCE_ERROR there and on the CCD and package means.
- **Search**: `rg -n 'read_array|mean_all|sum_all|collect::<Option<Vec' crates/perfy-collect/src/providers`; for each
  rate, check whether PDH can reject it near 0 or 100 % (compute it from `read_raw_array` instead), and for each
  aggregate whether one missing input should invalidate it (means: ESTIMATED over the available inputs; sums of
  parts, such as EMI core power, stay strict).
- **Prevention**: rates whose formatted form can fall out of range come from raw data and are clamped with CLAMPED;
  means and maxima use the available inputs with ESTIMATED.
- **Regression test**: `cpu::tests::busy_from_raw_data_survives_idle_time_beyond_the_interval`,
  `a_missing_processor_makes_its_core_and_groups_estimated`, `a_zero_performance_reading_is_not_a_zero_frequency`
  (default tier); `os_cpu_provider_samples_twice_with_an_invalid_first_rate_sample` 25 runs in a row.
- **Instances**:
  - `3b5c573` 2026-10-04: CPU busy per processor and the CCD and package aggregates.

### BC-24 Path-based security operation on a renamable path

- **Class**: privileged code checks a file or folder by path and then changes its security (DACL, owner) or contents
  by path again, while another account can rename a folder of that path in between, so the operation lands on an
  object the other account chose.
- **Seen in**: SG1 review, 2026-10-04 (SG1-F02 in `docs/security/audits/SG1-2026-10-04.md`): the PATH ACL fix wrote
  the folder's DACL with `SetAccessControl` while Authenticated Users held DELETE on it.
- **Search**: `rg -n -i 'SetAccessControl|Set-Acl|SetNamedSecurityInfo|icacls|Move-Item|Rename-Item|Remove-Item'
  scripts crates`; for every hit that runs elevated or as a service, ask who can rename each folder of the path
  (DELETE on the folder or FILE_DELETE_CHILD on its parent) between the check and the operation.
- **Prevention**: operate through a handle opened with `FILE_FLAG_OPEN_REPARSE_POINT` (`SetSecurityInfo`), or keep
  the path from changing for the whole operation (an open file below the folders) and compare the identity (volume
  serial number and file ID) of every folder of the path before and after each operation.
- **Regression test**: `scripts/admin/tests/PathAcl.Tests.ps1` (both shells, default gate): a hook tries to rename
  every chain folder before each DACL write and must be refused; a swapped folder or junction is detected.
- **Instances**:
  - SG1-F02 2026-10-04: `Set-PerfyItemDacl` in the PATH ACL fix and restore (`scripts/admin/PerfyAdmin.psm1`).

### BC-25 FFI out-parameter from a shared reference

- **Class**: a structure that the OS or a vendor library writes is passed through a pointer derived from a shared
  reference (`&q`, `std::ptr::from_ref`, `as *const _ as *mut _`), usually because the binding declares the parameter
  `*const`; writing through it is undefined behaviour, and the compiler may assume the value is unchanged.
- **Seen in**: SG1 review, 2026-10-04 (SG1-F11): `D3DKMTQueryStatistics(&q)` in `crates/perfy-win/src/d3dkmt.rs`
  (windows-sys 0.61.2 declares the parameter `*const`; the kernel fills `QueryResult`).
- **Search**: `rg -n 'from_ref|cast_mut\(\)|as \*const [^;]* as \*mut' crates/perfy-win crates/perfy-gpu-amd
  crates/perfy-broker`; `rg -n '^\s+&[a-z_][a-z_0-9.]*,?\s*$' crates/perfy-win/src` (multi-line calls) and
  `rg -n '\b[A-Z][A-Za-z0-9_]+\([^)]*[(, ]&[a-z_][a-z_0-9.]*[,)]' crates/perfy-win/src | rg -v '&mut'`; then list the
  windows-sys functions used with a `*const` structure parameter and check whether the callee writes it
  (asynchronous writes included: an `OVERLAPPED` must come from an `UnsafeCell` or a raw pointer). Standing
  exception: the `cast_mut()` of `lpServiceName` in `service.rs` meets a `PWSTR` field the dispatcher only reads.
- **Prevention**: every out- or in-out structure is passed as `&mut x` or `std::ptr::from_mut(&mut x).cast_const()`
  when the binding says `*const`; the SAFETY comment states that the callee writes it; a context pointer handed back
  to a callback points at a type with interior mutability (`Mutex`, `UnsafeCell`).
- **Regression test**: `d3dkmt::tests::kernel_written_d3dkmt_structures_are_passed_from_mutable_borrows` (default
  tier, scans `d3dkmt.rs`; Miri does not run on this target).
- **Instances**:
  - `382d1dd` (SG1-F11) 2026-10-04: `D3DKMTQueryStatistics(&q)`; no other instance found.

### BC-26 Variable-length array read through its one-element field

- **Class**: a slice over the rows of an OS-allocated table is built from a reference to the structure's declared
  `[T; 1]` (ANYSIZE_ARRAY) field, for example `(&*ptr).Table.as_ptr()`; the pointer's provenance covers one element
  only, so reading the second row is undefined behaviour.
- **Seen in**: SG1 review, 2026-10-04 (SG1-F12): `GetIfTable2` rows in `crates/perfy-win/src/net.rs` and
  `WlanEnumInterfaces` entries in `crates/perfy-win/src/wlan.rs`.
- **Search**: `rg -n 'from_raw_parts|\.as_ptr\(\)' crates/perfy-win/src crates/perfy-gpu-amd/src
  crates/perfy-broker/src`
  and `rg -n '&\*[a-z_]+' crates/perfy-win/src`; for each, check whether the pointer comes from a field declared as a
  one-element array in windows-sys (`Table`, `InterfaceInfo`, `Privileges`, `Groups`, `Data`, ...) and whether more
  than one element is read. Not instances: `scm.rs`, `privilege::adjust` (one entry), the byte-buffer parsers.
- **Prevention**: derive the element pointer from the allocation's pointer with `&raw const (*ptr).Field` (no
  intermediate reference), behind one `unsafe fn` per table whose `# Safety` contract states the allocation layout;
  parse firmware and PDH buffers as bytes from the buffer's own pointer (`AlignedBuf`, offset readers).
- **Regression test**: `net::tests::every_row_of_a_constructed_table_is_read`,
  `wlan::tests::every_entry_of_a_constructed_list_is_read` (default tier; provenance itself would need Miri).
- **Instances**:
  - `d1cbee2` (SG1-F12) 2026-10-04: `net::interfaces` and `wlan::Client::interfaces`.

### BC-27 Generic hardware access path

- **Class**: a wrapper sends any device control code, port, register or bus command its caller passes, so the
  hardware-safety rule ("no hardware writes") rests on reviewing every caller instead of one list.
- **Seen in**: SG1 review, 2026-10-04 (SG1-F16): `device::open` took any access mask and `device::ioctl` any control
  code (`crates/perfy-win/src/device.rs`); a test helper used it to send `FSCTL_SET_REPARSE_POINT`.
- **Search**: `rg -n 'DeviceIoControl|NtDeviceIoControlFile|NtFsControlFile|CreateFileW|HidD_|WriteFile|IoControl'
  crates`; `rg -n 'code: u32|access: u32|fn ioctl|fn write_port|fn smbus' crates`; for each hit, check that the
  code, access or command comes from a closed enum or constant list checked in one place.
- **Prevention**: typed allow-lists (`device::ControlCode`, `device::Access`; the HID query encoder of M9; the SPD5118
  page register and Super I/O index writes listed at SG5); raw forms only in `cfg(test)` fixture code.
- **Regression test**: `device::tests::write_capable_control_codes_are_refused`,
  `every_allowed_code_round_trips_and_needs_no_write_access`, `handles_are_never_opened_for_writing` (default tier).
- **Instances**:
  - `7dcd9f0` (SG1-F16) 2026-10-04: `device::open` and `device::ioctl`; no other control path in `crates/`.

### BC-28 System API loads registered provider code into a privileged process

- **Class**: an OS API that looks harmless (a counter query, a trust check, a COM or WMI call, a name lookup) loads a
  provider DLL registered in the machine configuration into the calling process, so an elevated or SYSTEM Perfy
  process runs code that the vendor loader (`docs/design/security-architecture.md` §3) never checked.
- **Seen in**: SG1 review, 2026-10-04 (SG1-F15): PDH queries of v1 Perflib objects load `perfos.dll` and
  `perfdisk.dll` into the reading process; the probe's SYSTEM run read `\Memory`, `\Paging File`, `\PhysicalDisk`.
- **Search**: `rg -n 'pdh::Query::open\(|PdhOpenQuery|CoCreateInstance|CoGetObject|IWbem|ExecQuery|GetAddrInfo|
  WSALookup|SHGetFileInfo|SetupDi|WinVerifyTrust|CryptCATAdmin' crates`; for every hit in code that runs elevated or
  as SYSTEM (broker, helpers, `rm_probe`, the probe's SYSTEM run, the custom-action DLL), name the provider code the
  API can load and who can register it. Standing exceptions: the collector and non-elevated probe runs (accepted
  risk, `security-architecture.md` §3.1); `WinVerifyTrust` and `CryptCATAdmin*` in the vendor loader use subject
  packages built into `wintrust.dll` *(not verified per GUID)*.
- **Prevention**: elevated and SYSTEM processes read PDH only through `pdh::Query::open_without_provider_dlls`
  (allow-list `pdh::PROVIDER_FREE_OBJECTS`, v2 countersets measured to load no DLL); no WMI, shell or name-resolution
  API in privileged code; the post-load module audit (`vendor::audit_modules`) for the vendor helpers.
- **Regression test**: `pdh::tests::provider_free_paths_are_the_listed_v2_objects_only`,
  `os_provider_free_query_loads_no_provider_dll`, `os_a_v1_object_loads_its_provider_dll` (perfy-win, default tier;
  each runs in a process of its own through `perfy_win::fresh`, SG1S-F09); `perfy-probe`
  `privileged_run_reads_v2_pdh_objects_only` and `privileged_tokens_are_system_or_enabled_administrators`.
- **Instances**:
  - `67dc8b2` (SG1-F15) 2026-10-04: the probe's SYSTEM task run (v1 sets now unsupported) and the `rm_probe`
    coordinator (`\Energy Meter(*)\Power`, now provider-free).
  - SG1A-F01 2026-10-04: the same fix wrote DACLs of items below the target; now chain DACLs only, and it stops
    before the backup on a tree item needing a DACL or an owner other than SYSTEM, Administrators, TrustedInstaller
    (`PathAcl.Tests.ps1`).

### BC-29 Late validation of a one-shot run's inputs

- **Class**: an input of a run that can happen only once (a staged elevated batch, a long capture) is checked
  only when the part that uses it starts, after earlier parts have already run, so a bad input spends the run.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F09, SG1A-F02): `m0b5-batch.ps1` ran the PATH fix and the probe service
  before the rm_probe part refused its pins.
- **Search**: for each `scripts/admin/steps/*.ps1`, list the inputs of every part (pins, parameters, payload
  members) and check that each is validated in the precondition block (exit code 2) before
  `Initialize-PerfyResultFolder`; for pins that name files, check that a non-elevated check against the files
  exists and is documented.
- **Prevention**: every input is validated in the precondition block; pins naming files are checked against the
  files non-elevated before staging (`rm_probe --check-pins`, `scripts/dev/check-rm-probe-pins.ps1`).
- **Regression test**: `StepScripts.Tests.ps1` (pin check precedes the results folder and the PATH fix; committed
  pins all empty or all valid); `ProbeBatch.Tests.ps1`; `rm_probe` tests `check_pins_*` and
  `the_sdk_dir_must_be_the_bin_folder` (default tier).
- **Instances**:
  - SG1A-F09 2026-10-04: the M0b.5 batch checked the rm_probe pins after the PATH fix and the probe service.
  - SG1A-F02 2026-10-04: `SdkDir` measured as the SDK folder instead of its `bin` folder; refused by both parsers.

### BC-30 Wait that ends before the awaited work starts

- **Class**: a wait for asynchronous work polls only for the "running" state, so work that is still queued or
  starting looks finished; the caller then cleans up while the work may still start or run.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F05): `Invoke-PerfyStagedTask` waited only while the task state was
  running (4); a task still queued after 500 ms was recorded as finished with 0x41303 and deleted.
- **Search**: `rg -n -i 'State -eq|\.State|WaitFor|Start-Sleep|while \(' scripts crates`; for every wait, check that
  it first waits for evidence of the start (a state, a start time, a handle), bounds both phases, stops the work
  on a time limit and waits for that stop, reads back the cleanup, stops the work on an exception too, and refuses a
  read that failed (`$null`) instead of taking it for a value.
- **Prevention**: `Wait-PerfyTaskRun` (start then end, both bounded, stop and kill on a limit); wait on process or
  job handles where one exists (`perfy_win::helper`); cleanup is read back before the step reports success.
- **Regression test**: `ProbeBatch.Tests.ps1` (both shells): stand-in tasks that stay queued, run between two
  polls, run past the limit or ignore Stop; a `State` getter that throws; `Get-PerfyTaskStopReason` cases; every
  module CIM read has `-ErrorAction Stop` (parser check); `perfy-win`
  `svcsetup::tests::a_starting_service_is_waited_for_and_then_restarted`.
- **Instances**:
  - SG1A-F05 2026-10-04: `Invoke-PerfyStagedTask` (staged SYSTEM tasks of the M0b.5 batch).
  - SG1S-F02 2026-10-04: an exception between `Run` and the end of the wait deleted the task without stopping it;
    failed `State` and `LastTaskResult` reads became `$null` (now throw); module CIM reads now use
    `-ErrorAction Stop` (file-system reads: BC-2711, N4-W2P-02).
  - SG2 C2-F08 / A-F03 2026-10-04: `perfy_win::svcsetup::restart_if_running` skipped a START_PENDING service; it now
    waits (bounded) for the state to settle, then restarts.

### BC-31 Side-effect check narrower than the property it guards

- **Class**: a before/after comparison meant to prove that untrusted code changed nothing compares only some
  fields or some objects, or only at the end of several runs, so a change outside them passes as "no effect".
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F03): the rm_probe SCM snapshot compared names and types only, the
  pinned driver's configuration only, and once after both helpers.
- **Search**: `rg -n 'fn diff|config_diff|audit_modules|snapshot' crates`; for each comparison, list what the
  guarded code can change (from its imports and the threat model) and check that every such field is compared,
  for every object, after every run of the untrusted code, through every store the change can reach (the SCM
  database and the registry behind it), and that a difference stops what follows. Also case folding:
  `eq_ignore_ascii_case` and `to_ascii_lowercase` on image names (built-in lists hold ASCII names; display grouping
  in `pipeline.rs` and `session.rs` is ASCII-lowercase by design).
- **Prevention**: compare every field the threat model names, for every object of the kind, after each run;
  record the differences by name; a difference stops the remaining runs and the batch. Names compared like Windows
  does use `perfy_model::config::fold_name`.
- **Regression test**: `perfy-win` `scm::tests::driver_starts_and_configuration_changes_are_side_effects`,
  `svcreg::tests::registry_writes_to_service_keys_are_side_effects`,
  `svcreg::tests::os_the_services_key_is_read_with_raw_values`; `rm_probe`
  `side_effects_cover_driver_starts_and_failed_snapshots`, `the_module_audit_is_recorded`,
  `registry_writes_and_failed_registry_snapshots_are_side_effects`; `ProbeBatch.Tests.ps1` batch-stop case;
  `vendor::tests::modules_in_system32_subfolders_are_foreign`; `supervisor::tests`
  `a_side_effect_before_a_failed_initialisation_disables_the_sdk`, `..._before_a_crash_...`, `..._before_a_hang_...`,
  `..._before_a_malformed_record_...`, `..._before_a_failed_resume_...`, `a_side_effect_before_a_stop_is_persisted`,
  `a_failed_initialisation_without_a_side_effect_is_retried`, `a_change_after_the_settled_reference_is_a_side_effect`,
  `a_resume_with_stable_services_settles_after_two_snapshots`,
  `changes_while_the_services_settle_are_logged_not_side_effects`, `the_settle_phase_ends_at_its_cap`,
  `samples_are_held_back_while_the_services_settle`, three `a_settle_phase_...` rule tests,
  `the_first_start_settles_after_two_snapshots_when_the_services_are_stable`,
  `changes_while_the_services_settle_at_the_first_start_are_not_side_effects`,
  `the_first_start_settle_phase_ends_at_its_cap`, `a_change_after_the_first_start_reference_is_a_side_effect`,
  `a_crash_restart_does_not_settle`, `a_stop_while_settling_at_the_first_start_starts_no_helper`;
  `rmsdk_helper` `the_modules_are_audited_while_sampling`; `perfy-msi-lint`
  `golden::tests::the_diff_compares_rows_per_table_and_counts_them`,
  `rules::tests::every_forbidden_variant_is_reported`;
  `perfy-analyze` `inventory::tests::app_map_folds_case_beyond_ascii`; `perfy-model`
  `config::tests::names_fold_case_beyond_ascii`.
- **Instances**:
  - SG1A-F03 2026-10-04: `perfy_win::scm::diff` and the rm_probe coordinator.
  - SG1A-F04 2026-10-04: `vendor::audit_modules` accepted any depth under System32 and ran once, before SDK
    initialisation; now exact folders only, run again after initialisation and the last call.
  - SG1S-F03 2026-10-04: the SCM snapshot misses service keys written directly in the registry; `perfy_win::svcreg`
    snapshots every key under `HKLM\SYSTEM\CurrentControlSet\Services`; the module audit stays SG1S-F07.
  - SG3B-F01 2026-10-04: the broker supervisor compared snapshots only when the helper reported `Running`; now on
    every exit from the start or resume window. `rm_probe` waits for the helper's end; the M0b.6 ADLX dump audits
    after a failed init too.
  - SG2 C1-F02 2026-10-04: the MSI golden step compared line sets across the file, so a row removed from
    InstallExecuteSequence also present in InstallUISequence passed; now per table with counts.
  - SG3B-F03 2026-10-04 (DEC-91): the resume window opened at `PBT_APMRESUMEAUTOMATIC` while devices re-enumerate;
    reference now taken after two equal snapshots one second apart (cap 30 s). Follow-up 2026-10-05 (DEC-103): the
    first helper start settles the same way (security-architecture.md §4).
  - SG3A-F06 2026-10-05: the agent audited modules only after init; now every 10 minutes (`monitor::audit`), and the
    `rmsdk` helper too (`rmsdk_helper::AUDIT_EVERY`).
  - SG4-F18 2026-10-05: the `[analytics]` map folded case for ASCII only; now `fold_name` on both sides and in the
    duplicate check.

### BC-32 Cleanup that needs a name its own earlier steps can remove

- **Class**: a cleanup action addresses an object by a name that resolves only while another object exists, and
  an earlier cleanup action (or a failure) removes that object first, so the cleanup can no longer reach it.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F06): the probe step removed the `NT SERVICE\Perfy` group memberships
  with `net localgroup` (by account name) only while the service existed, and deleted the service even when the
  removal had failed; the S-1-5-80 member was orphaned.
- **Search**: `rg -n -i 'net.exe|localgroup|NT SERVICE|Remove-|Delete' scripts`; for every cleanup, check that it
  addresses the object by a stable identifier (SID, handle, full path) and that an action depending on another
  one runs only after that one succeeded (`Invoke-PerfyCleanup` with `after`).
- **Prevention**: remove memberships with the path proven to work while the name still resolves (`net.exe`, by the
  name resolved from the SID), with a fallback by SID (`ConvertTo-PerfyAdsiSidPath`); order cleanup actions with
  explicit dependencies; read the result back by SID (`Test-PerfyGroupMember`; a failed read counts as a member).
- **Regression test**: `ProbeBatch.Tests.ps1` (both shells): the SID member path; a failed membership removal keeps
  the service and lets the other actions run; net.exe before ADSI through `-TestSeam`; the CIM and ADSI reads agree.
- **Instances**:
  - SG1A-F06 2026-10-04: `Set-PerfyGroupMember` and the probe step cleanup (`scripts/admin/PerfyAdmin.psm1`).
  - SG1S-F01 2026-10-04: the SG1A-F06 fix replaced the proven `net.exe` removal with an unverified ADSI path; fixed
    as in Prevention.

### BC-33 Created resource known only from a return value

- **Class**: a function creates several resources and returns their names only at its end; when it fails midway,
  the caller has nothing to clean up, and the final checks run only on the success path.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F07): `Install-PerfyProbeImage` created `C:\Program Files\Perfy`
  before a hash check that could throw; `Initialize-PerfyProbeFolder` ran outside the `try`; `folders-removed`
  checked one root, and only when no exception occurred.
- **Search**: `rg -n 'New-PerfyProtectedFolder|New-Service|RegisterTaskDefinition|CreateDirectory' scripts`; for
  each creation, check that the resource is recorded where the cleanup sees it as soon as it exists, that the
  creation runs inside the `try` whose `finally` cleans up, and that the final assertions are made in `finally`.
  Also `rg -n "Remove-PerfyTreeItemByItem|Remove-PerfyCreatedFolder|Remove-Perfy.*State|::Delete\(" scripts/admin`
  for steps that delete a record of what they still have to clean up (the DD2 and DNS state markers are removed only
  after the state reads back as recorded, BC-2620), and `rg -n "New-Item .*-Force|CreateDirectory" scripts` (other
  uses create folders that stay, or live in the disposable Sandbox).
- **Prevention**: `-Created` lists filled right after each creation; `Get-PerfyFolderCleanupAction` and
  `Get-PerfyLeftFolder` in `finally`; assertions recorded on every path; a record of pending cleanup (a case folder
  holding an SID) is kept until everything it names reads back gone.
- **Regression test**: `ProbeBatch.Tests.ps1` (both shells): a failed image install leaves both folders recorded and
  the cleanup removes them; `perfy-broker` `jobs::tests::a_membership_change_that_cannot_be_journaled_is_undone`;
  `MsiStep.Tests.ps1` (both shells; a loaded profile keeps the folder, an account without a folder is deleted on the
  rerun, a folder without `results\` is recognised); `scripts/dev/tests/StandardAndSandbox.Tests.ps1` (both shells).
- **Instances**:
  - SG1A-F07 2026-10-04: `Install-PerfyProbeImage`, `Initialize-PerfyProbeFolder`, the probe-service and rm-probe
    steps (`scripts/admin/PerfyAdmin.psm1`).
  - SG2 C2-F06 2026-10-04: setup jobs journaled a group-membership change after making it, so a failed journal write
    left a membership the rollback could not see; `jobs.rs` `journal_change` undoes it (four call sites fixed).
  - N4-PS-02 2026-11-01: `std-account-remove` deleted the case folder (only record of the account's SID) while the
    profile was still loaded; the folder is kept while account, process, profile or membership is left.
  - N4-PS-03 2026-11-01: an account that `std-account-create` left without a genuine folder, or whose folder lost
    `results\`, was reported left on every run; such an account is now processed by itself.
  - N4-PS-09 2026-11-01: T6-recreated-source in `scripts/dev/msi-standard-user.ps1` used `New-Item -Force` and
    removed only the leaf; `Initialize-SourceFolder` returns the topmost folder it created.

### BC-34 Time limit that ends only the direct process

- **Class**: a runner ends a process at its time limit but not the processes it started, which keep running
  (elevated, in the elevated runner) and can keep its output pipes open, so the runner hangs on the reads.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F08): `Invoke-PerfyProcess` called `Process.Kill()` on a V9 test
  that starts System32 `powershell.exe` and `cmd.exe`.
- **Search**: `rg -n '\.Kill\(|Stop-Process|TerminateProcess|WaitForExit|ReadToEnd|ExecutionTimeLimit' scripts crates`;
  for each, check that the whole tree (or a kill-on-close job) is ended, that output reads are bounded, and that
  an external time limit (a scheduled task's `ExecutionTimeLimit`) is above the caller's own wait and is never the
  only stop.
- **Prevention**: `Stop-PerfyProcessTree` (`Kill($true)` in pwsh, a level-by-level tree walk otherwise); bounded
  output reads in `Invoke-PerfyProcess`; Rust helpers run in a job with `KILL_ON_JOB_CLOSE` (`perfy_win::helper`);
  the task limit is the wait plus the stop window plus 60 s and the cleanup runs after every wait.
- **Regression test**: `ElevatedRunner.Tests.ps1` (both shells): a `cmd.exe` that starts a looping child and runs
  past its limit leaves no child; `ProbeBatch.Tests.ps1` (fake tasks finished with a process left, registered limit
  above the wait, a real process tree ended through the wrapper, an AST scan that allows `Process.Kill` only in
  `Stop-PerfyProcessTree`).
- **Instances**:
  - SG1A-F08 2026-10-04: `Invoke-PerfyProcess` (`scripts/admin/PerfyAdmin.psm1`); `Stop-PerfyStagedProcess`
    (SG1A-F05) ends every process of the staged image.
  - SG5-F02 2026-10-05: the staged task's limit (240 s) was below the step's wait (270 s), and a finished run with a
    process left was not cleaned up; now `finished with processes left` stops the batch. `Invoke-PerfyNet` now uses
    `Stop-PerfyProcessTree` (it left `net1.exe`).

### BC-35 Overlapped I/O state reused while the operation is pending

- **Class**: the `OVERLAPPED` or the buffer of an overlapped operation is reset, reallocated or freed while the
  kernel may still use it: after an early return (`?`) between the start and the completion, after a result
  query that reports "still in progress", or when a slot is shared by two kinds of operation.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F10, SG1A-F11, agent review U-1 and U-2): `pipe.rs` `write_all`
  refilled the write buffer without checking `pending`, a failed wait returned with the write in flight,
  `ERROR_IO_INCOMPLETE` cleared `pending`, and `connect` reset the read slot's `OVERLAPPED` under a `debug_assert`.
- **Search**: `rg -n 'OVERLAPPED|GetOverlappedResult|fresh\(|\.pending' crates`; for each slot, check that every
  path that leaves a function with the operation started either completes it, cancels and waits for it, or keeps
  it marked pending, and that every reuse cancels and waits first. (`device` ioctls are synchronous.)
- **Prevention**: `Op::fresh` cancels and waits for a pending operation; `Op::result` keeps the slot pending on
  `ERROR_IO_INCOMPLETE`; `write_all` cancels on entry and on a failed wait; `Drop` cancels and waits.
- **Regression test**: `perfy-win` `pipe::tests::os_connect_after_a_timed_out_read_cancels_the_read`,
  `os_an_incomplete_result_keeps_the_operation_pending`,
  `os_write_all_cancels_a_pending_write_before_reusing_its_buffer` (default tier; each fails on the old code).
- **Instances**:
  - SG1A-F10, SG1A-F11 2026-10-04: `crates/perfy-win/src/pipe.rs`.

### BC-36 Value passed through a layer that expands it

- **Class**: a literal value (a name to redact, a path) is handed to a Windows layer that expands `%VAR%` before
  use (a service ImagePath stored as `REG_EXPAND_SZ`, scheduled task action arguments and working folder), so the
  program receives another value than the one checked.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F13): the probe's `--redact` names went through `New-Service` and
  Task Scheduler.
- **Search**: `rg -n 'New-Service|BinaryPathName|Actions.Create|Arguments =|WorkingDirectory|REG_EXPAND_SZ'
  scripts crates`; for each, check that the value cannot hold `%` or that expansion is intended.
- **Prevention**: `ConvertTo-PerfyCommandLine -Expanding` refuses `%`; `Get-PerfyTaskDefinition` refuses it in
  the working folder.
- **Regression test**: `ProbeBatch.Tests.ps1` (both shells): `%` refused for the probe service and task
  arguments, accepted where nothing expands it (`Invoke-PerfyProcess`).
- **Instances**:
  - SG1A-F13 2026-10-04: `New-PerfyProbeService`, `Get-PerfyTaskDefinition` (`scripts/admin/PerfyAdmin.psm1`).

### BC-37 Status reported after the final state

- **Class**: two threads report the status of one object (a service, a session) without ordering, so an
  intermediate state can be reported after the final one.
- **Seen in**: SG1 addendum, 2026-10-04 (SG1A-F17): the service control handler could report STOP_PENDING after
  `service_main` reported STOPPED.
- **Search**: `rg -n 'SetServiceStatus|report\(' crates`; for every status reported from more than one thread,
  check that the final state is reported under the same lock as the intermediate ones and ends them.
- **Prevention**: `perfy_win::service::Core` (every report under one lock; nothing is reported after STOPPED;
  `StopOrder` until M3b.1).
- **Regression test**: `perfy-win` `service::tests::no_stop_pending_after_stopped`.
- **Instances**:
  - SG1A-F17 2026-10-04: `crates/perfy-win/src/service.rs`.

### BC-38 Control character in a text file written through an escaping layer

- **Class**: text written into a file through a layer that interprets escapes (a Python or Rust string literal, a
  PowerShell double-quoted string or here-string, a shell `printf`) turns a sequence meant literally, such as the
  `\b` of a `\bin` path, into a control character; the change is invisible in most viewers.
- **Seen in**: SG1 sign-off, 2026-10-04 (SG1S-F08): `docs/dev/PROGRESS.md` held U+0008 where "`\bin`" was meant.
- **Search**: the licence step of `cargo xtask check` scans every text file of the git index (by extension,
  `xtask/src/textcheck.rs`); for a new file type, add its extension there. When writing files from scripts, pass
  paths through raw or single-quoted strings.
- **Prevention**: `xtask` `textcheck::path_problems` refuses every C0 control character other than tab, line feed
  and carriage return, with the line and column, and a tab in Markdown.
- **Regression test**: `xtask` `textcheck::tests::a_backspace_in_a_text_file_is_refused_with_its_position`,
  `every_c0_character_but_tab_lf_and_cr_is_refused`, `files_in_other_formats_are_not_scanned`,
  `a_tab_in_markdown_is_refused` (default tier).
- **Instances**:
  - SG1S-F08 2026-10-04: `docs/dev/PROGRESS.md` line 55 (fixed with the sign-off, `ef03b90`); no other instance.
  - SG2 C1-F09 2026-10-04: `docs/security/tools.md` line 51 and `architecture.md` 7.10 had `\t` turned into a tab.

### BC-40 Lock taken again from a hook or callback on the thread that holds it

- **Class**: a panic hook, console control handler, notification callback or drop handler takes a lock that the
  interrupted code on the same thread may already hold (a `std::sync::Mutex` is not re-entrant), so the process
  deadlocks or aborts instead of reporting.
- **Seen in**: M3a.12, 2026-10-04: the collector's panic hook logged through `Logger::event`, which locks the logger;
  a panic inside a log target's write would have re-entered that lock.
- **Search**: `rg -n 'set_hook|SetConsoleCtrlHandler|register\(|impl Drop' crates`; for each, list the locks the
  callback takes and whether the interrupted code can hold them on the same thread.
- **Prevention**: hooks and callbacks use `try_lock` (skip when busy) or lock-free state; the panic hook uses
  `Logger::try_event`, and the default hook still reports the panic.
- **Regression test**: `perfy-model` `log::tests::try_event_skips_a_busy_logger` (default tier).
- **Instances**:
  - M3a.12 2026-10-04: `crates/perfy-collector/src/logging.rs` `install_panic_hook`; other callbacks send on
    channels or set atomics.

### BC-41 Assertion on a tick-granular counter over less than one tick

- **Class**: a test asserts that a counter advanced after a short amount of work, but the counter only moves in
  timer ticks (`GetProcessTimes`, `GetTickCount`, thread times: about 15.6 ms) or only while the thread is scheduled,
  so on a loaded machine it can still read the old value; the test fails intermittently.
- **Seen in**: M2b.15 integration, 2026-10-04: `selfproc::tests::os_the_current_process_reports_its_resources`
  asserted `kernel + user > 0` after about 2 ms of computing (1 failure in 30 runs).
- **Search**: `rg -n 'cpu_time|GetProcessTimes|GetThreadTimes|GetTickCount|kernel \+ user' crates --type rust`, and
  for every assertion that a time or counter grew, check that the work before it is bounded by the counter moving,
  not by a fixed duration or iteration count.
- **Prevention**: loop until the counter moves, with a generous wall-clock bound (2 s), and assert after the loop;
  use cycle counts (`QueryProcessCycleTime`) where a fine-grained measure is needed.
- **Regression test**: `selfproc::tests::os_the_current_process_reports_its_resources`,
  `sched::tests::os_cpu_time_grows` (30 runs each without failure);
  `accounting::tests::os_the_job_accounts_a_child_that_has_exited`.
- **Instances**:
  - M2b.16 2026-10-04: `selfproc.rs` (failed 1 in 30) and `sched.rs` (50 ms of wall time).
  - M7b.3 2026-10-04: `accounting.rs` job CPU time after one short `cmd` loop; now runs children until it moves
    (at most 5 s).

### BC-49 Date in a comment that does not match its timestamp constant

- **Class**: a comment or document gives a timestamp constant as a calendar date (for example
  `/// 2026-09-21T10:00:00Z` above `Timestamp::from_secs(1_790_157_600)`) that is not the date the number encodes,
  so tests and expected outputs written from the comment are wrong.
- **Seen in**: M2a.42, 2026-10-04: the replay scenarios' `START` was documented as 2026-09-21, the number is
  2026-09-23T10:00:00Z.
- **Search**: for every Unix-second literal (`rg -n '1_?[78][0-9]{2}_?[0-9]{3}_?[0-9]{3}' crates`), compare the date in
  the comment on that line or the three lines above with the literal (a short script converts both).
- **Prevention**: tests derive expected dates from the constant, or check the constant against the documented civil
  date.
- **Regression test**: `perfy-replay` `scenario::the_scenario_start_is_the_documented_date` (default tier).
- **Instances**:
  - M2a.43 2026-10-04: `scenario.rs` `START`, `tests/fixtures/mod.rs` `START` and testing.md §5; the other 6 dated
    constants match.

### BC-48 Latest event chosen by its position in the input instead of its time

- **Class**: code takes "the latest" change, event or sample as the last matching element of a caller-supplied slice
  (`.rev().find(..)`, `.last()`), so the result depends on the order the caller built the slice in.
- **Seen in**: M7a.6, 2026-10-04: advice D3 cited the "latest" `gpu.<i>.resizable_bar` change with
  `changes.iter().rev().find(..)`; the property `advice_does_not_depend_on_input_order` found two orders giving
  different evidence.
- **Search**: `rg -n '\.rev\(\)|\.last\(\)' crates --type rust`, and for each, check whether the slice is guaranteed
  sorted by time (store query results are) or comes from a caller.
- **Prevention**: select by the timestamp (`max_by_key(|e| e.at)`, ties broken by a stable key), and keep an
  input-order property test on every function that takes event lists.
- **Regression test**: `perfy-analyze` `advice::rules::tests::d3_cites_the_latest_bar_change_whatever_the_input_order`
  (default tier).
- **Instances**:
  - M7a.6 2026-10-04: `crates/perfy-analyze/src/advice/rules.rs` (D3); other `.rev()` and `.last()` uses read sorted
    data or byte buffers.

### BC-62 Process started with a scratch environment that lacks a variable Windows or the callee expands

- **Class**: a process started with an environment built from scratch (the elevated test runner, the Ryzen Master
  helper, a scheduled task) or a function defaulting to `$env:<name>` gets an empty value for a variable it assumes
  present (`ProgramData`, `ProgramFiles`, `SystemDrive`, `TEMP`); the empty value reaches `GetFullPath`, `Join-Path` or
  a known-folder expansion and fails with an unrelated message or yields a wrong path.
- **Seen in**: M0b.5 batch 1, 2026-10-04: elevated test `v9_staging_folder_is_admin_only` failed with "GetFullPath:
  The path is not of a legal form" because `Assert-PerfyStaging -Root` defaulted to `$env:ProgramData`; even
  `[Environment]::GetFolderPath('CommonApplicationData')` returns an empty string without `SystemDrive`.
- **Search**: `rg -n '\$env:' scripts` (defaults and comparisons), `rg -n 'env::var(_os)?\(' crates xtask` for code
  that runs in a built environment, and every `environment_block(` / `Invoke-PerfyProcess -Environment` /
  `Command::env_clear` call site: list what the callee needs against what is passed.
- **Prevention**: folders come from `Get-PerfyKnownFolder` (fails with a clear message when the folder cannot be
  resolved) and parameters carry `[ValidateNotNullOrEmpty()]`; built environments include `SystemDrive` next to
  `SystemRoot`; tests run the module calls in the runner's exact environment.
- **Regression test**: `perfy-elevated-tests`
  `tests::user_staging_check_resolves_program_data_in_the_runner_environment`,
  `tests::user_staging_check_names_a_missing_program_data_folder`,
  `tests::user_module_command_passes_only_the_listed_variables` (default tier, non-elevated);
  `scripts/admin/tests/ElevatedRunner.Tests.ps1` (runner environment, both shells).
- **Instances**:
  - M0b.5b 2026-10-04: defaults and elevated-test-hook comparisons of `Assert-PerfyStaging` and five other
    `PerfyAdmin.psm1` functions now use `Get-PerfyKnownFolder`; `Get-PerfyElevatedTestEnvironment` adds `SystemDrive`.
    `Get-PerfyProfileRoot` is not an instance; Rust `SystemRoot` reads fail closed or fall back to `C:\Windows`.
  - M0b.5b 2026-10-04 (open): the Ryzen Master helper's environment is `SystemRoot` and `PATH` only (`rm_probe.rs`);
    whether the SDK's `Init` needs another variable is a batch-2 variant.

### BC-42 A queued companion paired by arrival order across producers

- **Class**: a consumer keeps an item that belongs to the next message of some kind (a process section waiting for
  the frame of its tick) and hands it to whatever message comes next, assuming a single producer; once a second
  producer sends to the same queue, its message can arrive in between and take (or drop) the companion.
- **Seen in**: M6b.4, 2026-10-04, before it shipped: the writer thread gave its waiting process section to the next
  frame of any group; the online classifier's label frames (group 10) go to the same queue as the runtime.
- **Search**: `rg -n '\.take\(\)|replace\(' crates --type rust` in consumers of shared queues (writer thread, frame
  sink, assembler, pipe sessions); for each pending item, check that the message that consumes it is matched by
  key (group, tick, request id), not by order.
- **Prevention**: match the companion by key; a message that does not match leaves it waiting (the store still drops
  and counts a section whose own frame does not follow).
- **Regression test**: `perfy-store`
  `writer_thread::tests::a_frame_of_another_group_between_a_section_and_its_frame_keeps_the_section`.
- **Instances**:
  - M6b.4 2026-10-04: `crates/perfy-store/src/writer_thread.rs` `State::accept`; the assembler and the frame sink
    (`analytics::Online::frame`) already match by group and tick.

### BC-64 API that fails only under the binaries' restricted DLL search, tested in a process without it

- **Class**: every Perfy binary calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` first in `main()`
  (`perfy_win::dll::restrict_dll_search_to_system32`), but unit tests run in the libtest harness, which never calls it;
  a Windows API that loads a DLL on demand in a way the restricted search refuses works in every unit test and fails
  in the shipped binary, often with an error that names no DLL.
- **Seen in**: M0b.5c, 2026-10-04: `NetWkstaGetInfo(NULL, 100)` returned 87 (ERROR_INVALID_PARAMETER) in every batch-2
  Ryzen Master helper, so the SDK's `CPlatform::Init` failed before it reached Device.dll; `NetWkstaGetInfo` lives in
  `wkscli.dll`, a delay-load import of `netapi32.dll` that fails under the restriction (measured: 87 with the
  restriction, 0 without; preloading `wkscli.dll` from System32 gives 0). Other delay loads (`cryptsp`, `devobj`,
  `netutils`) work; `Device.dll` and `Platform.dll` have none.
- **Search**: `rg -n 'LOAD_WITH_ALTERED_SEARCH_PATH|netapi32|NetWksta' crates xtask`; `dumpbin /imports` of each
  System32 DLL a binary calls into, section "delay load imports", for APIs reached only from unit tests; run the real
  binary (not the test harness) non-elevated and look for error 87 in its output (`perfy-probe` writes every provider's
  error).
- **Prevention**: a test of a perfy-win function that a restricted binary calls and that may load a DLL on demand calls
  `restrict_dll_search_to_system32()` first (nextest runs each test in its own process); end-to-end tests run the
  real binaries; a module a Perfy process needs on demand is loaded from System32 explicitly before it is used
  (`perfy_win::oscheck::preload_wkscli`, `SDK_ON_DEMAND_MODULES`).
- **Regression test**: `perfy-win` `oscheck::tests::the_restricted_dll_search_breaks_the_delay_load_of_wkscli`,
  `oscheck::tests::preloading_wkscli_makes_the_call_work_under_the_restricted_search`,
  `oscheck::tests::the_sdk_on_demand_modules_preload_from_system32` (default tier); `perfy-broker`
  `tests/wksta_diag.rs` `user_restricted_helpers_reproduce_87_and_preloaded_ones_do_not` (the real `rm_probe` binary
  as the current user), `tests/rm_probe.rs` `the_preload_happens_before_the_sdk_load_and_only_in_its_variant`.
- **Instances**:
  - M0b.5c 2026-10-04: the Ryzen Master helper (`rm_probe --helper`) reaches `NetWkstaGetInfo` inside the SDK's
    `Init`; fix is the helper variant `preload` (batch 3 runs it against the `enabled-set` control). No other Perfy
    code uses `netapi32.dll`; `perfy-probe` non-elevated showed no error 87 in 47 results.

### BC-66 Untrusted value reaching overflow-checked arithmetic

- **Class**: a value from a less trusted party (a pipe request, a replay file, a configuration value, a stored count)
  reaches integer arithmetic that panics on overflow (the release profile sets `overflow-checks = true`), for example
  `t - t.rem_euclid(span)` or `day + DAY_US` near the ends of the `i64` range; the panic ends the thread that serves
  the request, and a thread pool without `catch_unwind` loses one worker per request.
- **Seen in**: SG2 audit (B1-F01), 2026-10-04: `QuerySeries` with `from = i64::MIN` reached `rollup::day_start` and
  `seal::block_start`; after four such requests no query thread was left until the service restarted.
- **Search**: `rg -n 'rem_euclid|micros\(\) *[-+*]|[-+] *DAY_US|bucket_us\(\) *[-+*]' crates --type rust`, then
  for each hit trace whether the operand can come from a pipe request, a replay or trace file, the agent or a
  configuration file; for every thread pool or long-lived worker that runs request work, check that a panic is
  caught and answered (`rg -n 'thread::Builder|spawn\(' crates/perfy-collector/src/ipc`). Also
  `rg -n 'valid_count|tick_count|row_count' crates --type rust` for stored count columns (SQLite `sum()` reports
  overflow as an error, not a panic). Standing exceptions: the daily jobs, compaction and label rollups compute from
  the clock and stored block starts (retention cut-offs now saturate); a console replay with ticks near `i64::MIN`
  could still make the compaction loop long, not panic.
- **Prevention**: validate ranges at the boundary (`perfy_store::query::range_is_valid`: 2000-01-01 to 2200-01-01
  UTC, checked in `ipc::handlers::check_query` and again by the store's query entry points); use `saturating_*` or
  `checked_*` in time helpers that may see any `i64`; decoded deltas use `wrapping_*`, counts are capped before use;
  pool jobs run under `catch_unwind` and a panic is answered with `Error{Internal}`. `perfy-wire` denies
  `clippy::arithmetic_side_effects` crate-wide.
- **Regression test**: `perfy-collector` `tests/ipc.rs`
  `os_extreme_query_timestamps_are_refused_and_queries_keep_working` (console host, real pipe),
  `ipc::pool::tests::a_panicking_job_keeps_its_thread`; `perfy-store`
  `query::tests::ranges_outside_the_accepted_window_are_refused_without_a_panic`,
  `query::tests::block_and_day_starts_saturate_at_the_oldest_representable_time`,
  `relabel::tests::stored_counts_near_the_limit_neither_overflow_nor_inflate_the_counts`,
  `format_stats::tests::stored_valid_counts_are_bounded_by_the_chunk`; `perfy-collector`
  `relabel::tests::the_inputs_line_takes_counts_at_the_limit`; `perfy`
  `ui::pages::history::navigator::tests::a_column_past_the_fitting_pass_is_not_its_data` (default tier).
- **Instances**:
  - SG2-B1-F01 2026-10-04: store `rollup::day_start`, `seal::block_start`, `query_series`, `query_tier` and
    collector `ipc::handlers::check_query`, `ipc::pool` (range refused with `BadRequest`/`QueryError::Range`).
  - SG3A-F11 2026-10-05: `Compare` accepted windows up to the 2000-2200 bounds; now at most 31 days. Open: a
    timed-out query still runs to its end (no SQLite interrupt yet, ipc.md §6.5).
  - SG4-F01 2026-10-05: `perfy-store` `procs::valid_tick` computed `instance - 1` on a decoded id; `i64::MIN`
    panicked both decoders; `instance < 1` is refused first (mutation campaigns with extreme varints: SG4-F14).
  - N3R-F11 2026-10-16: count columns summed with `+=` panicked `relabel::version_counts`, `relabel::inputs_line`
    and `format_stats::Cost::add` on blocks near `i64::MAX`; counts are capped and sums saturate.
  - 2026-11-16 (item 295): the window's `history::navigator::narrowed` computed `round.px - lo` (u16) on the first
    column index of a fitting answer; an index past the pass's columns panicked (nothing in the window checks
    column indices against the query: `sane::series` fixes gap times only). Columns past the pass are now left
    out. Searched: arithmetic on column indices and query widths in `crates/perfy/src/ui`
    (`rg -n "\.index *[-+*]|[-+*] *[a-z_.]*\.index\b|\bpx *-[^>]|\.px *[-+*]" crates/perfy/src/ui`, and every
    `i128::from(...index)`): `query::narrow_to_data` and the navigator's `paint_bars` compute in `i128`, the means
    query split in `source/mod.rs` subtracts under its loop bound, `source::trace` takes widths it checked first,
    the other hits are tests; not affected.

### BC-67 Shutdown path waiting on peer-paced work

- **Class**: a stop path joins or waits for a thread whose progress is paced by an external peer (a pipe client
  that reads slowly, a queue of client requests), so a less trusted peer decides when the process can stop and
  can push the final flush beyond the service's preshutdown time.
- **Seen in**: SG2 audit (B1-F02), 2026-10-04: a subscriber reading one push every 4 s kept its session in the push
  loop; `IpcServer::stop` joined every connection before the store flush (final flush measured 6 s after the stop).
- **Search**: `rg -n '\.join\(\)|recv\(\)' crates --type rust` on stop and drop paths of the collector, broker
  and agent; for each wait, ask whether a client or another process controls how long it takes; for every loop in
  a session or connection thread that writes to a peer, check that it tests the stop flag before each write and
  that its writes are capped once stopping. The agent and broker servers must follow the same rule (SG2-08).
- **Prevention**: the host flushes first (`IpcServer::begin_stop`, runtime stop, store shutdown) and then waits at
  most `Layout::stop_wait` (`IpcServer::stop_within`, `Listener::stop_within`, `QueryPool::stop_within`, which
  drops queued jobs); sessions check the stop flag before every push and cap writes at `ipc::STOP_WRITE` once
  stopping; one push round sends at most `ROUND` batches; `Listener` and `QueryPool` drops wait at most 2 s.
- **Regression test**: `perfy-collector` `host::stop_tests::os_a_slow_subscriber_does_not_delay_the_flush_or_the_stop`
  (console host, injected `stop_wait` of 1 s, real pipe),
  `ipc::pool::tests::a_bounded_stop_leaves_a_long_job_and_drops_the_queue`;
  `perfy-ipc` `server::tests::os_a_stuck_connection_does_not_hold_a_bounded_stop` (default tier).
- **Instances**:
  - SG2-B1-F02 2026-10-04: collector `host::run_with` stop order, `ipc::session::push`, `Out::send`,
    `IpcServer::stop`, `QueryPool::stop`; `perfy-ipc` `server::Listener` drop.

### BC-68 Control specified in the design but never called from the entry point

- **Class**: a security control that the design requires "first thing in `main`" or "at start" exists as a library
  function (and may be tested there) but no binary's entry point calls it, so the shipped process runs without it
  while the unit tests pass.
- **Seen in**: SG2 audit (B2-F01), 2026-10-04: `perfy_win::process::COLLECTOR_MITIGATIONS` and `apply` were used only
  by `perfy-probe --mitigations`; `perfy-collector` and `perfy-broker` set no mitigation policy.
- **Search**: list every "first thing in `main`", "at start" and "before anything" control in
  `docs/design/architecture.md`, `docs/design/security-architecture.md` §5 and `docs/security/threat-model.md` §9;
  for each binary (`perfy`, `perfy-collector`, `perfy-broker`, `perfy-agent`, `perfy-probe`), find the call in its
  `main` with `rg -n 'restrict_dll_search|apply_set|install_panic_hook|start_checks' crates/*/src/main.rs`. Also
  check that every counter a threat-model entry says is "counted and logged" is logged and read outside tests, and
  that settings read "at start" also apply on reload.
- **Prevention**: each such control gets a test against the built binary (a child process read from outside, for
  example `GetProcessMitigationPolicy` through the child's handle), not only a unit test of the library function.
- **Regression test**: `perfy-collector` `tests/mitigations.rs`
  `os_the_console_host_runs_with_the_collector_mitigations`; `perfy-win`
  `process::tests::os_the_broker_set_applies_and_reads_back_in_a_child`,
  `process::tests::the_broker_set_is_the_collector_set_without_win32k`; the broker's `tests/cli.rs`;
  `perfy-collector` `a_refused_target_is_logged_and_counted_in_the_stop_line`,
  `host::refusal_tests::the_status_line_shows_refusals_and_failed_session_stops`,
  `the_presentmon_switch_applies_from_the_next_second` (default tier).
- **Instances**:
  - SG2-B2-F01 2026-10-04: `perfy-collector` and `perfy-broker` `main` now apply their sets. Not yet implemented, by
    plan: the agent's mitigation subset and `TokenElevation` check (M4a, SG2 B2-F03), the broker's `Global\Access_*`
    mutexes and PawnIO exposure check (M9).
  - SG4-F07 2026-10-05: TM-81 "counted and logged": frame-target refusals were never logged and no counter was read
    outside tests; now logged (first and every 1000th) and in the stop and status lines. Not done: a `Status` wire
    field.
  - SG4-F13 2026-10-05: `[vendors] presentmon = "off"` was read at service start only; now a switch applied at start
    and on every reload. The console host's `--frame-target` does not read the setting.

### BC-69 Success reported before the checks that can refuse

- **Class**: a component announces that it started or succeeded (service RUNNING, a "ready" line, a success
  answer) before running the checks that may still refuse; callers that wait for the announcement (the SCM's
  `StartService`, the installer, a test harness) take a refusal for a success.
- **Seen in**: SG2 audit (B2-F06), 2026-10-04: `perfy_win::service` reported START_PENDING and RUNNING before the
  collector's privilege, image, tree and reader checks; a refused start passed `StartServices` and the SCM restarted
  it every 60 s.
- **Search**: `rg -n '\.running\(\)|listening|SERVICE_RUNNING' crates --type rust`; for each announcement, list
  the checks that run after it and whether any of them can refuse.
- **Prevention**: the service body reports RUNNING through `service::start_then_serve` after the checks; the SCM
  adapter reports START_PENDING only.
- **Regression test**: `perfy-collector` `service::tests::running_is_reported_only_after_the_start_checks`
  (fake dispatcher; a refused tree gives START_PENDING then STOPPED with code 4).
- **Instances**:
  - SG2-B2-F06 2026-10-04: `perfy_win::service::service_main` and the collector's `service::production`. Residual:
    the UI pipe is created after RUNNING, so a squatted name still stops a running service (exit code 1).

### BC-70 Value trusted because another component validated it

- **Class**: a privileged component uses a value (a SID, a path, a setting) because the component that wrote it
  validated it, without checking the value or the protection of where it is stored; a mistaken admin edit, a
  later writer or a weaker store then reaches the privileged code unchecked.
- **Seen in**: SG2 audit (B1-F03), 2026-10-04: the collector accepted any `S-1-5-21-*` text in
  `HKLM\SOFTWARE\Perfy` `ReaderSid` (group SIDs such as `...-513`) and did not check the key's owner or DACL.
- **Search**: every value the collector, broker or agent reads from a place the installer or an admin writes
  (`rg -n 'hklm_|reg::|config_file|ProgramData|READER|_DIR' crates/perfy-collector/src crates/perfy-broker/src
  crates/perfy-agent/src`); for each, check that the reader verifies the store (owner, DACL, no reparse point) and
  the value (type, range) itself; also every value an untrusted agent reports that a classifier could turn into an
  action.
- **Prevention**: read installer-written settings through `perfy_win::reg::hklm_key_strings` and
  `service::settings_key` (owner and DACL checked on the handle the value is read from); validate the value's
  kind at the consumer (`service::readers` with `LookupAccountSidW`); the broker accepts only the pinned folders
  (`broker::pins::PAWNIO_DIR`, `RMSDK_DIR`, kept equal to `setup::plan`, BC-72); `etw::session_allowed` guards
  `stop_session`.
- **Regression test**: `perfy-collector` `service::tests::group_duplicate_and_surplus_readers_are_refused`,
  `service::tests::the_settings_key_must_be_admin_only`; `perfy-win`
  `secdesc::tests::key_policy_counts_registry_write_rights`,
  `reg::tests::os_key_descriptor_and_value_are_read_through_one_handle`,
  `etw::tests::a_foreign_session_name_is_never_stopped`;
  `broker::settings::tests::settings_values_come_only_from_an_admin_only_key`,
  `a_setting_folder_must_be_the_pinned_one`, `pins::tests::the_pinned_folders_are_the_installer_ones`;
  `perfy-collect` `a_launcher_with_a_foreign_session_name_is_refused`; `perfy-analyze`
  `workload::tests::game_mode_alone_names_no_target` (default tier).
- **Instances**:
  - SG2-B1-F03 2026-10-04: `ReaderSid` and `HKLM\SOFTWARE\Perfy` in the collector's service start. Not instances:
    `config.toml`, the ProgramData tree, the event-log source.
  - M4b.2 2026-10-04: the broker reads `RmsdkDir` and `RmsdkDisabled` through `reg::hklm_key_strings` and
    `secdesc::key_writable_only_by`; `check_sdk_dir` checks the folder.
  - SG5-F15 2026-10-05: the broker accepted any plain local `PawnioDir` or `...\bin` `RmsdkDir`; now pinned folders
    (the console host's `--pawnio-dir` and `--rmsdk-dir` keep the plain-folder check).
  - SG4-F06 2026-10-05: `perfy_win::etw::stop_session` stopped any session name; `FrameTiming::start` refuses a
    launcher with another name.
  - SG4-F04 2026-10-06: `presentmon_target` named the foreground as target when the agent's per-user
    `session.game_mode` was true; clause removed (DEC-106 D2).

### BC-74 File-system access to a path that can reach the network

- **Class**: a path that comes from outside the code (registry, environment, inventory, configuration, command
  line, user profile) is opened, created or queried without first excluding UNC paths, network drives and device
  paths, so Perfy makes SMB connections (as the service account for the collector), although it has no network
  access by design (AGENTS.md section 7).
- **Seen in**: M7a.13 review, 2026-10-04 (A6 open point 6): the D8 PATH check (`vendor::open_folder`) and its parent
  walk would open a `\\server\share\bin` or `Z:\bin` machine PATH entry and its parents.
- **Search**: `rg -n 'std::fs::|File::(open|create)|OpenOptions::new|CreateFileW|CreateDirectoryW|GetFileAttributesW|symlink_metadata|read_dir|\.exists\(\)|\.is_file\(\)|\.is_dir\(\)' crates --glob '!**/tests/**' --glob '!*_tests.rs'`;
  for each hit, trace the path to its source: a constant or a path built from `oscheck::system_root()`,
  `GetSystemDirectoryW` or the validated data directory is fine; a registry value, an environment variable
  (`SystemRoot`, `USERPROFILE`, `APPDATA`), an inventory item, a configuration value or a command-line argument
  must pass `perfy_win::netpath::check` first.
  `rg -n 'env::var(_os)?\("(SystemRoot|windir|USERPROFILE|APPDATA|LOCALAPPDATA|ProgramData|TEMP|TMP)"' crates --glob
  '!**/tests/**'`
  for environment-derived folders, and
  `rg -n -i '"(SystemRoot|windir)"|%(SystemRoot|windir)%' crates --glob '!**/tests/**'`
  for a variable name passed on or expanded; a program started from such a folder is the same case. Standing
  exceptions: the ProgramData tree and install folder (constants), `GetSystemDirectoryW`, SetupAPI device paths and
  `\\.\PhysicalDriveN`, files inside the validated data directory, `--wksta-diag` (compares module paths only),
  `pipe.rs` tests (loopback on purpose), `xtask`, `msi_lint` and examples. Open: a local folder that is a symbolic
  link to a share is still followed (creating one needs administrator rights or Developer Mode).
- **Prevention**: `perfy_win::netpath::check` (pure classification, then one `GetDriveTypeW` on `X:\` for a drive
  path, nothing else) before any call on such a path; `vendor::ancestors` and `open_folder`, `fsobj::create_dir`
  and `create_file`, and `outfile::create_new`, `write_new`, `open_append` and `is_reparse_point` call it
  themselves; the Windows folder comes from `oscheck::system_root()`, never from the `SystemRoot` variable. A public
  query on a drive letter checks the letter itself: `volume::letter_space` requires a fixed drive whose root is a
  volume mount point (FILL-HARDEN L1).
- **Regression test**: default tier, with `\\127.0.0.1\c$`-style inputs and a mapped drive simulated through the
  drive-type seam; a reader that panics proves that no file-system call is made: `perfy-win`
  `netpath::tests::*`, `volume::tests::os_a_subst_letter_is_refused_before_the_space_query`; `perfy-collect`
  `inventory::tests::network_path_entries_never_reach_the_file_system`,
  `device_and_relative_path_entries_are_not_opened_either`,
  `a_profile_on_the_network_is_never_read_for_its_wslconfig`; `perfy-collector`
  `datadir::tests::network_data_directories_never_reach_the_file_system`,
  `network_record_and_trace_files_are_refused`; `perfy` `ui::prefs::tests::a_redirected_roaming_folder_is_never_used`
  and `ui::local::tests::the_window_takes_the_windows_folder_from_the_system`; `perfy-analyze`
  `advice::rules::tests::d8_lists_network_path_entries_as_not_checked`.
- **Instances** (2026-10-04, all fixed in the BC-74 commit unless stated):
  - inventory D8: every machine PATH entry and the parent walk (`check_dir`) now classified first.
  - inventory `wsl.config`: `%USERPROFILE%\.wslconfig` of a redirected profile on a share.
  - inventory X3D `driver_version`: SCM `ImagePath` joined to the `SystemRoot` variable.
  - `rm_probe` `driver_preflight` and its `plain_path` arguments (`--sdk-dir`, `--out`) accepted a mapped drive.
  - collector data directory (`datadir::prepare`): a mapped network drive passed the drive-letter syntax check.
  - collector `replay:<trace>` and `--record <file>`: no check at all.
  - UI preferences: `%APPDATA%` redirected to a share; the UI keeps its preferences in memory.
  - `vendor`, `fsobj`, `outfile` helpers: drive-letter syntax only; now checked inside.
  - FILL-HARDEN L1 2026-10-16 (N2-review-2026-10-14-fill): `volume::letter_space` let a `subst` letter through.
  - N4-PRIV-03 2026-11-01: the window's "Open the folder" (`ui::local` `show_in_folder`) and
    `ui::report_save::documents_dir` used the `SystemRoot` variable; now `oscheck::system_root()`.

### BC-75 Maintenance state inferred from one property value instead of the feature action states

- **Class**: an installer condition decides "this is an uninstall" (or an install) from one property value such as
  `REMOVE~="ALL"`, while the engine removes or installs what the feature and component action states say; a run
  that reaches the same states by another property value (`REMOVE=Core`, every feature named) skips the actions
  that belong to that state.
- **Seen in**: SG2 C1-F03, 2026-10-04: `REMOVE=Core` removed the collector, agent and services while
  PerfyUnconfigure (memberships, `ReaderSid`) and the key deletion did not run.
- **Search**: every Condition in `installer/expected/tables.txt` (InstallExecuteSequence, LaunchCondition) that
  tests `REMOVE`, `ADDLOCAL`, `Installed` or `REINSTALL`; compare with the states (`&Feature`, `$Component`) the
  actions depend on, and list the property values that reach the same states. Also every feature-keyed custom
  action for the new product of a major upgrade (the engine reports `&Feature=-1` for a feature it does not install).
- **Prevention**: refuse the states the design does not allow (type 19 error action on `&Core=2` outside a real
  uninstall; `PerfyRefuseCoreRemoval`), or key the action on the state itself (`NOT Installed AND NOT (&Feature=3)`
  for FrameTimingOff and BrokerOff); the staged steps keep the installed feature state
  (`Resolve-PerfyFrameTimingFeature`, DEC-106 D3); the MSI-T plan includes the alternative property values.
- **Regression test**: `perfy-msi-lint` `rules::tests::every_forbidden_variant_is_reported`,
  `a_new_product_without_frametiming_runs_frametiming_off`, `a_new_product_without_broker_runs_broker_off`;
  `perfy-broker` `jobs::tests::a_new_product_without_the_features_removes_their_state_and_its_rollback_restores_it`;
  MSI-T8/T9 cases `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker` ([msi-tests.md](msi-tests.md)); the engine
  truth table (`scripts/dev/msi-truth-table.ps1`, rows marked SG4-F08, SG5-F14, SG4-F09);
  `scripts/admin/tests/MsiStep.Tests.ps1` and `MsiUpgrade.Tests.ps1` (both shells).
- **Instances**:
  - SG2 C1-F03 2026-10-04: `installer/perfy.wxs` (`PerfyRefuseCoreRemoval`); a first install with `REMOVE=ALL` is
    left to MSI-T2.
  - SG4-F10 2026-10-06: staged install and upgrade always named FrameTiming, reversing an opt-out; fixed by DEC-106 D3.
  - R4-F03 2026-10-06: `-RemoveFrameTiming` made SG4-F08 a staged path; `Get-PerfyFeatureDropProblem` refuses
    dropping an installed FrameTiming before msiexec (lifted by `Test-PerfyPackageRemovesFrameTiming`).
  - SG4-F08 2026-10-06: a major upgrade without FrameTiming ran neither FrameTimingOn nor FrameTimingOff, leaving
    `NT SERVICE\Perfy` in 559; FrameTimingOff and its rollback twin also run on
    `NOT Installed AND NOT (&FrameTiming=3)`.
  - SG5-F14 2026-10-06: same gap for Broker (`RmsdkDir`, `PawnioDir` kept after `-DropBroker`); PerfyBrokerOff fixed
    alike; `RmsdkDisabled` and `PawnioDisabled` are kept by design.
  - SG4-F09 2026-10-16: a feature change with `REINSTALL` and `PERFY_RECONFIGURE=1` ran no feature action and no
    refusal; the refusal now covers `REINSTALL`.

### BC-71 Rollback keyed on "existed before this action" when an earlier step of the same transaction created it

- **Class**: a rollback step decides what to remove from what existed when its own action started, but an earlier
  step of the same transaction (another custom action, the engine's own table actions) had already created the
  object; or the rollback recreates a container just to record that nothing is left in it.
- **Seen in**: SG2 C2-F01, 2026-10-04: WriteRegistryValues creates `HKLM\SOFTWARE\Perfy` before `PerfyConfigure`, so
  `key-created` was never journaled, and every rollback twin rewrote the journal through `create_key(...\Setup)`; a
  failed first install left `HKLM\SOFTWARE\Perfy\Setup`.
- **Search**: in rollback and cleanup code (`crates/perfy-broker/src/setup`, `scripts/admin`), every `existed`,
  `open_key(...).is_some()`, `Test-Path` taken before a change, and every `create_*` called on a rollback or
  cleanup path; compare with the order of the whole transaction (InstallExecuteSequence in
  `installer/expected/tables.txt`, the order of the step functions in a staged script).
- **Prevention**: a rollback removes exactly what its action journaled and creates nothing; objects that earlier
  steps of the transaction created are left to those steps' own rollback; tests model the production order
  (objects the engine creates first are pre-created by the test).
- **Regression test**: `perfy-broker` `jobs::tests::rollback_leaves_only_what_the_engine_wrote_before_configure`
  (default tier; enumerates the key with `reg.exe`).
- **Instances**:
  - SG2 C2-F01 2026-10-04: `crates/perfy-broker/src/setup/jobs.rs` `journal_take` and `configure`;
    `unconfigure_rollback` recreates the key only to restore a value it removed.

### BC-72 Security constant duplicated across components

- **Class**: a descriptor, mask, SID or path that one component creates and another verifies is written out in
  each of them; equal today, nothing fails when one side changes, and the result is a refused start or an accepted
  object the other side would refuse.
- **Seen in**: SG2 C2-F04, 2026-10-04: the data-tree masks and ACE order were written in both
  `perfy-broker/src/setup/tree.rs` (creates) and `perfy-collector/src/programdata.rs` (verifies exactly).
- **Search**: `rg -n '0x00?1[23]0[01][0-9A-Fa-f]{2}|S-1-5-80-|D:P\(' crates scripts installer` and compare the
  creator and verifier of each object (data tree, `HKLM\SOFTWARE\Perfy`, service DACL, pipe DACLs, staging folder);
  also `env!("CARGO_PKG_VERSION")` in `crates/`. Standing exceptions: the service SID `NT SERVICE\Perfy` is written in
  `setup/plan.rs`, `perfy-ipc/src/sddl.rs` and `PerfyAdmin.psm1` (a derived value; `plan.rs` keeps its own copy,
  installer code); the service DACL in `plan.rs` and `installer/perfy.wxs` is compared by the MSI lint (`rules.rs`).
- **Prevention**: one definition in a crate both sides already depend on (`perfy-model` for pure text), and a test
  pinning it to the design string; where a copy cannot be shared (PowerShell, WiX source), a test or lint compares
  the copy with the definition. Shared today: `perfy_model::datatree`, `perfy_model::accounts`,
  `perfy_wire::broker::pipe_sddl`, `perfy_wire::BUILD_ID`.
- **Regression test**: `perfy-model` `datatree::tests::the_production_dacls_are_the_design_strings`, `perfy-broker`
  `tree::tests::the_production_descriptors_are_the_shared_definition`, `perfy-collector`
  `programdata::tests::the_production_descriptors_are_the_design_strings`, `broker_e2e`
  `the_collector_reads_the_broker_console_host`; `MsiUpgrade.Tests.ps1` BC-72 assertions.
- **Instances**:
  - SG2 C2-F04 2026-10-04: the data-tree DACLs (fixed: `perfy_model::datatree`).
  - M4b.2 2026-10-04: the broker pipe descriptor created by the broker and checked by the collector; one definition.
  - SG3B-F07 2026-10-04: the broker compared `Hello` with its own crate version while the collector sent
    `perfy_ipc::BUILD_ID`; one `perfy_wire::BUILD_ID` now, and PowerShell copies of the pipe name and event ids are
    compared with the Rust definitions.
  - 2026-11-16 (item 292, security review I1): the start of the Ryzen Master helper's refusal details and of its
    SDK-status read errors, which the staged allow-list of `Test-PerfyEvidenceOutside` copies (`PerfyAdmin.psm1`,
    BC-2911). Fixed: `rmsdk_helper::NOT_READINGS` and `rmsdk_helper::read_error`, with tests that compare the
    module's copies (`the_staged_steps_allow_the_refusals_by_their_prefix`,
    `the_staged_steps_allow_an_sdk_status_and_not_an_exception`).
  - 2026-11-16 (item 292, security review I2): the judge's lists of readings and clock settings, copied in its
    tests. Fixed: the tests use `READINGS` and `CLOCK_SETTINGS`, and
    `every_field_is_one_of_a_limit_a_reading_and_a_clock_setting` checks every field of `RmField::ALL` against
    `LIMITS`, `READINGS` and `CLOCK_SETTINGS`.
  - 2026-11-16 (item 292 follow-up review I-5): the converse of that fix. Once the tests took their expectations
    from the production lists, nothing fixed which fields are clock settings: moving `SocVoltage` from `READINGS`
    into `CLOCK_SETTINGS` changed which records are skipped and every test still passed. Fixed:
    `the_clock_settings_are_the_fabric_clock_and_the_highest_core_clock` pins the list to sensors.md §3.4 (with the
    move above, it alone fails). A test that takes its expectations from the code under test needs one independent
    expectation per list; the limits have theirs in
    `the_ceiling_of_each_limit_is_the_stores_bound_for_its_reading`.

### BC-73 Audit evidence not bound to the artefact that is used

- **Class**: a review or lint proves a property of one build, but the artefact staged, installed or shipped is
  identified only by a value a person copies (a hash typed on a command line, a file name), or evidence is read by a
  substring or a time window that another build's output can satisfy, so a different file or run passes as the
  audited one.
- **Seen in**: SG2 D-F01 / C1-F05, 2026-10-04: `cargo xtask stage` accepted an `.msi` payload by the SHA-256 given on
  its command line; `cargo xtask msi` printed the package hash and wrote no record.
- **Search**: every place an artefact crosses from a check to its use: `xtask/src/stage.rs` payload checks,
  `xtask/src/msi.rs`, `hardening.rs`, the staged step scripts' payload checks; ask what links the checked bytes to
  the used bytes. For log evidence, check that it is matched by record position (`Get-PerfyLogRecordBody`,
  `Test-PerfyCollectorStartRecord`) and counted only from the new process's start time (no fallback to `$since`).
- **Prevention**: the check writes a record of the exact bytes it checked (SHA-256 read before and after the
  check), the commit and a clean-tree flag; the consumer refuses an artefact without a matching record from the
  current commit. Time-bound evidence fails without the new process's start time.
- **Regression test**: `xtask` `msirecord::tests::stage_accepts_only_a_package_linted_at_this_commit`;
  `MsiUpgrade.Tests.ps1` (both shells: another child, another target, a line before the start, no start time, another
  build, text inside another record); `AgentRestart.Tests.ps1`.
- **Instances**:
  - SG2 D-F01 / C1-F05 2026-10-04: `stage.rs` MSI payloads (`target\msi\<package>.lint.json`); PE payloads are
    re-checked at stage time (SG1-F03).
  - R4-F05 2026-10-06: the staged upgrade's job-limit, frame-rate and broker evidence accepted lines the old 0.1.113
    collector or broker wrote before its stop; only lines after the new process's creation time count.
  - R6-F03 2026-10-06: the broker side fell back to the time before msiexec when the new broker's start could not
    be read; step `broker-start` now fails (`Get-PerfyBrokerStartProblem`).
  - R25-F02, R25-F03 2026-10-10: the collector start record (`Wait-PerfyServiceStarted`, DEC-121) was a substring
    match; `Test-PerfyCollectorStartRecord` matches the text after the 24-character time with the staged version.
  - R25-F02 search 2026-10-10: `Get-PerfyAgentProblem` and `Get-PerfyFrameTimingProblem` matched anywhere in a line;
    `Get-PerfyLogRecordBody` matches from ` INFO  agent: ` or ` INFO  presentmon: `.

### BC-76 Static import that loads Win32k client DLLs into a process that disables Win32k system calls

- **Class**: an executable that applies `DisableWin32kSystemCalls` (`perfy_win::process::BROKER_MITIGATIONS` until
  SG3B-F02 removed it, BC-79) statically imports a DLL that is, or loads, `user32.dll`, `gdi32.dll` or `win32u.dll`
  (`ole32.dll` loads all three); once they are in the process `SetProcessMitigationPolicy` refuses the policy with
  error 19 (`ERROR_WRITE_PROTECT`), and the broker fails closed at start.
- **Seen in**: M4b.1, 2026-10-04 (measured with a scratch program): `perfy_win::comsec` called `CoInitializeEx` and
  `CoInitializeSecurity` through `windows-sys`, which links `ole32.dll`; `wintrust.dll`, `crypt32.dll` and
  `advapi32.dll` leave the policy settable.
- **Search**: `rg -n "System::Com|UI::WindowsAndMessaging|Graphics::Gdi|Shell" crates/perfy-win/src` and every
  `perfy_win` function reachable from `crates/perfy-broker/src/main.rs`; `cargo xtask hardening --list-imports`
  for `perfy-broker` (built with and without feature `rmsdk`).
- **Prevention**: functions of such DLLs are resolved at run time from System32 by full path
  (`oscheck::load_system32_module`, as `comsec` does), only in the helper; `xtask` allows the broker no such import.
  The rule stays after SG3B-F02 (security-architecture.md §5).
- **Regression test**: `xtask` `hardening::tests::the_broker_may_import_no_dll_that_loads_win32k_clients`;
  `perfy-broker` `tests/cli.rs`; `perfy-win` `comsec::tests::the_preset_is_set_first_and_cannot_be_replaced`.
- **Instances**:
  - M4b.1 2026-10-04: `perfy_win::comsec` (run-time resolution); no other module reachable from the broker uses
    `ole32`, `user32`, `gdi32` or `win32u`; `rm_probe` no longer imports `ole32.dll`.
  - SG3B-F02 2026-10-04: the broker no longer disables Win32k (its rmsdk helper inherits it, BC-79).

### BC-77 Counter value stored under another unit than the counter's

- **Class**: a value read from an OS counter is written or compared under a unit name it does not have (a PDH
  counter in milliwatts stored as watts), so every derived figure is off by the unit factor.
- **Seen in**: M4b.4, 2026-10-04: `rm_probe` wrote `\Energy Meter(*)\Power` (milliwatts, sensors.md §3.3) into the
  CSV column `rapl_package_w`; an idle reading of 80 813 is 80.8 W.
- **Search**: `rg -n "add_english|read_array|read_one" crates` and every PDH, EMI or vendor value written to a
  record, series or CSV; compare the counter's documented unit (sensors.md) with the name or catalogue unit it is
  stored under.
- **Prevention**: convert at the read with a named function (`rm_probe::watts_from_pdh_power`) and keep the unit
  in the column or series metadata; providers describe their series through the metric catalogue (SI units).
- **Regression test**: `perfy-broker` `rm_probe` `tests::energy_meter_power_is_converted_to_watts` (default tier).
- **Instances**:
  - M4b.4 2026-10-04: `rm_probe` RAPL CSV; `perfy-probe` and the collector's CPU power provider are not affected.

### BC-78 Feature-gated production path tested only in the build without the feature

- **Class**: the shipped binary is built with a feature (`rmsdk`) whose code paths, imports and process start the
  per-commit gate never runs, because the gate builds and tests without it; the default build takes a short path
  (`BuiltWithoutFeature`) that skips exactly what can fail.
- **Seen in**: SG3b gate, 2026-10-04 (SG3B-F02): no test ran the rmsdk broker; the first console run of the
  release rmsdk build showed that its helper cannot load `ole32.dll` (BC-79).
- **Search**: `rg -n 'cfg!\(feature|cfg\(feature' crates` and, for each feature a shipped binary is built with
  (`xtask/src/msi.rs`), list what the default build skips; check that a test or a recorded run covers the
  feature build's start, imports and child processes. The only such feature is `rmsdk` (`perfy-broker.exe`).
- **Prevention**: before a feature build is staged, run it once in its non-elevated console host against inputs it
  refuses (no vendor code loads), and keep that run as a feature-gated test.
- **Regression test**: `perfy-broker` `console` `the_rmsdk_broker_starts_a_helper_that_refuses_an_unverified_folder`
  (feature `rmsdk`, run by hand with `PERFY_RMSDK_DIR`; passed 2026-10-04 with the release build).
- **Instances**:
  - SG3B-F02 2026-10-04: the rmsdk broker.

### BC-79 Process mitigation assumed to stay in the process that set it

- **Class**: a mitigation that a process applies to itself at run time is assumed not to reach the processes it
  creates, so a child designed to run without it (and given other creation attributes) inherits it anyway.
- **Seen in**: SG3B-F02, 2026-10-04: `BROKER_MITIGATIONS` disabled Win32k system calls; the rmsdk helper, created
  with a policy without that bit and even with `WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_OFF`, inherits it, and its
  `ole32.dll` load fails with ERROR_DLL_INIT_FAILED. Redirection trust is inherited (harmless); MicrosoftSignedOnly
  and the dynamic-code prohibition are not (measured).
- **Search**: `rg -n 'apply_set\(|SetProcessMitigationPolicy' crates` for processes that set policies, then every
  process they create (`spawn`, `spawn_piped`, `Command::new` outside tests); compare the child's row in
  security-architecture.md §5 with the parent's set. The collector creates the PresentMon child with explicit words
  (M8.9: a child created without words inherits Microsoft-signed-only); the agent's worker applies the same set.
- **Prevention**: a test that creates a helper from a parent under the real set and checks what the helper needs.
- **Regression test**: `perfy-win` `helper::tests::os_a_helper_of_the_broker_set_loads_ole32_and_user32` (the real
  set), `helper::tests::os_measure_what_a_helper_inherits`, plus the `rmsdk` console test of BC-78.
- **Instances**:
  - SG3B-F02 2026-10-04: the broker and its rmsdk helper (the Win32k disable left `BROKER_MITIGATIONS`; an open decision,
    security-architecture.md §5).

### BC-90 Job accounting read only after the job's process was terminated

- **Class**: a value of a job object's limit information (`PeakProcessMemoryUsed`) is read after
  `TerminateJobObject`, when Windows no longer reports it, so the record shows 0 instead of the peak.
- **Seen in**: M8.10, 2026-10-04: the PresentMon supervisor recorded `peak_memory` 0 for every child (hw runs);
  `frametiming::supervisor` read `Job::usage` only in `stop_child`, after the terminate.
- **Search**: `rg -n "usage\(\)|PeakProcessMemoryUsed|JobObjectExtendedLimitInformation|QueryInformationJobObject"
  crates`
  and check whether each read happens while the process still runs.
- **Prevention**: read peak values while the process runs (the supervisor's poll) and keep the maximum; read
  cumulative accounting (`JobObjectBasicAccountingInformation` CPU times) at the end as well.
- **Regression test**: `perfy-collect` `tests/frametiming_child.rs`
  `frames_of_the_target_are_collected_and_the_stop_kills_the_child` (default tier).
- **Instances**:
  - M8.10 2026-10-04: `perfy_collect::frametiming::supervisor` (`update_usage` keeps the peak while the child runs).

### BC-85 Unbounded persistent growth from a client request

- **Class**: a request that any permitted client (or agent) may repeat writes rows that are kept forever, with only
  a rate limit and no total or daily cap, so one account fills the data volume over time.
- **Seen in**: SG3a report SG3A-F12, 2026-10-04: `Annotate` and `Mark` were limited to 10 per minute per SID while
  events 7 and 8 are kept forever (about 3.6 GB a year per SID at the limit).
- **Search**: every request handler that writes (`rg -n "try_event|insert|write_event" crates/perfy-collector/src/ipc`),
  every path from an agent message to the store (`agent_hub.rs` `apply` and every reader of the hub: providers,
  facts listener, foreground source), every client-fed table in the retention table of storage.md; for each, the
  largest daily volume one caller can store, including snapshots or events a read request can trigger. Standing
  exceptions: GPU and session values are series of a fixed set under series retention; `Annotate` and `Mark` are the
  only UI-pipe writes (ipc.md §6.2); logs rotate with a size cap; Windows event-log entries come from the host only.
- **Prevention**: a cap per caller and per day (or a retention period) on every client-fed persistent write; at most
  one fact-triggered snapshot per `FACTS_INTERVAL` (10 minutes).
- **Regression test**: `perfy-collector` `ipc::tests::notes_are_limited_per_minute_and_per_utc_day`,
  `advice_refresh::tests::two_hundred_alternating_power_plans_within_the_interval_store_one_snapshot`,
  `alternating_power_plans_store_at_most_one_snapshot_per_interval`; `perfy-collect`
  `inventory::tests::agent_facts_toggled_every_2_s_for_a_day_give_at_most_144_snapshots`,
  `facts_within_the_interval_go_into_the_next_allowed_snapshot`, `os_events_are_not_limited_by_the_facts_interval`
  (default tier).
- **Instances**:
  - SG3a D3 2026-10-05: annotations and marks (1000 per SID per UTC day).
  - SG3AR-F02 2026-10-05: the console agent's facts (Game Mode, BitLocker) triggered an inventory snapshot per 2 s
    burst, kept forever (about 41 000 a day); at most one per 10 minutes now.
  - N3L-F02 2026-10-15: the LC-06 Advice refresh stored a snapshot per evaluation with changed facts, so a flapping
    power plan stored 200 rows in 200 requests; same `FACTS_INTERVAL` pacing.

### BC-86 Debounce without a maximum wait, fed by untrusted events

- **Class**: a "wait for N seconds of quiet" loop restarts its wait at every event and has no limit from the first
  event, so a source that can send events faster than the quiet time (an agent, a device, a client) postpones the
  debounced work forever.
- **Seen in**: SG3a report SG3A-F03, 2026-10-04: the inventory thread waited for 2 s of quiet after a trigger, and
  any reader agent (of any session) could alternate Game Mode faster than that; each `Gpus` message also ran a
  D3DKMT enumeration.
- **Search**: every `recv_timeout` or sleep loop that restarts on an event (`rg -n "recv_timeout|SETTLE|settle"
  crates`); for each, who can send the events and how often; every per-message cost triggered by an untrusted peer
  (`rg -n "fn apply|fn handle" crates/perfy-collector/src`). The dump's and screenshots' settle times are fixed waits.
- **Prevention**: a maximum wait from the first event of a burst; events only from the sources the work uses; a cache
  or rate limit on per-message costs.
- **Regression test**: `perfy-collect`
  `inventory::tests::a_stream_of_triggers_gives_a_snapshot_within_the_maximum_wait`;
  `perfy-collector` `agent_hub::tests::facts_of_another_session_do_not_call_the_listener`,
  `gpu_declarations_enumerate_d3dkmt_at_most_once_a_second` (default tier).
- **Instances**:
  - SG3A-F03 2026-10-05: inventory debounce (30 s maximum), facts listener (console session only), D3DKMT
    enumeration per `Gpus` message (at most once a second).

### BC-87 Test that passes only on an idle machine

- **Class**: a test whose result depends on timing that parallel load changes: a time window counted from before a
  slow setup, a product clock started before the work it paces, a harness time limit on disk-bound work, an oracle
  that leaves out a documented outcome that only happens under load, an OS resource left for the garbage collector
  to release, or a live component that drops work when its bounded queue is full, fed faster than real time.
- **Seen in**: SG3a gate runs, 2026-10-04 and 2026-10-05 (per-commit gate with `NEXTEST_TEST_THREADS=8` while other
  worktrees built and tested): six tests failed only under load and passed alone.
- **Search**: `rg -n "elapsed\(\) >=|Instant::now\(\);|from_millis\(|from_secs\(" crates/*/src/*tests*.rs
  crates/*/tests`; for each wall-clock bound, ask what starts the clock and whether setup time counts; every clock a
  product starts (`starting_at`, `QpcClock::new`) and the first use that depends on it; every oracle against the
  storage rules (missing series, flags); `[GC]::Collect` and COM objects in `scripts`; tests near the nextest limit
  (`SLOW` lines of a gate log); CPU times read as a rate over short windows (`rg -n "user_time|kernel_time|
  cpu_100ns|TotalUserTime|GetProcessTimes" crates`): Windows charges them in whole 15.625 ms ticks (cycles from
  `QueryProcessCycleTime` count every instruction); every lossy bounded queue (`rg -n "try_send" crates`) and the
  tests that feed it in a loop. Not changed: the other `try_send` queues (`QueryPool`, the broker hub's subscribers,
  the writer's `try_event` and `status`) are fed with an explicitly blocked consumer.
- **Prevention**: count windows from the event under test (the host loop's first stop check); start pacing clocks
  when the paced work starts; set limits of disk-bound tests from measurements under load; model every documented
  outcome in oracles; release OS resources deterministically (`FinalReleaseComObject`); a test that feeds a
  component faster than real time uses its lossless mode (the replay's); read child CPU through cycles
  (`Helper::cycle_time`).
- **Regression test**: each fix is proved by 20 runs while `cargo build -j16` of `perfy` runs in another target
  directory (the run records are in the commit messages); `replay_at_the_recorded_pace_takes_the_trace_duration`,
  `os_a_native_run_is_recorded_and_replays`, `jobs::tests::a_crash_in_the_daily_job_resumes_exactly`,
  `frames_of_the_target_are_collected_and_the_stop_kills_the_child`,
  `the_offline_recompute_equals_the_online_records_on_fixtures_f1_to_f15`,
  `the_online_path_stores_a_record_per_second_and_the_keep_hint_of_the_idle_gate`.
- **Instances**:
  - SG3a-LS1 2026-10-05: `perfy-store` `a_crash_in_the_daily_job_resumes_exactly` (fsync-bound, up to 120 s) hit the
    default limit; it and two oracle tests get 300 s (`.config/nextest.toml`).
  - SG3a-LS2 2026-10-05: `--replay-speed recorded` started its paced clock when the trace was opened; the clock now
    stands until the runtime starts.
  - SG3a-LS3 2026-10-05: the replay oracle (`tests/replay.rs` `expected`) left out the invalid sample for a series
    missing from a frame under load.
  - SG3a-LS4 2026-10-05: `host::tests` and `capture::tests::os_lossless_...` counted run time from before the host's
    setup; windows now start at the host loop's first stop check.
  - SG3A-F16 2026-10-05: MSI test fixtures left Windows Installer objects to the garbage collector; one sharing
    violation on the next hash read (not reproduced).
  - M10.1 2026-10-05: the PresentMon child's job CPU time moves in 15.625 ms ticks, so a 10 s wait failed under
    load; `frame.capture.cpu` read 0 most seconds; the supervisor now reads the child's cycles.
  - M6b.7 2026-10-06: the analytics harness fed the live-mode classifier faster than real time and its 64-second
    queue dropped seconds; the harness uses the lossless mode.

### BC-91 Retry without backoff on a condition that can persist

- **Class**: a failure handler retries an expensive operation (loading and verifying a vendor runtime, reopening a
  device, reconnecting) at once or at a fixed short delay, so a condition that does not go away (a driver that
  keeps reporting another order, a device that keeps failing) repeats the expensive work at the poll rate.
- **Seen in**: SG3a fix-series review SG3AR-F03, 2026-10-05: after a read whose GPU list differed from the one at
  open, the agent's GPU source reopened ADLX and ADL at the next poll (up to 10 times a second, each time verifying
  about 7.7 MB of runtimes).
- **Search**: every reopen, reconnect and restart after a failure (`rg -n "next_open|next_attempt|reopen|restart|
  = now;" crates`), and every hold-back of a failed hardware read (`rg -n "FAIL_RETRY|SLOW_SKIP|until = " crates/
  perfy-broker/src`); for each, whether the wait grows while the condition repeats, and who or what can make it
  repeat. Standing exceptions: `link::RETRY`, `DENIED`, the supervisors, `MAX_BACKOFF` and the fast-lane restart
  back off; the lane's `SLOW_SKIP` is not an instance (those reads give values); the UI's immediate reconnect
  follows the user's command only.
- **Prevention**: a backoff that doubles while the failures follow each other, with a cap of a minute or more, and
  a reset only after a success (`perfy_agent::link::Backoff`, the supervisors' backoffs).
- **Regression test**: `perfy-agent` `gpu::tests::gpu_list_mismatches_in_a_row_back_off_to_a_minute` (default
  tier), `gpu::hw_tests::hw_a_gpu_list_mismatch_does_not_reopen_at_the_next_poll` (hw tier);
  `perfy-collect` `a_new_target_does_not_clear_the_hold_after_a_refused_executable`; `perfy`
  `ui::source::session::tests::a_version_mismatch_is_retried_every_minute_or_on_request`; `perfy-broker`
  `intel_msr::tests::a_refusing_msr_is_read_eight_times_in_its_first_hour`.
- **Instances**:
  - SG3AR-F03 2026-10-05: the agent's GPU source after a GPU-list mismatch; now 1 s doubling to 60 s.
  - SG4-F17 2026-10-05: the PresentMon supervisor cleared its 60 s hold after a refused executable on a target
    change, so alternating apps re-ran the hash and Authenticode check every 2 s; the hold survives target changes.
  - UIR-06 2026-10-06: the UI session retried a protocol mismatch on its 1-30 s backoff; now every 60 s
    (`session::PERMANENT_RETRY`) or on "Reconnect now".
  - N3F-F02 2026-11-01: the PawnIO helper's IntelMSR lane retried a failing MSR every 60 s all session;
    `intel_msr::hold_back` doubles from 60 s to 1 h (62 reads in the first hour before, 8 after).
  - 2026-11-17 (item 264): the store's writer retried a failed seal or stage commit from the block's last
    tick, so once frames were dropped every frame was a new attempt, also on a full disk (6 955 attempts in
    two hours of a lasting error); an error other than disk full is now retried after 5 s doubling to 60 s
    (`COMMIT_RETRY_MAX_US`), disk full every stage interval (at most 260 attempts in the same two hours).
    Regression tests: `perfy-store` `writer_fail_tests`. Open: a failed daily job is retried every 60 s.
  - 2026-11-17 (item 261): the inventory thread took a whole snapshot again after every settle time while
    its GPU part could not be read; 3 retries within 5 minutes, then the next scheduled snapshot.
    Regression test: `perfy-collect` `the_retries_stop_after_the_bound_and_the_hourly_period_resumes`.

### BC-96 Staleness check over files the artefact is not built from

- **Class**: a test refuses a stale build by comparing the artefact's time with the newest file of a source
  folder that also holds files the artefact is never built from (test-only modules), so a change to one of them
  makes the check fail although the artefact is current.
- **Seen in**: M9.3 (track PawnIO), 2026-10-05: `perfy-collector` `tests/broker_e2e.rs` compared
  `perfy-broker.exe` with every file under `crates/perfy-broker/src`, including `broker/server_tests.rs`.
- **Search**: staleness checks in tests and xtask (`rg -n "modified\(\)|is older than|fn newest" crates xtask`);
  for each, whether every file it compares is an input of the artefact it checks.
- **Prevention**: compare only the artefact's inputs; for a cargo executable, leave out `*_tests.rs` files and the
  sources of the package's other executables.
- **Regression test**: `the_collector_reads_the_broker_console_host` (passes after a test-only edit).
- **Instances**:
  - M9.3 2026-10-05: `broker_e2e.rs` `newest` (`*_tests.rs` left out); no other staleness check in `crates/` or
    `xtask/`.
  - SG4 integration 2026-10-06: the check still counted `src/msi_lint/` and `src/rm_probe.rs` (SG4-F27); left out.
  - 2026-11-10 (211 INSTALLER-UX): the check still counted `src/setup/` (the `perfy_setup` custom-action library,
    not linked into the broker); a change to the custom action alone failed the gate. Left out.

### BC-97 Test whose result depends on what is installed on the developer machine

- **Class**: a test drives production code that consults the machine's real installed state (a service, a product
  registration, a group membership) without a seam, so the test passes or fails depending on whether the product
  is installed and running on the machine that runs the gate.
- **Seen in**: M9.12 (track PawnIO follow-up), 2026-10-05: `MsiUpgrade.Tests.ps1` "a held broker pipe name stops the
  upgrade" asked the real `PerfyBroker` service; once the broker was installed and running the check accepted the
  held pipe and the gate failed on main.
- **Search**: production functions called from tests that read the real SCM, product registrations or settings
  (`rg -n "Get-PerfyServiceRuntime|Get-PerfyRelatedProduct|Get-PerfyInstalledFeature|query_service" scripts crates`);
  for each test call, whether the outcome changes with Perfy installed or not.
- **Prevention**: a seam parameter for the queried name, set by the test to a name that cannot exist
  (`-BrokerService`, as `Get-PerfyBrokerPipeProblem` already had); assertions accept both states (an empty list is
  `$null`-safe through `ConvertTo-PerfyReaderList`).
- **Regression test**: the same assertions, which now pass with the broker installed and running or absent;
  `ConvertTo-PerfyReaderList` cases (REG_SZ, REG_MULTI_SZ with blanks, blank string, empty list, `$null`).
- **Instances**:
  - M4b.12 and M9.12 2026-10-05: `Invoke-PerfyMsiUpgradeStep` gained `-BrokerService`.
  - M9.15 2026-10-05: `scripts/dev/msi-truth-table.ps1` ADDLOCAL=Broker rows read the real Broker state; now simulate
    an absent Broker.
  - CR-R12-F01 2026-10-06: `AgentRestart.Tests.ps1` checked `$null -ne (Get-PerfyInstalledReaderSid)`, false for an
    empty list; fails without `HKLM\SOFTWARE\Perfy` `ReaderSid`.
  - 2026-10-09: `MsiUpgrade.Tests.ps1` required an ETW session name; after DD2 (DEC-96) a standard token sees none;
    required only when the token holds S-1-5-32-559.

### BC-98 Test that waits for a transient status a later publication replaces

- **Class**: a test polls a published status for one exact detail text that only lasts until the next publication;
  when a code change adds a publication soon after it, the poll can miss the window and the test times out.
- **Seen in**: M9.18 (track PawnIO follow-up), 2026-10-05: M9.17 made the supervisor publish a helper's own
  `Starting` detail; `supervisor_tests.rs` `a_side_effect_before_a_stop_is_persisted` waited for the supervisor's
  `starting the helper`, replaced within milliseconds, and failed after 30 s.
- **Search**: `rg -n "wait_for\(|wait_until\(" crates --glob "*tests*.rs"` for predicates on a detail text; for each,
  whether a later status can replace it before the poll sees it (the five `settle` waits and the PawnIO supervisor
  tests are fine).
- **Prevention**: wait for the last status of the sequence under test (here the helper's own `Starting`), or for a
  state, not for an intermediate detail.
- **Regression test**: `a_side_effect_before_a_stop_is_persisted`, waiting for the helper's `Starting` detail.
- **Instances**:
  - M9.18 2026-10-05: `a_side_effect_before_a_stop_is_persisted`.

### BC-99 One logical read split over several database snapshots

- **Class**: a reader answers one question with several SQLite reads outside a common transaction, so a commit of
  the writer between two of them (a seal, a retention or compaction step) makes the answer mix two states: rows seen
  twice or not at all. Variant (R8-F02): a cache reused across snapshots (the readers' shared open block, V5.11) is
  valid for a snapshot only while the identity of what it cached holds in that snapshot.
- **Seen in**: M10 tooling, 2026-10-05: `StoreView` rebuilt the open block from stage rows at first use and read the
  sealed blocks later, each in its own implicit transaction; a seal in between returned ticks twice and
  `QuerySeries` failed with "items are not in time order" (6 of 8 parallel runs; also in the installed service).
- **Search**: every read-only connection (`rg -n "Access::ReadOnly|StoreView::open" crates`) and every function
  of `perfy-store` that issues more than one SELECT for one answer (`reader`, `query`, `proc_query`,
  `label_rollup::load`, `stats`, `inventory`); for each, whether all of its reads run in one transaction of the
  connection, and who can commit between them. For the shared open block, every change of stage rows:
  `rg -n "DELETE FROM stage|UPDATE stage|Origin::Stage" crates` and the generic blob rewrite of
  `migrate.rs` (`UPDATE {table} SET {column}`, which includes `stage.data`); each must either be the seal's
  deletion of covered rows or increment the writer epoch in its transaction. Currently `DELETE FROM stage` is only in
  `Writer::seal_inner`, `Origin::Stage` only in `Writer::resume`'s quarantine, and `migrate::migrate` runs under
  `perfy.lock`.
- **Prevention**: a read-only view holds one read transaction for its whole life (`StoreView::open` begins it and
  reads once to take the snapshot); views are opened per request and dropped promptly, so the snapshot does not
  hold back WAL checkpoints. A cache shared between snapshots is validated against each snapshot
  (`shared_open::plan`: marks, stage index keys, writer epoch `job_state` `writer/epoch`) and reused only within one
  writer epoch (`quarantine::move_row` and `resume` increment it).
- **Regression test**: `perfy-store` `view::tests::a_seal_during_the_life_of_a_view_is_not_seen_twice`,
  `view::tests::a_seal_during_the_life_of_a_shared_view_is_not_seen_twice`,
  `shared_open::tests::shared_reads_equal_a_rebuild_of_the_same_snapshot`,
  `shared_open::tests::stage_rows_changed_outside_the_seal_are_rebuilt`,
  `shared_open::tests::the_writer_epoch_moves_at_each_start_and_stage_quarantine`, default tier.
- **Instances**:
  - BC-99 2026-10-05: `StoreView` (one read transaction from `open` to drop); every collector user holds one
    short-lived view per answer.
  - R8-F02 2026-10-06: the shared open block relied on the writer deleting stage rows only through the seal; writer
    epoch added (V5.14).

### BC-100 Integration commit made before the combined tree was gated

- **Class**: a track branch that forked before later commits on main is integrated with a plain `git cherry-pick`,
  which commits at once; the branch's own gate passed on its old base, so a change on main that the branch does not
  know (a new struct field, a renamed function, a new lint) breaks the build on main in a commit no gate checked.
- **Seen in**: M5.15 integration, 2026-10-06: the gallery example (forked at 6bf2b62's base) built `ProcessRow`
  without the `in_run` field that M2c.18 added on main; the next gate failed at clippy.
- **Search**: the integration commits on main since M0 (`git log --format=%s main` against the track branches) and
  the integration instructions given to tracks (conventions.md, AGENTS.md section 5).
- **Prevention**: fast-forward when main has not moved; otherwise `git cherry-pick --no-commit` (or let the track
  rebuild its commits on a new branch from main), run `cargo xtask check` on the combined tree, and commit only on
  exit 0. Struct literals of shared model types in examples and tests are compiled by the gate (`--all-targets`).
- **Regression test**: the gate itself (clippy `--all-targets` compiles every example); a process error, so the
  prevention is the integration rule in conventions.md.
- **Instances**:
  - BC-100 2026-10-06: M5.15 gallery example (fixed by adding `in_run: false`).

### BC-120 Hardware left selected on an error path

- **Class**: a sequence that puts a shared device into a mode or selects a page for its reads (Super I/O
  configuration mode, an EC page register) returns early on a failed call or a fuse, so the release is skipped and
  other tools that use the same registers wait for, or misread, a selection nobody holds.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F04): `pawnio_helper.rs` `detect_superio` (`?` after the enter keys
  skipped the exit key) and `ec_read` (`?` after the page-1 select skipped the release).
- **Search**: `rg -n "Key::Enter|Page::Monitor|SelectMonitorDevice|EcPage" crates`; for every selection call, the
  release on every path after it (an early return with `?`, a fuse or budget check, a panic) and outside any budget
  that could refuse it. The CPU (SMN) and DIMM (SMBus) sequences select nothing of their own.
- **Prevention**: `Session::sequence` checks the budget for a whole sequence before its first call; the release is a
  restoring call (`Session::restore`: only the exit key and the page release, outside the budget) made after the
  sequence's selection part whatever it returned.
- **Regression test**: `pawnio_helper_tests.rs` (default tier, simulated board): a failed call at each step of
  configuration mode and of an EC read still ends with the exit key or the page release; with every budget left in
  the second the fuse never trips between a selection and its release.
- **Instances**:
  - SG5-F04 2026-10-05: `detect_superio` and `ec_read`.

### BC-121 Pass criterion that judges a sample of the evidence

- **Class**: a staged step's pass criterion reads only part of the evidence it was given (the first matching
  event, the rows that happen to be present, the last value of a window, a line matched without its end), so a
  run that failed later, or lacks the very values the step exists to check, passes.
- **Seen in**: SG5 gate, 2026-10-05: `pawnio-running` passed on one verified-start line even if the helper later
  became `Unavailable` or `Disabled`, and its regex was not anchored at the end (SG5-F10); `pawnio-plausible`
  judged only the rows present and only their last value (SG5-F12).
- **Search**: in `scripts/admin/PerfyAdmin.psm1`, every `Add-PerfyStep ... -Ok` whose condition comes from parsed
  output or events (`ConvertFrom-*`, `Get-Perfy*Evidence`, `Get-Perfy*Problem`): does it see every event after the
  one it accepts, every expected item (missing ones fail), every value of the window, and whole lines (`\A...\z`)?
  `scripts/dev/soak-monitor.ps1` judges the samples present per process and has no duration criterion: not an
  instance.
- **Prevention**: the criteria return problem lists over the whole evidence (`Get-PerfyPawnioRunningProblem`,
  `Get-PerfyHelperRunningProblem`); expected items are named, and a missing one is a problem; durations are judged
  by coverage, not by first and last row.
- **Regression test**: `PawnioBatch.Tests.ps1` and `MsiUpgrade.Tests.ps1` (both shells): a failure after the
  verified start, a recovered helper, a trailing text, the event-budget note; `scripts/dev/tests/NetworkWatch.Tests.ps1`
  (an ID seen only in an earlier sample, a reused ID, a 2 h gap, a restart).
- **Instances**:
  - SG5-F10 2026-10-05: `ConvertFrom-PerfyPawnioConsole` and `pawnio-running` (now: verified start with
    SeChangeNotifyPrivilege only, no later `Unavailable`/`Disabled`, `Running` last); `Get-PerfyHelperRunningProblem`
    ignored the newest rmsdk state; both regexes refused the `(<n> earlier state events left out)` suffix.
  - SG5-F12 2026-10-05: `Get-PerfyPawnioPlausibilityProblem` judged only present rows and last values; named rows
    are required and each row's minimum and maximum are checked.
  - SG5-F11 2026-10-05: `Invoke-PerfyMsiUpgradeStep -WithPawnio` judged every helper with the rmsdk role and
    `Get-PerfyRmsdkEvidence` mixed sources; role now comes from the command line, evidence per source.
  - N3-F07R-05 2026-10-19 (SG6D-F08): the no-network watch counted a DNS event only when its PID was in the current
    10 s sample, and judged "24 h" by first-to-last row; now by event time and one gap-free run.

### BC-122 Unattended run ended by the end of its standard input

- **Class**: a console host treats the end of standard input (or a failed read) as a stop command, so a run
  started without an interactive input (a scheduled task through `cmd.exe`, a closed or invalid handle) ends at
  once and produces nothing.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F13): `perfy-broker --console` sent `Quit` on `read_line` returning
  `Ok(0)` or an error; a `--duration-s 4` run with a closed input ended after 164 ms.
- **Search**: `rg -n "stdin\(\)|read_line|lines\(\)" crates` in console hosts; for each, what the end of input
  does in a run the staged flow starts (`perfy-collector --console` `host::watch_stdin` already ignores it).
- **Prevention**: a run bounded by `--duration-s` ignores the end of input; only an unbounded interactive run quits
  on it.
- **Regression test**: `perfy-broker` `tests/console.rs` `a_bounded_run_lasts_its_duration_with_a_closed_input`
  and `host.rs` `the_end_of_input_quits_only_an_unbounded_run` (default tier).
- **Instances**:
  - SG5-F13 2026-10-05: `broker::host::console`.

### BC-123 Unused device capability kept in production code

- **Class**: production code keeps a capability the design does not use (a write-access handle, a public send
  function, an encoder of commands), guarded only by "no caller" and a narrow text scan, so a later change can
  start using it without a review noticing.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F07, SG5-F21): `perfy_win::hid::HidDevice::open` used
  `GENERIC_READ | GENERIC_WRITE`, `HidDevice::write` was public, `perfy_model::board::kraken::Query` built output
  reports, and the SG5-06 scan looked at `cooler.rs` only.
- **Search**: `rg -n "GENERIC_WRITE|GENERIC_ALL|\.write\(true\)|WriteFile|HidD_Set|DeviceIoControl" crates` for
  handles to devices; for each, whether the design writes to that device. Encoders of commands to external
  devices: `rg -n "fn report\(|=> \[0x" crates`. Standing exceptions: `exposure::check` opens the PawnIO device for
  read and write on purpose (it tests whether the open succeeds, no control code); other write opens are Perfy's own
  files (`fsobj`, `outfile`, `capture`, `replay::record`).
- **Prevention**: device handles get the access the design uses (`device::Access`, `HidDevice` read-only); unused
  write paths are removed, not kept for later; the scan covers every production file of the agent and the HID
  layer, and fails when a new agent module is not in its list.
- **Regression test**: `perfy-agent` `cooler::tests::the_agent_and_the_hid_layer_never_write_to_a_device` and
  `perfy-model` `board::tests::cooler::the_cooler_module_has_no_output_encoder` (default tier); hw tests
  `hw_the_kraken_interface_is_found_and_read_passively` and `hw_the_real_source_reads_the_kraken`.
- **Instances**:
  - SG5-F07 and SG5-F21 2026-10-05: the HID layer and the Kraken query encoder.

### BC-124 Untrusted sample time not bounded ahead of the local clock

- **Class**: a component accepts a time stamp from another process (a QPC value in a record) after checking only
  that it does not go back, so a time in the future makes the value look fresh until a later sample replaces it.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F09): the collector's broker client refused board and rmsdk sample times
  that went back, not ones ahead of its clock; the agent path already refused more than 1 s ahead.
- **Search**: `rg -n "qpc <|\.qpc|last_.*qpc|ahead" crates/perfy-collector/src crates/perfy-collect/src` for
  every time read from a pipe, a child process or a file; each needs an upper bound from the local clock. Not
  reviewed: the frame-timing path (`perfy-collect` `frametiming`, SG4-fix track).
- **Prevention**: one bound for every peer, `agent_hub::MAX_QPC_AHEAD` (1 s): `broker_client::latest_sample_qpc` and
  `agent_hub`'s `samples_in` and `cooler_in`.
- **Regression test**: `perfy-collector` `broker_client::tests::a_sample_time_ahead_of_the_collector_clock_is_refused`
  and the agent hub's tests of `MAX_QPC_AHEAD` (default tier).
- **Instances**:
  - SG5-F09 2026-10-05: `broker_client::Stream::accept` (rmsdk samples and PawnIO board samples).

### BC-125 Fatal call error swallowed by a skip-on-error branch

- **Class**: a loop that skips an item whose call failed (`let Ok(..) = .. else { continue }`, `Err(_) => None`)
  also skips an error that should end the work (a call the component may not make, a budget fuse), so the
  control that raised it is silently bypassed for that item.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F16): `pawnio_helper.rs` `detect_dimms` skipped every failed device-type
  read, fatal ones included; `read_dimms` already propagated `e.fatal`.
- **Search**: `rg -n "let Ok\(.*\) = .*call|Err\(_\) =>" crates/perfy-broker/src/broker`; for each, whether the
  error type carries a "stop" class that the branch drops.
- **Prevention**: a skip branch matches `Err(e) if e.fatal => return Err(e)` first.
- **Regression test**: `pawnio_helper::tests::a_fatal_error_in_the_dimm_detection_is_not_swallowed` (default tier).
- **Instances**:
  - SG5-F16 2026-10-05: `detect_dimms`; the broker's other `Err(_)` branches carry no fatal class.

### BC-126 Staged path not run through the production path checks

- **Class**: a staged step places an input where the production component will check its path (a vendor folder,
  modules, a working folder), but the step's own tests never run that check on the staged location, so the one
  staged run fails closed on a rule the location cannot meet.
- **Seen in**: SG5 gate, 2026-10-05 (SG5-F01): the PawnIO batch puts the modules in
  `C:\ProgramData\PerfyAdmin-...\bundle\payload\pawnio`; the helper's ancestor check refused `C:\ProgramData`, whose
  default descriptor lets Users create entries (`(A;CI;DCLCRPCR;;;BU)`). The `-WhatIf` tests never start the helper.
- **Search**: for every staged step, the paths it hands to a production check (`vendor::HeldFile::check_acl`,
  `vendor::verify`, `check_image`, `check_local_dir`); run the same check, read-only, on the staged location's
  existing ancestors in a non-elevated test.
- **Prevention**: a read-only default-tier test per staged location; exceptions in the ancestor rule are exact
  entries on exact folders (`secdesc::FolderPlace`).
- **Regression test**: `pawnio_helper::tests::os_the_staged_modules_folder_ancestors_pass_the_ancestor_check` and
  `os_only_program_data_itself_gets_the_users_entry_exception`;
  `secdesc::tests::the_program_data_users_entry_is_ignored_only_on_program_data`.
- **Instances**:
  - SG5-F01 2026-10-05: the PawnIO batch's modules folder (fixed per DEC-107, option B of decision D2). The probe
    image, `rm_probe.exe`, `msiexec` and the installed broker's modules folder (`C:\Program Files\Perfy\pawnio`)
    were checked and need no exception.

### BC-127 Cleanup deferred to the next start

- **Class**: a resource that outlives its creator (an ETW session, a scheduled task, a temporary file, a named
  object) is cleaned up only on the normal stop path and otherwise only when the next instance happens to recreate
  it, so after a crash it stays (and keeps its system-wide cost or its rights) until a condition that may never
  come.
- **Seen in**: SG4 gate (SG4-F05), 2026-10-05: a `Perfy_PM` ETW session left by a collector crash stayed until the
  next PresentMon start (`--stop_existing_session`), which needs a frame target; without one the session ran until
  a reboot.
- **Search**: every resource created by a child or under a fixed name that outlives the process (`rg -n
  "stop_session|session_name|CreateMutex|schtasks|Register-ScheduledTask|temp_dir|CREATE_NEW" crates scripts
  xtask`); for each, whether the start path removes a leftover of the same name before relying on it. Standing
  exception: the console host's `Perfy_PM_<pid>` leftover is not reclaimed by a later console host (development
  only; stopped at reboot or with `logman stop`).
- **Prevention**: the start path cleans its own fixed names once and logs the result (`FrameTiming::start` stops
  the launcher's session, SG4-F05); names are Perfy's own only (`etw::session_allowed`).
- **Regression test**: `perfy-collect` `hw_presentmon_a_session_left_by_a_crash_is_reclaimed` (hw tier),
  `the_start_stops_its_own_session_once_and_reports_it` (default tier).
- **Instances**:
  - SG4-F05 2026-10-05: the PresentMon supervisor. The staged flow's tasks and staging folders and the test ETW
    sessions (`perfy-test-<pid>-<n>`) are cleaned already.

### BC-128 Read of a file that a live process holds open, with a sharing mode that excludes its writer

- **Class**: a reader opens a file that another process may still hold open for writing or appending (a live log,
  a redirected console output, an msiexec log) with read-only sharing, so Windows refuses the open with a sharing
  violation and the step that needed the evidence fails.
- **Seen in**: combined review 2026-10-06 (R4-F01): `Get-PerfyCollectorLogLine` read the running collector's log
  with `ReadAllLines`; the staged upgrade step would exit 1 before recording the SG4 C4 evidence.
- **Search**: `rg -n "ReadAllLines|ReadAllText|ReadAllBytes|OpenRead|FileShare\]::Read\b|FileShare.Read\b" scripts
  xtask`, and `rg -n "share_mode\(" crates xtask` for Rust opens of files another process writes; for each, whether
  a writer can still hold the file (logs, results, redirected output, databases). Not instances: staged files
  without a writer, `Open-PerfyPathHold` and the `FILE_SHARE_READ` opens in `perfy-win` `vendor.rs` and `fsobj.rs`
  (deliberate holds).
- **Prevention**: `Read-PerfySharedText` (read access, `FileShare.ReadWrite` and `Delete`) for every file a live
  process may hold; Rust's `std::fs::File::open` already shares read, write and delete. A deliberate hold keeps its
  narrow sharing and says so.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): the collector log and another
  file are read while held open for appending or writing.
- **Instances**:
  - R4-F01 2026-10-06: `Get-PerfyCollectorLogLine` (fixed); the msiexec log and the PawnIO batch's console output
    now use `Read-PerfySharedText` too.

### BC-129 Diagnostic written only to an output the service discards

- **Class**: the shared host loop writes a counter, a refusal or a failure only to its console output (`say(out,
  ...)`, the status line), and the service runs the same loop with `out` set to `std::io::sink()`, so a gate or an
  investigation cannot see it.
- **Seen in**: combined review 2026-10-06 (R2-F01): SG4-F07's gone-target and refusal counters reached only the
  status line.
- **Search**: every `say(out, ...)` in `crates/perfy-collector/src/host.rs` and every value in the status line,
  for a matching `log.*` call; every counter or `Note` a provider or supervisor keeps for the host.
- **Prevention**: a diagnostic the service needs goes to the `Logger` (with a bounded rate), the console output
  being a copy; the status line's counters are also logged on change (`host::RefusalLog`).
- **Regression test**: `perfy-collector`
  `host::refusal_tests::the_refusal_counters_are_logged_on_change_at_a_bounded_rate`,
  `host::tests::the_host_logs_to_the_data_directory`; `perfy-collect`
  `frametiming_child::a_gone_target_is_noted_for_the_log`.
- **Instances**:
  - R2-F01 2026-10-06: refusal counters and gone targets (fixed: logged on change at most once a minute).
  - R2-F01 2026-10-06: a suspend not acknowledged within 1.5 s and the stop line's frame counts (fixed).

### BC-130 Safety rule text that differs from the decision

- **Class**: a code comment, test comment, threat-model row, checklist or test plan states a safety rule (what may
  be written to hardware, which decision is pending) that a later decision changed, so a later session could read
  it as permission or verify against the old rule.
- **Seen in**: SG5 gate (SG5-F03) and combined review 2026-10-06 (R1-F03): `pawnio_calls.rs` still called the
  SPD5118 page register "the one write the design allows" after DEC-107.
- **Search**: after each decision that changes a rule, `rg -n -i "<rule keywords>|pending" crates docs scripts`
  (for DEC-107: `page register`, `encoder`, `query command`, `D[1-4] pending`), outside `docs/security/audits/`
  (dated records) and `docs/decisions.md`.
- **Prevention**: a decision commit updates every rule text it changes; rule texts cite the decision ID.
- **Regression test**: none (prose); the search runs at each gate.
- **Instances**:
  - R1-F03 2026-10-06: `pawnio_calls.rs` and `pawnio_helper_tests.rs` rule texts (fixed).
  - R1-F03 2026-10-06: TM-60, SG5-06 and the M9 row of testing.md described the removed Kraken query encoder (fixed).

### BC-131 Exclusion lock taken by only some of the writers it must exclude

- **Class**: an exclusive lock that keeps two writers of one resource apart is taken by some writers only (one
  host kind, the command but not the service), so the others write meanwhile and a documentation sentence ("stop
  the service first") is the only control left.
- **Seen in**: combined review 2026-10-06 (R2-F02): `perfy-collector migrate` and the console host took
  `<data-dir>\perfy.lock`; the service host did not.
- **Search**: every exclusive lock or single-instance object (`rg -n "share_mode\(0\)|capture::lock|CreateMutex|
  FIRST_PIPE_INSTANCE" crates`), and every writer of the resource it guards (`rg -n "Access::ReadWrite" crates`
  for the store): each writer takes the lock.
- **Prevention**: the lock is taken in the code path every writer shares (`host::run_with` for both host kinds).
- **Regression test**: `perfy-collector` `migrate_cmd::tests::a_running_service_host_blocks_the_command`.
- **Instances**:
  - R2-F02 2026-10-06: the service host and `perfy.lock` (fixed: every host holds it).

### BC-132 One message for several causes

- **Class**: one fixed text is shown for an error or a state that has several causes needing different actions, so
  for some of them the text gives advice that cannot help (or blames the wrong side).
- **Seen in**: UI review 2026-10-06 (UIF-14, UIR-06): the protocol-mismatch headline said "restart the UI after the
  upgrade" in both directions; every OS failure to open the pipe read "Collector not running" with no remedy.
- **Search**: every mapping from an error or state to a text in `crates/perfy/src/ui` (`rg -n "fn headline|=> \"|
  note|reason" crates/perfy/src/ui`); for each, whether one text covers causes with different remedies.
- **Prevention**: the error keeps what distinguishes its causes (`SourceError::os_code`, the server's version in
  the refusal) and `SourceError::cause` gives one sentence per cause with its action; the short headline stays true
  for every cause it covers.
- **Regression test**: `perfy` `ui::source::tests::each_mismatch_direction_has_its_own_cause`,
  `windows_error_codes_give_cause_sentences`; `ui_shell` `each_mismatch_direction_has_its_own_banner`,
  `a_missing_collector_shows_not_running_and_the_next_attempt` (default tier); `perfy`
  `settings::tests::each_cause_of_unsaved_preferences_has_its_own_note`, `the_cause_follows_the_store_rule`;
  `ui_compare` `without_advice_the_change_mode_gives_the_cause`.
- **Instances**:
  - UIR-06 2026-10-06: the mismatch headline and the pipe errors (fixed: cause by direction and by Windows error
    code 2, 5, 109, 231, 232).
  - UIR-35 2026-10-06 (M5.124): Settings' save note (fixed: `settings::save_cause` gives one note per cause).
  - UIR-35 2026-10-06 (M5.124): Compare's change mode wrote one text for every advice error (fixed: the error's
    headline and detail).
  - 2026-11-09 (#88, 189 RESTART-TEXT): Sessions wrote "recording was restarted from Settings" for every stored
    start, including the one the host records at start when the settings file was rejected or missing (fixed: that
    start carries the null SID and reads "restarted by the collector: the settings file was rejected or missing, so
    the defaults apply"; a start after a valid file names its last changer). Searched: every constructor of
    `RecordingChange` and `RetentionChange` (`host::recording_record`, `settings_control`) and the Sessions texts of
    both kinds; a history size change is only stored for a reader's request, and a stop recorded again at start
    is always a reader's from Settings.
  - 2026-11-09 (#88, 192 COLLECTOR-RECORDS, review of 189): the last point above was wrong: a stop recorded again
    from a valid file without `changed_by` carries the null SID and still read "stopped from Settings"; and the
    starts stored before 189 carry the service's own account `NT SERVICE\Perfy`, not SYSTEM, so they still named
    Settings (fixed: `recorded_by_collector` covers both SIDs, which `may_change` refuses as readers too, and such a
    stop reads "stopped by the collector").

### BC-133 Action button not disabled while its request is in flight

- **Class**: a button that starts a request or a process stays enabled until the answer arrives, and its outcome
  text is never cleared, so a second click repeats the action (here: a second agent supervisor) and an old note
  contradicts the current state.
- **Seen in**: UI review 2026-10-06 (UIF-26, UIR-17, UIR-18): Sensors & coverage's "Start Perfy agent" stayed
  enabled after a click, and its "Started perfy-agent.exe ..." note stayed after the agent was listed.
- **Search**: every `button(` and `add_enabled(` in `crates/perfy/src/ui` whose click sends a command or starts a
  process; for each, whether it is disabled while its request is pending and whether its note is cleared when the
  outcome is known.
- **Prevention**: the shell owns the pending state of an action used by several pages (`App::start_agent`,
  `App::can_start_agent`: pending until the collector's status lists an agent, or for at most
  `AGENT_START_WAIT_US`); pages enable their buttons from it.
- **Regression test**: `ui_shell` `an_agent_start_waits_for_the_collector_to_list_the_agent` (default tier);
  `ui_sensors` `a_pending_start_disables_the_buttons_until_the_agent_is_listed` and
  `a_start_that_is_never_listed_expires`.
- **Instances**:
  - UIR-18 2026-10-06: the agent start (shell part fixed: `App::start_agent` refuses a second start while pending).
  - UIR-17 2026-10-06: Sensors & coverage's Start buttons now use `App::can_start_agent` and `App::start_agent`
    (fixed).

### BC-135 Display list truncated without accounting for the rest

- **Class**: a list is cut to the first N entries for display (or to a wire cap for a request), and the entries
  past N are neither shown nor counted in the "other" or "n of m" line, so totals and coverage read lower than the
  data.
- **Seen in**: UI review 2026-10-06 (UIF-17, UIF-18): Now's process table showed 8 of 22 received rows and printed
  the "other" bucket alone; History cut its single query at the wire's 64 ids. BC-141 recorded the same class
  (merged here by M5.100).
- **Search**: `rg -n "\.take\(|\.truncate\(|MAX_[A-Z_]+|TOP_N|TOP_ROWS|TOP_PROCESSES" crates`; for each cut of a
  list that is displayed, reported or sent, check that the rest is counted in a visible line or folded into an
  "other" bucket, or that the cap is on the characters of a label.
- **Prevention**: the shown subset and the remainder come from one function (`pages::now::other_count`); a request
  is split at its wire cap per unit the user sees (one query per chart); a cut that cannot be folded says "n of m
  shown"; a chart that draws only the series of its first two units names the others (`history::compose::unit_note`).
- **Regression test**: `crates/perfy/tests/ui_now.rs` `rows_beyond_the_top_eight_count_as_other_processes`
  (kittest, default tier); unit tests
  `pages::now::cards::tests::rows_beyond_the_shown_ones_count_as_other_processes`,
  `pages::history` `eight_charts_of_90_series_get_every_series_in_one_query_each`,
  `a_chart_of_70_series_says_64_are_shown` (kittest) and
  `a_chart_queries_its_first_64_distinct_series_in_chart_order` (default tier);
  `pages::history::compose::tests::a_chart_of_three_units_names_the_series_it_does_not_draw`, `ui_history_views`
  `a_stored_chart_of_three_units_names_the_series_it_does_not_draw_in_both_themes` (failed before the fix: no note).
- **Instances**:
  - UIR-01 2026-10-06: Now's process table (fixed).
  - UIF-18 2026-10-06: History query (fixed: one query per chart, UIR-04; "64 of N series shown").
  - 2026-11-16 (item 291, review of the track): a Measurements chart of more than two units, stored before the
    saturation scores became a unit of their own (D3: a load in percent, a score and PPT with its limit, two units
    until then), drew the series of its first two units only (`chart::drawable`, `chart::chart_axes`); the others kept
    their legend rows and nothing said why their lines were missing, since the picker's refusal runs only when series
    are added (fixed: the chart names them, "A chart takes at most two units: ...; not drawn: ...", from the function
    that words the refusal, `compose::units_past`).
  - Checked on Measurements: the query's 64 ids ("64 of N series shown"), the 10 charts (refused with a message),
    the hover tooltip's five highest values (titled "Highest at"; the legend table lists every value). Open: the
    limiter shares in words (`limiters::lines`) list at most 6 limiters of 0.5 % or more and count neither the others
    nor the shares under 0.5 %, so that the shares listed can add up to less than 100 % (item 296 rewrites these
    lines as one status line).

### BC-136 Result shown against the current inputs instead of the inputs of its request

- **Class**: a page shows a query's answer next to inputs recomputed each frame from the current choices (or the
  live clock), so after a choice changes the answer is labelled with windows, ranges or filters it was not
  computed for.
- **Seen in**: UI review 2026-10-06 (UIF-11): Compare's Windows card was recomputed from the current choices while
  Statistics showed the last reply.
- **Search**: every page state with a `pending` request id and an answer
  (`rg -n "pending|fn accept" crates/perfy/src/ui/pages`); check that what is drawn next to the answer comes from
  the request stored with it, not from the current choices.
- **Prevention**: the request (choices, query, connection) is stored with the pending id and moves with the answer
  (`compare::Sent`); a difference with the current choices is a visible note, not a silent relabel.
- **Regression test**: `crates/perfy/tests/ui_pages_other.rs` `a_compare_result_keeps_the_windows_of_its_request`
  (kittest, dark and light); unit test `pages::compare::tests::a_result_keeps_its_request_and_notes_changed_choices`.
- **Instances**:
  - UIR-05 2026-10-06: Compare's Windows card (fixed).

### BC-137 Content wider than its panel, without wrap or horizontal scroll

- **Class**: a grid or row of unwrapped labels whose width follows its longest text is placed in a vertical-only
  scroll area, so a long value pushes columns past the window's right edge where they cannot be read.
- **Seen in**: UI review 2026-10-06 (UIF-13): the Sources grid of Sensors & coverage cut off `Samples` and the
  metric lists as soon as a source had a reason.
- **Search**: every `Grid::new` and `horizontal(` under `crates/perfy/src/ui` whose cells hold text of unbounded
  length (reasons, details, inventory values, paths); check that the text wraps in a column of fixed width or that
  the area scrolls horizontally.
- **Prevention**: columns of fixed shares of the available width with wrapping cells (`sensors::cell`,
  `settings::row`); long explanations on their own wrapped line; `ScrollArea::horizontal()` only as a fallback.
- **Regression test**: `crates/perfy/tests/ui_sensors.rs` `the_sources_table_fits_the_window`,
  `a_long_inventory_value_fits_the_window` and `the_local_check_lines_fit_the_window`; `ui_pages_other`
  `the_settings_page_fits_the_window_with_a_long_pipe_and_owner`; `ui_history_chart`
  `the_legend_table_of_long_names_fits_the_window_in_both_themes` (kittest, default tier).
- **Instances**:
  - UIR-17 2026-10-06: Sensors' Sources grid and Inventory grid (fixed).
  - M5.104 2026-10-06: Settings' "Units and time" and "Connection" grids (fixed: fixed key column, wrapping value).
  - M5.111 2026-10-06: History legend table (fixed: name cut at 35 % of the width, full name on hover).

### BC-138 Action button left enabled while its request is in flight (duplicate of BC-133)

- **Class**: the same class as BC-133, recorded twice by two parallel tracks on 2026-10-06; its search, prevention,
  tests and instances are under BC-133. The ID is not reused.

### BC-139 Test or gallery fixture that diverges from the product's rule

- **Class**: an in-memory source or synthetic fixture answers in a way the product never does (a tier the store would
  not pick, a value outside the quantity's domain, two fixtures that contradict each other), so tests and review
  images show behaviour users never see and miss what they do see.
- **Seen in**: UI review 2026-10-06 (UIF-63): `TraceSource` answered the raw tier for every range; the synthetic
  frame rate reached -0.1 fps; the gallery BIOS version differed from the advice fixture's.
- **Search**: every in-memory implementation of a product interface (`impl DataSource for`, fixtures under
  `crates/*/src/**/fixture*.rs`, `examples/gallery/`, `tests/common/`) against the design rule it stands for
  (storage.md §11 for queries); every synthetic signal with jitter on a bounded quantity (`jitter(` without
  `clamp(`); values that two fixtures state about one fact (`bios.`, versions, sizes).
- **Prevention**: the fixture uses the product's rule, ported with its constants and a unit test on the documented
  thresholds (`trace::tier_for_span`); bounded synthetic signals are clamped.
- **Regression test**: `perfy` `ui::source::trace::tests::the_tier_follows_the_store_rule`,
  `rollup_columns_carry_the_bucket_mean_as_first_and_last`, `ui::fixture::tests::the_frame_rate_is_never_negative`;
  kittest `ui_shell` `the_gallery_inventory_uses_the_collectors_keys`.
- **Instances**:
  - UIR-20 2026-10-06: `TraceSource` tier, gallery BIOS version and gallery frame rate (fixed).
  - M5.102 2026-10-06: `after_load(60.0).jitter(0.2)` in `crates/perfy/src/ui/fixture.rs` clamped to 0-1 000 fps.
  - UIR-36 2026-10-06: the gallery inventory used keys the collector never writes (fixed: `perfy_collect::inventory`
    keys). Open: `pages/sensors.rs` still labels `cpu.N.{cores,threads}`, `memory.N.capacity`, `gpu.N.driver`
    and `os.*`, which no producer writes.

### BC-140 Deduplication of an unsorted sequence

- **Class**: `dedup` (or `dedup_by`) removes only consecutive repeats, so on a sequence that is not sorted by the
  compared key it keeps repeats apart from each other, and a count or list built from it is wrong.
- **Seen in**: UI review 2026-10-06 (UIF-35), History: the gap causes of a series were listed with `dedup()` in gap
  order and read "no data, sleep, no data, sleep, ...".
- **Search**: `rg -n -B4 "\.dedup(_by(_key)?)?\(" crates xtask` and check that each call follows a sort on the same
  key, or that the sequence is sorted by construction. Known unfixed: `perfy-collector/src/agent_gpu.rs`
  `declared.dedup()` on the agent's GPU list in declaration order; `perfy-model/src/sanitize.rs` profile folders
  sorted by length only (harmless).
- **Prevention**: count or group with a `BTreeMap` or `BTreeSet`; call `dedup` only right after a sort on the same
  key.
- **Regression test**: `perfy` unit test `gap_causes_are_counted_per_cause_in_cause_order`, kittest
  `a_chart_counts_its_gaps_per_cause_on_one_line_in_both_themes` (default tier).
- **Instances**:
  - UIF-35 2026-10-06: History gap causes (fixed: counted per cause in a map, one line per chart, UIR-02).

### BC-141 Subset shown at a cap without counting the rest (duplicate of BC-135)

- **Class**: the same class as BC-135, recorded twice by two parallel tracks on 2026-10-06; its search, prevention,
  tests and instances are under BC-135 (merged by M5.100). The ID is not reused.

### BC-142 Time measured against the newest data instead of the wall clock (duplicate of BC-155)

- **Class**: the same class as BC-155, recorded twice by two parallel tracks on 2026-10-06; its search, prevention,
  tests and instances are under BC-155 (merged by M5.100). The ID is not reused.

### BC-145 System state changed by a step and restored only on its success path

- **Class**: an elevated step changes a machine state for a measurement (a service stopped, a setting switched)
  and restores it with a statement after the reads, so any exception in between skips the restore and leaves the
  machine changed until a reboot or a manual fix.
- **Seen in**: combined review 2026-10-06 (R4-F02): `Invoke-PerfyFrameTimingEvidence` stopped the Perfy service,
  read, then started it; a throwing read left the collector stopped.
- **Search**: `rg -n "Stop-Service|Start-Service|Set-Service|Invoke-PerfySc|SetValue\(|SetAccessControl|
  Set-PerfyGroupMember|\.Stop\(" scripts`; for each change that the step itself undoes, the undo is in a
  `finally` (or a cleanup list run in `finally`) that runs whatever the reads did, and its outcome is recorded. For
  steps that create an account, folder, service or task: `rg -n "Create\('User'|New-PerfyProtectedFolder|
  New-Service|RegisterTaskDefinition" scripts/admin`. The path-ACL change and the DD2 membership are undone by
  their own revert steps, and the staging and state folders are kept on purpose.
- **Prevention**: `Invoke-PerfyServiceStopWindow` (stop, reads as a script block, start in `finally`, restart
  state in the record); the evidence record is attached to the result before the change.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): a read that throws while the
  (absent) test service is stopped is rethrown after the restart, and the record holds `restartAttempted` and
  `restarted`; `-WhatIf` changes nothing. `MsiStep.Tests.ps1` (both shells) for the account rollback.
- **Instances**:
  - R4-F02 2026-10-06: the SG4 C4 service stop (fixed).
  - N4-PS-03 2026-11-01: `New-PerfyStandardTestAccount` threw after creating the account and left it (fixed: the
    failure path deletes again what the call made, records `std-rollback`).

### BC-146 Guard added to one staged step and missing from its sibling

- **Class**: a refusal is added to one of several staged steps that reach the same state (install, upgrade,
  upgrade with PawnIO; the step script's precondition and the module function it calls), as a local condition in
  that step, so a sibling step reaches the refused case without the check.
- **Seen in**: combined review 2026-10-06 (R4-F04): the upgrade step stopped when a product was installed but no
  feature could be read (SG4-F10); the install step treated the empty list as a machine without Perfy.
- **Search**: for each refusal in `scripts/admin/PerfyAdmin.psm1` and `scripts/admin/steps/*.ps1` (`throw` in an
  `Invoke-Perfy*Step` or a precondition `try` block), list the steps that reach the same state and check each one
  runs it; a table of the guards per step script (`Assert-PerfyHost`, `Assert-PerfyStaging`, `Assert-PerfyBundle`,
  the feature, pipe and folder checks) shows the gaps.
- **Prevention**: the rule is one function shared by every step that needs it (`Get-PerfyFeatureReadProblem`,
  `Get-PerfyFeatureDropProblem`), called from the module function and, where a precondition exists, from the
  step script too. Every `Invoke-Perfy*Step` that a step script runs as a batch part stops the batch on an
  exception (a trap that calls `Add-PerfyBatchStop`, N4-W2P-05).
- **Regression test**: `scripts/admin/tests/MsiStep.Tests.ps1` and `MsiUpgrade.Tests.ps1` (both shells): the same
  unreadable-state cases refused by both steps, `-AddFrameTiming` accepted by the upgrade only (R6-F01).
  `ElevatedRunner.Tests.ps1` (both shells) and the parser check of `ProbeBatch.Tests.ps1` for the batch trap.
- **Instances**:
  - R4-F04 2026-10-06: the unreadable-feature rule in the install step (fixed: `Get-PerfyFeatureReadProblem`).
  - R6-F01 2026-10-06: residual with `-AddFrameTiming` over an unreadable state (fixed: `-BrokerNamed`, upgrade
    steps only; the install step points at msi-upgrade).
  - N4-W2P-05 2026-11-01: `Invoke-PerfyElevatedTestStep` lacked the batch-stop trap (fixed: same trap; the four
    other batch parts had it).

### BC-147 Full system listing written to a result file

- **Class**: an elevated step reads a machine-wide list (trace sessions, group members, services, processes) to
  judge one or two entries and writes the whole list into `results\*.json`, which the reader account reads and
  which may hold other vendors' or users' identifiers, against AGENTS.md section 10.
- **Seen in**: combined review 2026-10-06 (R4-F06): the SG4 C4 evidence wrote every ETW session name three times
  where it needs only `Perfy_PM` and `RSXTraceSession`.
- **Search**: in `scripts/admin`, every `$Result.<name> =` or evidence field filled from `Get-CimInstance`,
  `Get-WinEvent`, `Get-ChildItem`, `GetValueNames`, `Get-PerfyGroupMemberSid*` or `Get-PerfyEtwSessionName`
  without a filter to Perfy's own objects; each recorded value is a presence, a count or a difference.
- **Prevention**: the full list stays in memory; the record holds presence (`Get-PerfyEtwSessionPresence`), a
  membership read by SID (`Test-PerfyGroupMember`) or the added and removed names (`Compare-PerfyEtwSessionName`,
  `Compare-PerfyServiceDigest`).
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): the upgrade step's `-WhatIf`
  result holds the presence record and none of the machine's other session names.
- **Instances**:
  - R4-F06 2026-10-06: `etwBefore`, `etwDuring`, `etwAfter` (fixed: presence, plus `etwChanged`).
  - R4-F06 2026-10-06: `logUsers` listed every Performance Log Users member (fixed: `serviceInLogUsers`).

### BC-148 Outcome counted as this call's action without proof that this call caused it

- **Class**: a cleanup or a wait reports an effect ("ended", "removed", "timed out") for an object it finds already
  in the final state, although another cause (the object's own exit, a parent's end, a race with the listing) may
  have produced it; the report then turns a completed run into a failure, or hides which action had an effect.
- **Seen in**: combined review 2026-10-06 (R4-F07): `Stop-PerfyStagedProcess` listed a process ID as "ended" when
  the process was already gone, so a helper exiting by itself made the run "finished with processes left".
- **Search**: in `scripts/admin`, every list or flag of effects (`ended`, `killed`, `removed`, `timedOut`,
  `stopped`, `by`) filled in a `catch` or a "not found" branch; for each, whether this call's own action is shown
  (a tree it ended, a read-back after its change) before the effect is counted. Also `Stop-Process`, `.Kill(` and
  `GetProcessById` in `scripts`. Follow-up recorded: `Stop-PerfyListedProcess` compares the creation time through
  a second open by ID, and the Windows PowerShell 5.1 path of `Stop-PerfyProcessTree` ends descendants by ID.
- **Prevention**: an effect is counted only when this call's action is on the path to it
  (`Stop-PerfyListedProcess`: a gone process counts only when its listed parents lead to a tree this call ended);
  otherwise it is skipped, as a reused process ID is. A process is ended through one kept handle
  (`Stop-PerfyProcessIfSame`, creation time from `Get-PerfyAccountProcess`).
- **Regression test**: `scripts/admin/tests/ProbeBatch.Tests.ps1` (both shells): a listed staged process that is
  gone is not reported alone or outside the ended trees; `AgentRestart.Tests.ps1` (both shells, `parents`);
  `MsiStep.Tests.ps1` (both shells): a process listed with an earlier creation time is not ended.
- **Instances**:
  - R4-F07 2026-10-06: `Stop-PerfyStagedProcess` (fixed: split into `Get-PerfyStagedProcessList` and
    `Stop-PerfyListedProcess`).
  - R9-F04 2026-10-06: `Invoke-PerfyAgentRestartStep` records `how = user` for any agent back after the request
    (documented; it now records the supervisors' parent images, `parents`, as MSI-T14 evidence).
  - N4-PS-07 2026-11-01: `Stop-PerfyAccountProcess` ended processes by bare ID, open to ID reuse (fixed).

### BC-150 A whole range decoded into wide per-sample or per-row values at once

- **Class**: a long-lived buffer or a periodic job holds a whole range (a 4 h block, a day, the live window) as
  decoded values of 24-104 bytes each, or decodes it all before using it, so private bytes grow with the range,
  and the Windows heap keeps part of the freed peak committed.
- **Seen in**: the collector's private bytes, 193-210 MB on the 0.1.113 service (soak monitor M10.6),
  2026-10-05; attribution in [overhead.md](overhead.md#4-memory-v5-private-bytes-2026-10-05).
- **Search**: `rg -n "Vec<ChunkSample>|Vec<ProcTick>|Vec<\(SeriesId, Sample\)>|vec!\[INVALID" crates` and
  `rg -n "\.collect::<Vec<.*>>\(\)|collect::<Result<Vec" crates/perfy-store/src` around reads of `raw_chunk`,
  `proc_block` and `stage`; for each hit, ask how large the range can be and whether the values are kept or only
  passed on.
- **Prevention**: keep long-lived data packed (`open_column.rs`, `open_procs.rs`, the live ring) and walk ranges
  one series, block or segment at a time (`seal::encode_block_from`, `procs::encode_proc_block_from`,
  `proc_query::for_each_sealed`); state the bound in bytes per sample or per row next to the type.
- **Regression test**: `perfy-store`
  `open_block::tests::the_block_holds_about_two_bytes_per_sample_and_releases_sealed_ticks`,
  `open_procs::tests::staged_ticks_cost_a_fraction_of_their_rows`,
  `procs::tests::batched_encoding_decodes_to_the_same_ticks`,
  `shared_open::tests::shared_reads_equal_a_rebuild_of_the_same_snapshot`; `perfy-collector`
  `ipc::ring::tests::a_full_window_holds_about_ten_bytes_per_sample`,
  `ipc::tests::os_pipe_queries_share_one_open_block` (default tier); `bench_tests::slow_bench_shared_open_block`
  (slow tier).
- **Instances**:
  - V5.1 2026-10-05: open-block columns (24 B per sample) and the seal's copy of the block.
  - V5.2, V5.5 2026-10-05: open-block process ticks (104 B per row) and their unpacking at the seal.
  - V5.3 2026-10-05: day compaction decoded every series of a group-day (about 470 MB for 233 series).
  - V5.4 2026-10-05: the live ring (32 B per sample).
  - V5.6 2026-10-05: the daily process aggregates decoded a whole day of ticks.
  - V5.10-V5.12 2026-10-06: each store request rebuilt the open block; pipe requests now share one (`shared_open.rs`).
  - Open (overhead.md 4.7 P2): `aggregate_day` decodes one 4 h process block.

### BC-151 A long-lived vector that keeps the capacity of its peak

- **Class**: `Vec::drain`, `truncate` or `clear` on a buffer that lives for the process keeps its capacity, so
  memory stays at the largest size the buffer ever reached.
- **Seen in**: `OpenBlock::take_front` drained sealed ticks from each column and kept the 4 h capacity for ever,
  2026-10-05 (V5.1).
- **Search**: `rg -n "\.drain\(\.\.|\.truncate\(|\.clear\(\)" crates --glob '!*tests*'` and check, for each buffer
  that outlives a request, whether its size can shrink after a peak.
- **Prevention**: re-pack or `shrink_to_fit` after removing a large part (`PackedColumn::without_front`,
  `OpenProcs::remove_through`, the ticks of `OpenBlock::take_front`).
- **Regression test**: `perfy-store`
  `open_block::tests::the_block_holds_about_two_bytes_per_sample_and_releases_sealed_ticks` and
  `open_procs::tests::staged_ticks_cost_a_fraction_of_their_rows` (default tier).
- **Instances**:
  - V5.1 2026-10-05: open-block columns and ticks.
  - V5.2 2026-10-05: open-block process ticks.

### BC-152 A decode error read as empty data on a path that re-encodes and deletes the source

- **Class**: an in-memory or stored form is decoded with `unwrap_or_default()` (or `.ok()`, `unwrap_or(..)`)
  on a path whose result is re-encoded and committed, after which the source (stage rows, the packed form) is
  deleted. Every walk skips the same data consistently, so the loss leaves no error and no quarantine entry.
- **Seen in**: `OpenProcs` (`open_procs.rs`, `Segment::unpack`), review R5-F01, 2026-10-06: a packed process segment
  that failed to decode read as zero ticks (not reachable with the current codec).
- **Search**: `rg -n "unwrap_or_default\(\)|\.ok\(\)|unwrap_or\(" crates/perfy-store/src crates/perfy-collector/src`
  near `decode`, `unpack` or a `Reader`; for each hit, ask whether the decoded result is re-encoded or
  committed and the source then deleted or replaced. Read-only paths that skip a stored row and keep it (the
  event and inventory reads) are not instances.
- **Prevention**: decoders return `Result`, walks propagate it (`ProcTicks::visit`, `OpenProcs::for_each_in`,
  `OpenBlock::procs`), and a packed form must decode to exactly its recorded count with every byte used.
  A removal that cannot decode what it would cut keeps it whole.
- **Regression test**: `perfy-store` `open_procs::tests::a_segment_that_does_not_decode_fails_every_walk` and
  `writer::proc_tests::a_packed_segment_that_does_not_decode_fails_the_seal_and_keeps_the_stage_rows` (default
  tier).
- **Instances**:
  - CR-R5-F01 2026-10-06: `OpenProcs` packed segments (fixed: seal, daily job and process reads fail instead).

### BC-153 A public function that leaves the shape of its input to its usual caller's validation

- **Class**: a `pub` function applies or encodes parallel data (ticks and per-series samples, series by id)
  and relies on its current caller's validation for alignment, order and uniqueness. Given input that breaks
  the shape, it pads, truncates or duplicates without an error, so the data lands on the wrong ticks or a
  duplicate is dropped later (an `ON CONFLICT DO NOTHING` insert).
- **Seen in**: `OpenBlock::restore` (`open_block.rs`), review R5-F02, 2026-10-06: it padded a short series and
  accepted ticks out of order, relying on `stage::validate` (not reachable through `replay_stage_row`).
- **Search**: `rg -n "pub fn .*(StageGroup|Columns|SeriesId, S\)|&\[ChunkSample\])" crates/perfy-store/src` and
  `rg -n "\.take\([a-z_]+\)\)|extend_unset\(|saturating_sub\(.*len\(\)\)" crates`; for each function, check
  that lengths, order and uniqueness are checked in the function itself, before anything is applied.
- **Prevention**: check the shape where the data is applied or encoded, all or nothing, with an error
  variant (`BlockError::MisalignedSeries`, `BlockError::TicksNotIncreasing`, `SealError::Misaligned`,
  `SealError::SeriesOrder`), even when today's only caller already validated it.
- **Regression test**: `perfy-store` `open_block::tests::restore_refuses_misaligned_series` and
  `seal::tests::series_out_of_order_are_refused` (default tier).
- **Instances**:
  - CR-R5-F02 2026-10-06: `OpenBlock::restore` (fixed) and `seal::encode_block_from`, which encoded a series given
    twice as two chunks (fixed).

### BC-155 Freshness measured against the newest data instead of the clock

- **Class**: an age, a staleness test or a "now" for a time range is taken against the newest sample received
  (the latest tick) instead of the wall clock, so when data stops arriving every value stays "fresh", ages and
  countdowns stop moving, and ranges ending "now" freeze at the last sample.
- **Numbering**: recorded as BC-130 by track S (commit M5.24); renumbered by M5.100. BC-142 (track H1) is the same
  class and points here.
- **Seen in**: UI review 2026-10-06 (UIF-05, UIR-07): `Model::freshness` measured ages against `latest_tick`, the
  disconnected banner showed the delay reported at the failure, and `App::range_end` was `latest_tick + 1 s`.
- **Search**: `rg -n "latest_tick|range_end|retry_in|as_of|now_utc" crates/perfy/src`; for each age, deadline or
  range end ("how old" or "until when"), whether it is measured against the injected clock (`App::clock`,
  `Model::set_now`) and whether the window is redrawn while no data arrives. `latest_tick` only orders data.
- **Prevention**: the shell sets the clock's reading on the model before each frame (`Model::set_now`); ages,
  freshness and the reconnect deadline are measured against it; the window requests a repaint at least every second
  (`app::REPAINT_PERIOD`); ranges ending now end at the clock, at least 1 s after the newest tick so that the newest
  sample stays inside the half-open range (`App::range_end`).
- **Regression test**: `perfy` `ui::model::tests::a_series_goes_stale_when_the_clock_advances_without_frames`,
  `the_reconnect_countdown_follows_the_clock`; `ui_shell` `values_go_stale_when_the_clock_advances_without_frames`,
  `the_reconnect_countdown_moves_with_the_clock`; `ui_now` `now_ages_its_values_on_the_clock`; `ui_history`
  `a_range_ending_now_ends_at_the_clock_not_at_the_newest_sample` (kittests, default tier).
- **Instances**:
  - UIR-07 2026-10-06: `Model::freshness`, the reconnect countdown and `App::range_end` (fixed, track S).
  - UIF-05 2026-10-06: History's page range ended at the newest tick (fixed by UIR-07 and M5.68, track H1).

### BC-156 Placeholder text that outlives its milestone

- **Class**: a user-facing text written for a feature that is not built yet names the milestone that will bring it
  ("arrives in M6b"); when the feature ships in another file, nothing points back to the text, so the window keeps
  saying the feature is missing while it works, and milestone ids reach users who cannot read them.
- **Numbering**: recorded as BC-131 by track S (commit M5.25); renumbered by M5.100.
- **Seen in**: UI review 2026-10-06 (UIF-06, UIF-41, UIR-08): the top bar and Now read "limiter not classified yet
  (M6b)" while `label.*` series arrived; Compare said "PresentMon frame timing arrives with M8" while frame series
  existed; the side bar's disabled entries said "Arrives in M6b".
- **Search**: string literals matching `\bM\d+[a-z]?\b` in `crates/perfy/src` (`rg -n '"[^"]*\bM[0-9]+[a-z]?\b'`),
  and texts such as "arrives", "not yet", "placeholder" next to a feature that exists. The CLI (`src/cli`) has no
  milestone id in its strings.
- **Prevention**: UI texts describe the state ("Not available yet"), never a plan; the unit test below scans every
  string literal under `crates/perfy/src/ui` and `crates/perfy/examples/gallery` (captions of the review images).
- **Regression test**: `perfy` `ui::tests::no_ui_string_names_a_milestone` (default tier; `MILESTONE_IDS_PENDING`
  lists files of parallel tracks until their fix, empty since M5.101); `ui_shell`
  `the_workload_line_shows_the_live_label`, `disabled_pages_say_not_available_yet`; `ui_now`
  `now_shows_the_live_limiter_line`.
- **Instances**:
  - UIR-08 2026-10-06: the top bar's Workload placeholder and the side bar's "Arrives in" hover texts (fixed).
  - M5.101 2026-10-06: Now limiter line (M5.45), Compare frame-time line (M5.43) and the gallery caption (fixed).

### BC-157 Debug formatting reaching the screen

- **Class**: a text shown in the window formats a value with Rust's `Debug` (`{x:?}`), so users read type and
  variant names ("not offered: Elevated", `Some(...)`, quoted strings) instead of a sentence that says what happened
  and what to do.
- **Seen in**: integration cleanup 2026-10-06 (track IC): `ui/local.rs` `SystemLocal::start_agent` returned
  `format!("not offered: {other:?}")`, shown in the Start buttons' note.
- **Search**: `rg -n ':#?\?\}' crates/perfy/src/ui` and, for each hit outside `#[cfg(test)]` code, assertions and
  panics, whether the text can reach a page, a note or a hover text. The CLI's `{a:?}` argument quotes
  (`src/cli`, `src/main.rs`) go to the terminal on purpose.
- **Prevention**: a value shown on screen has a sentence function per variant (`AgentOffer::refusal`) or a
  `Display` written for users; the unit test below scans the window's code.
- **Regression test**: `perfy` `ui::tests::no_ui_code_formats_with_debug` and
  `ui::local::tests::each_refusal_is_a_sentence_without_the_variant_name` (default tier).
- **Instances**:
  - M5.103 2026-10-06: the agent start refusal (fixed: one sentence per `AgentOffer` variant).

### BC-165 Legend entry and plotted item styled from separate sources

- **Class**: a legend entry (an in-plot legend, a swatch in a table) takes its colour or dash from another place
  than the item it names, or several items share one name, so the legend shows a colour the plot does not use, or
  none.
- **Seen in**: UI review 2026-10-06 (UIF-04), History: a series' min-max band and line had the same name; the
  in-plot legend merged them into one entry and removed the entry's colour.
- **Search**: `rg -n "Plot::new|Legend|FilledArea::new|Line::new|swatch|series_colour" crates/perfy/src` and, for
  each plot, whether two of its items can carry one name, and whether its legend rows and its items get their
  colour and dash from one function.
- **Prevention**: one style function per chart feeds both the plot items and the legend rows (`chart::series_style`,
  `chart::legend_rows`); a band is named apart from its line (`ChartSeries::band_name`); History plots have no
  in-plot legend (the legend table, UIR-14); the Now CPU card's CCD swatches use `cpu_view::role_colour`.
- **Regression test**: `perfy` unit tests `a_banded_series_has_the_colour_of_its_legend_row`,
  `role_colours_are_neutral_for_the_package_and_by_number_for_ccds`,
  `the_cpu_lines_take_the_role_colours_in_both_themes`; kittests `the_plot_has_no_legend_of_its_own_in_both_themes`
  (`tests/ui_history_chart.rs`), `ui_now_cpu` `the_ccd_swatches_take_the_history_role_colours_in_both_themes`
  (default tier).
- **Instances**:
  - UIF-04 2026-10-06: History chart (fixed: no in-plot legend, band named apart, one style, UIR-03, track H2).
  - M5.112 2026-10-06: Now CPU card CCD swatches took another colour than the History CPU chart (fixed).

### BC-170 Blocking call without a time limit of its own in a staged step

- **Class**: an elevated step calls something that waits for a state for as long as it takes (Stop-Service and
  Start-Service wait for Stopped or Running while the service is StopPending or StartPending;
  `Process.WaitForExit()` without an argument), so a hung service or process holds the step: the step's own limit,
  its `finally` and its result JSON are never reached, and the one staged run is used up.
- **Seen in**: combined review 2026-10-06 (R6-F02): `Invoke-PerfyServiceStopWindow` stopped the collector with
  `Stop-Service` without `-NoWait`; a collector that stayed StopPending held the step before the restart in
  `finally` (BC-145).
- **Search**: `rg -n "Stop-Service|Start-Service|Restart-Service|Suspend-Service|WaitForStatus|WaitForExit\(\)|\.Wait\(\)|WaitOne\(\)|Wait-Process|Wait-Job|ReadToEnd\(\)" scripts`;
  for each, whether the call returns by itself within a known time, or only after a bounded wait has shown that it
  will. Not handled: the CIM reads (`Get-CimInstance`) carry no `-OperationTimeoutSec`; a hung WMI service would
  hold them.
- **Prevention**: ask and poll: `Stop-Service -NoWait` and `ServiceController.Start()` (Start-Service has no
  `-NoWait`), then a poll with a limit that records the last state; `WaitForExit()` without an argument only once
  `HasExited` is true.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): with a StopPending state and a
  Stop-Service stand-in that waits unless `-NoWait` is given, the stop window ends at its limit, records
  `stopState`, runs the read and the restart attempt; a service reaching Stopped 3 s after the read is started once.
- **Instances**:
  - R6-F02 2026-10-06: `Invoke-PerfyServiceStopWindow` (fixed: `-NoWait`, `ServiceController.Start()`, bounded poll).
  - R6-F02 2026-10-06: `Invoke-PerfyProcess` waited after a tree stop at the time limit (fixed: exit code -1).
  - R7-F01 2026-10-06: the bounded restart asked once and a still-StopPending collector stayed stopped (fixed:
    it polls within twice `-StopSeconds`, retries a refused start, never starts a Running service).

### BC-171 Test seam accepted in an elevated session

- **Class**: a parameter of the admin module that exists for the non-elevated tests (a folder, a service or pipe
  name, a product or feature list, a pin, a process list, a read block) is accepted in an elevated session, so a
  future entry script that passes it changes what an elevated step reads, judges, changes or ends, although the
  step looks as audited.
- **Seen in**: SG5-F23 2026-10-05, R4-F08 and R6-F06 2026-10-06: `-Products`, `-InstalledFeatures`,
  `-PolicyLocation`, `-BrokerPipe`, `-List` of `Stop-PerfyListedProcess`, `-Read` of
  `Invoke-PerfyServiceStopWindow` and function-level `-Folder`, `-Name`, `-Expected`, `-Sha256`, `-MutexName`
  were accepted while elevated.
- **Search**: in `scripts/admin/PerfyAdmin.psm1`, every parameter whose default is a production value
  (`= $script:`, `= (Get-Perfy`, `= @(Get-Perfy`, `[Environment]::`, `WindowsIdentity]::GetCurrent()`) or that the
  synopsis calls a test seam; for each, whether a staged entry script or a production caller passes it, and if not,
  whether the function refuses it when `Test-PerfyElevated` is true before it reads or changes anything. Kept as
  inputs on purpose: seams a production caller passes or that only shape a pure result (for example
  `Get-PerfyInstalledFeature -Products`, `Get-PerfyServiceRuntime -Name`, `Invoke-PerfyMsiInstallStep -Features`).
- **Prevention**: `Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name ...` right after the parameter block for
  seams no production caller passes; a comparison with the production value (`-ne`, `[object]::ReferenceEquals`
  for the pin table) for seams a production caller passes on; a production value that is a read becomes the
  default (`Read-PerfyStoppedServiceEvidence`, `Stop-PerfyListedProcess -Path`) so the seam is only the override.
- **Regression test**: `scripts/admin/tests/ElevatedSeams.Tests.ps1` (both shells): with `Test-PerfyElevated`
  answering yes, each seam is refused and names itself, and production calls without a seam are not refused.
- **Instances**:
  - R6-F06 2026-10-06: 29 functions guarded (also closes SG5-F23 and R4-F08); `Get-PerfyPawnioStageCommand`
    refuses an elevated session entirely.
  - N4-PS-08 2026-11-01: the SG6D-F07 account functions' seams were guarded but had no case in the test (fixed).

### BC-175 Work derived from data redone at every frame

- **Class**: an immediate-mode view recomputes, copies or tessellates at every frame what changes only with new
  data or a resize (aggregates over a whole answer, polygons, one mesh rectangle per cell), so the frame time grows
  with the data instead of with what changed.
- **Seen in**: UI review 2026-10-06 (UIF-61, UIR-38): the History CPU chart computed the band over 32 x 2 048
  columns twice per frame and built its heat strip as 262 144 mesh vertices: 7.2 ms per frame against a 4 ms
  budget.
- **Search**: `rg -n "columns\.iter\(\)|envelopes\.(values|iter)\(\)|Mesh::default|add_colored_rect|PlotPoints::new" crates/perfy/src/ui`
  and, for each hit reached from a draw function, whether its input changes between frames; anything over a whole
  answer or with one shape per cell is derived once per answer (request id) and borrowed.
- **Prevention**: per-answer caches in egui's memory keyed by the answer's request id (`HistoryData::request`):
  `cpu::Derived` and `chart::kept_lines`; lines drawn with `PlotPoints::Borrowed`; dense cell grids drawn as a
  texture (`heat_strip::HistoryImage`), not a mesh.
- **Regression test**: `perfy` unit tests `the_derived_values_are_kept_until_a_new_answer` (default tier) and
  `slow_the_cpu_chart_of_36_series_and_2048_columns_fits_the_frame_budget` (`slow` tier).
- **Instances**:
  - UIR-38 2026-10-06: History CPU chart and ordinary History charts (fixed; 2.5-3.2 ms after).
  - 2026-11-16 (item 293, review of the track): Measurements built the CPU chart of each chart twice per frame (for
    the time column, `column::of`, and in the chart loop), and `cpu::CpuChart::of` read the inventory's CPU facts
    and every CPU series of the catalogue (`Model::cpu_facts`, `Model::vcache_ccd`) before telling an ordinary
    chart from a CPU chart: 63-83 µs per pass over the fixture's 7 default charts (85 series) in a debug build, two
    passes per frame. Fixed: the facts are read once the series are a CPU chart's, and the CPU charts are built once
    per frame for the column and the charts (`column::cpu_charts`): 12.5-14.3 µs per pass, one pass per frame
    (measured with a temporary test timing 300 passes over the page's charts, before and after).
  - Checked: the other readers of the CPU facts read them once per frame where a page needs them (Now's CPU card,
    its lines of absent sources, the power estimate's sources) or once per catalogue (`Model::mark_vcache`).
  - Item 294 2026-11-16: Measurements' estimated wall power chart derived its estimate (`power::derive`) at every
    frame: 9.35 ms per frame over 8 784 hourly columns (a year, "All") and 1.05 ms over 1 024 columns, measured in a
    release build. Fixed: the estimate is kept with what it was derived from, the answer, the range, the supply, the
    inputs and the format (`PowerView::derived`; unit test
    `ui::pages::history::power::tests::the_estimate_is_kept_until_its_answer_or_range_changes`, which fails when
    the estimate is derived at each call). A range that follows live data still derives at every frame, its end
    moving with the clock (at most 720 columns of 120 s for 24 h).
  - Open, found by the same search: Now's Power (estimated) tile derives today's energy (`power::today_energy`, up
    to 720 columns of 120 s) at every frame Now is drawn, and Sessions' energy line (`sessions::energy_line`, up to
    1 024 columns) at every frame a session's detail is drawn: up to about 1 ms per frame each, from the same
    measurement.

### BC-176 Empty label node exposed to AccessKit

- **Class**: a blank grid cell or an optional text drawn as `ui.label("")` adds a Label node without text, which a
  screen reader reads out as a blank and which pads the node tree.
- **Seen in**: UI review follow-up 2026-10-06: `heat_strip::caption` added its text label even when the Now CPU
  card passed an empty text.
- **Search**: `rg -n 'label\(""\)|label\(String::new\(\)\)|Label::new\(""\)' crates/perfy/src`, and every
  function that labels an optional text it receives.
- **Prevention**: blank grid cells are `widgets::empty_cell` (space without a widget); optional texts are left out
  when empty.
- **Regression test**: `perfy` unit test `a_caption_without_text_has_no_empty_label`; kittests `ui_now_cpu`
  `the_expanded_card_has_no_empty_label_in_both_themes` and `ui_history_chart`
  `the_legend_table_of_long_names_fits_the_window_in_both_themes` (default tier).
- **Instances**:
  - M5.113 2026-10-06: `heat_strip::caption`, the History legend header cells and the Now CPU card's tables (fixed).

### BC-185 Component stopped by an upgrade or repair and not started again

- **Class**: an MSI upgrade or repair stops a running Perfy process to replace its files (Restart Manager for user
  processes, ServiceControl for services, the broker for its helpers) and nothing starts it again afterwards, so the
  machine is left without that component until the next sign-in or boot, and later checks blame something else.
- **Seen in**: the staged upgrade 0.1.113 to 0.1.123 (2026-10-06): Restart Manager closed both `perfy-agent`
  processes and none restarted, because `RegisterApplicationRestart` was behind `supervisor::REGISTER_RESTART =
  false` (SG3a D2); the SG4 C4 frame-timing check then blamed the user's 3D app.
- **Search**: every process the package's files back: `rg -n "RegisterApplicationRestart|register_restart|REGISTER_RESTART" crates`;
  `rg -n "ServiceControl" installer/perfy.wxs` (`Start="install"` for each service); the broker's helper start after
  its service start; the user processes in the MSI log's "RESTART MANAGER: Detected that application" lines.
  Standing exceptions: the worker is started by its supervisor, never registered (D2); the install step leaves no
  agent running after a first install until the next sign-in (no check needs it).
- **Prevention**: a user process the package replaces registers for a restart after an update only (Restart
  Manager starts it again with its own arguments); a service has `ServiceControl Start="install"`; a staged upgrade
  checks that each component runs again (service, helper, agent in the reader session) before any check that
  depends on it, and names the missing component in that check. DEC-111: nothing is started from the elevated
  session; the step prints one request to start the agent from the UI, waits up to 300 s and records how it came
  back (`restartManager`, `user`, `none`). The UI (`perfy.exe`) closes cleanly under Restart Manager and is not
  registered for a restart, by decision.
- **Regression test**: `crates/perfy-agent/tests/agent.rs`
  `os_restart_manager_starts_the_supervisor_again_after_closing_it`;
  `scripts/admin/tests/AgentRestart.Tests.ps1` (both shells; seams in `ElevatedSeams.Tests.ps1`).
- **Instances**:
  - BC-185 2026-10-06: the agent's supervisor (fixed: `REGISTER_RESTART` on); collector and broker are services
    with `ServiceControl Start="install" Stop="both"`, checked by `service-running` and `broker-running`.
  - BC-185 2026-10-06: the upgrade step checked nothing of the agent (fixed: `Invoke-PerfyAgentRestartStep`,
    steps `agent-restart` and `agent-connected` before the frame timing; rework per DEC-111).
  - BC-185 2026-10-06 (DEC-111): the UI is not restarted by an upgrade or repair; not a bug by decision.

### BC-190 `$PSScriptRoot` in a `param()` default value

- **Class**: a script computes a parameter default from `$PSScriptRoot`; Windows PowerShell 5.1 leaves it empty there
  when the script runs with `-File`, so the default fails to bind and the script never starts in 5.1 (AGENTS.md
  section 9 requires both shells).
- **Seen in**: `scripts/dev/pawnio-batch-precheck.ps1`, 2026-10-06, when the SG5 condition C6 precheck was run in
  `powershell.exe`: "Cannot bind argument to parameter 'Path' because it is an empty string".
- **Search**: `rg -n '^\s*\[[^]]+\]\s*\$\w+\s*=.*PSScriptRoot' scripts` over every `.ps1` and `.psm1`.
- **Prevention**: defaults that depend on the script's folder are set in the body when the parameter is empty.
- **Regression test**: `scripts/dev/tests/PawnioPrecheck.Tests.ps1` starts the precheck with its defaults in both
  shells.
- **Instances**:
  - BC-190 2026-10-06: `pawnio-batch-precheck.ps1` (fixed: the broker default is set in the body).
  - BC-190 2026-10-06: `scripts/dev/facts/fetch-{dell,hp,lenovo}.ps1` `$OutDir` defaults (fixed).

### BC-191 Side effect before the start check that can refuse

- **Class**: a process creates folders, opens, prunes or writes files (a log target, a cache, a settings file) before
  the identity or elevation check that may refuse its start, so a start that must not run (elevated, another account,
  not a reader) still acts on a user-writable path, possibly with an elevated token.
- **Seen in**: R9 review of the agent restart (R9-F01), 2026-10-06: `perfy-agent` built its logger
  (`create_dir_all(%LOCALAPPDATA%\Perfy\logs)`, a RotatingFile) before `checks::this_process`, and logged the refusal
  through it.
- **Search**: for every `main` and service body with a start check
  (`rg -n "this_process|start_checks|start_then_serve|token_dump" crates`), list what runs before the check:
  `create_dir`, `RotatingFile`, `File::create`, `OpenOptions`, `fs::write`, `attach_`, registry writes, pipe or
  mutex creation; each must come after the check or touch only admin-only objects.
- **Prevention**: the start check runs first; before it the process logs to standard error (or keeps records in
  memory) only. `perfy-agent` `logging::after_check` adds the file target only once the check passed.
- **Regression test**: `perfy-agent` `logging::tests::a_refused_start_creates_no_log_folder`,
  `logging::tests::a_passed_start_logs_to_the_folder` (default tier).
- **Instances**:
  - BC-191 2026-10-06: `perfy-agent` `main` (fixed: `logging::after_check`). The collector, its console host, the
    broker and `perfy.exe` were checked and are not instances.

### BC-192 Process identified by fields its owner can rewrite

- **Class**: a check decides that a process is Perfy's (the agent, a staged broker, a helper) from its command line or
  the image path WMI reports, which come from the process's own memory and which any process of the same account
  can rewrite, instead of a kernel-sourced fact (the NT image name from `NtQuerySystemInformation`, the token owner,
  the parent PID, the creation time).
- **Seen in**: R9 review of the agent restart (R9-F02), 2026-10-06: `Get-PerfyAgentProblem` accepted any collector
  "agent connected" record for a worker PID found by `ExecutablePath` and `CommandLine`; a reader's process could
  make `agent-restart` and `agent-connected` pass (a false MSI-T14 record, no privilege effect).
- **Search**: `rg -n "ExecutablePath|CommandLine|commandLine" scripts`; `rg -n "process_image_name|image_path|cmdline"
  crates`; for each decision about which process is which, list the fields it uses and whether a process of the same
  account can change them, and whether a forged process makes the check pass or only fail. Known and deferred:
  `Stop-PerfyListedProcess` matches System32 cmd.exe wrappers by command line (R6-F04).
- **Prevention**: bind identity decisions to kernel-sourced fields: the image of the collector's "agent connected"
  record (`perfy_win::nt::process_image_name`, checked by `Test-PerfyAgentImage`), the token owner (`GetOwnerSid`),
  the parent PID of a service's child.
- **Regression test**: `scripts/admin/tests/AgentRestart.Tests.ps1` ("connected from another image is not the agent",
  an install folder below another folder, an unknown image, a record without an image; both shells).
- **Instances**:
  - BC-192 2026-10-06: `Get-PerfyAgentProblem` (fixed: the record's image must be `\Device\<one component>` then
    `\Program Files\Perfy\perfy-agent.exe`). Residual: a reader-created copy on a second volume passes the image
    check and only forges a record.

### BC-193 One configured value assumed where the setting is a list

- **Class**: code reads or judges a setting that the product accepts as a list (the readers of
  `HKLM\SOFTWARE\Perfy` `ReaderSid`: a REG_MULTI_SZ of up to 4 user SIDs for the collector and the agent) as if it
  held exactly one value, so a valid configuration with several entries fails a check, or a write or rollback keeps
  only the first entry.
- **Seen in**: R9 review of the agent restart (R9-F03), 2026-10-06: `Get-PerfyAgentSummary` counted every agent
  whose owner was not the step's single `-ReaderSid` as foreign, so a second reader's agent failed `agent-restart`.
- **Search**: `rg -n "ReaderSid|READER_VALUE|READER_SID" scripts crates`; for each read, check whether it takes the
  first entry (`.next()`, `[0]`, a `[string]` cast of the value) or compares one SID with `-ceq`/`==` where the
  setting may list several. Not instances: `Get-PerfyInstalledStateProblem` asserts the installer's own single
  REG_SZ write; `Get-PerfyUpgradeProblem` compares the value as text; a REG_MULTI_SZ with an empty entry inside is
  read up to that entry by every reader (`split_multi_sz`), which only narrows access.
- **Prevention**: read the list (`Get-PerfyInstalledReaderSid`, `checks::is_reader`, `service::readers`) and test
  membership; a check that asserts the installer's own single write says so. The broker journals the whole value as
  `<type>:<hex data>` (`perfy_win::regsetup::read_value`, `regsetup::set_value`); a non-empty `READER_SID` sets
  exactly that reader as one REG_SZ (DEC-113); an upgrade without it keeps the stored value.
- **Regression test**: `scripts/admin/tests/AgentRestart.Tests.ps1` (both shells); `perfy-broker` `setup::jobs`
  tests `configure_rollback_restores_a_multi_reader_list`, `unconfigure_rollback_restores_a_multi_reader_list`,
  `configure_replaces_the_stored_readers_and_its_rollback_restores_them_exactly`,
  `unconfigure_rollback_restores_the_stored_readers_exactly`, `an_upgrade_without_reader_sid_keeps_the_stored_list`,
  `reader_sid_narrows_a_list_to_exactly_that_reader_and_the_rollback_restores_the_list` and
  `reader_sid_leaves_an_identical_single_reader_untouched`.
- **Instances**:
  - BC-193 2026-10-06: `Get-PerfyAgentSummary` and `Invoke-PerfyAgentRestartStep` (fixed: foreign means outside
    `-ReaderSid` and the installed list; `-Readers` is a test seam refused elevated).
  - BC-193 2026-10-06: `setup::jobs::configure` and `unconfigure` journaled only the first entry of a stored list
    (fixed: whole value with its type).

### BC-220 Hand-off documented on one side and never taken on the other

- **Class**: one component publishes a signal for another to consume (a flag, an event, a hook) and documents who
  reads it, but the consumer never calls it, so the feature silently does nothing; tests cover the producer only.
- **Seen in**: UIR-27 work 2026-10-06: UIR-09 made F5 the current page's refresh (`App::take_page_refresh`,
  documented as read by History and Compare), but neither page called it.
- **Search**: for every `pub`/`pub(crate)` take/consume/poll function under `crates/perfy/src`
  (`rg -n 'fn take_|fn consume_' crates/perfy/src`), whether every reader its documentation names calls it
  (`rg -n '<name>\(' crates/perfy/src`). Left on purpose: test hooks (`history_answered`, `advice_answered`,
  `with_clock`, `without_process_message`).
- **Prevention**: a hand-off between tracks lands with a behaviour test on the consumer's side (the key pressed, the
  consumer's effect observed), not only on the producer's.
- **Regression test**: kittests `ui_history_chart` `f5_queries_the_history_charts_again_in_both_themes`,
  `ui_compare` `f5_compares_the_current_choices_in_both_themes`, `ui_shell`
  `the_top_bar_states_the_utc_offset_on_every_page` (default tier).
- **Instances**:
  - UIR-27 2026-10-06: History reads F5 in its range bar (fixed).
  - UIR-42 2026-10-06: `glossary::times_in` was documented as the top bar's UTC-offset mention but only a test
    called it (fixed: `App::top_bar` draws "Time offset").
  - UIR-36 2026-10-06: Compare did not read `take_page_refresh` either (fixed).

### BC-221 Refresh request deduplicated against the answer it should replace

- **Class**: a "Refresh" marks a view dirty, but the request it builds is equal to the one already answered (same
  range, width and kind), and the send path skips requests that are answered or pending, so nothing is sent.
- **Seen in**: UIR-27 work 2026-10-06: History "Refresh" on a chosen span, or on a preset while the clock had not
  moved, sent no query.
- **Search**: every refresh path under `crates/perfy/src/ui` (`rg -n 'Refresh|Check again|take_page_refresh'`) and
  the deduplication of its send path (`rg -n '== round|answered|is_some_and\(\|\(r, _\)\|' crates/perfy/src/ui`).
- **Prevention**: a refresh makes the request differ from the answered one (`query::Round::refresh`, the page's
  refresh count), instead of relying on a range or a clock that moved.
- **Regression test**: kittest `ui_history_chart`
  `refresh_queries_the_charts_again_on_an_unchanged_range_in_both_themes` (default tier).
- **Instances**:
  - UIR-27 2026-10-06: History "Refresh" (fixed).
  - Item 294 2026-11-16: Measurements' estimated wall power chart, whose query is keyed by its columns and was not
    part of the page's rounds (fixed: `PowerView::refreshed`; BC-2964; `ui_power`
    `refresh_asks_the_power_chart_again_on_an_unchanged_range_in_both_themes`).

### BC-222 Texture sized from data beyond the renderer's largest side

- **Class**: an image uploaded as a texture takes its size from the data (query columns, rows) without bounding it
  by the renderer's `max_texture_side`, and egui's `Context::load_texture` panics when it is larger.
- **Seen in**: UIR-38 verification 2026-10-06: the History CPU heat strip (M5.110) uploads one texel per query
  column; a 2 304-pixel plot ended the gallery in a texture-size panic (limit 2048, up to 8 192 columns).
- **Search**: `rg -n 'load_texture|ColorImage::(new|from)' crates` and, for each, where its width and height come
  from. The heat strip is the only texture upload.
- **Prevention**: an image wider than `ctx.input(|i| i.max_texture_side)` merges neighbouring columns into one
  texel (`cpu::Strip::merged_cell`, the highest load); the strip draws the image's columns evenly over the same
  screen range.
- **Regression test**: `perfy` unit test `the_strip_image_fits_the_largest_texture` (default tier); the gallery
  (`examples/gallery`) renders History at 2 560 x 1 440 and 150 %.
- **Instances**:
  - UIR-38 2026-10-06: the History CPU heat strip (fixed).

### BC-225 Number and unit joined by a breaking space

- **Class**: a displayed quantity joins its number and unit with an ordinary space (`format!("{} %", ...)`,
  `format!("{} {symbol}", ...)`), so a narrow cell or a wrapped line can break between "45.3" and "%".
- **Seen in**: UIR-24 (ui-review-2026-10-06.md §3.3), 2026-10-06: `FormatProfile::quantity`, `storage_size` and
  every hand-built unit text of Now.
- **Search**: `rg -n '\{[a-z_]*\} (%|°C|W|V|A|GHz|MHz|GiB|MiB|MB/s|ms|µs|rpm|fps)\b|\{\} \{symbol\}|\{\} \{\}", .*number' crates/perfy/src`
  (and `"{number} {unit}"` forms, now also with `s`, `min` and `h`); each hit that writes a quantity goes through
  `format::with_unit` or `FormatProfile::quantity`. Not changed: terminal output of the CLI (`cli/`), log lines,
  collector strings shown as received ("≥ 2 h"), and accessible names (`Min (15 min)`).
- **Prevention**: `format::with_unit` and `format::UNIT_SPACE` (U+00A0); test literals of quantities use `\u{a0}`.
  `FormatProfile::duration` also joins with U+00A0 (since 2026-10-10).
- **Regression test**: `ui_now` `now_joins_every_number_and_unit_with_a_no_break_space`; `ui_timeline`
  `timeline_and_health_join_every_number_and_unit_with_a_no_break_space`; `ui_history`
  `history_joins_every_number_and_unit_with_a_no_break_space`; `ui_advice`
  `advice_joins_number_and_unit_with_a_no_break_space_in_both_themes`; `ui_compare`
  `limiter_shares_name_their_gpu_and_leave_out_zero_pairs_in_both_themes`; `ui::format::tests::durations_are_compact`
  and the `axis`, `cpu` and `heat_strip` unit tests.
- **Instances**:
  - M5.162 2026-10-06: `FormatProfile::quantity`, `mhz`, `storage_size` and Now's hand-built texts (fixed).
  - UIR-40, UIR-34 2026-10-06: Timeline's confidences, shares and frame rates, health percentages (fixed).
  - M5.210 2026-10-06: History's value marks, cursor value, band range, strip texts, heat strip cell text (fixed).
  - M5.211 2026-10-06: Advice's limiter and state shares, workload hours and frame rates (fixed).
  - 2026-10-10 (glue track): `FormatProfile::duration` (durations are no longer exempt), Advice's `.replace`
    workaround removed, Compare's "Limiter shares" row, `compare::signed` (fixed).
  - 2026-10-10: Now's "label stale (5 s)", the "15 min:" statistics (`now::cards::RING_SPAN`), Processes card
    values, `model::Freshness` states and the Timeline "116 s labelled" (fixed).
  - 2026-10-10: `app.rs` "Next attempt in n s" and the agent start note "after n s" (fixed: `format::with_unit`).

### BC-245 Helper path that sends no record for longer than the broker's heartbeat

- **Class**: a branch of a broker helper's sampling loop (a skipped or empty cycle) sends nothing on the channel,
  so a condition that lasts longer than the supervisor's heartbeat (3 s) is taken for a hung helper: it is killed,
  restarted with backoff and ends as `CrashLoop` instead of showing its real state.
- **Seen in**: CR-R11-F01 2026-10-06: the rmsdk helper skipped samples silently while another holder kept
  `Global\Access_PCI` (DEC-107 D3 B, SG5-F06).
- **Search**: every `continue` and empty match arm of the loops in `crates/perfy-broker/src/broker/*_helper.rs`
  (`rg -n "continue;|=> \{\}" crates/perfy-broker/src/broker/*_helper.rs`), and for each, whether it can repeat for
  longer than `Timings::heartbeat` without a record. Follow-up, not verified: the PawnIO helper's `Cycle::Nothing`
  (a device detected as absent) sends nothing; whether `start` can report `Running` with all three buses absent.
- **Prevention**: a skipped cycle sends a record (a status with its reason, or a contended sample) at least once per
  sampling period; the supervisor re-arms the heartbeat on any status of a verified helper.
- **Regression test**: `perfy-broker`
  `rmsdk_helper::tests::a_pci_mutex_held_for_5_s_is_reported_as_contended_within_the_heartbeat` (virtual time) and
  `supervisor::tests::os_a_pci_mutex_held_for_5_s_is_contended_not_hung` (real helper process; default tier).
- **Instances**:
  - CR-R11-F01 2026-10-06: the rmsdk helper's contended branch (fixed).

### BC-246 Diagnostics written to the standard streams of a detached helper

- **Class**: a helper started with `DETACHED_PROCESS` and no standard handles (`perfy_win::helper::spawn_piped`)
  writes a count or a reason to standard error, where it is lost, while the documents say it is recorded.
- **Seen in**: CR-R11-F02 2026-10-06: the rmsdk helper's skipped-sample count (security-architecture.md §6 said
  "counted on its standard error").
- **Search**: `rg -n "eprintln|stderr|stdout|println" crates/perfy-broker/src/broker/*_helper.rs` and the helper
  entry points. Remaining, recorded and not changed: the PawnIO helper's `close_executors` reports on standard error
  after its loop ended.
- **Prevention**: a helper reports on its channel (status detail) or not at all; standard error is used only before
  the channel exists, where the exit code (`USAGE`) is the only report.
- **Regression test**: `perfy-broker` `rmsdk_helper::tests::the_contended_detail_keeps_its_count_within_the_wire_limit`
  and the BC-245 tests (the count reaches the state event).
- **Instances**:
  - CR-R11-F02 2026-10-06: the rmsdk helper's skipped count, now in the `Contended` status detail (fixed).

### BC-247 User free text in a report through a value with class-based redaction only

- **Class**: a value the user typed (an interface alias, a plan name) reaches a redacted report or export, whose
  redactor removes identifier classes (names, paths, SIDs, UUIDs, MACs) and so keeps any free text that matches none
  of them, such as a person's name or a place.
- **Seen in**: CR-R10-F01 2026-10-06: `net.N.alias` change events in `perfy report` (`"{key}: {old} -> {new}"`
  from `advice_wire::events`).
- **Search**: every inventory key the collector writes (`rg -o 'put\(\s*&?(format!\()?"[a-z_.{}0-9]+'
  crates/perfy-collect/src`) and, for each, whether a user can choose its value; every text that `report.rs` and
  `export.rs` print. Kept on purpose: `power.plan`, the active plan's name (a user can rename it; revisit if a
  report shows a custom name).
- **Prevention**: the client redactor replaces the values of such keys by a class placeholder
  (`Redactor::change_event`, `<interface-alias>`), and `redact::CLASSES` names the class in the report header.
- **Regression test**: `perfy` `cli::redact::tests::interface_alias_values_are_replaced_in_change_events` and
  `tests/report.rs` `identifiers_are_redacted_by_default_and_kept_with_no_redact` (default tier).
- **Instances**:
  - CR-R10-F01 2026-10-06: `net.N.alias` in report change events (fixed).

### BC-248 Change events for facts a release starts to collect

- **Class**: a release that adds an inventory field makes the first snapshot after the upgrade differ from the last
  stored one in every new key, so the change-event list fills with `(absent) -> value` events that record no change
  of the machine.
- **Seen in**: CR-R10-F01 2026-10-06: protocol 3 added `gpu.N.name`, `net.count`, `net.N.entity` and `net.N.alias`.
- **Search**: `rg -n "inventory::diff" crates` (the only event source is `perfy_store::inventory::record`); the count
  keys the collector writes: `rg -n "\.count\"" crates/perfy-collect/src` (all written at 0 when the listing
  succeeds).
- **Prevention**: an indexed key whose field (`net.#.alias`) no key of the previous snapshot had writes no event
  (`perfy_store::inventory::new_field`); an unindexed key that no stored snapshot had writes no event
  (`new_key` against `KeysSeen`, LUI-08, R18-F01), device counts included (DEC-171, LV-02); a key recorded before
  that disappears or comes back keeps its events, and so does the first query error of a family (`*.error`,
  R18-F04); `not_available.*` placeholders never write events (`is_placeholder`).
- **Regression test**: `perfy-store` `inventory::tests::fields_new_to_the_inventory_write_no_event`,
  `keys_new_to_every_snapshot_and_placeholders_write_no_event`, `a_count_recorded_for_the_first_time_sets_its_baseline`,
  `a_count_recorded_then_removed_keeps_its_events` and `the_first_error_of_a_family_writes_its_event`
  (default tier).
- **Instances**:
  - CR-R10-F01 2026-10-06: one event per interface and GPU at the first snapshot after protocol 3 (fixed).
  - LUI-08 2026-10-09: the 0.1.143 upgrade wrote `system.manufacturer` and `system.product` events (fixed).
  - R18-F04 2026-10-10: the LUI-08 rule also hid the first `x3d.error` or `power.error` event (fixed).
  - LV-02 2026-11-03 (DEC-171): the 0.1.798 upgrade wrote `battery.count: (absent) -> 0` (fixed: counts no longer
    exempt from `new_key`; the stored event stays).

### BC-249 Background work of one caller left unbounded after its request timed out

- **Class**: a request answered `Timeout` frees its connection while its pool job keeps running (no SQLite
  interrupt yet), and nothing counts those jobs per caller, so one caller that re-sends a slow request on each of its
  connections can hold every query thread and starve the other requests.
- **Seen in**: CR-R10-F02 2026-10-06: `Timeline` (31 days per minute) had no per-caller bound; only `Explain` had
  a slot.
- **Search**: every `on_pool` call in `crates/perfy-collector/src/ipc/session.rs` and what bounds its cost per
  caller (`rg -n "on_pool" crates/perfy-collector/src/ipc`). Uncapped on purpose: `Catalog`, `Inventory`, `Health`
  (a few rows each); `Processes` answers from memory; `Export` streams through capped `QuerySeries` requests.
- **Prevention**: costly store reads go through `on_pool_capped`, which takes one of `Limits::jobs_per_caller` (2)
  job slots of the caller SID; the slot travels with the job and is released when it ends. The SQLite interrupt
  (ipc.md §6.5) remains the full fix.
- **Regression test**: `perfy-collector` `ipc::tests::a_caller_runs_at_most_two_costly_store_jobs` and
  `os_a_caller_with_two_running_store_jobs_is_answered_unavailable` (default tier).
- **Instances**:
  - CR-R10-F02 2026-10-06: `Timeline`, `Compare`, `QuerySeries`, `QuerySeriesMeans`, `Advice`, `Explain` (capped).

### BC-235 Logical size sent before the scale it was measured in applies

- **Class**: a size or position in points (logical units) is stored under one scale and sent back to the window
  system in the frame that also changes the scale; the backend converts the command with the scale still in
  effect, so the restored window or element is off by the ratio of the two scales.
- **Seen in**: UIR-37 work 2026-10-06 (M5.195 with M5.194): the window size stored at a text size of 130 % was sent
  while egui's zoom was still 1.0 (`Context::set_zoom_factor` applies at the next pass), so the window reopened
  1.3 times smaller.
- **Search**: every `send_viewport_cmd` and `ViewportCommand::(InnerSize|OuterPosition|MinInnerSize|MaxInnerSize)`
  under `crates`, and every value in points written to or read from a file (`ui.toml`) or kept across frames, for
  the scale it was measured in and the scale in effect when it is applied.
- **Prevention**: a stored size or position is applied only once the scale it was measured in is in effect
  (`App::ui` sends the window's place when `ctx.zoom_factor()` equals the stored text size's zoom).
- **Regression test**: kittest `ui_shell` `the_window_size_is_sent_at_the_stored_text_size` (renamed by
  WINDOW-PLACE; one pass per frame).
- **Instances**:
  - UIR-37 2026-10-06: the window's size and position in `App::ui` (fixed).

### BC-230 Text colour chosen against a colour that is not under the text

- **Class**: text drawn inside a filled shape takes black or white from a contrast rule applied to the shape's
  nominal colour, while what lies under the text is something else (a hatch over the background, a translucent
  fill, an outline), so the text vanishes in one theme.
- **Seen in**: UIR-40 gallery check 2026-10-06: the Timeline's limiter lane wrote "Capped (vsync)" in white on the
  light theme, because the colour was picked against the hatch's grey while the segment is mostly the lane's light
  background.
- **Search**: `rg -n 'layout_no_wrap|painter.text\(|\.galley\(' crates/perfy/src` and, for each, what is painted
  under the text and how its colour is chosen; every `gamma_multiply` in `crates/perfy/src/ui` (translucent fills).
  Not changed: the History navigator writes its times in the theme's text colour over the load strip.
- **Prevention**: the colour of text inside a shape comes from one function of the fill kind (`lanes::ink`): the
  higher WCAG ratio for a solid fill, the theme's text colour for a hatch or outline; `ink` and `text_ground` take
  the fill as drawn over the lane (`lanes::shown`); on a hatch a plate of the lane's background is drawn under the
  text (`lanes::text_ground`, M5.236).
- **Regression test**: `ui::lanes` `text_on_a_hatch_takes_the_theme_colour`, `text_on_a_hatch_meets_the_contrast_floor`
  (WCAG 2, 4.5:1 in both themes) and `text_on_a_translucent_fill_meets_the_contrast_floor` (default tier).
- **Instances**:
  - M5.236 2026-10-06: `lanes.rs`, "Capped (vsync)" crossed by hatch lines at 1.05:1 (fixed: plate under the text).
  - UIR-40 2026-10-06: `lanes.rs` (fixed).
  - 2026-10-10 (LUI-31): translucent segment fills were judged by premultiplied channels, white text on light grey
    at about 2:1 (fixed: `lanes::shown`).

### BC-250 Dashed or dotted line drawn over points far outside the plot

- **Class**: a plot line with a dash or dot style is handed every point of its data, also points far outside the
  plot's frame; egui tessellates such a line as one shape per dash or dot along its whole screen-space length, so
  the shape count grows with the distance off-screen, not with the points.
- **Seen in**: UIR-30 2026-10-06: a History chart of 70 series, its left axis fixed to the two-unit grid, drew a
  dotted series with values far off the axis; one frame took more than two minutes. The same holds for any dashed
  line while a new range loads (a 30-day answer in a 1-minute range is 43 200 plot widths long).
- **Search**: `rg -n 'LineStyle::|line_style\(|dashed_line|dotted_line' crates`, and for each, whether its points
  are bounded to the frame.
- **Prevention**: `chart::reachable` keeps, for a dashed or dotted line, the points inside the plot's time range and
  one on each side, with y clamped to one span beyond fixed value bounds; solid lines keep their borrowed points.
  Series of a third unit are not drawn (UIR-D14).
- **Regression test**: `perfy` unit tests `a_dotted_line_far_outside_the_range_makes_few_shapes` (452 070 shapes
  before the fix, under 2 000 after) and `a_styled_line_keeps_the_points_that_reach_the_plot`.
- **Instances**:
  - M5.217 2026-10-06: `chart::add_series` and the live tails of `chart::plot` (fixed; every History chart).

### BC-255 Compiled-in data file parsed once per property-test case

- **Class**: a test helper that a property test calls per case builds a value whose constructor parses a data file
  compiled into the crate; the test's run time then grows with the data file, not with the code under test, and a
  data refresh pushes it past nextest's 120 s timeout.
- **Seen in**: DEC-113 2026-10-06: `PlatformFacts::builtin()` started parsing `data/oem.tsv` (1 932 rows) and the
  `perfy-analyze` advice property tests call it through `eval_case` for each of 7 000 cases: 94 s alone, a timeout
  in the gate.
- **Search**: `rg -n 'PlatformFacts::builtin\(\)|oem::parse\(|include_str!' crates` and, for each call, whether it
  runs per case of `prop::check` or per item of a loop.
- **Prevention**: a property test takes the built-in facts from one `OnceLock` per test binary
  (`builtin_facts()` in `tests/advice.rs`); a single evaluation keeps calling `PlatformFacts::builtin()`.
- **Regression test**: the three advice property tests themselves under nextest's per-test timeout (1.3 s, 0.6 s
  and 0.3 s after the fix).
- **Instances**:
  - 2026-10-06: `eval_case` in `crates/perfy-analyze/tests/advice.rs` (fixed).

### BC-260 Axis label centred on a mark at the plot's edge

- **Class**: an axis label centred on its grid mark is drawn for a mark at, or within half a label of, an end of
  the plot; half of the label falls outside the plot and is cut ("12:0").
- **Seen in**: M5.230 2026-10-06: every History chart of the README screenshot cut its last time label at the right
  edge.
- **Search**: `rg -n 'x_axis_formatter|time_spacer|Align2::CENTER_' crates/perfy/src`, and for each axis whose
  labels are centred on their marks, whether a mark can lie within half a label of either end.
- **Prevention**: `axis::time_grid` gives a labelled mark closer than `EDGE_LABEL_ROOM` (32 points) to either end
  an unlabelled step; the grid line stays.
- **Regression test**: `perfy` unit test `a_mark_at_an_end_of_the_plot_carries_no_label` (default tier).
- **Instances**:
  - M5.230 2026-10-06: `pages/history/axis.rs` (fixed; every History chart).

### BC-261 Line at a fixed axis bound drawn on the plot's frame

- **Class**: a chart's fixed value bounds end exactly at a drawn value; the line at that value lies on the plot's
  frame and cannot be seen, while the legend lists it (a dashed limit in the weak colour is lost entirely).
- **Seen in**: M5.231 2026-10-06: the History CPU temperatures chart listed "HTC limit 95.0 °C" but the bounds
  55-95 °C drew the dashed limit on the top edge of the frame.
- **Search**: `rg -n 'set_plot_bounds_y|fn y_bounds|fn shared_axis|fn temperature_bounds' crates/perfy/src`, and for
  each fixed bound, whether it can equal a drawn value, a limit in particular. Not changed: ratio axes stay at
  0-100 % (UIR-15).
- **Prevention**: `axis::temperature_bounds` ends strictly above the greatest value (the next multiple of 5 °C);
  `axis::shared_axis` ends strictly above it for temperatures on a chart with two units.
- **Regression test**: `perfy` unit test `a_limit_on_a_multiple_of_5_lies_inside_the_temperature_bounds` (default
  tier); `ui_history_chart` `the_temperature_chart_is_bounded_on_multiples_of_5_degrees_in_both_themes`.
- **Instances**:
  - M5.231 2026-10-06: `pages/history/axis.rs` (fixed; temperature charts, single and with two units).

### BC-262 Raw identifier shown as a label

- **Class**: a label falls back to the identifier it names when a display table lacks the entry (a catalogue metric
  without a label, an inventory key inside an event text), so `gpu.util.compute` or `memory.0.configured_speed`
  reaches the screen.
- **Seen in**: M5.232 2026-10-06: the README Now screenshot listed `gpu.util.compute` and `gpu.util.video_codec` as
  GPU rows; the change lists of Compare, Advice and Timeline showed raw inventory keys.
- **Search**: the gallery scan (below) over every scene; `rg -n 'map_or_else\(\|\| (metric|key|name)\.to_owned' crates/perfy/src/ui`
  for fallbacks to an identifier. Shown on purpose: Advice item ids (`GAME.vram`); the CLI report and export keep
  the raw names they document. Not fixed (collector side): the "(M4a)" text (BC-156) and the "->" of
  `advice_wire::events`.
- **Prevention**: `model::METRIC_LABELS` covers the whole catalogue (test); change event texts go through
  `glossary::event_text`, which names every inventory key family with `sensors::inventory_key_name`.
- **Regression test**: `perfy` unit tests `every_catalogue_metric_has_a_label`, `change_events_name_their_inventory_key`
  and `sensors::tests::every_inventory_key_the_collector_writes_is_named_and_grouped`; the gallery example's tests
  (`[[example]] test = true`) `*_shows_no_raw_identifier`, which scan the AccessKit labels and values of every
  gallery scene for three or more dot-separated lower-case words.
- **Instances**:
  - M5.232 2026-10-06: 79 catalogue metrics without a label and the change events of Compare, Advice, Timeline
    (fixed).
  - LUI-29 2026-10-10: `event_text` named only keys with a dot; `bitlocker.*`, `game_mode`, `x3d.*`, `net.*`,
    `not_available.*` had no label (fixed: every key family named and grouped; "->" written "→", since BC-370 "->"
    again, the fonts have no arrow).

### BC-263 Table split into one grid per entity

- **Class**: the rows of one table are laid out as one `egui::Grid` per entity; each grid sizes its columns to its
  own content, so the columns of the second entity do not line up with the first one's.
- **Seen in**: M5.233 2026-10-06: on the README Now screenshot, the second GPU's "15 min min" and "15 min max"
  columns started about 300 points left of the first GPU's.
- **Search**: `rg -n 'Grid::new' crates/perfy/src/ui`, and for each grid inside a loop over entities, whether its
  columns carry the same headings as its neighbours'.
- **Prevention**: `now::cards::group_rows` draws the GPU and storage tables (UIR-26) as one grid per card, each
  entity under its heading row.
- **Regression test**: gallery example test `the_gpu_tables_share_their_columns` (default tier); replaced by
  `each_gpu_block_holds_its_own_columns` when BC-301 gave each entity its own block and column headings.
- **Instances**:
  - M5.233 2026-10-06: the Now GPU and Storage cards (fixed).

### BC-264 Side panel taller than the content beside it

- **Class**: a panel laid out beside a block (`horizontal_top`) grows with its content; the row takes the panel's
  height, so what follows the row starts under the panel and leaves a blank under the shorter block.
- **Seen in**: M5.235 2026-10-06: on the README Timeline screenshot, the Explain trace (520 points of scroll area)
  pushed Episodes, Sessions, Events and Runs about 300 points under the lanes; its monospace lines also wrapped
  inside their parts.
- **Search**: `rg -n 'horizontal_top|columns\(' crates/perfy/src/ui`, and for each, whether one side can grow
  without bound. Growing with content by design: Now cards (`columns`), a History chart beside its legend table.
- **Prevention**: beside the lanes, the Explain panel's trace scrolls in the height the lanes leave (at least 120
  points); trace lines keep no-break spaces inside their parts (`timeline::trace_line_text`).
- **Regression test**: `ui_timeline` `a_long_explain_trace_does_not_push_the_events_down`; `perfy` unit test
  `trace_lines_break_between_their_parts`.
- **Instances**:
  - M5.235 2026-10-06: `pages/timeline.rs` (fixed).

### BC-270 Installer source registered in a user-writable folder

- **Class**: Windows Installer registers the folder a package was opened from as the product's source; a later
  repair or missing-file resolution, which any user can start for a per-machine product, reads that folder as
  SYSTEM. A package opened from `target\`, Downloads or another user-writable folder leaves a source that code
  running as the user can replace or race.
- **Seen in**: M3b.17 2026-10-06, before DEC-114 enabled Install for a double-clicked upgrade (the M3b.16 track
  report).
- **Search**: every place that runs or recommends running a package: `rg -n "msiexec|OpenPackage|double-click"`
  over `scripts/`, `xtask/`, `docs/install.md` and `docs/design/architecture.md` §7; for each, where the package
  lies and whether the run can install (OpenPackage sessions never register a source).
- **Prevention**: staged steps run `msiexec` only from the admin-only staging folder. Decision reversed
  (DEC-115, 2026-10-06): a double-clicked upgrade runs from any folder; M3b.20 removed the type 19 guard
  `PerfyRefuseUserWritableSource` (in place M3b.17 to M3b.20), and the residual risk is accepted as AR12 (threat
  TM-84, architecture.md §7.5: embedded cabinet, complete cached package, no custom action on repair). MSI-T16
  checks that a repair does not need the double-clicked package.
- **Regression test**: `perfy-msi-lint` `rules::tests::a_double_clicked_upgrade_runs_from_any_folder` and
  `every_custom_action_condition_excludes_repair`; the repair rows of `scripts/dev/msi-truth-table.ps1`. Until
  M3b.20: `a_double_clicked_upgrade_runs_only_from_the_admin_only_folder`.
- **Instances**:
  - M3b.17 2026-10-06: `installer/perfy.wxs` (prevented before it shipped).
  - M3b.20 2026-10-06: the guard removed by decision (DEC-115); staged steps and dev scripts unchanged.

### BC-275 A NULL DACL read as an empty access section

- **Class**: code that reads an object's DACL as SDDL text and parses it assumes a DACL is present; an object with
  no DACL at all (a NULL DACL: every principal has full access) reads back as an empty access section, and the
  parser refuses it, so the step throws instead of judging the object.
- **Seen in**: the staged PawnIO batch, 2026-10-06 19:38Z: HWiNFO had created `Global\Access_ISABUS.HTP.Method`,
  `Global\Access_SMBUS.HTP.Method` and `Global\Access_EC` with NULL DACLs; `Get-PerfyMutexState` passed the empty
  text to `ConvertTo-PerfyCanonicalDacl`, which threw before the broker ran.
- **Search**: every SDDL reader in `scripts/admin/PerfyAdmin.psm1` (`ConvertTo-PerfyCanonicalDacl`, `Get-PerfyDaclAce`
  and its users `Get-PerfyDaclWriter` and `ConvertTo-PerfyNoUserWriteSddl`, `$script:DaclPattern`,
  `Get-PerfyExplicitDacl`, `Compare-PerfyDacl`) and the Rust descriptor checks in `crates/perfy-win/src/secdesc.rs`.
  `Get-PerfyDaclAce` throws on a NULL DACL (fails closed); `secdesc` reports `AclProblem::NullDacl`, with a test.
- **Prevention**: `ConvertTo-PerfyCanonicalDacl` returns `D:NO_ACCESS_CONTROL` for an empty access section (a value
  that never equals a design DACL) and recognises a NULL DACL on the parsed descriptor (`DiscretionaryAcl` null),
  before any pattern; judgement code compares, it does not parse again.
- **Regression test**: `scripts/admin/tests/PawnioBatch.Tests.ps1` (an empty access section, the explicit
  `D:NO_ACCESS_CONTROL` forms, and pre-existing NULL-DACL mutexes accepted by `Get-PerfyPawnioMutexProblem`). .NET
  cannot create a NULL-DACL mutex, so the end-to-end check is the next staged batch next to HWiNFO.
- **Instances**:
  - BC-275 2026-10-06: `ConvertTo-PerfyCanonicalDacl` (fixed).
  - CR-R16-F02 2026-10-07: the explicit `D:NO_ACCESS_CONTROL` form gave `D:_ACCESS_CONTROL` (fixed).

### BC-276 A sensor register table borrowed from a reference without its variant's and board's corrections

- **Class**: a register table (registers, divider factors, input names) is taken from a reference's generic chip
  layout, while the reference applies part of the factors at chip level and corrects names, factors and registers
  per chip variant and per board; the borrowed table then decodes the wrong registers or scales, and copies of its
  names elsewhere drift from it.
- **Seen in**: the staged PawnIO batch of 2026-10-06 19:48Z on the development board next to HWiNFO: +3.3 V read 6.664 V, Vcore
  2.596 V, VTT 4.088 V, VBAT 6.264 V; Vcore and VTT named the SoC and VREF rails; SYS_FAN1-6 read 0 at the wrong
  registers. Names were copied in `board.rs`, the UI (`SUPERIO_*`) and `PerfyAdmin.psm1`.
- **Search**: `rg -n "nct6687::MSI|SUPERIO_|PawnioValueLabels|0x14[0-9A-E]|0x16[0-7]|ccd_offset|STATUS_HEADERS"`
  over `crates/`, `scripts/` and `docs/`; for each decoder table, whether each register, factor and name was
  checked on this machine against an independent reading (BIOS monitor or HWiNFO) or a standard, and whether a
  copy of it exists elsewhere. Checked: `zen_thermal::ccd_offset`, `spd5118` (JEDEC JESD300-5), `kraken::status`
  (measured 2026-10-05); no other Super I/O chip is supported.
- **Prevention**: one table per board profile with register, factor, name and duty in one row (`nct6687::Fan`
  ties a duty to its header); an input without a checked name stays unnamed; the UI reads the names from the
  profile; `PawnioBatch.Tests.ps1` compares the module's labels with the `board.rs` table; the batch plausibility
  finds its rows by name; new inputs are appended so entity numbers keep their meaning.
- **Regression test**: `perfy-model` `board::tests::nct::the_msi800_batch_image_decodes_to_the_hwinfo_values` and
  `the_msi800_batch_decode_is_golden`; `scripts/admin/tests/PawnioBatch.Tests.ps1` (labels equal the `board.rs`
  names); `perfy` unit test `chip_entities_get_board_names`.
- **Instances**:
  - BC-276 2026-10-06: `board.rs` `nct6687::MSI`, the `ui/model.rs` name copy, `PerfyAdmin.psm1` labels and
    `Get-PerfyPawnioPlausibilityProblem`, the UI fixture (fixed).

### BC-280 A second system-wide snapshot in the same tick

- **Class**: a component takes its own expensive system-wide query (NtQuerySystemInformation class 5: every
  process and thread, about 5 ms here) on every tick although another provider takes the same query in the same
  tick, so the collector pays for it twice.
- **Seen in**: the SG4 C4 evidence, 2026-10-06 (0.1.134: the collector at 20.4 ms/s during a 76 fps
  capture); the SG4-F02 target check took a class-5 snapshot at every handover of frame rows, about 5.4 ms/s
  (docs/dev/overhead.md §5.2).
- **Search**: `rg -n "ProcessReader::new|nt::processes\(|query_raw\(|query_into\(" crates` and every caller's
  cadence. Known callers (2026-10-06): the process provider (the tick's snapshot), the frame check's start check
  (before each PresentMon start only), `perfy-collector` `frametiming::console_capture` (once, at start),
  `perfy-agent` `sources::foreground_now` (only when the foreground PID changes; another process).
- **Prevention**: a consumer that needs the tick's process view uses the process provider's snapshot of the same
  tick (as the frame check does with `frametiming::check::{watch, record}`, rows confirmed only up to the
  snapshot's QPC time) and takes its own only when there is none.
- **Regression test**: `check::tests::os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own`,
  `ingest_tests::rows_read_after_the_confirming_snapshot_wait_for_the_next_handover`; cost:
  `slow_frame_ingestion_cpu_per_simulated_second` and `slow_frame_capture_cpu_at_real_pace` (perfy-collect, slow).
- **Instances**:
  - 2c90fde 2026-10-06: the frame target check at every handover (fixed, V5.17).

### BC-281 One blocking read and thread wake per streamed record

- **Class**: a reader thread of a child's output stream reads as soon as any byte is there, so a writer that
  flushes each record on its own (PresentMon, one row per frame) costs one `ReadFile` and one wake per record
  (about 9 µs here), which grows with the record rate instead of staying bounded.
- **Seen in**: the frame capture, 2026-10-06: about 4.2 ms/s at 500 fps after BC-280 was fixed
  (docs/dev/overhead.md §5.3).
- **Search**: every reader loop over a pipe or channel (`rg -n "\.read\(&mut buf|read_exact\(|PipeReader|RecordReader" crates`)
  and the record rate of its writer. Not instances: PresentMon's error reader, the helper channels (a few records
  per second), the IPC and agent pipes (about one message per second per client).
- **Prevention**: a reader of a stream with a high record rate waits a short pause after a read that did not fill
  its buffer (and reads again at once after a full one), with a pipe large enough for the records of a pause, so
  the wake rate is bounded by the pause, not by the writer.
- **Regression test**: `ingest_tests::a_short_read_waits_the_pause_and_a_full_one_does_not`, `perfy-win`
  `helper::tests::the_output_pipe_holds_a_batch_without_a_reader`; cost: `slow_frame_capture_cpu_at_real_pace`.
- **Instances**:
  - deffea5 2026-10-06: the PresentMon output reader (fixed, V5.18).

### BC-282 Check and handover under two acquisitions of the shared state

- **Class**: a handover decides what to check under one acquisition of a shared lock, checks without it, then
  hands data over under a second acquisition, so data that another thread added or replaced in between is handed
  over on a check that was not about it.
- **Seen in**: review of V5.17 (2c90fde) before integration, 2026-10-06: `FrameTiming::take` confirmed the rows'
  target, then took the rows read before the confirming snapshot; rows of a child started for another target in
  between were handed over on the previous target's check. A `watch` of the same PID also kept the earlier sighting.
- **Search**: every function in `crates/perfy-collect/src/frametiming/` and `crates/perfy-collector/src/analytics.rs`
  that locks shared capture state, releases it for a check or a call, and locks it again
  (`rg -n "lock\(&self.shared\)|lock\(shared\)|lock\(&s\)" crates/perfy-collect/src/frametiming`). Not instances:
  the supervisor's `step` (a target change stops the child at the next poll and its rows are handed over for the
  target they were read for, `rows_of`); `check::record` (one acquisition).
- **Prevention**: the second acquisition re-reads what the check was about (`rows_of` equal to the checked
  target) and hands over nothing otherwise; when nothing was pending, nothing is handed over; `watch` always
  forgets the earlier sighting.
- **Regression test**: `ingest_tests::rows_of_a_new_target_are_not_handed_over_on_the_previous_targets_check`,
  `check::tests::os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own`.
- **Instances**:
  - V5.21 2026-10-06: `FrameTiming::take` and `check::watch` (fixed before integration).

### BC-285 A shown version taken from the crate version instead of the package's

- **Class**: a binary shows or sends the version of its Cargo crate (`env!("CARGO_PKG_VERSION")`, the workspace
  version that never changes), while the package that installed it carries its own product version; every package
  then reports the same version, and the IPC build id cannot tell two packages apart.
- **Seen in**: 2026-10-06: with 0.1.134, the About page,
  `--version` and the report header showed 0.1.0; SG2 finding B1-F08 had noted that the build id was the workspace version only.
- **Search**: `rg -n 'CARGO_PKG_VERSION|BUILD_ID' crates xtask scripts`, and the version texts of `--version`,
  start logs, diagnostics and reports. Not changed: `perfy-probe`, `xtask` `dev_version`, `broker/server_tests.rs`.
- **Prevention**: one definition, `perfy_model::build` (`PRODUCT_VERSION`, `COMMIT`, `BUILD_ID`,
  `version_text()`), filled by `cargo xtask msi` through `PERFY_PRODUCT_VERSION` and `PERFY_BUILD_COMMIT` on the
  release build's command only; malformed values fail the compilation; `perfy_wire::BUILD_ID` re-exports it.
- **Regression test**: `xtask` `msi::tests::the_release_build_is_stamped_with_the_version_and_the_commit`;
  `perfy-model` `build::tests`; the `--version` tests of the four binaries and the About test compare with
  `version_text()`.
- **Instances**:
  - BC-285 2026-10-06: version texts of `perfy`, `perfy-collector`, `perfy-agent`, `perfy-broker` and
    `perfy_wire::BUILD_ID` (fixed).

### BC-286 An unconnected sensor input shown as a reading

- **Class**: a chip reports every input it has, connected or not; an unconnected input reads a constant 0, and a
  page that shows every input shows it as a measurement (`0.0 °C`), which reads as a fault or a cold sensor.
- **Seen in**: Now's board card showed `0.0 °C` for the NCT6687D-R temperatures 4-10 of the development board, which HWiNFO does
  not list (2026-10-06).
- **Search**: the pages and reports that list every series of a domain (`by_domain`, `domain_rows_where`,
  `series.values()`), and the consumers of `board.temp` and `board.voltage` (`rg -n 'board\.(temp|voltage)'`).
  Not changed: GPU fans and the Kraken's fans (0 rpm is a normal zero-speed mode).
- **Prevention**: `Model::is_unconnected`: a Super I/O input without a name in the board profile that read exactly
  0 over its whole 15-minute ring is not shown; a named input that reads 0 (a stopped fan) keeps its row. A named
  fan header at 0 rpm over at least a minute of its ring reads "no fan detected" in the weak colour, with the
  reading in its hover text (`Model::is_empty_fan_header`). The UI fixture holds two such inputs and a stopped fan.
- **Regression test**: `perfy` `ui_now` `unconnected_board_inputs_are_hidden_and_a_stopped_fan_is_shown`,
  `an_empty_fan_header_says_no_fan_is_detected`; `ui_components`
  `unconnected_board_inputs_are_hidden_and_unnamed_ones_collapsed`.
- **Instances**:
  - BC-286 2026-10-06: Now's board card, temperatures and voltages (fixed, in `domain_rows_where`).
  - 2026-10-10 (LUI-22): the unconnected CPU_FAN1 header read "0 rpm" beside "Duty 100.0 %" (fixed: "no fan
    detected").
  - 2026-10-15 (LC-02): the Components page showed unconnected "Board temp4" to "temp15" and "vin13" (fixed:
    `components::shown` uses `Model::is_unconnected`; unnamed inputs collapsed).

### BC-287 A caveat that outlives the check it waits for

- **Class**: a UI or report text says a value is unverified until some check is done; the check is done (and
  recorded in the design documents) but the text is fixed, so it keeps casting doubt on checked values, and it
  cannot tell a checked case from an unchecked one.
- **Seen in**: Now's board note said "unverified until compared with the BIOS monitor" after the board's profile
  had been compared with HWiNFO (BC-276, sensors.md §10.1), 2026-10-06.
- **Search**: `rg -n 'unverified|not verified|until compared|probable' crates/perfy/src crates/perfy-analyze/src`
  for user-facing strings, and whether each depends on recorded data or is fixed. Not changed: the advice note on
  slot locator forms (`advice/slots.rs`, conditional on `measured`).
- **Prevention**: the note is chosen from data next to the profile (`nct6687::MSI_CHECKED`, by MS code of the
  inventory's `board.product`): checked boards say so, other boards keep the caveat.
- **Regression test**: `perfy` `ui_now` `the_board_note_says_checked_on_a_checked_board` and
  `the_board_note_keeps_unverified_on_other_boards`.
- **Instances**:
  - BC-287 2026-10-06: Now's board note (fixed).

### BC-290 A start cycle and the first regular cycle in one rate-limit window

- **Class**: a loop under a per-window call budget runs a full cycle at its start (or restart) to detect its
  devices, discards the values and then schedules its regular cycle at once, so the same window holds two cycles
  (three after a restart that follows a regular cycle), and the budget's margin is half of what one cycle leaves.
- **Seen in**: R16-F01, 2026-10-07: the PawnIO helper's `start` read every bus, then `sample_loop` set every
  `due` to `now`; with the board's 82-register read list, a Resume just after a Super I/O cycle tripped the
  2000-call fuse (simulated) and the helper exited `Unavailable`.
- **Search**: every loop with a call budget or a minimum period that also reads at its start or on `Resume`
  (`rg -n "fn start|Command::Resume|MIN_PERIOD|_PERIOD|MAX_CALLS" crates/perfy-broker/src/broker`). Not an
  instance: `rmsdk_helper` (its `start` reads nothing, and a `Resume` waits a full period).
- **Prevention**: after a start or a restart, each bus's next cycle is one period later; a restart waits until
  the budget second that holds calls has ended; a margin test runs the real loop with the largest read list at
  every busy level and checks the busiest budget second against the fuse.
- **Regression test**: `perfy-broker` `pawnio_helper::tests::start_and_resume_read_the_super_io_once_per_budget_second`,
  `a_busy_controller_at_start_and_resume_stays_within_the_budget` and
  `the_busiest_budget_second_keeps_a_margin_below_the_fuse` (445 calls idle, 1675 at fifteen busy polls, of 2000).
- **Instances**:
  - CR-R16-F01 2026-10-07: `pawnio_helper` `start` and `sample_loop` (fixed).

### BC-291 A confirmation that stands in for a check, constructible outside its crate

- **Class**: a value that replaces a security check (a sighting that confirms a process instance in place of a
  snapshot of the check's own) has public fields and public functions to record it, so any code that links the
  crate can make one up and the check passes on data that no snapshot showed.
- **Seen in**: R15-F01, 2026-10-07: `perfy_collect::frametiming::check` exposed `Sighting` with public fields and
  `watch`, `unwatch`, `watched`, `record`, `sighting`, `sight` and `check_sighting` as `pub` (no caller abused it).
- **Search**: process-wide state that a check reads (`rg -n "^static|^pub static" crates/*/src`) and the
  visibility of its setters. Not instances: `perfy_collect::runs` `ROOTS` (opened after the IPC handler checks the
  client process; it only labels run membership); the other statics are counters, a panic text and service state.
- **Prevention**: such a value has private fields and one constructor that reads the evidence itself (`sight`
  from a snapshot); its setters are crate-private; a record dated after now is dropped; a `compile_fail` doctest
  fails when the setter becomes public again.
- **Regression test**: `perfy-collect` doctest in `frametiming/check.rs` (`compile_fail,E0603` on
  `perfy_collect::frametiming::check::record`) and
  `check::tests::os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own`.
- **Instances**:
  - CR-R15-F01 2026-10-07: `frametiming::check` sighting API (fixed).

### BC-292 A free-text identifier collected on every machine for one vendor's use

- **Class**: the inventory stores a free-text field that one rule needs on one kind of machine on every machine,
  where its content is not defined (an integrator may write a per-unit order number), so exports and the Sensors
  page carry it without a use, and the redactor does not cover it because it is not an identifier class.
- **Seen in**: R14-F03, 2026-10-07: SMBIOS type 1 SKU (`system.sku`) was stored on every machine; only the Dell
  catalog key uses it.
- **Search**: every key `smbios_items` and the other inventory sources put (`rg -n "facts.put\(" crates/perfy-collect/src`)
  against its readers in `perfy-analyze` and `perfy`. Not instances: `system.product`, `board.product` and
  `memory.<i>.part_number` (model names read by rules D1, D9, D10); serial numbers and UUIDs are never read
  (existing test).
- **Prevention**: a key that one vendor's rule needs is stored only when the manufacturer is that vendor
  (`OemVendor::of_manufacturer`).
- **Regression test**: `perfy-collect` `platform::tests::the_system_sku_is_kept_only_on_a_dell_system` and
  `the_oem_system_keys_come_from_smbios_type_1_without_serial_or_uuid`.
- **Instances**:
  - CR-R14-F03 2026-10-07: `system.sku` (fixed).

### BC-293 A consumer that polls the latest value of a sequence it must report in full

- **Class**: a reader that must see every state of a sequence (a log of status changes that a check parses) reads
  the publisher's current value at an interval, so a state that the next one replaces within one interval is never
  seen; the result depends on how long the publisher takes between the two states.
- **Seen in**: staged PawnIO batch of 2026-10-09 (R4-F10 of the combined review of 2026-10-06): the broker's console
  host printed `hub.current(source)` every 100 ms; the supervisor publishes the helper's devices line and then
  `Running`, so the line was not printed and `pawnio-devices` failed with an empty detail.
- **Search**: readers of a "current" or "latest" accessor in a loop (`rg -n "\.current\(|latest\(" crates --glob
  "!*tests*"`) and loops that compare a polled value with the last one printed (`rg -n "!= \*last|!= last"
  crates`). Not instances: `perfy-collector` `broker_client` (one event per record), the UI's source status (latest
  only); `hub.current` in supervisor tests (BC-98 covers waits on a transient detail).
- **Prevention**: a reader that must report every state takes the publisher's subscription (the hub's queue), not
  its current value; a dropped subscription is renewed with the current values, printed once.
- **Regression test**: `perfy-broker` `host::tests::every_published_status_is_printed_in_order`,
  `a_dropped_subscription_is_renewed_with_the_current_status` and
  `supervisor::pawnio_tests::the_console_prints_the_devices_line_after_the_settle_and_after_a_resume`.
- **Instances**:
  - 2026-10-09: `perfy-broker` `host::console` (fixed).

### BC-294 An elevated entry point whose only elevation check is a later failure

- **Class**: code meant to run elevated does not test elevation first, so in a standard window it runs until the
  first operation that needs the rights and fails there with an unrelated system message, after earlier lines
  already ran; the user cannot tell the cause from the message.
- **Seen in**: 2026-10-09: the bootstrap printed by `cargo xtask stage` (`xtask/src/stage.rs`), pasted into a
  non-elevated window, failed at the staging-folder creation with "This security ID may not be assigned as the
  owner".
- **Search**: code that sets an owner, writes under `%ProgramData%` or Program Files, creates services, tasks or
  global objects, or starts staged binaries: the bootstrap, `scripts/admin/steps/*.ps1`, `scripts/dev/*.ps1` and
  the elevated test crate. Not instances: every step script carries `#Requires -RunAsAdministrator`;
  `scripts/admin/reader-sid.ps1` and `scripts/dev` run non-elevated by design; `perfy-elevated-tests` runs only
  from the staged runner.
- **Prevention**: the first statement after the host check tests the Administrators role and throws a message that
  names the fix and that nothing was run.
- **Regression test**: `xtask` `stage::tests::bootstrap_refuses_a_window_that_is_not_elevated`.
- **Instances**:
  - 2026-10-09: the `cargo xtask stage` bootstrap (fixed).

### BC-305 Content wider than the column or page it is laid out in

- **Class**: a row of fixed columns (`ui.columns`, a chart beside its table) or a single-line row gives each part a
  width its content does not fit (grids and single-line rows do not wrap); egui lets the content run on, so it is
  drawn over the next column, or it widens the page's vertical scroll area past the window and every full-width
  widget with it.
- **Seen in**: 2026-10-09, observed in use on 0.1.143 (2 columns overlapped at a specific width): Now's
  GPU card table ran into the CPU card's column, History's legend table ran past the window, the CPU heat strip's
  caption widened the page, and Sensors' source identifier covered the name.
- **Search**: `rg -n 'columns\(|horizontal_top|horizontal\(' crates/perfy/src/ui`, and for each, whether a part
  can be wider than the width it is given; `cargo nextest run -p perfy --profile slow --test ui_widths` sweeps
  every page from 900 to 2 560 points. Also every `painter.text` and `allocate_exact_size(` with a width it must
  fit (the sweep does not see painted text) and the 17 `egui::Grid`s for a cell without a bound. Standing gaps: at
  the 640-point minimum window Now still runs up to 20 points past it.
- **Prevention**: Now takes its number of columns from the page width alone (`now::per_row`, DEC-178; BC-2912); a
  card wider than its column takes its narrow form (`widgets::WideForm`) and is clipped at the column's edge.
  History keeps for each legend table the widest width it was measured at and puts the table under its chart when
  the chart would get less than 760 points (`history::table_beside`), in a compact form (`history::legend::form`)
  when narrow. Captions after other widgets go in `horizontal_wrapped` rows; Timeline lane names stand in their own
  column and are elided (`lanes::elide`); Compare's grid shares the page width by what texts ask
  (`widgets::fit_columns`, `widgets::wrapped_cell`); Now's two process tables stand side by side only when both fit
  (`ProcessWidths::table`); the heat strip wraps its groups; the minimum window is sent again once a text size
  applies (`ui::min_window_size`).
- **Regression test**: `ui_widths` `nothing_overlaps_around_the_layout_breakpoints` and `..._at_150_percent`,
  `now_fits_narrow_windows`, `every_page_fits_the_narrowest_window_in_the_dark_theme` and `..._light_theme`, the
  `slow_` sweeps (including `slow_every_page_fits_narrow_windows_at_any_width`); checks in
  `tests/common/layout.rs`; `ui_now_cpu` `the_ccd_table_fits_its_card`; `ui_now_columns`; `ui_now`
  `the_two_process_tables_never_touch_in_both_themes`, `a_long_hashed_image_name_has_one_ellipsis_in_both_themes`;
  `ui_timeline` `a_long_lane_name_is_elided_left_of_the_lanes_in_both_themes`; `ui_compare`
  `the_result_table_fits_the_window_at_1024_and_1600_px_in_both_themes`; `ui_cpu_families`
  `now_fits_narrow_windows_with_every_cpu_in_the_dark_theme` and `..._light_theme`; `ui_shell`
  `the_minimum_window_is_sent_again_once_a_text_size_applies`; unit tests
  `history::tests::the_table_stands_beside_its_chart_only_with_room_for_both`,
  `lanes::tests::long_names_are_elided_to_the_width`,
  `widgets::tests::columns_share_the_width_by_what_their_texts_ask`,
  `cards::tests::a_long_hashed_image_name_gets_a_single_ellipsis`,
  `heat_strip::tests::the_now_layout_fits_any_width_with_one_cell_per_processor`,
  `a_group_moves_to_a_new_row_and_a_wide_group_wraps_its_cores`,
  `cpu_view::tests::the_short_label_leaves_out_the_l3_size_only`, `ui::tests::the_minimum_window_fits_a_small_screen`.
- **Instances**:
  - 2026-10-09: Now paired cards and board card, History legend table, heat strip caption, Sensors source
    identifier (fixed).
  - 2026-10-09 (LUI-30): `lanes.rs` lane names ran under the segments (fixed: own column, elided).
  - 2026-10-10 (LUI-03): below 900 points Now's GPU block and CPU card ran past the window (fixed:
    `now::cards::WideForm`).
  - 2026-10-10: the 640-point sweep (533 faults): History legend table, Advice refresh row, Compare change list,
    Now GPU and CPU blocks (fixed).
  - LD-01 2026-10-16: Compare's Statistics grid took the width of its widest cell (fixed: `widgets::fit_columns`).
  - LE-07, LE-13 2026-11-01: Now's two process tables touched at a 1000-point layout (fixed: width check).
  - PG-08 2026-11-01: Now's heat strip laid its core groups side by side whatever the width (fixed: wraps).
  - PG-08 2026-11-01: the minimum window was set once at the first frame's zoom (fixed: sent again).

### BC-300 A cross-source comparison finer than the sources' granularity, or across entities

- **Class**: two sources of one quantity are compared with a purely relative tolerance, so at small values a
  difference below the coarser source's granularity (and below the displayed precision) reads as a disagreement;
  or the candidates are looked up by display label instead of entity key, so two entities sharing a label (two
  GPUs of one model) pair one's value with the other's.
- **Seen in**: 2026-10-09, 0.1.143: the integrated GPU's "VRAM used 3 MiB" carried "sources differ":
  ADLX reports whole MiB and PDH the bytes of 4 KiB pages, 12 % apart, beyond the 5 % tolerance, both shown as
  "3 MiB".
- **Search**: every tolerance of `ui::sources::QUANTITIES` against the granularity of both its sources
  (`perfy_model::metrics` resolutions and the providers' units), and every comparison of two sources' values
  (`rg -n "exceeded|DISAGREE|agrees|relative" crates`) for its unit floor and its pairing key. Checked: Tctl 2 °C,
  GPU load 5 points, GPU temperature 2 °C; `perfy-collector` `agent_gpu` (absolute 10 °C over 10 s, keyed by
  entity); fan speeds, power and the board against the Kraken are not in the preference table.
- **Prevention**: `Tolerance::Relative` carries a floor in the quantity's unit (VRAM: 5 % and at least 16 MiB);
  the table's comment gives each pair's granularity; `sources::resolve` matches candidates on the entity key.
- **Regression test**: `perfy` `ui::sources::tests::vram_sources_differ_only_beyond_their_tolerance`,
  `sources_pair_on_one_entity_only`, and `ui_now` `vram_sources_within_their_tolerance_are_not_reported`.
- **Instances**:
  - 2026-10-09: the Now GPU card's VRAM row (fixed).

### BC-301 An entity heading inside a shared table read as a data row

- **Class**: the entities of one card share one table, each introduced by a heading row in the style of the data
  rows and named by an identifier (a PCI id), so the rows of the second entity read as more rows of the first.
- **Seen in**: 2026-10-09, 0.1.143: on Now, the GPU card's "GPU 1002:13C0" heading row sat in the middle
  of the discrete GPU's table, and the integrated GPU's rows were read as the discrete GPU's.
- **Search**: every card that lays out several entities in one grid with heading rows
  (`rg -n "Grid::new|end_row" crates/perfy/src/ui/pages`). Not instances: the CPU card's CCD table, Memory, Board,
  Cooling and Network (each entity's grid under its own label).
- **Prevention**: `now::cards::entity_block`: each GPU and drive is a framed block with its heading (the
  inventory's GPU name and kind, the drive's model and medium; PCI id in the hover text), its own column headings
  and an AccessKit Group node holding its rows; GPUs are split by entity key, discrete first.
- **Regression test**: `ui_now` `each_gpu_is_a_named_block_holding_its_own_rows`,
  `without_an_inventory_a_gpu_block_is_titled_by_its_pci_ids`, `each_drive_is_a_block_with_its_medium`; gallery
  `each_gpu_block_holds_its_own_columns`.
- **Instances**:
  - 2026-10-09: the Now GPU and Storage cards (fixed).

### BC-302 A value undefined without activity shown as a source problem

- **Class**: a value that has no meaning while an activity is zero (a latency without operations, a frame time
  without frames) arrives without a value, or is not written, and the row reports it as a warning ("no value",
  "stale") as if the source had failed.
- **Seen in**: 2026-10-09, 0.1.143: on Now, an idle drive's "Read latency" and "Write latency" showed
  "–" with a yellow "no value · pdh"; `providers::disk::latency` writes such a sample invalid without a flag.
- **Search**: every provider output that is invalid without a flag or left unwritten on an expected state
  (`rg -n "Invalid\(SampleFlags::NONE\)|Err\(SampleFlags::NONE\)" crates/perfy-collect/src`, and the providers
  that write a series only under a condition). Not changed: SMART attributes of a spun-down drive, the D3DKMT GPU
  temperature 0 sentinel, PDH GPU engine loads without an instance (written as 0).
- **Prevention**: `now::cards::UNDEFINED_AT_ZERO` pairs each such value with its activity; `idle_reason` makes
  the row a dash in the normal colour with the reason as its state ("no reads in the last second; source pdh
  Ok"); a sample flagged SOURCE_ERROR or STALE, or a source the status does not list as Ok, keeps the warning.
- **Regression test**: `ui_now` `a_latency_without_operations_is_no_warning`,
  `frame_values_without_frames_are_no_warning` and `a_capture_that_ended_is_one_line_without_warnings`.
- **Instances**:
  - 2026-10-09: the Now Storage card's latencies and the Frame timing card's values (fixed).
  - 2026-10-10 (LUI-16): after the game left the foreground, the Frame timing card listed every value as stale
    (fixed: `now::cards::capture_ended`, one weak "Last capture" line). Not changed: the Frames tile's "No game
    captured".

### BC-295 A supervised child or capture stopped or restarted without a log line naming why

- **Class**: a supervisor stops, replaces or restarts a child process (or a capture it drives) and records the
  transition only in counters or a status value, so the log shows two starts with nothing between them and an
  investigation cannot tell a target change from a crash.
- **Seen in**: staged upgrade to 0.1.143, 2026-10-09: the collector logged two "PresentMon child ... started for
  PID 20188" lines 20 s apart with no line in between; stops only moved `Totals` or the source status.
- **Search**: every place that terminates, kills or replaces a supervised process, session or lane, and every
  place that changes the target such a supervisor follows
  (`rg -n "terminate\(|\.kill\(|fn stop_child|restart|set_target" crates --glob '!**/tests/**'`), for a log line or
  `Note` that names the stop and its reason. Already logged: `runtime::restart_due`, the agent supervisor's worker
  restart, the broker supervisor's helper restarts, the collector's agent sessions.
- **Prevention**: a stop takes its reason as an argument (`Supervisor::stop_child(Stop)`), and a caller that
  changes the target gives the reason with it (`FrameTiming::set_target_because`).
- **Regression test**: `perfy-collect` `frametiming_child::every_stop_of_a_child_is_noted_with_its_reason`,
  `a_failed_child_is_noted_as_a_problem_and_its_restart_names_it`,
  `a_reused_pid_while_running_stops_the_child_and_drops_its_rows`, `a_present_target_keeps_one_child_for_a_minute`,
  `a_gone_target_without_frames_stops_its_child_at_the_next_take`; `perfy-collector`
  `analytics::tests::a_target_the_rule_stops_naming_is_dropped_with_the_rules_reason_and_the_restart_says_so`,
  `a_running_target_is_held_while_in_front_and_dropped_5_s_after_it_leaves_the_foreground`; `perfy-analyze`
  `workload::tests::the_target_rule_says_why_it_names_no_target`.
- **Instances**:
  - 2026-10-09: `frametiming::supervisor` stops (fixed).
  - 2026-10-09: the collector's online sink changed the capture's target without a reason (fixed:
    `presentmon_target_or_why`, reasons passed to `set_target_because`).
  - 2026-10-09 (follow-up): the sink holds a running target while it is the foreground, and the capture checks a
    running target at every take, so an exited target stops at once (fixed).

### BC-310 A frame produced beside the sink that reaches the store but not the live ring

- **Class**: a component other than the runtime's sink builds sample frames (the online classifier's label frames)
  and hands them to the writer thread only, so the pipe's live ring, which only the sink fed, never holds them; a
  subscriber (the UI) never sees series that the store and the history pages have.
- **Seen in**: UI live audit of 2026-10-09 (LUI-01, UIA-A-01, B-01, C-01): the store held `label.state` for 1 196
  of 1 200 s, but the top bar and Now always read "Waiting for the classifier": `analytics::Worker::write` sent
  the label frame to the writer thread only.
- **Search**: every producer of a `GroupFrame` sent to the writer thread (`rg -n "\.send\(frame|store\.send\("
  crates --glob "!*tests*"`), and every reader of the ring (`rg -n "LiveRing|read_from" crates`). Not instances:
  `runtime::Sink::frame` (pushes); the trace recorder records the runtime's frames only, by design (a replay
  recomputes the labels).
- **Prevention**: a component that builds frames for the store is given the ring as well, and pushes after the
  writer's queue accepted the frame (the ring/store seam of ipc.md §6.3).
- **Regression test**: `perfy-collector` `analytics::tests::every_stored_label_frame_enters_the_live_ring`,
  `tests/ipc.rs` `os_a_subscriber_receives_the_live_label_within_2_s`, and `tests/replay_e2e.rs`
  `os_the_pipe_serves_the_replayed_frames`.
- **Instances**:
  - 2026-10-09: `perfy-collector` `analytics::Worker::write` (fixed).

### BC-311 A measurement that tells two resources apart used only as a confidence corroborator

- **Class**: the classifier has a direct measurement of which of two resources limits the work (PresentMon's CPU and
  GPU busy per frame), but uses it only to raise or lower confidence, so when the indirect scores of both resources
  saturate, the fixed tie order picks the limiter and the measurement that contradicts it is ignored.
- **Seen in**: UI live audit of 2026-10-09 (LUI-12, UIA-B-03): 163 of 282 game seconds labelled CPU_1T although GPU
  busy was .94 of the frame time and CPU busy .37 (a render thread spinning while it waits for the GPU).
- **Search**: every `corroborator(` in `perfy-analyze/src/score.rs` and every tie or suppression rule in
  `pipeline.rs` and `label.rs`. Not instances: the MEM, MEM_BW, GPU board-power and VRAM eviction corroborators
  (they confirm their own resource); `rb` already enters the GPU score.
- **Prevention**: a measurement that separates two resources excludes the contradicted one from the dominant choice
  (`label::frame_verdict`, `Mark::Frames`, analytics.md §7.1); corroborators only confirm their own resource.
- **Regression test**: `perfy-analyze` `tests/fixtures.rs` `f3b_gpu_bound_frames_with_a_spinning_render_thread_are_gpu`;
  `perfy-collector` `the_offline_recompute_equals_the_online_records_on_fixtures_f1_to_f15` includes F3b.
- **Instances**:
  - 2026-10-09: `perfy-analyze` `pipeline` dominant choice (fixed). Not fixed: 115 of the 282 seconds have no
    verdict (LUI-35).

### BC-312 A pressure tag set from a signal without the pressure condition its resource applies

- **Class**: a tag that names a resource's pressure is set from one raw signal alone, while the resource's score only
  counts that signal under a gating condition, so the tag fires in seconds that the score rightly treats as no
  pressure.
- **Seen in**: UI live audit of 2026-10-09 (LUI-13, UIA-B-04): `paging` in 617 of 1 196 s with 33.9 GB of 66.1 GB
  available; `tags.rs` tested `h ≥ 250` alone, while the MEM score multiplies by `P = ramp(1 − a, .90, .95)`
  (analytics.md §5.2: hard faults while P = 0 are file I/O).
- **Search**: every use of `pages_input_per_s` and of the other MEM signals in `perfy-analyze` (tags, causality,
  scores, advice) and in the collector's advice. Not instances: the pagefile-disk causality (needs MEM ON), the MEM
  score's `h` corroborator.
- **Prevention**: the gating condition is one function (`score::mem_pressure`) used by the score and the tag.
- **Regression test**: `perfy-analyze` `tags::tests::paging_needs_physical_memory_pressure`; F5 keeps `paging`.
- **Instances**:
  - 2026-10-09: `perfy-analyze` `tags.rs` `paging` (fixed).

### BC-313 A fact that is temporarily not read, recorded or read as a change

- **Class**: a fact whose source is sometimes absent (the user-session agent during its restart, a collector start
  or an upgrade) is replaced by a placeholder or left out of the snapshot, so the inventory records
  `on -> (absent) -> on` for a fact that did not change, and consumers count the `(absent)` side as a new value.
- **Seen in**: UI live audit of 2026-10-09 (LUI-08, UIA-B-02, C-03): 22 change events in 3 minutes at the 0.1.143
  upgrade and each agent restart; the D5 X3D alert counted 6 such pairs among its 7 hits (`advice::watch::x3d_alerts`
  took `game_mode` `on -> (absent)` as turned off).
- **Search**: every producer of inventory items whose source can be absent (`agent_hub` facts, `not_available.*`
  in `perfy-collect`), and every consumer of `ChangeEvent` or `InventoryChange` that compares `old` or `new`
  with a value (`rg -n "c.old|c.new|\.old\.as_deref|\.new\.as_deref" crates/perfy-analyze crates/perfy-collector`).
  Not instances: D1 post-BIOS checks (a missing key is "keys absent" with its own wording), D5 configuration
  (`need`, insufficient evidence), the stability watch.
- **Prevention**: a fact from an intermittent source keeps its last known value until the source reports again
  (`FactsCarry`); a consumer of change events compares two known values, the last one before a gap with the next
  one after it (never `(absent)` itself, and never only the two sides of one event, R18-F02).
- **Regression test**: `perfy-collector` `agent_hub::tests::the_agents_facts_are_kept_while_it_is_absent`,
  `perfy-analyze` `advice::watch::tests::x3d_alerts_ignore_values_that_were_not_read` and
  `x3d_alerts_compare_the_last_known_value_across_a_value_not_read`.
- **Instances**:
  - 2026-10-09: `perfy-collector` `runtime` inventory merge and `perfy-analyze` `advice::watch::x3d_alerts`
    (fixed; events stored before the fix stay).
  - R18-F02 2026-10-10: requiring both values of one event hid `running -> (absent) -> stopped` around an SCM query
    error (fixed: the last known value is compared across the gap).

### BC-314 An image-name prefix rule that also matches the program's installer

- **Class**: a workload rule that recognises a program by the prefix of its image name also matches the
  program's installer, updater or the temporary copy an installer runs (`<name>Setup.tmp`), so installing or
  updating the program is classified as using it.
- **Seen in**: UI live audit of 2026-10-09 (LUI-36, UIA-B-12): an AI runtime's installer temporary file was classified AI through the
  runtime's name prefix of `AI_PREFIXES`.
- **Search**: every `starts_with` on an image stem in `perfy-analyze` and `perfy-collector`
  (`rg -n "starts_with\(" crates/perfy-analyze/src/workload.rs crates/perfy-analyze/src/advice`). Exact-name lists
  (BUILD, browsers and media, VM) are not instances.
- **Prevention**: prefix rules go through `workload::prefix_candidate`, which refuses `.tmp` images and names with
  `setup`, `install`, `update` or `uninst`.
- **Regression test**: `perfy-analyze` `workload::tests::installers_and_temporary_images_match_no_prefix_rule`.
- **Instances**:
  - 2026-10-09: `perfy-analyze` `workload.rs` AI, `clang` and `python` prefixes (fixed).

### BC-315 A unit conversion that gives a whole-unit source a fractional value

- **Class**: a provider converts a source that is reported in whole units with an exact physical offset or
  factor (K − 273.15), so the live value carries a fraction the source never measured; the store rounds it at the
  series resolution and the live view and the history disagree (47.9 °C live, 48 °C stored).
- **Seen in**: UI live audit of 2026-10-09 (LUI-23, UIA-A-15): the NVMe composite temperature (whole kelvin)
  showed 47.9 °C on Now and 48 °C in the store and the export.
- **Search**: offsets and factors in provider conversions (`rg -n "273|1\.8|- 32" crates --glob "!*tests*"`).
  Not instances: `perfy-probe` (one-off report), `perfy_model::units::kelvin_to_celsius` (no provider caller).
- **Prevention**: whole-unit sources use the source's own convention (NVMe: K − 273) so the value lands on the
  series grid; the UI formats a value at its series resolution (T4, LUI-23).
- **Regression test**: `perfy-collect` `providers::disk_health::tests::nvme_gauges_convert_kelvin_and_percentages`.
- **Instances**:
  - 2026-10-09: `perfy-collect` `providers::disk_health` NVMe composite temperature (fixed).

### BC-316 A confirmation streak that one failing sample resets

- **Class**: a state confirmed by N consecutive passing samples is dropped by a single failing sample and must be
  confirmed again from zero, so a one-second hitch costs N seconds of the wrong state.
- **Seen in**: UI live audit of 2026-10-09 (LUI-35, UIA-B-11): one second at 0 fps in a 100 fps game made exactly
  10 s OTHER; `WorkloadTagger`'s presenting streak restarted on any failing second.
- **Search**: streaks and run counters with a confirmation threshold in `perfy-analyze` (`rg -n "streak|_run\b|
  saturating_add\(1\)" crates/perfy-analyze/src`). Not instances: the ON/OFF hysteresis of §8 c (separate onset and
  release counts); the tag runs (`thermal_limit`, `x3d_misplaced`, `encoder_bound`, `vm_at_cap`), which restart by
  design ("for ≥ N s", analytics.md §6).
- **Prevention**: a confirmed state has its own release rule (a grace or a release count), separate from the
  confirmation count (GAME: a 10 s grace in the foreground).
- **Regression test**: `perfy-analyze`
  `workload::tests::a_confirmed_game_keeps_game_through_a_short_drop_in_the_foreground`.
- **Instances**:
  - 2026-10-09: `perfy-analyze` `WorkloadTagger` presenting streak (fixed). Some OTHER runs of 25-42 s are not
    explained by it (the export has no process rows to tell).

### BC-325 A stored empty selection applied as the user's choice

- **Class**: a list the window stores between sessions (charts, picked items) is written empty by a session that
  never had the data to fill it (no catalogue yet, a disconnection at close), and the next start applies the empty
  list as if the user had removed every entry, so the page stays empty from then on.
- **Seen in**: 2026-10-09, UI live audit LUI-15 (UIA-B-13): `ui.toml` held `[history] charts = 0`, and History
  opened with "No chart" at every start; `HistoryState::restore_charts` took the empty list.
- **Search**: every value `prefs.rs` stores as a list or a map (`rg -n 'Vec<|BTreeMap' crates/perfy/src/ui/prefs.rs`)
  and its two ends: the save (`App::save_view`), which must not write a list it could not resolve, and the restore,
  which must not apply an empty list over the defaults. `[compare]` scalars and `[sections]` flags are not lists.
- **Prevention**: a restored empty list keeps the defaults (`restore_charts` returns early); `save_view` keeps the
  stored charts when the catalogue names none of them and stores no list when the user removed every chart;
  `restore_history_charts` applies a list only when some chart resolves. Controls with nothing to act on are
  disabled with the reason on hover.
- **Regression test**: `ui_history` `a_stored_empty_chart_list_opens_the_default_charts_in_both_themes`,
  `the_range_bar_is_disabled_while_there_is_no_chart_in_both_themes`; `ui_shell`
  `charts_are_stored_only_when_the_catalogue_names_them`.
- **Instances**:
  - 2026-10-09: `pages/history/mod.rs` `restore_charts` (fixed).
  - 2026-10-10: `app.rs` `save_view` and `restore_history_charts` (fixed, shell track).

### BC-326 One colour list indexed by the codes of unrelated categories

- **Class**: two encodings drawn side by side (workloads and limiting resources) take their colours from one list
  by their own numeric codes, so equal codes get equal colours with unrelated meanings, and the list is not one
  checked for colour-vision deficiencies or for distance from the status colours.
- **Seen in**: 2026-10-09, UI live audit LUI-31 (UIA-B-07): on the Timeline, workload Game and the limiter CPU
  (single thread) were the same green, Media and GPU the same teal, Other and VRAM the same red, with no legend.
- **Search**: `rg -n 'series_colour|SERIES_COLOURS|categorical\(' crates/perfy/src` and, for each, what indexes the
  list and whether another encoding on the same screen uses the same list. History's charts use
  `palette::categorical` by position within one chart (one encoding, fine).
- **Prevention**: categorical colours come from `palette.rs` (checked for ΔE under three simulated deficiencies,
  contrast and status hues); a second encoding on the same screen takes a disjoint set or no hue. Workloads take
  `palette::workload` (a muted set of another family, checked against every family shade and the lane background);
  limiter and resource lanes are neutral; a legend under the lanes names every colour in words. The limiter dots
  take the text colour.
- **Regression test**: `ui::pages::timeline` `workload_and_limiter_lanes_share_no_colour`,
  `lane_colours_follow_the_resource_family`; `ui::palette` `the_workload_colours_stay_apart_and_avoid_the_status_hues`;
  `ui_timeline` `the_legend_names_the_colours_of_the_lanes_in_both_themes`; `ui_shell`
  `the_limiter_dots_take_the_text_colour`.
- **Instances**:
  - 2026-10-10: `pages/timeline.rs` (fixed).
  - 2026-10-10 (glue track): the top bar's and Now's limiter dots took `widgets::series_colour` (fixed;
    `series_colour` and `SERIES_COLOURS` removed).
  - 2026-10-15 (LC-17): the Workload lane drew every workload in one grey, no legend row (fixed:
    `palette::workload`, legend names the range's workloads).

### BC-327 Content laid out under a floating scroll bar

- **Class**: a widget or a wrapping text inside a vertical scroll area takes `available_width()`, which egui's
  floating scroll bars do not reduce (they allocate `floating_allocated_width`, 0 by default, and draw up to their
  full width over the content), so the end of full-width content runs under the bar.
- **Seen in**: 2026-10-09, UI live audit LUI-38 (UIA-B-15): the Timeline's lanes ran 14 points under the page's
  scroll bar, and long episode lines were cut at the window edge.
- **Search**: `rg -n 'ScrollArea::' crates/perfy/src/ui` and, inside each vertical scroll area, the widgets that
  take the full width (`allocate_exact_size(egui::vec2(ui.available_width()`, plots, lanes) and the wrapping
  labels; the layout check (`tests/common/layout.rs`) leaves scroll bars out, so it does not see this.
- **Prevention**: the shell calls `widgets::clear_of_scroll_bar` once at the start of the page scroll area
  (`app.rs`), which narrows every page by what the bar draws beyond its allocation
  (`widgets::scroll_bar_overlap`); a page's own vertical scroll area needs its own call.
- **Regression test**: `ui_timeline` `the_lanes_and_lists_end_left_of_the_page_scroll_bar_in_both_themes`;
  `ui_widths` `every_page_ends_left_of_the_page_scroll_bar`.
- **Instances**:
  - 2026-10-10: `pages/timeline.rs` and `pages/history/mod.rs` (fixed).
  - 2026-10-10 (glue track): the shell's page scroll area calls it once for every page; Now's tiles had run under
    the bar (fixed).

### BC-328 A count of seconds shown as the length of the span beside it

- **Class**: a list row prints a span ("13:00:00-13:07:54") and, next to it, a duration taken from a count of the
  seconds that carry a property (labelled, ON, in a state) instead of the span's length, so the two disagree
  whenever the span has gaps or other seconds.
- **Seen in**: 2026-10-09, UI live audit LUI-34 (UIA-B-10): a Timeline game session read "7 min 08 s" beside
  its span of 7 min 54 s.
- **Search**: `rg -n 'duration\(f64::from\(.*seconds|\.seconds\)' crates/perfy/src/ui` and, for each, whether a
  span is printed beside it. Not instances: the Runs list ("n s labelled"), the episodes, Advice's workload hours.
- **Prevention**: the length beside a span is the span's; a count of seconds is named for what it counts ("7 min 08
  s as Game", "n s labelled").
- **Regression test**: `ui_timeline` `a_session_gives_the_length_of_its_span_and_its_labelled_time_in_both_themes`.
- **Instances**:
  - 2026-10-10: `pages/timeline.rs` `session_text` (fixed).

### BC-329 A scroll box whose height is not a whole number of text rows

- **Class**: a scroll area of text gets a height from the room left around it (or a round number), not a multiple of
  the height its text rows are drawn at, so its last visible row is cut through the middle.
- **Seen in**: 2026-10-09, UI live audit LUI-60 (UIA-C-A2): the Timeline's Explain trace cut its last line in half;
  its height was the lanes' height less the panel's header.
- **Search**: `rg -n 'max_height\(' crates/perfy/src/ui` and, for each scroll area of text, whether its height is a
  multiple of the drawn row height (a galley's height: rows are drawn at 15 points where the monospace text style's
  height is 13.75). Not checked by a test: History's legend table (rows can wrap) and the series picker.
- **Prevention**: the box takes a whole number of rows (`timeline::whole_rows`), measured from a laid-out galley,
  with no spacing between its lines.
- **Regression test**: `ui_timeline` `the_explain_trace_shows_whole_lines_in_both_themes`.
- **Instances**:
  - 2026-10-10: `pages/timeline.rs` Explain trace (fixed).

### BC-321 A quantity in a fixed unit that rounds a non-zero value to zero

- **Class**: a quantity that spans orders of magnitude is always written in one unit with a fixed number of
  decimals, so a small non-zero value reads as zero ("0.0 h" for 47 s) next to figures that show it exists.
- **Seen in**: UI audit 2026-10-09 (LUI-11, UIA-C-06): Advice read "AI 0 sessions, 0.0 h on 2 days" above state
  shares of 54.7 % and 45.3 % (AI ran 47 s).
- **Search**: `rg -n '3600\.0|/ 60\.0|1e6, 1\)' crates/perfy/src` and every `number(.., 1)` followed by a time or
  size unit; for each, whether a value below half the last decimal can occur. Not changed: History and Timeline
  axes, `format::quantity`.
- **Prevention**: times go through `FormatProfile::duration` (s, min, h, d); the report writes seconds or minutes
  under 0.1 h (`report::report_time`). A count that a workload never forms is left out rather than written as 0.
- **Regression test**: `ui_advice` `workload_times_are_durations_and_other_has_no_session_count_in_both_themes`;
  `cli::report::tests::short_workload_times_are_not_rounded_to_zero_hours`; `ui_sensors`
  `the_health_card_speaks_a_user_s_words_in_both_themes`.
- **Instances**:
  - LUI-11 2026-10-10: `pages/advice.rs` and `cli/report.rs` workload evidence lines (fixed).
  - 2026-10-10: the Sensors health card wrote the collector's CPU share as "0.0 %" (fixed: `health::cpu_share`).

### BC-320 A default taken from the latest event of a list that mixes noise with changes

- **Class**: a default (an anchor, a selection, an alert) is the newest entry of an event list without regard to
  what the entry records, so a frequent artefact (an agent restart, a list reorder) becomes the default instead
  of the change the user cares about, and every key of one artefact becomes its own entry.
- **Seen in**: UI audit 2026-10-09 (LUI-10, UIA-C-05): Compare opened "Before / after a change" on an agent
  restart ("game_mode: (absent) -> on"); its anchor list had one entry per changed key, about 180.
- **Search**: `rg -n "EventKind::Change|\.max\(\)|latest" crates/perfy/src/ui crates/perfy-analyze/src`; for each
  default or count over events, whether agent facts (`game_mode`, `bitlocker.*`, `not_available.*`), positional
  instance keys (`disk.N.*`, `net.N.*`) or read errors can win. Not changed: Timeline's and Sessions' change lists.
- **Prevention**: Compare groups the changes of one second into one anchor (`compare::anchors` over
  `glossary::event_rows`) and takes its default only from anchors with a change of the machine
  (`glossary::meaningful_change`, `glossary::performance_change`); minor subjects are counted, `*.entity` ids left
  out (`glossary::id_change`).
- **Regression test**: `ui_compare` `an_agent_restart_is_not_the_default_change_in_both_themes`,
  `a_change_names_what_can_affect_performance_first_and_no_ids_in_both_themes`,
  `a_device_count_alone_is_not_the_default_change_in_both_themes`;
  `compare::tests::the_changes_of_one_second_form_one_anchor`,
  `the_default_is_the_latest_change_of_30_days_else_two_periods`;
  `glossary::tests::meaningful_changes_leave_out_agent_facts_and_list_positions`.
- **Instances**:
  - LUI-10 2026-10-10: `pages/compare.rs` (`anchors`, `default_anchor`) (fixed). Same class in the D5 X3D alert
    (BC-313).
  - 2026-10-15 (LC-05): the default anchor's text led with minor changes and a device count alone could be the
    default (fixed: weight order, performance changes only).

### BC-322 One fact stated twice on a page, from different sources or formulas

- **Class**: two cards of one page each show the same fact, computed from different inputs (a size with and without
  the write-ahead log, a live series and a diagnostics snapshot) or worded from different assumptions, so the
  page contradicts itself.
- **Seen in**: UI audit 2026-10-09 (LUI-48, UIA-C-15): Sensors & coverage showed the database with its WAL in the
  health card and without it in the Storage card; the Sources card and the health card worded a rejected
  config.toml differently; the uptime and the working set were each shown twice.
- **Search**: for each `Diagnostics`, `Status` and `self.*` figure,
  `rg -n "db_bytes|wal_bytes|uptime_us|working_set|config_error" crates/perfy/src/ui`, and whether two places on
  one page show it or compute it differently. For scripts, literals that restate a parameter's value
  (`scripts/dev/scenarios.ps1` preconditions).
- **Prevention**: one place per fact on a page, and one formula across pages (database = db + WAL, as Settings);
  one sentence for a state whose cause the wire does not carry (`sensors::CONFIG_REJECTED`). Script text takes
  `{start}`, `{length}` and `{away}` from the run's values.
- **Regression test**: `ui_sensors` `each_collector_fact_is_stated_once_in_both_themes`; `Scenarios.Tests.ps1`
  (no token left, S3a `-StartDelay 0 -Seconds 90`, S3b `-StartDelay 20`, S7 `-Seconds 45`, the defaults).
- **Instances**:
  - LUI-48 2026-10-10: `pages/sensors.rs` and `pages/health.rs` (fixed); the wire comment on
    `StatusReply::config_error` now says the previous configuration stays.
  - 2026-10-10: the Sensors health card stated the database size beside the Storage card (fixed).
  - N4-TLS-10 2026-11-01: the S3a, S3b preconditions of `scripts/dev/scenarios.ps1` stated the delay and window
    length as literals (fixed).

### BC-360 A range ending now asked once and never again

- **Class**: a page shows a range that ends now, asks the collector for it when a setting changes, and keeps that
  answer while the clock moves on, so the visible range drifts behind the present and its right side stays empty.
- **Seen in**: 2026-10-10, observed in use: after 10 minutes the Timeline's 15-minute view was two-thirds empty; the
  page asked again only on a change of span, workload or connection, or on Refresh.
- **Search**: the pages that query a range ending at the clock (`range_end`, `clock.now_utc()` in a request) and
  how each asks again: History follows live data (UIR-27), the health section asks every 5 s
  (`health::ASK_EVERY_US`), Advice refreshes when opened after 10 min (`advice::REFRESH_AFTER_US`), Compare works on
  anchored periods and asks again on F5. Only the Timeline lacked it.
- **Prevention**: a range that ends now and is shown live follows the clock with History's rule
  (`history::range::live_interval_us`, a sixtieth of the range, 10 s to 10 min apart); stepping away from now stops
  following.
- **Regression test**: `ui_timeline` `a_followed_timeline_asks_again_as_the_clock_moves`.
- **Instances**:
  - 2026-10-10: `pages/timeline.rs`, fixed by M5.278 (LUI-40: Follow live).

### BC-341 A security check enforced at the start of a state but relaxed while the state is held

- **Class**: a check that gates entry into a privileged or sensitive state (a capture, a grant, a session) is
  applied on every second before the start, but once the state is held its failure only counts toward a grace
  period meant for benign causes, so the state outlives the condition that the check exists to enforce.
- **Seen in**: R17-F02 (2026-10-10): the PresentMon hold (DEC-117) treated a held target that failed the session
  check (the agent switched to another session, or the target's row was outside the agent's session) like a target
  that left the foreground, and kept the capture for the 5 s tail.
- **Search**: every hold, grace, debounce tail or sticky state in the collector and `perfy-collect` whose entry is
  gated by a session, identity or permission check (`rg -n "hold|held|grace|tail|forget\(|session_allows|
  target_allowed" crates/perfy-collector/src crates/perfy-collect/src`). Not instances: the supervisor's
  per-second target check (`frametiming::check`), `Online::annotate`, the GAME grace of BC-316 (a label).
- **Prevention**: a held state re-applies the entry check's security conditions every period and ends at once
  when they fail; only benign causes (focus, load) get the grace. A second without an agent or without the row
  keeps the tail.
- **Regression test**: `perfy-collector`
  `analytics::tests::a_held_target_is_dropped_at_once_when_the_agents_session_changes_or_its_check_fails` and
  `a_held_target_whose_pid_is_reused_is_dropped_at_once`.
- **Instances**:
  - R17-F02 2026-10-10: `perfy-collector` `analytics::Online::frame`, the PresentMon hold (fixed).

### BC-342 A skipped cycle of a periodic source replaces its last good reading

- **Class**: a source that reports "this cycle was skipped" (contention, a busy device) as a sample of its own
  makes the consumer drop the last good reading at once, so a one-cycle skip blanks a value that a skipped
  report without a marker would have kept for its age limit.
- **Seen in**: LUI-04 (2026-10-10): Now said "CCD temperatures: no reading yet (pawnio Ok)" for single seconds; 212
  of 1,081 seconds of the PawnIO CPU group were SOURCE_ERROR (contended `Global\Access_PCI`, other monitoring tools
  running).
- **Search**: every provider fed by a latest-sample cache from a helper or agent (`rg -n "contended|MAX_AGE|max_age"
  crates/perfy-collector/src crates/perfy-collect/src`), for a skip marker that evicts the measurement. Not
  instances: the `rmsdk` provider (latest sample usable for 2.5 s), `agent_gpu` and `agent_cooler`. Open root
  cause: the PawnIO helper skips a whole period on a 100 ms timeout; a retry within the period is a broker change
  needing its own review.
- **Prevention**: a skip marker updates the source's state and reason; it never evicts the last measurement before
  the measurement's own age limit, and a carried value is flagged (ESTIMATED).
- **Regression test**: `perfy-collector`
  `broker_client::tests::one_contended_cycle_carries_the_last_reading_flagged_estimated` and
  `a_contended_cycle_carries_no_reading_older_than_the_group_limit`.
- **Instances**:
  - LUI-04 2026-10-10: `perfy-collector` `broker_client::PawnioProvider` (fixed).

### BC-343 A per-write scan of a table that has no retention, on the writer thread

- **Class**: a check made for each write reads (and decodes) every row of a table that only grows, inside the
  writer's transaction, so its cost grows with the age of the database and the writer stalls while live frames
  queue.
- **Seen in**: R18-F01 (2026-10-10): `perfy_store::inventory::first_seen` read `inventory_snapshot` without a
  limit for each snapshot that added an unindexed key.
- **Search**: `rg -n "prepare\(\"SELECT" crates/perfy-store/src` for queries without `LIMIT`, a key or a range on
  a table without retention, then their callers on the writer path (`writer.rs`, `writer_thread.rs`). Not
  instances: `event::load` (tests only), `proc_jobs`, `format_stats`, the catalogue loads.
- **Prevention**: a per-write check reads by key or within a bound; a set that must cover the whole history is
  read once and maintained (`KeysSeen`, loaded only when a key without an index appears).
- **Regression test**: `perfy-store`
  `inventory::tests::new_keys_are_checked_without_decoding_every_stored_snapshot_again` and
  `a_change_of_known_keys_does_not_read_every_stored_snapshot`.
- **Instances**:
  - R18-F01 2026-10-10: `perfy-store` `inventory::first_seen` (fixed).
  - R19-F01 2026-10-11: `KeysSeen::get` read every stored snapshot at each service start (fixed: lazy load).

### BC-335 A keyboard shortcut matched on the logical key of a layout-dependent key

- **Class**: a shortcut documented by the key's position or printed label on a US keyboard (Ctrl+4) is matched on
  egui's logical key, which follows the active layout; on another layout the key types another character, so the
  shortcut does nothing or triggers a different one.
- **Seen in**: 2026-10-09, 0.1.143, a layout whose top row types symbols: Ctrl+4 did nothing (the 4 key types `'`) and
  Ctrl+6 zoomed the window out (the 6 key types `-`, egui's zoom-out shortcut); egui-winit 0.36.2 reports the
  logical key and falls back to the physical key only for characters without an egui key.
- **Search**: every key match in `crates/perfy/src` (`rg -n "consume_key|key_pressed|consume_shortcut|Event::Key"`).
  Not changed: Ctrl+, (matched by the typed comma, as its hover text names it), F5, Enter, arrows, Home and End
  (named keys), History's `[`, `]` and `-` (typed characters).
- **Prevention**: `app::ctrl_digit` reads the digit from the event's physical key (else its logical key), refuses
  Ctrl+Alt (AltGr) and the keypad's navigation keys, and the shell removes every Ctrl+digit press from the frame's
  events before egui's keyboard zoom runs at the end of the pass.
- **Regression test**: `ui_shell` `ctrl_digit_selects_pages_by_key_position_on_a_symbol_row_layout`.
- **Instances**:
  - 2026-10-09: the shell's page shortcuts (fixed).

### BC-337 A value shown with decimals finer than its source's resolution

- **Class**: a value is written with the fixed decimals of its unit although its source delivers coarser steps; a
  conversion (kelvin to degrees Celsius with 273.15, a ratio from whole percent) gives it digits the sensor never
  measured, and the window disagrees with the store and the export, which keep the catalogue resolution.
- **Seen in**: 2026-10-09, 0.1.143: on Now the NVMe drive's "Temperature" read 47.9 °C (321 K − 273.15)
  while the store and the CSV export held 48 °C; fan and pump duties read "100.0 %" from whole-percent sources.
- **Search**: every text written from a metric value in `crates/perfy/src/ui` (`rg -n
  "quantity\(|scale_value\(|display_scale\(|\.number\(" crates/perfy/src/ui`) against the resolutions of
  `perfy_model::metrics`. Not changed: History's axis ticks (`display_scale` decimals suit tick spacing); the
  per-core MHz table (whole MHz). The 273.15 offset on a whole-kelvin value is the collector's part (BC-315).
- **Prevention**: `format::scale_value` caps the decimals at those of the finest catalogue resolution of the
  metric (`format::resolution_decimals`).
- **Regression test**: `perfy` `ui::format::tests::quantities_show_no_decimal_finer_than_the_resolution`,
  `ui::pages::history::legend::tests::column_values_show_no_decimal_finer_than_the_resolution` and `ui_shell`
  `a_whole_kelvin_temperature_reads_in_whole_degrees`.
- **Instances**:
  - 2026-10-09: Now's NVMe temperature, the Kraken pump duty, the GPU fan duty and network rates (fixed).
  - 2026-10-10 (glue track): the History legend's column value and range, `legend::column_text` (fixed).

### BC-350 A short contention that costs a whole sampling period

- **Class**: a periodic reader waits a bounded time for a shared lock and, on a timeout, gives up the whole period,
  so another tool's short and frequent holds turn into a regular loss of readings although the lock was free again
  long before the next period.
- **Seen in**: svc2, 2026-10-10: 212 of 1,081 seconds of the PawnIO CPU group (Tctl and CCD
  temperatures) were SOURCE_ERROR: the CPU cycle waited its 100 ms on `Global\Access_PCI` (held by another monitoring
  tool) and sent a contended sample for the 1 s period.
- **Search**: every bounded wait on a `Global\Access_*` mutex and what its timeout costs
  (`rg -n "with_bus\(|with_pci\(|busmutex::Wait::TimedOut|Contention::TimedOut" crates`). Not instances: the Ryzen
  Master helper (retries after 250 ms since CR-R11-F01); the PawnIO helper's executor close (`CLOSE_TRIES`); the
  module load at start (retried since DEC-118, BC-430).
- **Prevention**: a timed-out wait is tried once more after `CONTENDED_RETRY` (250 ms), only when that try's wait
  ends before the next period (`pawnio_helper::retry_time`), checked again when it runs; the schedule does not
  move, a retry the loop reaches too late (its wait would not end before the next cycle, or more than 0.5 s after
  its time: `RETRY_LATE`) is dropped as contended, and the retry takes its call budget like any cycle. The staged
  upgrade's `Wait-PerfyBrokerEvidence` keeps waiting at most 5 s while the newest state of a source is
  `Unavailable (Contended)` and returns at the first newer Running.
- **Regression test**: `perfy-broker` `pawnio_helper::tests::a_timed_out_cpu_cycle_is_retried_within_its_period`,
  `a_retry_that_times_out_again_sends_one_contended_sample_for_its_period`,
  `a_retry_overtaken_by_the_next_cycle_is_dropped_as_contended`,
  `a_retry_is_made_only_when_its_wait_ends_before_the_next_cycle`,
  `retries_keep_one_super_io_cycle_per_budget_second_and_the_fuse_margin`,
  `a_retry_reached_just_before_the_next_cycle_is_dropped_as_contended`,
  `a_retry_reached_more_than_its_lateness_limit_after_its_time_is_dropped_as_contended`;
  `scripts/admin/tests/MsiUpgrade.Tests.ps1` (Contended then Running passes, persisting Contended fails).
- **Instances**:
  - 2026-10-10: `pawnio_helper` `sample_loop` (fixed).
  - R20-F01 2026-10-10: the next-cycle rule was checked only when a retry was scheduled; a loop stall let the retry
    and the next cycle share a budget second (fixed).
  - R20-F01 2026-10-10: a stall of 1.0 to 1.9 s after a timed-out cycle still let a late retry share a budget
    second (fixed: `RETRY_LATE`).
  - 2026-10-10: the staged upgrade's `helper-running` and `pawnio-helper-running` checks failed on a newest state
    `Unavailable (Contended)` (fixed: bounded wait in `Wait-PerfyBrokerEvidence`).

### BC-351 A momentary status of a running source that blanks its fresh values

- **Class**: a source that keeps running reports a short non-running status (a skipped sample it retries a moment
  later), and the consumer treats every non-running status as the source being down: it drops the latest sample and
  writes errors for the tick, although that sample is still within its age limit.
- **Seen in**: svc2, 2026-10-10: the rmsdk `cpu.tctl` series was SOURCE_ERROR in 122 of 1,081
  seconds, always single seconds; the broker's state events showed `rmsdk: Unavailable (Contended)` about every
  2.3 s, each followed by `Running` about 265 ms later (the helper's 250 ms retry).
- **Search**: every consumer of a helper or agent status that also holds samples
  (`rg -n "!= State::Running|ReasonCode::Contended" crates`). Not an instance: `broker_client` pawnio status (the
  PawnIO helper reports contention with contended board samples, BC-342, and sends `Unavailable` only for a failed
  cycle).
- **Prevention**: a status that only reports a skipped sample (`Unavailable{Contended}`) keeps the latest sample;
  the provider carries it, flagged ESTIMATED, while it is within `MAX_AGE`, and reports the source Absent with the
  reason once it is older.
- **Regression test**: `perfy-collector`
  `broker_client::tests::a_contended_status_carries_the_fresh_sample_flagged_estimated`.
- **Instances**:
  - 2026-10-10: `broker_client` `pump` and `BrokerClient::sample` (fixed).

### BC-330 A representative entity or source chosen by catalogue order

- **Class**: a summary shows one of several entities (or sources) of a metric and takes the first in catalogue
  order, so the choice follows the order in which providers registered their series instead of the entity's role
  or the source the detail view prefers.
- **Seen in**: 2026-10-09, 0.1.143: the Now GPU tile showed the idle integrated GPU (0 %, VRAM 3 MiB)
  instead of the discrete card (74 %, 10.8 GiB): it took the first GPU with an ADLX series.
- **Search**: `rg -n 'series_of\("[a-z._0-9]+"\)\s*\.(next|find)|\.find\(\|s\| s\.domain ==' crates/perfy/src/ui`,
  and every summary value that stands for one of several entities or sources. Not changed: the Memory and Frames
  tiles (one entity), the Storage tile (the busiest drive), `frame_state_text` (`label.*` exist on `sys` only).
- **Prevention**: a summary picks its entity by role (`now::primary_gpu`: the inventory's discrete GPU, then the
  most dedicated VRAM, vendor sensors and the 15-minute mean load) and its source through `sources::resolve`, as the
  cards do.
- **Regression test**: `ui_now` `the_gpu_tile_shows_the_discrete_gpu_not_the_first_listed` and
  `the_cpu_tile_shows_the_tctl_source_of_the_card`.
- **Instances**:
  - 2026-10-09: the Now GPU tile and the CPU tile's Tctl (fixed).

### BC-331 A source's presence judged from its latest sample only

- **Class**: a page decides that a source delivers nothing from the latest sample alone, so one missed reading
  between valid ones shows an absence line (or a fallback text) for that second, which flickers at every miss.
- **Seen in**: 2026-10-09, 0.1.143: the Now CPU card showed "CCD temperatures: no reading yet (pawnio
  Ok)" in the warning colour on a second where PawnIO's SMN read was missing (202 of 1 197 s).
- **Search**: every presence decision on the live model (`rg -n "is_fresh|freshness\(" crates/perfy/src/ui`).
  Not changed: `sources::resolve` (a missed sample of the preferred source shows the other fresh source); a value
  row or tile on a missed second shows a dash with its state "no value" (a reading is not invented).
- **Prevention**: `Model::recently_valid` and `Model::recent_value`: a series delivers while it had a valid value
  within 2.5 of its periods (the staleness window of `Model::freshness`). `absence_reason` says "no reading yet
  from <source>" only when no series of the source had a value since the connection, else "no reading for <age>
  from <source>", with the source's display name.
- **Regression test**: `ui_now` `one_missed_sample_is_no_absence`.
- **Instances**:
  - 2026-10-09: the Now absence lines (`now::cards::delivers`), Frames tile, frame state and session line (fixed).

### BC-332 An amount per interval shown as a total

- **Class**: a series that holds the amount of one tick (`SeriesKind::Delta`: bytes written, time throttled,
  errors) is shown with the plain label of the quantity, so its value reads as a lifetime total or a level.
- **Seen in**: 2026-10-09, 0.1.143: the Now Storage card read "Written 3.0 GiB" and "Thermal throttling
  time 0.0 ms"; both are the amounts of the last 30-s NVMe tick, not the drive's host writes.
- **Search**: every view of series values that takes its label from `metric_label`
  (`rg -n "metric_label|caption\(\)" crates/perfy/src/ui`) against the `Delta` rows of
  `perfy_model::metrics::METRICS` (`disk.written`, `disk.throttle.time`, `cpu.energy.*`, `gpu.vram.evicted`,
  `net.*.errors`, `net.*.discards`, `self.cpu.time`).
- **Prevention**: `now::cards::amount_label` names the interval from the series' period ("Written in the last
  30 s") and the hover text adds `AMOUNT_HOVER`; accessible names stay the series' captions.
- **Regression test**: `ui_now` `amounts_per_interval_name_their_interval`; `ui_history`
  `per_tick_amounts_name_their_interval_in_the_legend`.
- **Instances**:
  - 2026-10-09: the Now card rows of per-tick amounts (fixed).
  - 2026-10-10 (glue track): the History legend's row names (`legend::table`, through `now::amount_label`) (fixed).

### BC-333 Parts of one population counted from different sources

- **Class**: a view shows a total and its parts (or the parts and "n other") from two counts with different
  definitions or times, so the parts do not add up to the total shown next to them.
- **Seen in**: 2026-10-09, 0.1.143: the Now Processes card showed 8 rows and "389 other processes"
  (397) under "Processes 383" (`proc.count`); the collector's "other" bucket is defined differently from
  `proc.count` (its exact semantics unverified: a collector item of LUI-24).
- **Search**: every "n other", "of n" or total shown beside its parts in `crates/perfy/src/ui`
  (`rg -n "other|of all|total" crates/perfy/src/ui/pages`). Not changed: the session line's process count (shown
  alone), the Advice workload sessions and shares (LUI-11).
- **Prevention**: `now::cards::other_count` derives "other" from `proc.count` at the rows' own tick
  (`process_count_at`) minus the rows shown; the bucket is used only without that count.
- **Regression test**: `ui_now` `shown_and_other_processes_add_up_to_the_process_count`,
  `cards::tests::shown_and_other_processes_add_up_to_the_process_count`.
- **Instances**:
  - 2026-10-09: the Now process table (fixed).

### BC-390 Classifier codes and Debug forms in text written for users

- **Class**: text a user reads (a trace line, a note, a header) is built from an enum's code name (`CPU_1T`,
  `DOMINANT_MAX`, `GAME`), an indexed code (`GPU[0]`), a `{:?}` rendering (`Some(false)`, `["DISK[1]"]`,
  `BrokerNotRunning`) or a raw identifier (`1002:7550`) where the UI glossary has a display name or the inventory
  names the device.
- **Seen in**: 2026-10-10, Timeline's Explain panel ("Classifier trace"): "state LIMITED, dominant CPU_1T, reason
  CAPPED_VSYNC", "evictions rising Some(false)", "GPU[0] = 1002:7550".
- **Search**: `rg -n '\{:\?\}|\.name\(\)|\[\{\}\]|\[\{i\}\]' crates/perfy-analyze/src crates/perfy-collector/src`
  for strings that reach the Explain trace, a report or the UI. Not changed: the wire share and limiter names
  (`resource_label`, `LIMITED`, `GPU 1002:7550`, mapped by the UI glossary); tag codes (`ppt_limit`); the console
  host's provider status log lines (`host.rs`); `query timeline` console text.
- **Prevention**: `perfy_analyze::explain::{kind_text, resource_text, state_text, reason_text, workload_text}`
  hold the glossary's display names for service-side text; the trace header names GPUs from the inventory;
  `words::problems` over every advice item text (`WorkloadAdvice::wording_problems`, `Advice::wording_problems`).
- **Regression test**: `perfy-analyze` `explain::the_trace_uses_display_names_not_codes`,
  `display_names_follow_the_ui_glossary`, `generated_item_texts_carry_no_codes_formulas_or_markers`,
  `workload_history::tests::the_history_texts_pass_the_wording_check`; `perfy-collector`
  `timeline::tests::explain_names_the_gpus_of_the_inventory` and the code check in
  `explain_recomputes_the_stored_label_of_a_second`; goldens `explain-f3.txt`, `explain-compile.txt`, the
  `workload_advice` and `advice` goldens.
- **Instances**:
  - 2026-10-10: the Explain trace and its collector header (fixed).
  - 2026-10-14 (H1-13, H1-14): telemetry advice items with `CPU_1T`, `CAPPED`, tag names, formulas, section
    references (fixed by N4-adv).
  - 2026-10-14 (H1-16): day-0 advice items with rule ids, plan ids, tag names and key templates (fixed by N4-adv).
  - 2026-11-01 N4-DSR-G-01: no test passed the GAME VRAM history text through `words::problems` (fixed: the test
    builds a GAME peak too).

### BC-370 A UI text with a character the bundled fonts lack

- **Class**: a string shown by the UI contains a character that none of egui's bundled fonts covers (arrows ←, ↑,
  →, ↓); egui draws a replacement box in its place, and only a reader of the screen notices.
- **Seen in**: 2026-10-10: the change texts of Advice, Compare and Timeline wrote "old → new" (`glossary::event_text`
  and the grouped change rows, LUI-29); U+2192 has no glyph in the bundled fonts.
- **Search**: every character of every string and character literal in `crates/perfy/src/ui` outside the test
  modules, checked with `Fonts::has_glyphs` on the proportional family. ™ and ® appear only in the names
  `device_names` strips.
- **Prevention**: the scan runs as a test; a character that is never drawn goes on its `NOT_DRAWN` list with the
  reason.
- **Regression test**: `ui_shell` `the_bundled_fonts_have_every_glyph_the_ui_literals_use`.
- **Instances**:
  - 2026-10-10: the change texts "old → new" of Advice, Compare and Timeline (fixed: "->").

### BC-371 A sample flag read only when the sample has no value

- **Class**: the window reads a sample's flags only to explain a missing value, so a value the collector flags as
  not measured (ESTIMATED: the last reading carried through a tick on which another tool held the bus) is drawn
  as a fresh reading.
- **Seen in**: 2026-10-10, reviews R19-F02 and R20-F02: PawnIO's board and CCD values and the Ryzen Master SDK's
  values carried through a contended cycle read as fresh on Now; `Model::freshness` returned `Fresh` for every
  sample with a value.
- **Search**: every reader of `SampleFlags` and of `Model::freshness` in `crates/perfy/src/ui`
  (`rg -n "SampleFlags::|freshness\(" crates/perfy/src/ui`). Not checked: how History draws stored samples flagged
  ESTIMATED.
- **Prevention**: `Freshness::Estimated` is not fresh, so every view that marks a non-fresh value marks it (Now
  card rows `cards::demote`, CPU card cells `cpu_card::current`: weak, with the hover text "estimated: last reading
  carried through a busy bus"); `sources::resolve` prefers a measured source over an estimated one.
- **Regression test**: `ui_now` `an_estimated_value_says_so`.
- **Instances**:
  - 2026-10-10: Now's card rows and CPU card cells (fixed).

### BC-372 A failed cycle on a busy bus shown as a missing reading

- **Class**: a bus source (PawnIO, the Ryzen Master SDK) whose cycle failed because another monitoring tool held
  the bus mutex for the whole wait writes SOURCE_ERROR while its status stays Ok; the window says the reading is
  missing ("no reading for 10 s") or that the source failed ("source error"), not that the bus is busy, so the
  user looks for a fault in Perfy instead of the other tool.
- **Seen in**: 2026-10-10, review of the Now absence lines after BC-331: with HWiNFO holding the bus, the CPU card
  read "CCD temperatures: no reading for 10 s from Board sensors (PawnIO)".
- **Search**: every text built from SOURCE_ERROR or from a bus source's status in `crates/perfy/src/ui`
  (`rg -n "SOURCE_ERROR|source error|absence_reason|reason_phrase" crates/perfy/src/ui`). Not changed: the status
  `Unavailable{Contended}` already reads "another tool held the hardware bus" (`ReasonCode::describe`).
- **Prevention**: `now::cards::bus_busy` decides once: a SOURCE_ERROR from a bus source on a series that had a
  valid value since the connection (an input the source never carries also reads SOURCE_ERROR but never had a
  value); `BUS_BUSY` is the one text ("bus busy (another monitoring tool)").
- **Regression test**: `ui_now` `a_busy_bus_reads_as_busy`.
- **Instances**:
  - 2026-10-10: the Now absence lines and row states of PawnIO and the Ryzen Master SDK (fixed).

### BC-373 Pages that share one scroll state

- **Class**: the pages are drawn in turn inside one `egui::ScrollArea` with one id, so its offset is one state for
  all of them: a page opens at the offset the previous page was left at, possibly in its middle.
- **Seen in**: 2026-10-10, pre-install audit PA-01 (Major): after scrolling Sensors, Settings opened at its Times
  row.
- **Search**: every `ScrollArea` whose content changes with a selection (`rg -n "ScrollArea::" crates/perfy/src/ui`).
  The other scroll areas belong to one view each (lists, tables, the Explain panel).
- **Prevention**: the page scroll area in `app.rs` takes the page as its `id_salt`; each page keeps its own offset.
- **Regression test**: `ui_shell` `each_page_keeps_its_own_scroll_offset`.
- **Instances**:
  - 2026-10-10: the shell's page scroll area (fixed).

### BC-374 An expected absence drawn as a failure

- **Class**: a source that is absent for an expected reason (no agent in the session, no device, not configured,
  not installed) still has series in the catalogue; the card draws each of them as a failed row in the error
  colour next to the one line that already says why, and that line lists values other sources do deliver.
- **Seen in**: 2026-10-10, pre-install audit PA-02 (Major), PA-06, PA-07: without the agent the Cooler card showed
  five red rows "source error · kraken Unavailable" under "Needs the Perfy agent"; the GPU line listed values that
  D3DKMT and PDH delivered; absence reasons named raw source ids.
- **Search**: every row and line of Now drawn for a source that is not Ok (`rg -n "absence_reason|state_cell|
  source_status" crates/perfy/src/ui/pages/now`). A source that fails (broker not running, driver not running,
  crash loop) keeps its rows and the error colour.
- **Prevention**: `cards::expected_absence` names the expected reasons once; rows of a source absent for an
  expected reason and without a recent value are left out (`cards::domain_rows_where`); `cards::missing_what` lists
  only the parts no other source delivers (`EXPECTED_PARTS`); `cards::absence_reason` names the source by its
  display name first.
- **Regression test**: `ui_now` `an_expected_absence_is_one_line_without_error_rows`,
  `the_gpu_line_lists_only_what_is_missing`, `absent_sources_say_why_instead_of_empty_cells` and
  `a_source_the_collector_does_not_list_is_named`.
- **Instances**:
  - 2026-10-10: the Now Cooler, GPU, CPU, Board and Frames absence lines and rows (fixed).

### BC-375 A device named by its catalogue id where the inventory names it

- **Class**: a view names a GPU, drive or network adapter by the label the catalogue derives from its entity key
  (PCI ids, a position) although the inventory gives its name, so one device reads differently on two pages.
- **Seen in**: 2026-10-10, pre-install audit PA-03 (Major): History named its series "GPU 1002:13C0: Temperature"
  and "Network adapter 1: Received" while Now headed the same devices by name.
- **Search**: every reader of `SeriesInfo::entity_label` and `caption` (`rg -n "entity_label|caption\(\)"
  crates/perfy/src/ui`); every `glossary::share_name`, `timeline::lane_name` and `DeviceNames::default()` outside
  tests; every inventory reader that names a GPU or adapter by id when the latest snapshot does not list it
  (`rg -n "gpu_by_pci|net_by_entity|gpu_names|gone_gpu|Network adapter" crates`). Not changed: a gone drive keeps
  the model its entity key holds; the Explain trace's adapter label (first group of its GUID) is LE-17's.
- **Prevention**: one place names devices (`device_names::DeviceNames`); the model applies it to every series
  (`Model::name_devices`, on the catalogue and on every inventory snapshot), so History, Now's rows and the
  accessible names agree. A name two entities would share keeps the catalogue label. Timeline and limiter lines name
  devices through `DeviceNames` (`timeline::resource_text`, `glossary::label_line_with`, `Model::device_names`).
  For a GPU or adapter that only older snapshots name, the service appends the last-known names (`gone.*` items,
  `perfy_store::last_names`, `ipc::last_names`; DEC-173) and `DeviceNames::gone`, `gone_title` and `entity` use
  them.
- **Regression test**: `perfy` `ui::model::tests::devices_take_their_inventory_names`,
  `a_gone_gpu_is_named_by_its_last_known_model`,
  `a_gone_adapter_takes_its_last_known_alias_and_its_catalogue_label_back`,
  `device_names::tests::a_gone_device_is_named_by_its_last_known_name`, `last_known_names_are_escaped_and_bounded`;
  `ui_now` `each_gpu_is_a_named_block_holding_its_own_rows`, `each_drive_is_a_block_with_its_medium`,
  `a_gone_gpu_is_named_by_its_last_known_model_on_now_in_both_themes`,
  `a_gone_gpu_without_a_last_known_name_keeps_its_pci_ids_on_now_in_both_themes`; `ui_timeline`
  `run_episode_and_session_texts_name_the_gpu_as_its_lane_in_both_themes`;
  `timeline::tests::gpu_lanes_read_the_gpu_name_from_the_inventory`; `ui_shell`
  `the_limiter_lines_name_the_device_from_the_inventory`; `perfy-store` `last_names::tests`;
  `perfy-collector` `ipc::last_names::tests`,
  `os_inventory_appends_the_last_name_of_a_gpu_the_latest_snapshot_no_longer_lists`,
  `explain_names_a_gone_gpu_by_its_last_known_name`; `perfy-wire`
  `an_inventory_reply_carries_last_known_names_in_its_unchanged_layout`.
- **Instances**:
  - 2026-10-10: every series label of a named GPU, drive or adapter (fixed).
  - 2026-10-10 (glue track item 7): the Timeline's GPU and disk lanes take the inventory's name (fixed).
  - 2026-10-10: the Timeline's run, episode and session texts, cursor, hovers and Explain summary (fixed).
  - 2026-10-10: the live limiter line of Now and of the top bar names the limiting GPU or drive (fixed).
  - 2026-11-04 LE-11 (DEC-173): a removed or turned-off GPU, adapter or limiter name showed PCI ids because the
    `Inventory` reply carried the latest snapshot only (fixed: last-known names).

### BC-400 A wrapped label justified by a horizontally justified parent layout

- **Class**: a label that wraps inside a horizontally justified layout (each `ui.columns` column is
  `top_down_justified`) is laid out with `LayoutJob::justify`, so egui spreads the glyphs of every row but the last.
- **Seen in**: PA-08 pre-install UI audit, 2026-10-10: the Now summary tiles at a narrow window.
- **Search**: `rg -n "\.columns\(|justified\(" crates/perfy/src/ui`. Exception: the two process grids (`Grid`s are
  never justified); `now::cards::board_and_cooler` columns were left unchanged.
- **Prevention**: `widgets::tile` and `widgets::card` lay content out in `Layout::top_down(Align::Min)`; a card in a
  justified column still fills it (`set_min_width`).
- **Regression test**: `widgets::tile::tests::wrapped_tile_texts_are_not_justified_in_both_themes`,
  `widgets::tests::a_card_in_a_column_keeps_its_texts_left_aligned_in_both_themes` (crate `perfy`, default tier).
- **Instances**:
  - 2026-10-10: Now summary tiles and paired cards (fixed).

### BC-401 A value that needs a missing component worded as a normal state

- **Class**: a value only a component that is not running (the Perfy agent) can provide is replaced by the sentence
  of a normal state ("none named", "no data", "off"), so the page states a fact instead of what is missing.
- **Seen in**: PA-05 pre-install UI audit, 2026-10-10: Now's session line said foreground "none named" without an
  agent.
- **Search**: `rg -n "no_agent_in_session|NEEDS_AGENT|read by the agent" crates/perfy/src/ui`; check each agent-fed
  value's fallback.
- **Prevention**: a fallback of an agent-fed value checks `StatusReply::no_agent_in_session` first and then says
  `now::cards::NEEDS_AGENT`.
- **Regression test**: `ui_now` `absent_sources_say_why_instead_of_empty_cells`; `ui_sensors`
  `agent_x3d_bitlocker_and_network_keys_are_named_and_grouped_in_both_themes`.
- **Instances**:
  - 2026-10-10: Now's session line, foreground application (fixed).
  - 2026-10-10: Sensors inventory `not_available.*` rows showed the collector's note (PA-11; fixed).

### BC-402 A collector token shown as an inventory value

- **Class**: an inventory value is shown as the collector or firmware writes it ("hdd", "P0 CHANNEL A",
  "3840x2160", a service SID or GUID) instead of the words and units the UI uses elsewhere.
- **Seen in**: PA-12 pre-install UI audit, 2026-10-10: the Sensors inventory.
- **Search**: compare every key of `perfy_collect::inventory` and `inventory_platform` with a live snapshot
  (`perfy query inventory`).
- **Prevention**: `sensors::shown_value` maps each known token; the received value stays in the hover text.
- **Regression test**: `ui_sensors` `inventory_values_are_written_in_words_in_both_themes`.
- **Instances**:
  - 2026-10-10: Sensors inventory rows: disk media, memory, GPU sizes, displays, SIDs, power plan (fixed).

### BC-403 A rated figure shown without the rating it belongs to

- **Class**: a figure that exists under several ratings (JEDEC speed, EXPO or XMP speed) is shown as "rated", so
  it contradicts another page that shows the other rating.
- **Seen in**: PA-13 pre-install UI audit, 2026-10-10: inventory "rated 4800 MT/s" against Advice D2 "6000 MT/s (EXPO)".
- **Search**: `rg -n "rated" crates/perfy/src/ui crates/perfy-analyze/src/advice`.
- **Prevention**: the inventory writes "JEDEC" for the firmware speed and "rated n MT/s (EXPO)" from
  `perfy_analyze::advice::part::decode`, the decoder Advice uses.
- **Regression test**: `ui_sensors` `inventory_values_are_written_in_words_in_both_themes`.
- **Instances**:
  - 2026-10-10: Sensors inventory memory module rows (fixed).

### BC-404 A count of finished units labelled as the whole

- **Class**: a figure that counts only finished units (sealed blocks, committed batches) is labelled as the whole
  ("Stored samples"), so it reads 0 or lags while the data is there.
- **Seen in**: PA-14 pre-install UI audit, 2026-10-10: Sensors Storage "Stored samples 0" 17 minutes after start
  (`Efficiency::raw_valid_samples` counts sealed `raw_chunk` rows).
- **Search**: `rg -n "stored_|raw_valid|sealed" crates/perfy/src/ui`.
- **Prevention**: the rows say "sealed", explain the blocks in the hover text, and say "none sealed yet" before the
  first seal.
- **Regression test**: `ui_sensors` `the_storage_rows_count_sealed_samples_and_say_so_in_both_themes`.
- **Instances**:
  - 2026-10-10: Sensors Storage card (fixed).

### BC-405 Entries keyed by a name that several producers share, listed once per producer

- **Class**: a list built from per-producer entries keyed by a shared name (a source name written by two providers)
  shows the name once per producer, and a map built from them keeps only the last producer's figure.
- **Seen in**: PA-15 pre-install UI audit, 2026-10-10: Sources table showed "pdh" twice (`disk::SOURCE` and
  `gpu::SOURCE_PDH` of `perfy_collect::providers`).
- **Search**: `rg -n "\.sources\b|providers" crates/perfy/src`: loops and maps over `StatusReply::sources` and
  `DiagnosticsReply::providers`.
- **Prevention**: `sensors::merged_sources` gives one entry per source name with the worse status and summed samples.
- **Regression test**: `ui_sensors` `a_source_name_reported_by_two_providers_is_one_row_in_both_themes`;
  `runtime::tests::a_failing_factory_under_a_started_providers_source_name_adds_no_status`.
- **Instances**:
  - 2026-10-10: Sensors Sources table, summary and Samples column (fixed).
  - 2026-11-01 N4-COL-04: an `Unstarted` GPU PDH entry showed `pdh` Unavailable beside the disk's Ok (fixed).

### BC-406 A grid or a minimum width that keeps a page wider than a narrow window

- **Class**: content laid out without a wrap width (an `egui::Grid` of long values, a fixed-minimum-width table in a
  scroll area with a hidden bar) widens its card and every card under it, so rows run past a narrow window.
- **Seen in**: PA-16 pre-install UI audit, 2026-10-10: Sensors at 667 points (Sources rows, PawnIO line).
- **Search**: `rg -n "Grid::new|available_width\(\)\.max" crates/perfy/src/ui/pages` at the minimum width (640
  points). Fine: Storage and Collector grids (short values), the inventory (BC-137).
- **Prevention**: long values go in fixed-width cells (`sensors::cell`); the Sources table puts feeds under the row
  below `NARROW_SOURCES`.
- **Regression test**: `ui_sensors` `the_sources_table_wraps_at_the_narrowest_widths_in_both_themes`.
- **Instances**:
  - 2026-10-10: Sensors local checks grid and Sources table (fixed).

### BC-407 A share written as a fraction where the UI writes percentages

- **Class**: a 0-1 share (confidence, ratio) is written as a decimal ("mean confidence 0.81") while the other pages
  write percent.
- **Seen in**: PA-19 pre-install UI audit, 2026-10-10: Advice evidence lines.
- **Search**: `rg -n "confidence|share" crates/perfy/src/ui` for `number(.., 2)` without a factor of 100. Exception:
  the CLI report (`cli/report.rs`) keeps "0.81" to follow `perfy query advice`.
- **Prevention**: shares are written with `with_unit(number(share * 100), "%")`.
- **Regression test**: `ui_advice` `advice_joins_number_and_unit_with_a_no_break_space_in_both_themes`.
- **Instances**:
  - 2026-10-10: Advice evidence line (fixed).

### BC-430 A one-off start step given up on a short contention

- **Class**: a step that runs once at start (a detection, a load) waits a bounded time for a shared lock and, on a
  timeout, reports or fails without a retry, so another tool's short hold decides what the start reports for the
  whole run (the periodic form is BC-350).
- **Seen in**: DEC-118 staged PawnIO batch, 2026-10-11: `devices io=D592@0A20 ccd=? dimm=51,53` after the CPU
  detection timed out on `Global\Access_PCI`.
- **Search**: `rg -n "with_bus\(|with_pci\(|busmutex::Wait::TimedOut" crates/perfy-broker/src`: bounded waits on a
  `Global\Access_*` mutex made once at start. Not instances: executor close (`CLOSE_TRIES`), Ryzen Master helper.
- **Prevention**: a timed-out wait at start is tried once more after `CONTENDED_RETRY` (250 ms), as BC-350 does for a
  cycle; a retry that times out too keeps the honest result (`?`).
- **Regression test**: `perfy-broker`
  `pawnio_helper::tests::a_detection_timed_out_at_start_is_retried_before_the_devices_line`,
  `a_detection_contended_through_its_retry_reports_unknown`,
  `detection_retries_keep_one_super_io_cycle_per_budget_second_and_the_fuse_margin`,
  `a_module_load_whose_wait_timed_out_is_tried_once_more`, `a_module_load_contended_through_its_retry_is_not_run`.
- **Instances**:
  - DEC-118 2026-10-11: `pawnio_helper` `start` (fixed).
  - DEC-118 2026-10-11: `pawnio_helper` `load`, via `with_bus_retried` (fixed).

### BC-431 A check that judges a start-time report when the running data shows the answer

- **Class**: an acceptance check reads a capability only from a report made once at start (which a short contention
  can leave incomplete, BC-430) and ignores the running data that shows it.
- **Seen in**: DEC-118 staged PawnIO batch, 2026-10-11: `pawnio-devices` failed on `ccd=?` while every
  `CpuTemperature` line carried both CCD temperatures.
- **Search**: `rg -n "Starting|devices" scripts/admin/PerfyAdmin.psm1`: batch criteria that match a start line.
- **Prevention**: a criterion a start report can leave unknown (`?`) also accepts running data and says which way it
  passed; a value the report does give (`ccd=0`, a wrong `io=`) is still judged.
- **Regression test**: `scripts/admin/tests/PawnioBatch.Tests.ps1`, the `Get-PerfyPawnioDeviceCheck` cases.
- **Instances**:
  - DEC-118 2026-10-11: `Invoke-PerfyPawnioBatchStep` `pawnio-devices` (fixed).

### BC-440 A fixed-height list that scrolls the rows a reader needs out of view

- **Class**: a list in a fixed-height scroll area keeps its rows in a fixed order, so the rows a reader looks for
  (the active one) can sit below the visible part with no hint.
- **Seen in**: PA-09 pre-install UI audit, 2026-10-10: History's 150-point legend tables hid the busiest thread and
  the active drive.
- **Search**: `rg -n "max_height\(" crates/perfy/src/ui`; for each, can the needed rows be past the height?
- **Prevention**: legend tables show `legend::TABLE_ROWS` (8) rows and list non-zero entities first
  (`legend::active_first`).
- **Regression test**: `ui_history_chart`
  `the_legend_table_shows_eight_rows_with_the_active_drive_first_in_both_themes`.
- **Instances**:
  - 2026-10-10: History legend tables (fixed).

### BC-441 One quantity summarised in two places from different inputs

- **Class**: two texts on one page summarise the same thing (the gaps of a window) from their own query, range or
  rule, so they disagree for the same window.
- **Seen in**: PA-10 pre-install UI audit, 2026-10-10: History navigator "1 no data (3 s)" against a chart's "2 no
  data (4 min 25 s)".
- **Search**: `rg -n "gap_summary|gap_count|Gaps" crates/perfy/src/ui`; both places must come from one set over one
  range.
- **Prevention**: one function over the page range (`legend::gap_summary`) from one set (`gaps::page_lacking`;
  `gaps::chart_lacking` adds a chart's own).
- **Regression test**: `ui_history` `the_page_and_every_chart_count_the_same_gaps_in_both_themes`;
  `gaps::tests::the_page_and_its_charts_count_the_shared_gaps_alike`.
- **Instances**:
  - 2026-10-10: History navigator and chart gap lines (fixed).
  - 2026-11-16 (item 296, E5 of the Measurements and Bottlenecks review note): the page's gap line was counted from
    the charts shown, so the same window read "1 no data (5 s)" on the Overview and "2 no data (24 min 54 s)" on
    "What limited my machine?" (fixed: the status line counts the collector's own gaps from the navigator's series
    over the page range, `navigator::page_gaps`; test `ui_history_chart`
    `the_page_gaps_do_not_depend_on_the_charts_shown_in_both_themes`). Checked, not affected: Bottlenecks' "Not
    recorded" line of the visible period (from its own Timeline answer, one per page), the chart gap lines (each
    counts the page's set with its own value series, `gaps::chart_lacking`).

### BC-460 A described set refreshed only by a device notification that can come before the change

- **Class**: a provider describes the entities it sees in a transient state (an interface that is up, a disk number,
  an adapter) and rebuilds the set only on `DeviceChange`; if the notification precedes the visible state, or the
  state changes without one, the entity stays undescribed, possibly for good.
- **Seen in**: LA-01 live audit, 2026-10-10 (0.1.220): a Wi-Fi reconnect left `iphlp` and `wlan` without series while
  both sources stayed Ok.
- **Search**: `rg -n "DeviceChange" crates/perfy-collect/src/providers crates/perfy-collector/src`: what each rebuild
  filters on, and whether a periodic enumeration that sees a new entity re-describes (`description_changed`).
- **Prevention**: a provider whose set depends on a transient state reconciles it with a periodic enumeration and
  reports `description_changed()` when it grows or shrinks (`providers::adds_entity`).
- **Regression test**: `perfy-collect`
  `providers::net::tests::a_wifi_reconnect_after_a_device_change_is_described_again`,
  `a_wlan_reconnect_after_a_device_change_is_described_again`, `an_interface_down_at_start_is_described_once_up`,
  `the_watch_follows_a_new_luid_and_drops_a_removed_interface`,
  `describe_and_watch_resolve_a_shared_guid_to_the_same_row`,
  `providers::tests::an_enumeration_adds_only_entities_not_described`.
- **Instances**:
  - 2026-10-10: `net::NetIphlp`, `net::Wifi` (LA-01; fixed: set reconciled every 5 ticks).
  - 2026-10-10: `disk::DiskPdh` ignored a new disk number in the remap (fixed).
  - 2026-10-10: `disk_health::DiskHealth` read only described disks (fixed).
  - 2026-10-10: `gpu::GpuPdh` ignored an adapter found but not described (fixed).
  - 2026-10-10: not fixed: `gpu::GpuTemperature` re-enumerates only after a failed read; ADLX covers this machine.
  - 2026-10-10 R23-F01: `net::reconcile` watch and describe picked different rows of one GUID (fixed: `net::row_for`).

### BC-461 A provider with nothing to deliver reports its source Ok

- **Class**: a live provider whose described set is empty returns `Ok(())` every tick, so the source reads Ok with a
  growing cycle count while no series gets a sample.
- **Seen in**: LA-01 live audit, 2026-10-10: Sensors "iphlp Ok 3 051" while Now showed "no sample yet".
- **Search**: `rg -n "unwrap_or_default\(\)|is_empty\(\)" crates/perfy-collect/src/providers`: providers whose
  `describe()` can become empty while live.
- **Prevention**: with nothing described, `sample()` returns `ProviderError::Absent` with a reason and detail; the
  provider stays live.
- **Regression test**: `perfy-collect`
  `providers::net::tests::a_wifi_reconnect_after_a_device_change_is_described_again`,
  `a_wlan_reconnect_after_a_device_change_is_described_again`.
- **Instances**:
  - 2026-10-10: `net::NetIphlp` and `net::Wifi` (LA-01; fixed).

### BC-500 A check that relied on a removed delay now reads a state that does not exist yet

- **Class**: a fixed wait is removed or shortened, and a check after it now reads a process or state that appears
  only later; a check written as "judge whatever is listed" passes without judging anything.
- **Seen in**: R25-F01 review of DEC-121, 2026-10-10: without the 20 s settle the upgrade listed the broker's
  helpers before they spawned, so no `helper-mitigations-<id>` step ran.
- **Search**: `rg -n "Get-PerfyBrokerHelper|Get-PerfyServiceRuntime|Get-PerfyProcessMitigation"
  scripts/admin/PerfyAdmin.psm1`:
  reads in `Invoke-PerfyMsiUpgradeStep` that judge something the services create after RUNNING. Fine: files,
  registry, `sc.exe`, DACLs (msiexec writes them first); `msi-install` keeps its 20 s settle.
- **Prevention**: a check of something another source says exists waits, bounded, until it is listed and fails if it
  is not (`Invoke-PerfyHelperMitigationCheck` with `Get-PerfyExpectedHelperRole`), after its evidence.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` and `StepScripts.Tests.ps1`, both shells.
- **Instances**:
  - 2026-10-10 R25-F01: helper listing in `Invoke-PerfyMsiUpgradeStep` (fixed); R25-F06 broker state read (fixed).
  - 2026-10-10 R25b-F01: routine step expected the PawnIO helper only from an unwaited event (fixed).

### BC-480 A state drawn in the warning colour without a reason the user can act on

- **Class**: a line, dot or state cell takes the warning or error colour for an expected or normal state (absent
  device, no agent, no game, a lost connection the banner names), or two sites colour one state differently, because
  each picks its colour from the status kind instead of the reason.
- **Seen in**: warning-colour review Y-01, Y-02, Y-06, Y-08 and live audit LA-03, LA-07, 2026-10-10 (0.1.220): every
  Now absence line had a warning dot.
- **Search**: `rg -n "warn_colour|error_colour|level_colour" crates/perfy/src/ui`: which states reach each call, and
  whether one is expected, normal, or toned differently on another page.
- **Prevention**: tone comes from `ui::tone` (`absence_tone`, `row_tone`, `status_tone`, `reason_tone`) with the one
  list `EXPECTED_REASONS`; an expected state is weak text without a dot; everything is weak while disconnected.
- **Regression test**: `ui_now` `an_absence_line_takes_the_tone_of_its_reason`,
  `an_estimated_value_has_no_warning_state`, `a_row_state_takes_the_tone_of_its_source`,
  `no_capture_yet_is_one_weak_line_without_rows`, `drive_health_warnings_are_coloured`; `ui::tone::tests`;
  `ui_sensors` `a_status_dot_takes_the_tone_of_its_reason`,
  `an_accepted_runtime_is_plain_and_a_rejected_configuration_is_a_warning`, `an_ok_source_without_series_is_flagged`;
  `ui_advice` `only_items_to_act_on_take_the_warning_and_error_colours`,
  `an_old_answer_has_a_warning_dot_and_plain_text`;
  `ui_compare` `a_result_from_an_earlier_connection_is_a_plain_note`; `ui_shell`
  `connecting_is_neutral_and_both_limiter_lines_agree`.
- **Instances**:
  - 2026-10-10: `now/cards.rs` `absences` (Y-01, Y-02, Y-06, Y-08; fixed: `absence_tone`).
  - 2026-10-10: `now/cards.rs` `state_cell`: estimated values and Contended rows warned (Y-03, Y-07; fixed).
  - 2026-10-10: `sensors.rs` `status_colour`: every Unavailable source was red (Y-07; fixed: `status_tone`).
  - 2026-10-10: `now/cards.rs` `show`: frame rows warned with no game captured (LA-03; fixed: `no_capture_yet`).
  - 2026-10-10: `sensors.rs` `local_checks`, `sources`: a normal AMD runtime after a driver update warned (Y-09).
  - 2026-10-10: `advice.rs` `state_colour`: early signals warned, Critical painted any state red (Y-12, LA-08).
  - 2026-10-10: `compare.rs` result notes: "From before the disconnection" had a warning dot (Y-13; fixed).
  - 2026-10-10: `app.rs` top bar, `now/summary.rs`: two stale rules (Y-14, LA-26; fixed: `glossary::stale_label`,
    BC-225).
  - 2026-10-10: `now/cards.rs` `row`: NVMe critical warning and low spare were plain (Y-16; fixed: `health_tone`).
  - 2026-10-10: `advice.rs` "As of" line, `compare.rs` notes: a warning line drawn three ways (LA-06; fixed).

### BC-481 A missing reading worded as a start-up state

- **Class**: a series or source without a sample reads "no sample yet" (or a dash) however long nothing has come and
  whatever its source's status says, so a source that stopped delivering looks like one that is starting.
- **Seen in**: LA-01 and LA-17 live audit, 2026-10-10 (0.1.220): Wi-Fi rows read "no sample yet" 39 minutes after the
  network data stopped.
- **Search**: `rg -n "yet\"|NO_LIVE_VALUE|DASH" crates/perfy/src/ui`: does each missing-value text depend on how long
  nothing came and on the source's status?
- **Prevention**: `cards::no_sample_text` and `cards::absence_reason`: "yet" only within `tone::FIRST_READING_US` of
  the connection, then the duration; the source's reason when it is not Ok.
- **Regression test**: `ui_now` `a_series_without_a_sample_says_why`; `ui_sensors`
  `an_ok_source_without_series_is_flagged`; `ui_history_chart`
  `a_chart_without_samples_is_one_gap_over_the_range_on_a_0_based_axis`.
- **Instances**:
  - 2026-10-10: `now/cards.rs` `freshness_text` and `absence_reason` (fixed).
  - 2026-10-10: `now/strip.rs` `network`: the tile's dash had no reason (LA-17; fixed).
  - 2026-10-10: `sensors.rs` sources table: an Ok source without series was green (LA-01; fixed).
  - 2026-10-10: `history/gaps.rs` `chart_lacking`, `chart.rs`: an empty chart looked like data (LA-02; fixed).

### BC-482 Plot bounds fixed for a passing state outlive it

- **Class**: a chart calls `set_plot_bounds_y` only in some states (no data yet); egui_plot then stops fitting that
  axis, the old bounds persist, and far-off lines are tessellated in screen space (huge dash counts).
- **Seen in**: commit 155533e (LA-02), 2026-10-10: an empty History chart kept bounds 0 to 1; two History tests took
  50 to 120 s instead of under 1 s.
- **Search**: `rg -n "set_plot_bounds" crates/perfy/src/ui`: each call is applied every frame or replaced by a hint.
- **Prevention**: a bound that depends on a passing state is a hint (`Plot::include_y`), not a fixed bound; fixed
  bounds are set every frame from the chart's own data.
- **Regression test**: `ui::pages::history::tests::back_restores_the_previous_ranges_in_turn`, `ui_history`
  `the_range_bar_and_its_keys_step_zoom_out_and_return_to_now_in_both_themes` (nextest 120 s timeout),
  `ui_history_chart` `a_chart_without_samples_is_one_gap_over_the_range_on_a_0_based_axis`.
- **Instances**:
  - 2026-10-10: `history/chart.rs` `render`, empty-chart bounds (fixed: `include_y(0.0)`, `include_y(1.0)`).

### BC-550 A reading flagged IMPLAUSIBLE used as a measurement

- **Class**: a consumer reads `value` of a sample, point or chunk sample without its flags, so a reading outside its
  metric's physical range (DEC-125: kept, flagged IMPLAUSIBLE) enters a min, max, mean, count, percentile, envelope,
  classifier input, comparison or advice.
- **Seen in**: DEC-125, 2026-10-10 (absurd readings kept instead of dropped as SOURCE_ERROR).
- **Search**: `rg -n "\.value\b" crates/perfy-store/src crates/perfy-collector/src crates/perfy-analyze/src`: every
  `.value` of a `Sample`, `RawPoint` or `ChunkSample` outside display code. Fine: chunk encoder and stage rows, the
  live ring and pipe (carry the flag), CLI `query now`.
- **Prevention**: `Sample::usable`, `RawPoint::usable` and `ChunkSample::usable` return no value for an IMPLAUSIBLE
  sample; analyses use them, never `value`.
- **Regression test**: `perfy-store` `query::tests::implausible_samples_are_kept_but_enter_no_tier_and_no_rollup`;
  `perfy-collector` `compare_cmd::tests::compare_means_ignore_implausible_samples`,
  `analytics::tests::the_classifier_inputs_leave_implausible_samples_out`.
- **Instances**:
  - 2026-10-10: store query tiers and rollups, collector analyses (fixed).

### BC-551 A reading that is nonsense dropped as a failed read

- **Class**: a provider turns a value it did read, but outside its physical range, negative where impossible, or not
  finite, into an invalid SOURCE_ERROR sample (or clamps it with CLAMPED), so "read failed" and "read gave nonsense"
  cannot be told apart (DEC-125: kept, flagged IMPLAUSIBLE by the runtime's shared check).
- **Seen in**: DEC-125, 2026-10-10.
- **Search**: `rg -n -i "plausib|SOURCE_ERROR|CLAMPED|is_finite" crates/perfy-collect/src/providers
  crates/perfy-collector/src`; read each branch that decides on a value, not a failed call. Exceptions (not bugs):
  per-item filters of aggregated PDH arrays, `cpu::per_lp`, `gpu::adapter_bytes` (BC-23, BC-03); "not reported"
  sentinels (D3DKMT 0, NVMe 0 K, link speed 0, `u64::MAX`); small drift of CPU busy, thread shares and utilisation
  stays clamped to 0-1.
- **Prevention**: providers pass what they read; `perfy_model::metrics::plausibility`, applied by the assembler,
  decides IMPLAUSIBLE from the catalogue ranges (`metrics::PLAUSIBLE`, one per metric).
- **Regression test**: `perfy-collect`
  `runtime::tests::a_provider_reading_absurd_values_keeps_its_series_flagged_and_others_are_unaffected`,
  `assembler::tests::implausible_values_are_kept_and_flagged_and_other_sources_are_unaffected`,
  `providers::disk::tests::missing_values_are_source_errors_and_nonsense_is_kept`,
  `providers::disk_health::tests::nvme_sentinels_are_absent_and_nonsense_is_kept`,
  `providers::memory::tests::a_negative_used_memory_is_kept_not_floored_at_zero`,
  `providers::disk::tests::busy_from_transfers_saturates_at_one_without_a_flag_and_needs_every_input`;
  `perfy-model` `metrics::tests::plausibility_property_over_random_values`.
- **Instances**:
  - 2026-10-10: `Slots::put_flagged`, GPU temperature and ratio, disk busy and counters, `disk_health`, `net::rssi`
    (fixed).
  - 2026-10-10 R27-F04: `disk::transfers_in_flight`, `mem.used`, `memory::single_value`, `perfy-replay` values (fixed).
  - 2026-10-12 IMPL-BOUNDARY: `perfy_model::board` decoders, `BoardSample::new`, `RmSample::from_raw`, the
    `perfy-wire` codec, agent NVML and ADL values (fixed; BC-680).
  - 2026-10-12: not fixed (perfy-collector, T3): `agent_hub::samples_in` and `cooler_in` drop out-of-range values.

### BC-560 An implausible reading shown or counted as a normal one in the UI

- **Class**: the UI treats the live value of an IMPLAUSIBLE sample (DEC-125) as a reading: it enters the 15-minute
  ring (statistics, sparklines, min, max, mean), a gauge, strip or limit, or is drawn untagged.
- **Seen in**: R27-F01, 2026-10-10.
- **Search**: `rg -n "last_value|\.ring|ring_stats|freshness\(" crates/perfy/src`. Not a bug: the CSV export (the
  store's `QuerySeries` already drops IMPLAUSIBLE samples, BC-550).
- **Prevention**: `Model::last_value` and the ring hold usable values only; `Model::implausible_reading` is the sole
  access to the raw one, for the tagged display (`cards::implausible_text`).
- **Regression test**: `ui_now` `an_implausible_value_is_tagged_and_kept_out_of_the_statistics` (dark and light).
- **Instances**:
  - 2026-10-10: Now's rows, cards and statistics (fixed; new `Model::freshness` state `Implausible`).

### BC-561 A name and its identifier wrapped on one line cover each other

- **Class**: two labels in a `horizontal_wrapped` row (a display name and its identifier): when the first wraps, the
  second is placed on its last line and overlaps it, only at the widths where the name wraps.
- **Seen in**: DEC-127, 2026-10-10: the narrowest-window sweep found "nt-proc source" under "· nt-proc" on Sensors.
- **Search**: `rg -n "horizontal_wrapped" crates/perfy/src` for rows of two or more labels of unbounded text.
- **Prevention**: measure both texts (`layout_no_wrap`) and use a top-down layout when they do not fit one line.
- **Regression test**: `ui_widths` `every_page_fits_the_narrowest_window_in_the_dark_theme` and the light one.
- **Instances**:
  - 2026-10-10: Sensors & coverage sources table (fixed).

### BC-562 Sources compared that do not measure the same quantity, or over one sample

- **Class**: a "sources differ" verdict from the latest value of two series with different definitions (ADLX GPU load
  against PDH's busiest engine) or from one sample shows a transient or definition gap as a fault.
- **Seen in**: DEC-127 (Y-11, LA-04), 2026-10-10: Now rows and CPU card marks.
- **Search**: `rg -n "tolerance|differ" crates/perfy/src`.
- **Prevention**: `Quantity::tolerance` is `None` for utilisation; `sources::disagreements` compares 60 s means and
  needs the gap in every sixth of the window; shown on Sensors & coverage only.
- **Regression test**: `sources` `a_gap_is_reported_only_when_it_lasts_the_whole_window`,
  `utilisation_is_not_compared_and_the_tolerances_follow_the_quantity`; `ui_now`
  `a_lasting_gap_is_reported_on_sensors_and_never_on_now`, `a_short_gap_is_not_reported`.
- **Instances**:
  - 2026-10-10: `ui::sources` table, Now rows and CPU card marks (fixed; marks removed).

### BC-520 A source that panicked once is never called again

- **Class**: a panic caught at a source boundary disables the source for good instead of reporting it and calling it
  again after a backoff (AGENTS.md §15).
- **Seen in**: failure-isolation audit, 2026-10-10: the runtime marked a provider `Unavailable{Panicked}` after one
  panic in `sample()`, `on_event()` or `describe()`.
- **Search**: `rg -n "catch_unwind|Panicked" crates`: what follows a caught panic. Fine: broker supervisor (backoff,
  crash-loop limit), query pool.
- **Prevention**: a caught panic reports `Unavailable{Panicked}` and restarts after a backoff (1 s doubling to 30 s),
  giving up after `RuntimeConfig::max_provider_restarts` within `panic_forget_us`.
- **Regression test**: `perfy-collect`
  `runtime::tests::faults::a_provider_that_keeps_panicking_is_restarted_with_a_doubling_backoff_then_slowly`,
  `a_panic_in_on_event_restarts_the_provider_and_the_others_keep_sampling`,
  `a_panic_in_describe_restarts_the_provider_and_the_others_keep_sampling`,
  `a_provider_that_panics_once_is_restarted_after_the_backoff_and_samples_again`.
- **Instances**:
  - 2026-10-10: `perfy-collect` `runtime::run_lane` (fixed).
  - 2026-10-10: `perfy-agent` sources: a panic ended the connection thread (fixed with BC-522, `contain::Runner`).

### BC-521 A source call the watchdog does not see

- **Class**: a call into a source that can block is made outside the watched section, so a hang stops the lane
  without being reported or timed out.
- **Seen in**: failure-isolation audit, 2026-10-10: lanes marked only `sample()` in the heartbeat; a hang in
  `on_event()`, `description_changed()` or `describe()` went unseen.
- **Search**: `rg -n "beat|calling = " crates`: every heartbeat and every call into the watched object outside it.
- **Prevention**: one helper, `guarded_call`, wraps every source call with the heartbeat and `catch_unwind`.
- **Regression test**: `perfy-collect` `runtime::tests::faults::a_hang_in_describe_is_seen_by_the_watchdog`,
  `a_slow_on_event_under_the_event_limit_is_not_a_hang`, `a_hung_provider_comes_back_once_its_call_returns`.
- **Instances**:
  - 2026-10-10: `perfy-collect` `runtime::run_lane` (fixed).
  - 2026-10-10 R28-F03: the 2 s lane limit hung `on_event`/`describe` and lost the provider (fixed:
    `event_hard_limit_us` 10 s, `Msg::Returned`).

### BC-522 A panic in one component's code stops the unrelated work of a shared thread

- **Class**: code of one component (a source, sink, callback) runs on a thread that also serves others without
  `catch_unwind`, so its panic ends the thread and everything it served.
- **Seen in**: failure-isolation audit, 2026-10-10: a panic in the host's frame sink ended the runtime supervisor and
  all sampling stopped silently.
- **Search**: `rg -n "Box<dyn|&mut dyn|impl Fn" crates --glob '!*tests*'` near `thread::Builder::spawn`, and every
  loop that polls several sources in turn.
- **Prevention**: a call into another component's code on a shared thread goes through `catch_unwind` and becomes
  that component's error.
- **Regression test**: `perfy-collect`
  `runtime::tests::faults::a_sink_that_panics_is_contained_and_the_sampling_goes_on`,
  `a_sink_that_always_panics_is_given_up_after_the_threshold`;
  `logging::tests::each_panic_location_has_its_own_log_key`;
  `perfy-agent` `contain::tests::*`, `nvidia::tests::a_block_survives_a_rebuild_of_the_source`; `perfy-collector`
  `analytics::tests::a_classifier_panic_is_contained_and_the_following_seconds_are_labelled`;
  `frametiming_child::a_supervisor_panic_is_reported_and_makes_the_source_absent`;
  `inventory::tests::a_panicking_snapshot_is_skipped_and_a_stuck_one_does_not_hold_the_stop`.
- **Instances**:
  - 2026-10-10: `runtime::Supervisor` sink (fixed: `sink_call`); R28-F05 gives up after `max_sink_panics` (10).
  - 2026-10-10: `perfy-agent` `link::session` polled all sources on one thread (fixed: `contain::Runner` each,
    `gpus::GpuSources`, `nvidia::Block`).
  - 2026-10-10: `perfy-collector` `analytics::Worker::run` (fixed).
  - 2026-10-10: `perfy-collect` `frametiming::supervisor` (fixed: `Absent`), `inventory::run` (fixed: snapshot skipped).

### BC-523 One invalid message ends a connection shared by several sources

- **Class**: a message that fails validation or encoding (a source's bug, an out-of-range value) is treated like an
  I/O failure, so the connection and every other source's data on it are dropped and rebuilt, possibly in a loop.
- **Seen in**: failure-isolation audit, 2026-10-10: `perfy-agent` `Link::send` returned one error for encoding and
  write failures, and `session` dropped the connection.
- **Search**: `rg -n "to_payload\(\)|encode\(" crates --glob '!*tests*'` next to `?` on a connection. Exception: the
  collector's broker client ends its connection on a malformed record by design (SG5-F09).
- **Prevention**: separate "message invalid" from "connection failed" (`SendError::{Encode, Write}`); only the
  latter ends the connection.
- **Regression test**: `perfy-agent`
  `link::tests::os_a_message_that_cannot_be_encoded_is_dropped_and_the_connection_stays`.
- **Instances**:
  - 2026-10-10: `perfy-agent` `link::Link::send` (fixed).

### BC-524 A part that has stopped goes unnoticed by its owner

- **Class**: a thread or component the process needs (runtime supervisor, store writer, a hung provider's lane) ends
  or hangs and its owner neither reports nor reacts, so the process runs on without sampling or storing and the
  service manager never restarts it.
- **Seen in**: failure-isolation audit, 2026-10-10: the host never read `RuntimeHandle::too_many_abandoned` and could
  not see an ended supervisor or writer.
- **Search**: `rg -n "JoinHandle|is_finished|too_many_abandoned|fatal" crates --glob '!*tests*'` and
  `rg -n "\.name\(\"perfy-" crates/perfy-collector/src crates/perfy-collect/src crates/perfy-ipc/src
  crates/perfy-win/src`:
  is an unexpected end of each long-lived thread logged and acted on?
- **Prevention**: every thread the host needs has a liveness check (`broken()`) in the host loop that ends the host
  with an error; a contained component reports failure through its status.
- **Regression test**: `perfy-collector` `host::fault_tests::os_too_many_hung_providers_end_the_host_with_an_error`,
  `os_after_repeated_exits_for_one_cause_the_host_stays_up_degraded`,
  `broker_client::tests::a_panic_in_a_connection_marks_the_link_down_and_the_thread_retries`; `perfy-ipc`
  `server::tests::a_panic_in_the_accept_thread_is_reported_as_fatal`,
  `os_a_panicking_connection_handler_leaves_the_listener_serving`.
- **Instances**:
  - 2026-10-10: `perfy-collector` `host::run_with` (fixed: checks supervisor, abandoned threads, writer).
  - 2026-10-10 R28-F02: a recurring cause restarted the service every 60 s (fixed: `host-exits.txt`; 3 exits per
    hour then degraded, `Unavailable{CrashLoop}`).
  - 2026-10-12 C7: `perfy-ipc` `server.rs` accept-thread panic left `fatal` unset (fixed: `spawn_accept`).
  - 2026-10-12 (N1 round 2): `broker_client.rs` `run` panic froze the link state (fixed: `run_loop` retries 1-30 s).

### BC-525 An unbounded wait on another component

- **Class**: a thread waits without a deadline for another component (a peer's answer, queue room, a thread to end),
  so one stuck component stops the waiting thread and everything it serves.
- **Seen in**: failure-isolation audit, 2026-10-10: the supervisor waited for room in the analytics queue; dropping
  the inventory task joined its thread with no timeout.
- **Search**: `rg -n "\.join\(\)|\.send\(|\.recv\(\)" crates --glob '!*tests*'` on threads that serve others, and
  handshakes without a deadline. Fine: IPC sessions (timeouts), agent `join_within` (3 s), runtime `stop()` (2 s).
- **Prevention**: a thread that serves others never blocks on another component without a deadline; afterwards the
  component is reported and left.
- **Regression test**: `perfy-collect`
  `inventory::tests::a_panicking_snapshot_is_skipped_and_a_stuck_one_does_not_hold_the_stop`;
  `perfy-collector` `broker_client::tests::a_broker_that_never_answers_the_hello_is_left_and_reported`,
  `the_backoff_restarts_only_after_a_hello_ack`.
- **Instances**:
  - 2026-10-10: `analytics::Online::frame` (fixed: `try_send`; replay still waits).
  - 2026-10-10: `InventoryTask::drop` (fixed: `STOP_WAIT` 5 s).
  - 2026-10-10: `broker_client::pump` waited for ever for HelloAck (fixed: `HELLO_ACK_WAIT` 5 s; R28-F07
    `backoff_after`).

### BC-570 A child `git` that inherits `GIT_DIR` and related variables acts on the wrong repository

- **Class**: `git rebase --exec` (and hooks) export `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`; a spawned `git` that
  inherits them acts on that repository whatever its working directory, so a test or xtask helper can change the
  shared repository (the likely cause of `core.bare=true`).
- **Seen in**: 2026-10-10: repository found with `core.bare=true` after a rebase with `--exec`.
- **Search**: `rg -n 'Command::new\("git' xtask crates`.
- **Prevention**: `xtask/src/gitcmd.rs` `git(dir)` is the only constructor: it clears every `GIT_*` variable and
  passes `-C <dir>`.
- **Regression test**: `gitcmd` `inherited_git_variables_do_not_redirect_the_helper`.
- **Instances**:
  - 2026-10-10: the six xtask call sites (fixed).

### BC-571 A line's text moves when an optional marker before it appears or disappears

- **Class**: a dot or swatch drawn only in some states shifts the text after it sideways when the state changes.
- **Seen in**: top bar limiter line, 2026-10-10 (dot only with a dominant limiter).
- **Search**: `rg -n "if .*\{\s*$" -A1 crates/perfy/src | rg "widgets::dot"` and read every `widgets::dot` call.
- **Prevention**: `widgets::dot_space` reserves the dot's room when it is not drawn.
- **Regression test**: `ui_shell` `the_workload_text_does_not_move_when_the_limiter_dot_appears`.
- **Instances**:
  - 2026-10-10: top bar limiter line (fixed).

### BC-580 A label line joins its fields with nothing but spaces, so the fields read as one phrase

- **Class**: a state, a confidence and other fields concatenated with commas or double spaces ("CPU (single thread)
  limited  confidence high (76 %)") read as a sentence; a state with no data adds per-field absences.
- **Seen in**: Timeline run hover, run, episode and session rows, Explain summary, cursor, 2026-10-10.
- **Search**: `rg -n "confidence" crates/perfy/src` and every `parts.join` / `format!` of several fields. Exception:
  Advice's "cost free, confidence high" details are a list of labelled words.
- **Prevention**: one shared formatter (`glossary::limit_phrase`, `confidence_phrase`, `with_confidence`), labelled
  fields, one "Not recorded" line for a gap.
- **Regression test**: `ui_timeline` `no_label_runs_the_limit_and_the_confidence_together_in_both_themes`,
  `a_second_in_a_gap_shows_one_not_recorded_line_in_both_themes`.
- **Instances**:
  - 2026-10-10: Timeline texts (fixed).

### BC-640 A test sleeps a fixed time, then asserts a count the product reaches in about that time

- **Class**: a test runs the product for a fixed wall-clock time and then requires a number of samples, records,
  frames or ticks that an idle machine reaches in about that time. Under parallel load the product ticks late and
  the count falls one or two short. A narrower form of BC-87.
- **Seen in**: N1 phase 0, 2026-10-12: `host::fault_tests::os_faulty_sources_next_to_the_native_ones_...` wanted 8 CPU
  samples and 8 classifier records after a fixed 12 s run and stored 7 under gate load.
- **Search**: every `thread::sleep(` of a second or more in test code followed within 25 lines by an
  `assert!(... >= n)` or `len() >= n`, and every read loop bounded only by a fixed `until` before such an assertion
  (a scan script over `crates/**/*.rs`). Not instances: loops to a deadline on the count (`presentmon_hw`,
  `frametiming_child`, `broker_client_tests`, `service.rs` pulse test) and latency bounds with over 1 s of margin.
- **Prevention**: wait for the count (and the states asserted with it) with a deadline well above the idle time,
  then assert the same thresholds after the wait; the deadline, not the run time, is what can fail.
- **Regression test**: the fixed tests themselves: the two host fault tests (`host_fault_tests.rs`, faulty-sources
  and all-absent) and `tests/ipc.rs` `os_subscribe_continues_without_hole_or_duplicate`.
- **Instances**:
  - 2026-10-12: `host_fault_tests.rs` faulty-sources and all-absent tests, `tests/ipc.rs` subscription test (fixed).

### BC-641 A thread that answers requests runs at a priority a full load starves

- **Class**: a thread that a client waits on (a query worker, a pipe accept or connection thread) runs at
  below-normal or normal priority, so under a stress test that keeps a normal-priority thread ready on every
  logical CPU it is starved and every request times out although the process is healthy. Work queued for callers
  already answered `Timeout` makes it worse.
- **Seen in**: STRESS-Q, 2026-10-10: under OCCT every store query timed out while collection went on (the query
  pool ran at `THREAD_PRIORITY_BELOW_NORMAL` by design, sensors.md §14); LOAD-TIMEOUT, 2026-10-12: the window lost its
  connection under 100 % CPU load.
- **Search**: `rg -n "SetThreadPriority|below_normal|above_normal|thread::Builder" crates --glob '!*tests*'` and
  every thread that serves a pipe or a client request. Not changed: the store's writer thread (`perfy-store`
  `writer_thread.rs`, normal; proposed for its owner, N1 track T3 follow-up) and the broker's pipe server.
- **Prevention**: threads that answer clients raise themselves with `perfy_win::sched::above_normal_priority`; a
  pool job checks its caller's deadline before it runs.
- **Regression test**: `perfy-collector` `ipc::pool::tests::os_queries_run_above_normal_priority`,
  `a_job_whose_caller_timed_out_in_the_queue_does_not_run`; `perfy-ipc`
  `server::tests::os_connections_are_served_above_normal_priority`; slow tier `perfy-collector` `tests/stress.rs`
  `slow_queries_and_connections_answer_under_full_cpu_and_memory_load` (run by the orchestrator in a quiet window).
- **Instances**:
  - 2026-10-12: STRESS-Q, query pool priority and stale pool jobs (fixed).
  - 2026-10-12: LOAD-TIMEOUT, `perfy-ipc` accept and connection threads at normal priority (fixed).

### BC-601 Plots of one page start or end at different x because what surrounds them differs in width

- **Class**: each chart is sized by what it is drawn next to (value axis label width, a second value axis, a
  legend table beside it), so charts of one page have plots of different left or right edge and a shared time axis
  no longer lines up.
- **Seen in**: item 19 HIST-ALIGN, 2026-10-11: a History chart with a second value axis was 64 points narrower on
  the right than the others.
- **Search**: `rg -n "y_axis_min_width|min_thickness|show_axes|kept_width|Plot::new" crates/perfy/src`, and for each
  width shared between elements: is it known for every element, or only for those drawn in the visible area (egui_plot
  measures an axis only there)? Not instances: the per-core plots of `cpu.rs` (no time axis aligned to the chart) and
  the Timeline lanes (no value axis).
- **Prevention**: every chart takes the page's time column (`column::TimeColumn`, item 293): gutters computed from the
  marks every chart's axes will label, in view or not, in which each chart labels its axes itself
  (`chart::paint_axes`); `legend::kept_width` is one width for all tables.
- **Regression test**: `ui_history_chart` `every_history_plot_has_the_same_left_and_right_edges_in_both_themes`;
  `ui_history` `a_chart_with_a_right_axis_aligns_with_the_others_in_both_themes`; `ui_history_column`
  `the_time_column_stays_when_the_page_scrolls_in_both_themes` (failed before item 293: 138 points at the top, 161
  once the disk chart was in view).
- **Instances**:
  - 2026-10-12: History charts (fixed).
  - 2026-11-16 (item 293, E2 of the Measurements review): the shared width came from the axes egui_plot had measured,
    and it measures an axis only in the visible area: the column moved when the page was scrolled (287.5 pt at the
    top, 310.7 pt further down at 7 days; fixed: the time column).

### BC-602 A request is checked against a limit before the service rounds it, and the service checks it after

- **Class**: the window refuses or clamps a range at the limit it knows (31 days), but the service first rounds the
  range outward to whole units (to the minute for a timeline per minute) and then checks the limit, so a range of
  exactly the limit that does not begin on a whole minute is refused.
- **Seen in**: item 17 TL-31D, 2026-10-11: the Timeline "Zoom out" and steps stop at 31 days measured to the second.
- **Search**: `rg -n "TimelineRequest|CompareRequest|SeriesQuery" crates/perfy/src` against
  `rg -n "MAX_.*RANGE|MAX_COMPARE_WINDOW" crates/perfy-collector/src/ipc`. Not instances: Compare (windows of at most
  30 days, checked without rounding) and History's series queries (bounded by answer size).
- **Prevention**: `timeline::service_range` is the one place that builds the range sent (`request_range`); it applies
  the service's rounding before the limit.
- **Regression test**:
  `timeline::tests::the_requested_range_is_within_the_collectors_limit_at_every_second_of_the_minute`,
  `the_service_range_is_accepted_loses_only_its_beginning_and_never_panics`; `ui_timeline`
  `a_custom_range_across_a_clock_change_is_asked_within_the_limit_or_refused_in_both_themes`.
- **Instances**:
  - 2026-10-12: Timeline request (fixed).

### BC-603 A slow answer is treated as a lost connection

- **Class**: a request that times out (the service is busy, a machine at full load) ends the connection like a broken
  pipe: the window shows the red banner of a stopped service, dims every page and hides the live values, then
  reconnects; under sustained load it never recovers.
- **Seen in**: item 14 BUSY-BANNER and the window side of item 23 LOAD-TIMEOUT, 2026-10-12 (`is_connection_loss`
  counted `Timeout`).
- **Search**: `rg -n "ErrorKind::Timeout|ClientError::Timeout|is_connection_loss" crates/perfy/src`. Standing
  exceptions: `PipeSource::fail` drops the client on a time-out on purpose (a late reply would be taken for the next
  answer); the CLI clients (`perfy export`, `perfy mark`) report the time-out and exit.
- **Prevention**: `Session::timed_out` / `fail` / `busy`: a time-out sends `Event::Busy` (not `Disconnected`), the
  query is asked again on the backoff up to `MAX_QUERY_RETRIES` times; after `BUSY_LIMIT` without any answer the
  service is declared lost. The model keeps the connection state and the live values.
- **Regression test**: `session::tests`
  `a_query_that_times_out_is_asked_again_on_the_backoff_without_losing_the_connection`,
  `a_query_that_keeps_timing_out_is_given_up_with_the_error_and_no_disconnection`,
  `a_service_that_stays_silent_for_two_minutes_is_declared_lost`,
  `a_hello_that_times_out_makes_the_service_busy_not_stopped`,
  `live_frames_flow_while_the_first_status_refresh_times_out`;
  `model::tests::a_busy_service_keeps_the_connection_and_the_values_and_the_reconnection_adds_only_new_frames`;
  `ui_busy` (notice, no red banner, values kept, "Try again now")
  `live_values_flow_while_the_status_refresh_times_out_in_both_themes`.
- **Instances**:
  - 2026-10-12: the session and the model (fixed).
  - 2026-11-01 LE-24: the status refresh ran before the live subscription and a timeout closed the new pipe (fixed:
    `Session::open` subscribes right after the Hello; search
    `rg -n "subscribe\(|fn open|refresh\(" crates/perfy/src/ui/source`).

### BC-590 A past event keeps a standing alert after the state it reports has been repaired

- **Class**: a change alert keeps its Warning for a fixed window although the setting is back to the good value, and
  it sits on a second card beside the card that describes the same subject.
- **Seen in**: the D5 change alert (V-Cache service stopped, running again) beside the D5 X3D configuration card,
  2026-10-10.
- **Search**: `rg -n "Check::" crates/perfy-analyze/src/advice`: every check that reports a change, and every alert
  whose severity does not read the current value. Not instances: the D1 post-BIOS checks and the D2 stability watch.
- **Prevention**: a change history is evidence and notes on the card of the subject; its state and severity come from
  the current values only.
- **Regression test**: `advice` `a_resolved_x3d_change_is_information_on_the_configuration_card`,
  `a_soc_peak_that_is_back_within_the_limit_is_information`.
- **Instances**:
  - 2026-10-10: D5 change alerts (fixed: merged into the D5 card).
  - 2026-10-12: D2 SoC voltage peak over 30 days kept a Warning after a BIOS fix (fixed: the last 24 h decides).

### BC-591 A note promises a future check although the data it needs is already collected

- **Class**: advice text says a check "will" happen "once" a source exists (or "not available yet") while the series
  is stored; the rule never reads it, so the promised alert cannot fire.
- **Seen in**: the D2 note "Perfy will alert if the SoC voltage exceeds 1.30 V once the Ryzen Master helper reads it",
  with `cpu.voltage.soc` collected since 0.1.143, 2026-10-10.
- **Search**: `rg -n "not available yet|once .* reads|will alert|no source yet" crates/perfy-analyze/src
  crates/perfy-collector/src`.
  Not instances: the System log "no source yet" and the Inputs lines that say what was not read.
- **Prevention**: a rule that names a metric reads the stored series through the collector's summary telemetry
  (usable samples only) and states the measured value, or that none is recorded.
- **Regression test**: `query_advice`
  `a_soc_voltage_peak_above_the_limit_is_a_warning_and_an_implausible_sample_is_ignored`;
  `rules_tests` `d2_tells_the_measured_soc_voltage_peak_or_that_none_is_recorded`.
- **Instances**:
  - 2026-10-10: D2 SoC voltage (fixed).

### BC-600 A table of live values changes its shape when a value gains a digit

- **Class**: a grid column sizes to its widest cell, and a value drawn as a plain label changes width with its text
  (9.9 % becoming 10.0 %, 999 MB/s becoming 1 000 MB/s, a stale age suffix), so the columns, and every card that
  sizes to them, move every second.
- **Seen in**: item 21 CPU-CORE-WIDTH, 2026-10-11: the per-core table of the CPU card; same code in the CCD and
  scheduler tables, Now card rows, the process table and the Sensors collector and storage cards.
- **Search**: `rg -n "Grid::new" crates/perfy/src` and every `named_value`, `weak_value`, `coloured_value` inside
  them. Left as they are: the History legend (item 19), the Compare tables (query answers), prose lines (Health,
  top bar), the summary tiles.
- **Prevention**: `widgets::live::cell` (fixed width, right-aligned, wider text cut with an ellipsis) with the width
  of the widest ordinary text of the unit (`live::unit_width`) or column (`live::texts_width`);
  `tests/common/shape.rs` compares the rectangles of a page over two data sets.
- **Regression test**: `ui_now_cpu` `the_cpu_tables_keep_their_shape_when_a_load_gains_a_digit`,
  `extreme_cpu_values_keep_the_shape_of_the_tables`; `ui_now` `the_tables_of_now_keep_their_shape_as_values_change`;
  `ui_sensors` `the_storage_card_keeps_its_shape_when_its_counters_gain_digits`; unit tests of `widgets::live`.
- **Instances**:
  - 2026-10-12: CPU card tables, Now card rows, process table, Sensors collector and storage cards (fixed).

### BC-660 A failpoint whose name is missing from the registry can never fire

- **Class**: a `failpoint::hit(name)` site whose name is not in `failpoint::ALL`: `PERFY_FAILPOINT=<name>` is parsed
  against `ALL`, so the point is never armed and a crash test of that transaction is impossible.
- **Seen in**: N1 (M2c freeze work), 2026-10-12: `migrate::FAILPOINT` (`migrate.before_commit`, M2c.19) was a literal
  outside `ALL`.
- **Search**: every `failpoint::hit(` in `crates/` (11 sites, one name each) against `ALL`.
- **Prevention**: `failpoint::armed::hit` asserts that the name is registered, so a test that reaches an
  unregistered point fails; the migration uses `failpoint::MIGRATE_BEFORE_COMMIT`.
- **Regression test**: `migrate::tests::a_crash_in_the_blob_rewrite_leaves_the_older_blob`.
- **Instances**:
  - 2026-10-12: `migrate.before_commit` (fixed).

### BC-681 An untrusted producer's well-formed records forwarded without a rate bound into a shared bounded queue

- **Class**: records that pass every format check are forwarded at whatever rate the producer sends them into a
  bounded queue that other producers or consumers share; a flood fills the queue and the consumer's connection is
  dropped, so one misbehaving producer takes the others' data down.
- **Seen in**: B1 (faults audit), 2026-10-12: the broker supervisor published every helper sample to the hub, whose
  64-record subscriber queue carries both sources.
- **Search**: `rg -n "sync_channel|try_send|SUBSCRIBER_QUEUE|MAX_SAMPLES_PER|rate_dropped" crates`: every path from
  an untrusted or vendor-code producer into a bounded queue or a log. Already bounded: the agent hub
  (`MAX_SAMPLES_PER_SERIES_S`), PresentMon child output (flood detector, R15), broker state events
  (`notice::Budget`); residual status alternation fixed by T5-F01 (BC-740).
- **Prevention**: a rate bound per producer before any shared queue, below the queue's size divided by the
  producers sharing it.
- **Regression test**: `perfy-broker`
  `broker::supervisor::tests::a_flooding_helper_cannot_drop_the_collector_subscription`,
  `the_sample_bucket_admits_a_burst_then_its_rate`.
- **Instances**:
  - 2026-10-12: B1, the broker hub (fixed: `SampleBucket`, 24 a second, burst 24).

### BC-682 A failing part given up for good instead of retried at a slow rate

- **Class**: after N failures in a window a part (a source, a thread, a host part) is stopped until the process
  restarts, so a transient fault or one triggered by one input keeps the part off for the rest of the uptime.
- **Seen in**: R28b-F01 (collector host parts in degraded mode), 2026-10-12, and the same rule in the agent's source
  containment (`contain.rs`: after 5 panics without a quiet 10 min, never rebuilt).
- **Search**: `rg -n -i "given up|give up|not restarted|build_at = None|degraded" crates`. Standing exception: the
  broker supervisor retries at the longest backoff in CrashLoop.
- **Prevention**: a give-up becomes a slow retry (one attempt per window) with the state reported.
- **Regression test**: `perfy-agent`
  `contain::tests::a_source_that_keeps_panicking_is_tried_again_once_per_quiet_window_after_the_restarts`,
  `only_a_quiet_run_since_the_last_build_resets_the_restarts`, `a_failed_rebuild_after_a_panic_is_retried_and_reported`;
  `perfy-collector` `host::fault_tests::os_a_degraded_host_exits_again_once_the_oldest_exit_leaves_the_hour`,
  `exits::tests::a_degraded_part_is_tried_again_once_the_oldest_exit_leaves_the_hour`; `perfy-collect`
  `runtime::tests::faults::a_provider_that_keeps_panicking_is_tried_again_once_per_quiet_window_after_the_restarts`,
  `a_provider_past_its_restarts_samples_again_once_the_fault_is_gone`,
  `a_given_up_sink_is_offered_a_frame_again_once_per_quiet_window`,
  `a_hung_provider_past_its_restarts_is_tried_again_after_the_quiet_window`,
  `the_fast_lane_past_its_restarts_is_restarted_after_the_quiet_window`.
- **Instances**:
  - 2026-10-12: the agent's source containment, `SourceThread::panicked` (fixed: one attempt per `FORGET`).
  - 2026-10-12 (N1 round 2, track C): collector host degraded parts (R28b-F01, fixed: `exits::action`, 3 exits/hour).
  - 2026-10-13 (N2 track B): `perfy-collect` `runtime.rs` provider, hung-provider, fast-lane and sink give-ups (fixed:
    one retry per `panic_forget_us`, 10 min; BC-743 does not apply).
  - 2026-10-12: T5-F03, a rebuild after a panic that returned `Err` was never retried (fixed; BC-742).

### BC-683 A failure state reported once, on the connection that was open then

- **Class**: a component reports a failure (a panic, a hang, a stopped part) as a one-off message on the current
  connection; a consumer that connects later sees a silent source instead of a failed one, so the failure is
  invisible exactly when it lasts.
- **Seen in**: R28b-F02 (degraded state not visible), 2026-10-12, agent side: `contain::SourceThread::panicked` sent
  `Unavailable{Panicked}` only while connected, and `Runner::hang` reported `Unavailable{Hung}` once per hang.
- **Search**: `rg -n "SourceStatus::Unavailable" crates/perfy-agent/src crates/perfy-broker/src`: every status sent
  as an event rather than kept as state. Not bugs: the broker hub keeps each source's status for new subscribers;
  the agent's sources resend theirs in `connected()`.
- **Prevention**: a failure is state (kept and replayed to each consumer), not an event.
- **Regression test**: `perfy-agent` `contain::tests::a_source_down_after_a_panic_reports_it_to_a_new_connection`,
  `a_source_still_hung_is_reported_to_a_new_connection`; `perfy-collector`
  `doctor::tests::the_host_exits_are_listed_and_a_degraded_part_is_a_problem`.
- **Instances**:
  - 2026-10-12: the agent's source containment (fixed).
  - 2026-10-12 (N1 round 2, track C): collector host parts (R28b-F02): degraded part sent in every `Status`;
    `doctor` lists `host-exits.txt`. Open: a reason code of its own (wire and perfy-model change) and display names
    for `host-runtime` and `host-store` (crates/perfy, track U).

### BC-684 A build identified by a version that two builds can share

- **Class**: an elevated check binds evidence (a log record, a running binary) to the staged build by its product
  version alone, although development packages of the same hour share one ProductVersion (ICE61
  AllowSameVersionUpgrades), so a record of the previous package passes as the new one's.
- **Seen in**: R25b-F03, 2026-10-12: `Test-PerfyCollectorStartRecord` matched `version="<ProductVersion> (`.
- **Search**: `rg -n "ProductVersion|version=\"" scripts/admin/PerfyAdmin.psm1` and every comparison with the staged
  version. Not instances: the UpgradeCode check and the ProductCode-differs check.
- **Prevention**: evidence is bound to the commit as well as the version (`-Commit`: the record must name the staged
  lint record's first 7 commit digits).
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): "another commit of the same version
  does not match", "a record of another commit of the same version does not count".
- **Instances**:
  - 2026-10-12: R25b-F03 (fixed).

### BC-680 A range check that also hid a sentinel or decided a detection

- **Class**: a physical-range filter on decoded values was the only thing that kept a "no reading" sentinel out
  (an open input decoding to -128 °C, an all-ones register decoding to 206.875 °C) or that made a device detection
  fail on a register that is not the expected one; removing the filter (DEC-125) silently turns the sentinel into a
  stored reading or detects a device that is not there.
- **Seen in**: IMPL-BOUNDARY, 2026-10-12: `nct6687::temperature` (0x80, an open input), `zen_thermal::tctl` and
  `ccd_temperature` (all-ones SMN read), `pawnio_helper::detect_cpu` (detection relied on the decoders' range).
- **Search**: for every range filter removed or relaxed, list the inputs it refused, which are sentinels, and which
  callers use `is_some()`/`is_none()` as a presence test: `rg -n "is_none\(\)|is_some\(\)" crates/perfy-broker/src`
  next to each decoder call, and `rg -n "0xFF|u32::MAX|u16::MAX|-1\.0" crates/perfy-model/src/board.rs
  crates/perfy-gpu-nvidia/src/units.rs crates/perfy-wire/src/broker.rs`. Already explicit: SPD5118 all-ones word,
  Super I/O 0xFF pairs, Kraken coolant tenths byte, NVML unknown performance state, the SDK's -1.
- **Prevention**: sentinels are refused by an explicit test next to the decoder, never by a range; detection calls
  `board::plausible` itself.
- **Regression test**: `perfy-model` `board::tests::nct::temperatures_are_whole_degrees_plus_the_half_bit`,
  `board::tests::zen::tctl_is_eighth_degrees_with_the_range_offset`,
  `board::tests::zen::ccd_temperatures_need_the_valid_bit`; `perfy-broker`
  `pawnio_helper::tests::detection_refuses_an_implausible_first_reading`,
  `implausible_readings_of_detected_devices_are_sent_as_decoded`; `perfy-collector`
  `agent_hub::tests::non_finite_gpu_values_are_dropped_and_extreme_finite_ones_kept`,
  `non_finite_cooler_values_are_dropped_and_extreme_finite_ones_kept`.
- **Instances**:
  - 2026-10-12: IMPL-BOUNDARY (fixed).
  - 2026-10-12: IMPL-BOUNDARY collector side (T5-F07): `agent_hub` `samples_in`, `cooler_in` keep `is_finite` only
    (the agent filters NVML and ADLX sentinels before sending).

### BC-700 An optional step whose error fails its whole periodic job

- **Class**: a best-effort step (space reclaim, cleanup) runs inside a periodic job before the job's completion mark
  and propagates its error with `?`, so one failure leaves the whole job due again and the scheduler reruns every
  step at each pass (every 60 s for the daily job); or the step has no budget and holds its thread until it ends.
- **Seen in**: T4-F04 and T4-F05, 2026-10-12: `compact::vacuum_if_due` ran last in `jobs::run_daily_keeping` with `?`
  before `set_mark(DAILY_KEY)` and released the whole free list in one loop on the writer thread.
- **Search**: `rg -n "set_mark\(" crates/perfy-store/src` (every completion mark and the steps before it) and
  `rg -n "fn maintain|_if_due|fn is_due" crates`. Standing exceptions: rollups, compaction, process aggregates,
  label rollups and retention are required steps with their own resume marks; the agent audits (`audit_if_due`) and
  the collector's refusal log have their own timers.
- **Prevention**: a best-effort step reports its error in the job's report (`JobReport::vacuum_error`) and never
  decides the completion mark; a step that can run long has a budget per pass (16 384 pages, `Writer::continue_vacuum`,
  not attempted in disk-full mode).
- **Regression test**: `perfy-store` `jobs::tests::a_failed_vacuum_is_reported_and_retried_the_next_night`,
  `jobs::tests::the_writer_continues_a_vacuum_that_stopped_at_its_budget`,
  `compact::tests::the_vacuum_stops_at_its_budget_and_the_next_pass_continues`,
  `writer::full_tests::a_pending_vacuum_waits_while_the_disk_is_full`.
- **Instances**:
  - 2026-10-12: T4-F04, T4-F05 (fixed).
  - 2026-11-17 (item 264): a failed step of the daily job (rollup, compaction, relabel) ended the job
    before retention, so old data stayed while that step kept failing; every step now runs, the first
    error is returned and the `daily` mark stays unset; L1 retention stops before the day the rollup
    works on. Regression tests: the `perfy-store` job tests of a failed compaction and a failed rollup.

### BC-701 A resumable batch walk that stops for good at one bad row

- **Class**: a walk over stored rows that is meant to finish (a migration, a job over every row) returns an error at
  the first row that does not decode; every rerun meets the same row first, so later rows and tables are never
  processed and the walk never reports done.
- **Seen in**: T4-F02, 2026-10-12: `migrate::migrate` returned `Undecodable` at the first blob that did not decode.
- **Search**: `rg -n "reencode|decode_[a-z_]+\(" crates/perfy-store/src` outside the decoders: every loop over stored
  rows that decodes each one. Not instances: rollups, day compaction, process aggregates and label rollups collect
  `CorruptRow`s for the writer to quarantine; queries report a decode error per request.
- **Prevention**: a bad row is moved aside (`quarantine::move_row`) or counted and the walk continues; only a
  condition that makes the whole walk unsafe stops it (a blob newer than the build, `MigrateError::NewerBlob`).
- **Regression test**: `perfy-store` `migrate::tests::an_undecodable_blob_is_quarantined_and_the_migration_goes_on`,
  `migrate::tests::a_newer_blob_stops_the_migration_and_is_not_quarantined`.
- **Instances**:
  - 2026-10-12: T4-F02 (fixed).

### BC-702 A size checked by a later decoder, after the columns it bounds were allocated

- **Class**: a decoder reads a count, decodes (and allocates) columns of that many values, and only a later column's
  decoder refuses the count; the refusal holds, but the allocation before it is as large as the outer, looser cap
  allows.
- **Seen in**: T4-F06, 2026-10-12: `procs::decode_segments` decoded the gaps column (up to 2^22 values, 32 MiB)
  before `decode_validity(rows)` refused any segment above 2^20 rows.
- **Search**: `rg -n "decode_validity\(|r\.count\(" crates/perfy-store/src`: for every capped count, the columns
  decoded with the same `n` before the check. Not instances: the version 0-2 process path, stage, chunk and the
  optional columns.
- **Prevention**: a count is checked against the tightest cap of every column it sizes before the first of them is
  decoded (`rows > MAX_SEGMENT_ROWS` refused right after the counts are summed; a compile-time assertion ties the
  encoder's caps to it).
- **Regression test**: `perfy-store` `procs::tests::a_segment_above_the_validity_cap_is_refused_before_its_row_columns`.
- **Instances**:
  - 2026-10-12: T4-F06 (fixed).

### BC-703 A format version raised without the deployed path that moves existing data to it

- **Class**: a build raises the version its persistent state must have and refuses the older one at start, while the
  step that moves the older state forward exists only as a manual command; an upgrade that does not run that
  command leaves a service that exits at every start.
- **Seen in**: T4-F01 (freeze branch), 2026-10-12: `SCHEMA_VERSION` 1 with `db::open` refusing v0, the migration only
  in `perfy-collector migrate`.
- **Search**: `rg -n "UnsupportedVersion|_VERSION" crates/perfy-store/src/db.rs crates/perfy-model/src/config.rs
  crates/perfy-collector/src`. Not instances: the configuration's `config_version` (an invalid file is reported and
  defaults run), blob versions (decoders keep each version), replay traces (inputs).
- **Prevention**: a version bump of deployed state ships with the step that runs on the deployed path (the service's
  own start: the host migrates an older store after `perfy.lock` and before `Writer::resume`), not only a command.
- **Regression test**: `perfy-collector`
  `host::fault_tests::os_a_host_started_on_an_older_store_migrates_it_and_serves`.
- **Instances**:
  - 2026-10-12: T4-F01 (fixed on `wt/n1-freeze`).

### BC-720 Work abandoned by its caller's time-out keeps running at the worker's priority

- **Class**: a caller waits on a worker with a time-out and answers `Timeout`, but nothing tells the worker; the job
  runs to its end, holding a thread (above normal since STRESS-Q) and CPU for nobody.
- **Seen in**: T3-F01 (N1 security review), 2026-10-12: the query pool answered `Timeout` after 5 s and the SQLite
  read went on (SG2 B1-F05, open since M3a).
- **Search**: `rg -n "recv_timeout" crates --glob "!**/tests/**"`: every `Timeout` arm that returns without
  signalling the job. Standing exceptions: `perfy_collect::inventory::read_with_wait` leaves a blocked file read that
  cannot be cancelled (bounded by `MAX_WAITING_READS`); the writer, inventory, broker and agent waits are event
  loops, not jobs.
- **Prevention**: a job that a caller can give up gets a cancel signal its long steps observe
  (`perfy_store::interrupt` for store reads: views register their connection, the caller interrupts them).
- **Regression test**: `perfy-collector` `ipc::pool::tests::a_running_job_whose_caller_timed_out_is_interrupted`;
  `perfy-store` `view::tests::an_interrupt_stops_the_running_statement_of_a_scoped_view`.
- **Instances**:
  - 2026-10-12: T3-F01 (fixed).

### BC-721 A thread raised above normal does client-driven work without a rate bound

- **Class**: a thread is raised above normal so that it answers under full load, but what it does is driven by an
  untrusted client (request decoding, inline replies, pushes); a client that sends as fast as it can gets
  above-normal CPU charged to the service, ahead of its own normal-priority collection.
- **Seen in**: T3-F02 (N1 security review), 2026-10-12: the UI pipe's connection threads (LOAD-TIMEOUT) answered
  requests inline with no request-rate bound.
- **Search**: `rg -n "above_normal_priority" crates`: every caller and what the raised thread does per client
  message. Bounded already: the query pool (5 s timeout, SQLite interrupt, BC-720), agent connections (64 KiB/s byte
  budget), the accept thread (at most 16 connections and 4 per SID, above normal on purpose).
- **Prevention**: a raised thread that serves a client has a budget (`ipc::budget`); beyond it, it runs at normal
  priority or refuses.
- **Regression test**: `perfy-collector`
  `ipc::session::tests::os_a_connection_beyond_its_budget_is_served_at_normal_priority`,
  `ipc::budget::tests::*`; `perfy-win` `sched::tests::os_a_raised_thread_can_go_back_to_normal`.
- **Instances**:
  - 2026-10-12: T3-F02 (fixed).

### BC-722 A job and its caller time out on two deadlines

- **Class**: the job side computes "the caller has been answered" from one instant and the caller waits its full
  timeout from a later one; a job dropped in between closes the answer channel while the caller still waits, and
  the caller reads the disconnect as another failure (here "the server is stopping").
- **Seen in**: T3-F03 (N1 security review), 2026-10-12: `QueryPool::run` answered `Gone` for a job dropped at its
  deadline.
- **Search**: `rg -n "recv_timeout\(timeout\)|Disconnected\) =>" crates` next to a job-side deadline. Not an
  instance: the writer thread's `ask` has no job-side deadline.
- **Prevention**: compute one deadline and wait `deadline.saturating_duration_since(now)`; map a disconnect to the
  stop only when the stop flag is set.
- **Regression test**: `perfy-collector` `ipc::pool::tests::a_job_dropped_at_its_deadline_is_answered_timeout_not_gone`.
- **Instances**:
  - 2026-10-12: T3-F03 (fixed).

### BC-723 A type-state guarantee with a public way around it

- **Class**: a type marks a value that passed checks (`VerifiedFile`: steps 1 to 5 of the vendor verification), but
  the unchecked type it wraps still exposes the privileged step (`HeldFile::while_held`, start a process), so a
  later caller can skip the checks without a compiler error.
- **Seen in**: R26c-F01 and R26c-F02, 2026-10-12: `HeldFile::while_held` was public and the hw test of PresentMon
  started the tool through it.
- **Search**: the public methods of every unchecked type that a checked type wraps: `rg -n "pub fn"
  crates/perfy-win/src/vendor.rs` between `impl HeldFile` and `impl VerifiedFile`. Fine: `open`, `open_with`, `path`,
  `check_acl`, `other_names`, `read_all`, `check_signature` load nothing; `load_verified` is private.
- **Prevention**: the privileged step exists only on the checked type; a `compile_fail` doctest per escape
  (`VerifiedFile`'s docs: no `load` on `HeldFile`, no public constructor, no `HeldFile::while_held`), each snippet
  checked to compile once its restriction is lifted (stable rustdoc ignores error codes).
- **Regression test**: the three `compile_fail` doctests of `perfy_win::vendor::VerifiedFile`; `perfy-collect`
  `presentmon_hw` `hw_presentmon_the_fetched_executable_matches_the_pin` (hw tier; also asserts `verify_pinned`
  refuses the user-writable tools folder).
- **Instances**:
  - 2026-10-12: R26c-F01, R26c-F02 (fixed: `while_held` private).

### BC-724 A late answer after a client time-out breaks the connection

- **Class**: a request/reply client gives up waiting (time-out) but keeps the connection; the server answers the
  abandoned request later, and the next request reads that answer, sees the wrong `req_id` and fails with
  "unexpected answer", so one slow query costs the client its pipe.
- **Seen in**: N1 round 2, track C, 2026-10-12: `perfy_ipc::client::Client::request` returned `Unexpected` for a
  reply or error to an earlier request.
- **Search**: `rg -n "req_id" crates --glob "!**/tests/**"` on the client side. Not instances: the broker and agent
  links are record streams with sequence numbers.
- **Prevention**: a client that keeps its connection after a time-out remembers the abandoned ids (up to 16, one late
  reply or error skipped for each).
- **Regression test**: `perfy-ipc` `client::tests::os_a_late_reply_to_a_timed_out_request_is_skipped`.
- **Instances**:
  - 2026-10-12: `Client::request` (fixed).

### BC-760 A page that panics takes the whole window down

- **Class**: nothing caught a panic while a page drew, so one page that met data it could not handle ended the
  window, with the side bar, the top line and every other page (AGENTS.md section 15).
- **Seen in**: N1 round 2, item 5 FAULTS-UI, 2026-10-12: no `catch_unwind` in `crates/perfy`; the first hostile-data
  run found four panics and one hang (BC-761 to BC-764).
- **Search**: `rg -n catch_unwind crates/perfy/src`. The chrome (top bar, side bar, banner) is not guarded: it draws
  from the model, not page state, and the property test draws it with every hostile data set.
- **Prevention**: `ui::guard` catches a panic at the page boundary (`pages::show_page` behind `App::draw_page`),
  shows "<page> could not be drawn" with "Try again now", and redraws after a back-off (1 s doubling to 30 s).
  `tests/ui_faults.rs` runs every page over seeded hostile data (`tests/common/hostile.rs`) and reads
  `App::page_fault`, so the guard cannot hide a panic from the tests.
- **Regression test**: `ui_faults` `a_page_that_panics_shows_a_notice_while_the_other_pages_keep_working`,
  `a_failed_page_is_drawn_again_after_its_back_off_and_the_back_off_doubles`, `try_again_now_draws_the_page_at_once`,
  `a_page_that_draws_again_replaces_its_notice`; `ui::guard::tests`.
- **Instances**:
  - 2026-10-12: all pages (fixed).

### BC-761 A time read from the pipe is added to or subtracted from without a bound

- **Class**: the wire carries any `i64` as a time; a page that computes `t - from`, `days * US_PER_DAY` or `t + 1 s`
  on it overflows, which is a panic in release builds (overflow checks are on).
- **Seen in**: the hostile-data property test, 2026-10-12: `tz::rule_local_us`, `lanes::x_of`, `lanes::t_at`,
  `timeline.rs` (`to - SECOND_US`, `start + SECOND_US`, and more).
- **Search**: every `.micros()` expression with `+`, `-` or `*` in `crates/perfy/src/ui`; the sites of
  `pages/timeline.rs`, `lanes.rs`, `tz.rs`, `pages/history/axis.rs`.
- **Prevention**: one boundary: `ui::sane::event` brings every time of an answer or push within +-2^60 us at
  `App::poll`; functions that take a time from elsewhere (`tz`, `lanes`, `axis`) saturate or refuse a bound past
  4e12 s.
- **Regression test**: `tz::tests::extreme_instants_never_overflow`, `lanes::tests::extreme_times_map_without_overflow`,
  `sane::tests`, `axis::tests::time_marks_over_absurd_ranges_do_not_overflow`, `ui_faults`
  `every_page_draws_hostile_data`.
- **Instances**:
  - 2026-10-12: `tz.rs`, `lanes.rs`, `history/axis.rs` (fixed); every page through `sane` (fixed).

### BC-762 A factor read from the pipe passed to a colour function that panics on NaN

- **Class**: egui's `gamma_multiply` and `linear_multiply` assert that the factor is finite; `f32::clamp` keeps a NaN,
  so `confidence.clamp(0.0, 1.0)` is not a guard.
- **Seen in**: `timeline.rs` `shaded` (a run's confidence), 2026-10-12.
- **Search**: `rg -n "gamma_multiply|linear_multiply|lerp" crates/perfy/src` (the other sites take constants).
- **Prevention**: a value from data is filtered with `is_finite` before it becomes a factor.
- **Regression test**: `timeline::tests::a_segment_shade_survives_any_confidence`.
- **Instances**:
  - 2026-10-12: `pages/timeline.rs` `shaded` (fixed).

### BC-763 A grid or mark list sized by the data's range is built without a bound

- **Class**: marks computed as `(first..=last)` from `(lo / step).ceil() as i64` over a range of absurd values
  (+-1e300) are billions long, or overflow in `first + k * step`: the window hangs or panics drawing a chart.
- **Seen in**: `history/axis.rs` `value_marks_of` (hang) and `time_marks_at` (overflow), 2026-10-12.
- **Search**: every `as i64` range and every `(0..)` generator in `crates/perfy/src/ui`; the other sites are bounded
  by a constant (`DUAL_INTERVALS`, 10 000 marks).
- **Prevention**: `mark_count` counts without building; `value_marks_of` returns no marks beyond 400; time bounds past
  4e12 s give no marks.
- **Regression test**: `axis::tests::value_grids_over_absurd_ranges_are_small_and_immediate`,
  `axis::tests::time_marks_over_absurd_ranges_do_not_overflow`.
- **Instances**:
  - 2026-10-12: `history/axis.rs` (fixed).

### BC-764 A plotted value beyond f32 reaches egui_plot, whose dashed lines are drawn one shape per dash

- **Class**: a reading times a display factor can reach 1e300 or infinity; egui_plot works in `f32` screen space and
  draws a dashed or dotted line as one shape per dash along its whole length, so the line never ends (a hang of the
  window, not a panic, which the guard cannot catch).
- **Seen in**: `history/chart.rs` `Map::y` and `reachable` (clamped only with fixed bounds), 2026-10-12; found as a
  hang of the hostile-data property test.
- **Search**: every `PlotPoint::new` and `Line::new` in `crates/perfy/src` (History is the only egui_plot user with
  data; the CPU chart plots 0 to 100).
- **Prevention**: `Map::y` and `reachable` bring a plotted value within +-1e30 (`PLOT_LIMIT`).
- **Regression test**: `chart::tests::absurd_readings_reach_the_plot_within_the_limit`, `ui_faults`
  `every_page_draws_hostile_data`.
- **Instances**:
  - 2026-10-12: `history/chart.rs` (fixed).

### BC-765 A list built once per time unit of a span read from the pipe

- **Class**: `timeline::strips` made one bin per 5 minutes along each run of a reply; a run of years (the wire
  carries any pair of times) makes billions of entries and fills the machine's memory (37 GB seen) instead of
  failing. The panic guard does not help: nothing panics.
- **Seen in**: the hostile-data campaign once it pressed the page's buttons ("5 min"), 2026-10-12.
- **Search**: `rg -n "while at <|for .* in .*\.\." crates/perfy/src`: every loop and `collect` whose length is a time
  span divided by a step in `crates/perfy/src/ui`. Fine: lanes, heat strip and charts draw from the columns of an
  answer (at most 8 192) or the range the page asked for.
- **Prevention**: `strips` ignores a run of more than `MAX_RUN_BINS` (100 000) bins; the campaign runs with a memory
  watch when repeated by case (`PERFY_TEST_CASE`).
- **Regression test**: `timeline::tests::a_run_far_longer_than_any_range_makes_no_bins`.
- **Instances**:
  - 2026-10-12: `pages/timeline.rs` `strips` (fixed).

### BC-766 Text that wraps or sizes its column to its value moves a page every second

- **Class**: the second half of BC-600. A tile whose secondary text wraps when a value gains a digit changes height
  and moves the page below; a legend column that sizes to its widest cell moves with the cursor; a sentence in a
  card (the frame state, "n other processes") changes the width of what it sits in.
- **Seen in**: N1 round 2, item 21 rest, 2026-10-12: the Now summary tiles (`widgets::tile`), the History legend
  values, the "n other processes" line and the Frame state sentence.
- **Search**: `rg -n "named_value\(" crates/perfy/src` outside the cells of BC-600; what is left is a prose line, a
  single field, or a card of fixed content (Health, Settings, Compare's tables).
- **Prevention**: a tile's texts are one line cut with an ellipsis (`named_value_truncated`; `Secondary::sentence`
  keeps the wrapping of a reason or device name); legend values are `live::cell`s of the unit's widest ordinary
  text (`legend::row_widths`); sentences are `live::sentence` cells as wide as the widest text they can say.
  `tests/common/shape.rs` compares tiles by left edge and rows and sentences by whole rectangle.
- **Regression test**: `ui_now` `the_summary_tiles_keep_their_shape_as_values_change`,
  `the_sentences_of_now_keep_their_footprint`; `ui_history_chart` `the_history_legend_keeps_its_shape_as_values_change`.
- **Instances**:
  - 2026-10-12: summary tiles, History legend, "n other processes", Frame state (fixed).

### BC-740 A record kind left out of a flood bound because dropping it would be wrong

- **Class**: a producer's records are rate-limited, but one kind is exempted because dropping it would leave the
  consumer with a wrong state (a status, a configuration, an end marker); the exempted kind alone still floods the
  shared queue. The bound for such a kind ends the producer instead of dropping the record.
- **Seen in**: T5-F01 (N1 security review of B1), 2026-10-12: the broker supervisor rate-limited helper samples but
  published every status change; a helper alternating Running and Unavailable ended the collector's connection.
- **Search**: `rg -n "Bucket|take\(Instant|RATE|BURST" crates/perfy-broker crates/perfy-agent`, and each producer
  that feeds `Hub::status`. Not instances: the broker host's own statuses (a few per run); the agent's statuses (one
  status slot per kind in `agent_hub.rs`, no queue).
- **Prevention**: every record kind from an untrusted producer passes a bound; where a dropped record would be wrong,
  the bound ends the producer (`StatusBucket`, 4 a second, burst 4) and the status published next says why.
- **Regression test**: `perfy-broker`
  `broker::supervisor::tests::a_status_flooding_helper_cannot_drop_the_collector_subscription`,
  `the_flood_limits_fit_the_subscriber_queue`.
- **Instances**:
  - 2026-10-12: T5-F01, the broker supervisor (fixed).

### BC-741 A flood limit that drops the excess but never ends the producer, behind an unbounded queue

- **Class**: a rate limit drops what an untrusted producer sends beyond it, but the producer keeps running for ever,
  and the records reach the limit through an unbounded queue; the consumer's threads stay busy and the queue grows
  while the consumer stalls.
- **Seen in**: T5-F02 (N1 security review of B1), 2026-10-12: the broker supervisor dropped a flooding helper's
  excess samples but never stopped it, and its record reader used an unbounded `mpsc::channel`.
- **Search**: `rg -n "mpsc::channel\(|= channel\(\)" crates/perfy-broker crates/perfy-agent crates/perfy-gpu-amd
  crates/perfy-gpu-nvidia`, each producer checked. Not instances: the broker console's stdin watcher and service
  control queue (trusted, rare), the agent's source-to-connection queue (drained by a connection thread whose writes
  time out after 2 s, `link.rs`).
- **Prevention**: a queue that carries an untrusted producer's records is bounded (`sync_channel` of `RECORD_QUEUE`
  = 256), and a producer that keeps passing its rate limit is ended (above `MAX_DROPPED` = 240 dropped samples).
- **Regression test**: `perfy-broker` `broker::supervisor::tests::a_helper_that_keeps_flooding_is_ended`,
  `the_record_queue_is_bounded`.
- **Instances**:
  - 2026-10-12: T5-F02, the broker supervisor (fixed).

### BC-742 A replayed failure status not replaced when a later step fails differently

- **Class**: a component keeps the last failure report to replay it (to a new connection, a new client), but a later
  step on the same path (a rebuild, a retry, a reopen) fails another way without replacing it; the replay then
  states something false ("tried again in 600 s" for a source that will not be tried again).
- **Seen in**: T5-F03 (N1 security review of R28b-F01/F02), 2026-10-12: the agent's `SourceThread::build` logged an
  `Err` from a rebuild after a panic but kept the panic report in `failure`.
- **Search**: `rg -n "failure = |failure: Option|hung_detail|replay" crates/perfy-agent crates/perfy-broker`: every
  stored status that is replayed, and each path that ends the state it describes. Not instances: `Runner::hang`
  (cleared when the call returns); the broker hub's statuses (every supervisor path publishes the state it enters).
- **Prevention**: each transition out of a reported failure sets or clears the stored report in the same place
  (`contain.rs`: the build error replaces it, a good build clears it).
- **Regression test**: `perfy-agent` `contain::tests::a_failed_rebuild_after_a_panic_is_retried_and_reported`,
  `a_source_whose_first_build_fails_is_not_retried`.
- **Instances**:
  - 2026-10-12: T5-F03, the agent's source containment (fixed).

### BC-743 A retry without end on a path whose failure leaks

- **Class**: a part is retried for ever (BC-682's slow retry), but each failure can leak what the part held (a
  panicking drop, a handle not closed, a thread left in its call); over a long uptime the leaks add up without bound.
- **Seen in**: T5-F04 (N1 security review of R28b-F01), 2026-10-12: the agent rebuilds a panicking source once per
  10 min; a drop that panics inside `catch_unwind` leaks what its `Drop::drop` had not released (about 430 times over
  the 72 h soak). A field drop that panics during unwind aborts the agent (N1r2b-I02, residual AR13 in
  threat-model.md).
- **Search**: `rg -n "catch_unwind|FORGET|backoff" crates/perfy-agent crates/perfy-broker crates/perfy-gpu-amd
  crates/perfy-gpu-nvidia`: every retry loop and what a failed attempt leaves behind. Not instances: the broker
  supervisor's helper restarts (the job closes the process), a hung agent call (no new thread is started).
- **Prevention**: a retry without end only on a path that releases everything on failure; otherwise count what leaks
  and stop at a bound (`MAX_LEAKS` = 6 in `SourceThread::panicked_at`), reported as state.
- **Regression test**: `perfy-agent` `contain::tests::a_source_that_leaks_on_each_panic_is_not_rebuilt_without_bound`.
- **Instances**:
  - 2026-10-12: T5-F04, the agent's source containment (fixed).

### BC-744 A "before the first event" reference taken from a later observation when the first one failed

- **Class**: a reference meant to describe the state before an event (a first load, a first start) is set by the
  first observation that succeeds, so when the observation at the event failed, a later one, taken after the event
  changed the state, becomes the reference.
- **Seen in**: T5-F05 (N1 security review of R26c-F03), 2026-10-12: `perfy-gpu-nvidia` set the NVML attribution base
  from the first module listing that succeeded, which brought back the NVML reload loop.
- **Search**: `rg -n "OnceLock|get_or_init|first_start|before_load" crates/perfy-agent crates/perfy-broker
  crates/perfy-gpu-amd crates/perfy-gpu-nvidia`. Not instances: the broker's first-start settle (reference taken
  before the first helper start), the AMD loaders (no attribution cache).
- **Prevention**: the reference is fixed at the event itself, including the "observation failed" outcome.
- **Regression test**: `perfy-gpu-nvidia` `monitor::tests::a_listing_after_the_first_load_never_becomes_the_base`.
- **Instances**:
  - 2026-10-12: T5-F05, the NVML attribution base (fixed).

### BC-780 A rate or liveness limit judged at processing time behind a queue

- **Class**: records from a producer pass a queue to a consumer that can stall (a snapshot, an event-log write, a
  lock); the consumer charges its rate limit or checks its liveness deadline when it processes each record, so
  records that queued during the stall look like a burst, or the producer looks silent, and a healthy producer is
  ended.
- **Seen in**: N1r2b-L01 (N1 security review, round 2 (b)), 2026-10-13: the broker supervisor took its sample and
  status tokens at `Instant::now()` when processing and killed the helper as hung when its heartbeat deadline passed
  while records were queued.
- **Search**: `rg -n "take\(Instant::now\(\)\)|now >= deadline|recv_timeout" crates/perfy-broker crates/perfy-agent
  crates/perfy-gpu-amd crates/perfy-gpu-nvidia`: every consumer of a queue that applies a time-based limit. Not
  instances: the agent's `Runner::hang` (the call's own start time), the broker server's subscriber forwarding, the
  state-event budget, the console host's input loop.
- **Prevention**: a time limit on records behind a queue uses the time each record arrived, stamped where it is read
  (`Event::Helper(generation, Instant, Msg)`; a passed deadline first looks for a record that arrived by then).
- **Regression test**: `perfy-broker`
  `broker::supervisor::tests::statuses_queued_behind_a_held_supervisor_are_charged_at_their_arrival`,
  `a_supervisor_held_past_the_heartbeat_does_not_end_a_helper_that_kept_sending`.
- **Instances**:
  - 2026-10-13: N1r2b-L01, the broker supervisor (fixed).

### BC-781 An end-of-run bound on a count that only grows over the run

- **Class**: a producer is ended when a count of its misbehaviour (drops, errors, retries) passes a bound, but the
  count never decays within the run; a healthy producer that runs long enough reaches the bound through rare,
  spread-out noise and is ended as if it had flooded.
- **Seen in**: N1r2b-L02 (N1 security review, round 2 (b)), 2026-10-13: the broker supervisor ended a helper run
  after 241 dropped samples in total, however long the run.
- **Search**: `rg -n "saturating_add\(1\)|MAX_[A-Z_]+" crates/perfy-broker crates/perfy-agent crates/perfy-gpu-amd
  crates/perfy-gpu-nvidia`: every counter compared with a bound that ends or gives up, and whether something resets
  or decays it. Standing exceptions: the agent's `leaks` never reset by design (T5-F04); consecutive counters
  (`MAX_FAILED_CYCLES`, `MAX_READ_FAILURES`), the supervisor's restart `failures` (reset by `stable_run`) and the
  agent's `panics` (reset after `FORGET`) are fine.
- **Prevention**: a bound that ends a producer for a rate counts in a window or decays (`DropAllowance`: a bucket of
  240 drops refilled 4 a second); a total is kept only where each unit is a lasting cost.
- **Regression test**: `perfy-broker` `broker::supervisor::tests::drops_spread_over_a_long_run_do_not_end_it`,
  `a_sustained_flood_ends_the_run`.
- **Instances**:
  - 2026-10-13: N1r2b-L02, the broker supervisor (fixed).

### BC-782 An event written on a path that an untrusted producer can repeat, outside the event budget

- **Class**: a component limits the event-log writes a producer can cause (a budget per hour), but one path writes
  next to the budget, once per run or per failure; a producer that can end its own runs repeats that path without
  bound over days, and the unbudgeted events rotate the evidence events out of the log.
- **Seen in**: N1r2b-L03 (N1 security review, round 2 (b)), 2026-10-13: the broker supervisor wrote its status-flood
  and first-drop sample errors outside `notice::Budget` (about 1400 a day for a helper flooding after each
  `stable_run`).
- **Search**: `rg -n "error_event\(|notices\.(error|info)\(" crates/perfy-broker crates/perfy-collector/src/broker_link*
  crates/perfy-agent`: every event write and what triggers it. Not instances: side-effect and persist errors (the
  source is disabled after one), the client-admitted event (only the collector's SID), the bus-mutex events (once at
  broker start). The same in the collector's log: the status notes of its providers (`perfy-collect`
  `assembler::set_status`) and the runtime's lines (`rg -n "self.log\(" crates/perfy-collect/src/runtime.rs`); not
  instances: a restart after a hung call waits for the hang limit and a backoff, a stop's abandoned lanes are noted
  once per stop.
- **Prevention**: an event a producer can trigger repeatedly takes from the event budget (`Run::budgeted_error`); only
  events after which the producer cannot trigger them again stay outside it. A status note that a component can
  toggle (absent and present in turn, a count in an Unavailable detail) takes the note interval, counts the changes
  it leaves out, and notes the status that holds once the interval has passed; only a provider leaving its group is
  noted at once. Events a producer can repeat within a run (its status changes) take a budget apart from the
  events the evidence reads (a verified start, the end of a run), so they cannot leave those out
  (`Run::relay_budget`).
- **Regression test**: `perfy-broker` `broker::supervisor::tests::sample_flood_events_are_limited_by_the_event_budget`,
  `status_flood_events_are_limited_by_the_event_budget`,
  `a_flapping_helper_status_leaves_the_supervisor_its_own_budget` (failed before the fix: 30 events, the evidence,
  `CrashLoop` and `Hung` left out); `perfy-collect` `assembler::tests`
  `changes_to_and_from_unavailable_are_noted_at_most_once_a_minute` (179 notes in 3 minutes before the fix, 3
  after), `an_unavailable_detail_that_changes_at_every_report_is_noted_at_most_once_a_minute`,
  `the_status_that_holds_after_a_change_left_out_is_noted_once_the_minute_has_passed`,
  `a_provider_that_leaves_its_group_is_noted_at_once`.
- **Instances**:
  - 2026-10-13: N1r2b-L03, the broker supervisor (fixed).
  - 2026-11-16 (item 292, security review I4): the collector's assembler noted every change to and from Unavailable,
    and every change of an Unavailable detail, at the report that made it: the Ryzen Master source absent and
    present in turn (a record of zeros skipped among readings) or contended (the broker's skipped count changes
    every second) wrote a line a second to the collector's log (fixed: `assembler::set_status`).
  - 2026-11-16 (item 292 follow-up review I-4): the broker supervisor's state events, the converse case. The
    helper's status changes and the supervisor's own events shared one budget of 30 an hour: a status that changes
    every second (records of zeros among readings, Contended and Running in turn) used it up in about 30 s, and the
    evidence of a verified start after a resume, a crash's end, `CrashLoop` and `Hung` were not written for the rest
    of the hour. Fixed: the statuses the helper sends during a run take a budget of their own (`Run::relay`).
    Searched: the other budgets (`rg -n "Budget::new|budget.take" crates`): `notice::Budget` is used by the
    supervisor alone (the PawnIO helper's `Budget` limits hardware calls, the collector's `ipc::budget` requests);
    the collector's notes are limited per provider (`assembler::set_status`).

### BC-783 A record discarded before it reaches the flood limit

- **Class**: a consumer discards an untrusted producer's records in some state (a settle phase, a paused mode) with
  an early `continue` placed before its rate limit; in that state the producer can flood without being limited or
  ended.
- **Seen in**: N1r2b-I01 (N1 security review, round 2 (b)), 2026-10-13: the broker supervisor skipped samples while
  the services settled after a resume (up to `settle_cap` = 30 s) before `admit`.
- **Search**: `rg -n "continue;|=> \{\}" crates/perfy-broker/src/broker/supervisor.rs crates/perfy-agent/src`, read
  in the record matches: each early exit and whether the limit comes first. Not instances: statuses while settling
  (bucket checked before the state match), a stale generation's records, records before the first start.
- **Prevention**: the limit is the first step for every record of a producer; the state decides only what happens to
  an admitted one.
- **Regression test**: `perfy-broker`
  `broker::supervisor::tests::a_helper_that_floods_while_the_services_settle_is_ended`.
- **Instances**:
  - 2026-10-13: N1r2b-I01, the broker supervisor (fixed).

### BC-784 A failed observation recorded as a lasting empty reference

- **Class**: a reference that must be taken once (a "before" listing, a baseline) is recorded even when the
  observation failed, as an empty value later checks read as "nothing was there"; one transient failure then decides
  every later judgement for the process lifetime, instead of the step being refused and retried.
- **Seen in**: N1r2b-I03 (N1 security review, round 2 (b)), 2026-10-13: a failed module listing before the first NVML
  load fixed an empty attribution base, so every later foreign module counted as NVML's and kept the NVIDIA source
  off.
- **Search**: `rg -n "OnceLock|get_or_init|unwrap_or_default\(\)|\.ok\(\);" crates/perfy-agent crates/perfy-broker
  crates/perfy-gpu-amd crates/perfy-gpu-nvidia`, each one-time reference checked for its failure outcome. Not
  instances: the broker's settle references (a failed service enumeration is part of the snapshot, `effects.rs`),
  `refused`'s module list (display only), the AMD loaders.
- **Prevention**: a reference kept for good is taken only from a successful observation; a failed one refuses the
  step that needs it, with a retryable reason (`Transient`).
- **Regression test**: `perfy-gpu-nvidia`
  `monitor::tests::a_failed_listing_before_the_first_load_refuses_the_open_and_fixes_no_base`,
  `a_listing_after_the_first_load_never_becomes_the_base`.
- **Instances**:
  - 2026-10-13: N1r2b-I03, the NVML attribution base (fixed).
  - 2026-11-16 (item 261): the process provider's adapter filter put every unknown LUID on its ignore
    list for good after a D3DKMT enumeration that failed; it learns only from an enumeration that
    succeeded. The PDH GPU provider dropped a device change whose enumeration failed and retries it now.
    Regression test: `perfy-collect` `an_unknown_luid_is_not_ignored_after_an_enumeration_that_failed`.
  - 2026-11-17 (item 261): a GPU whose read failed at a device change was left out until the next change, and
    a failed enumeration at construction left the GPU providers unavailable until a restart; the inventory
    stored a GPU part it could not read as the GPU facts removed; the agent cross-check's D3DKMT reference
    kept an empty adapter list after one failed enumeration; the hub cached a failed enumeration as "no
    GPU known" and refused an agent's GPUs for the whole connection. All fixed; each keeps only what an
    enumeration that succeeded gave. Regression tests: `perfy-collect` `gpu_temperature_tests` and
    `inventory_tests` (`a_snapshot_during_a_settle_time_carries_the_last_gpu_facts`), `perfy-collector`
    `a_failed_first_enumeration_is_asked_again_and_then_gives_the_reference`,
    `a_failed_enumeration_never_makes_a_declared_gpu_unknown_and_it_is_judged_again`. Open candidate:
    `CoreEntities::of_this_machine` (`broker_client.rs`) after one failed CPU topology read.
  - 2026-11-17 (item 261, security review): the same check made a GPU of an older listing final when no
    enumeration could be made for the declaration; every such declaration now waits for the first
    enumeration made since. The inventory's kept GPU facts carry a `gpu.error` item once a failure
    outlasts its retries. Regression tests: `perfy-collector`
    `a_gpu_accepted_from_an_older_listing_is_withdrawn_when_the_next_one_lacks_it`, `perfy-collect`
    `a_gpu_failure_that_outlasts_the_retries_is_recorded_once_until_a_read`.

### BC-790 A per-caller limit kept in per-connection state, refilled by reconnecting

- **Class**: a quota or budget meant to bound one caller is created with each connection (or session, or request),
  so the caller resets it by closing and reconnecting.
- **Seen in**: R2-F01 (N1 round-2 review of T3-F02), 2026-10-13: the UI pipe's request budget (60 above-normal
  requests, then 20 a second) was a `Budget::new` in each connection's request loop, so TM-27's bound did not hold.
- **Search**: `rg -n "Budget::new|::new\(Instant::now|HashMap<String" crates/perfy-collector/src/ipc
  crates/perfy-ipc/src`. Already per SID in `Context`: the connection count, `Explain` slot, costly-job count,
  `Annotate`/`Mark` quotas. Residual (follow-up): the agent pipe's 64 KiB/s budget is per connection, but only the
  session's checked agent connects and an overrun closes it.
- **Prevention**: a limit that bounds a caller lives in state keyed by the caller's identity (the `Context`
  connection table, per SID) and outlives its connections until it carries no state any more.
- **Regression test**: `perfy-collector` `ipc::tests::a_reconnect_does_not_refill_the_callers_request_budget`.
- **Instances**:
  - 2026-10-13: R2-F01, the UI pipe's request budget (fixed).

### BC-791 A tolerance applied on one receive path of a connection but not on the others

- **Class**: a rule for messages that may legitimately arrive late or out of turn (a late answer of a timed-out
  request) is applied in one of the functions that read the connection, while another reader of the same stream
  still treats such a message as a protocol error and drops the connection.
- **Seen in**: R2-F06 (N1 round-2 review of 137f1fd), 2026-10-13: `perfy_ipc::client::Client::request` skipped late
  answers of abandoned requests, `Client::next_push` returned `Unexpected` for them.
- **Search**: `rg -n "fn receive|from_payload\(" crates --glob '!**/tests*'`: every reader of a decoded stream. Not
  instances: `Client::request_once` (already skips), the agent link (collector messages carry no request id).
- **Prevention**: the skip rule lives in one helper that every reader of the stream calls.
- **Regression test**: `perfy-ipc` `client::tests::os_a_late_answer_is_skipped_while_waiting_for_a_push`.
- **Instances**:
  - 2026-10-13: R2-F06, `Client::next_push` (fixed).

### BC-792 A cancellation that only reaches the statement running when it arrives

- **Class**: a cancel signal is delivered through a mechanism that acts only on work in progress at that instant
  (`sqlite3_interrupt` is dropped while no statement runs), and loops that start further work never look at the
  cancel flag, so a job continues for all its remaining iterations.
- **Seen in**: R2-F03 (N1 round-2 review of T3-F01), 2026-10-13: no production reader called
  `perfy_store::interrupt::interrupted()`; a 31-day label rollup read or a read of many series ran to its end at
  above normal.
- **Search**: `rg -n "for .* in|while " crates/perfy-store/src/reader.rs crates/perfy-store/src/label_rollup.rs
  crates/perfy-store/src/proc_query.rs` and the per-series loops of
  `crates/perfy-collector/src/{advice_cmd,compare_cmd,timeline,workload_cmd,recompute}.rs` (they all call
  `read_series`). Not instances: the writer's maintenance (outside a scope the check is a no-op),
  `open_block_from_stage` (runs inside an active statement). Residual stated in TM-27: one iteration and the
  computation after the reads.
- **Prevention**: a cancellable job checks its flag (`interrupt::check()`) at the head of every loop that starts more
  work, with the same error the cancelled operation returns.
- **Regression test**: `perfy-store` `interrupt::tests::an_interrupted_series_read_ends_with_the_interrupt_error`,
  `an_interrupted_label_rollup_read_ends_with_the_interrupt_error`,
  `an_interrupted_process_read_ends_with_the_interrupt_error`.
- **Instances**:
  - 2026-10-13: R2-F03, the store's long readers (`read_samples`, `label_rollup::load`, `for_each_sealed`,
    `read_procs`; fixed).

### BC-793 A stored count written next to a blob and never checked against it on read

- **Class**: a row stores a count (ticks, rows) beside a blob it describes; readers decode the blob and trust
  whatever it decodes to, so a blob that decodes but disagrees with its row (a writer defect, a hand edit of the
  admin-only store with a valid CRC) is read as data.
- **Seen in**: T4-F06 follow-up (N1 round-2 review), 2026-10-13: `proc_query::for_each_sealed` ignored
  `proc_block.tick_count` and `row_count`; `reader::read_samples` ignored `raw_ticks.tick_count`.
- **Search**: `rg -n "tick_count|row_count" crates/perfy-store/src` and every `decode_ticks(` / `decode_proc_block(`
  call. Left for the storage track: `compact.rs` (reads `raw_ticks` without its count) and `format_stats.rs`
  (statistics only); the migration re-encodes blobs and keeps the row's counts.
- **Prevention**: a reader that selects a blob also selects the counts stored beside it and compares them after
  decoding; a disagreeing block is reported corrupt and none of its data is read.
- **Regression test**: `perfy-store` `proc_query::tests::a_block_that_disagrees_with_its_counts_is_reported_corrupt`,
  `reader::tests::a_tick_block_that_disagrees_with_its_count_is_reported_corrupt`.
- **Instances**:
  - 2026-10-13: T4-F06 follow-up, the process and series readers (fixed).

### BC-794 A verification enforced by a type on one route while a sibling route takes the raw value

- **Class**: a check is made mandatory by a type (only a `VerifiedFile` can be started or loaded), but a public
  function next to it still accepts the raw value (a path), so a caller holding an unverified file passes its path
  there with no compiler error.
- **Seen in**: R2-F04 (N1 round-2 review of R26c-F01), 2026-10-13: `HeldFile::while_held` was made private, but
  `perfy_collect::frametiming::child::spawn` took a `&str` and `HeldFile::path` is public.
- **Search**: `rg -n "pub fn (spawn|load|start)\w*\(" crates/perfy-collect/src crates/perfy-win/src
  crates/perfy-gpu-amd/src crates/perfy-gpu-nvidia/src`: the public functions that start or load a file by path.
  Not instances: `VerifiedFile::load` (the only vendor-DLL load; `vendor::load_test_dll` is behind the `test-dll`
  feature the graph step keeps out of shipped trees), `perfy_win::helper::spawn*`. Residual: any code can start a
  process with `std::process::Command`; reviews keep new process creation out of the other crates.
- **Prevention**: when a type carries a verification, every public entry of the guarded action takes that type; a
  test-only bypass (`child::spawn_unverified_for_tests`) is named as such, refused in release builds, and its callers
  are scanned.
- **Regression test**: `perfy-collect` `compile_fail` doctests on `frametiming::child::spawn` (a path, an unverified
  `HeldFile`), `frametiming::child::tests::only_test_code_starts_an_unverified_file`.
- **Instances**:
  - 2026-10-13: R2-F04, the PresentMon child's start (fixed).

### BC-810 A panicking construct in shipped code that the gate does not flag

- **Class**: `unwrap()`, `expect()` or `panic!` in code that runs in a shipped process turns an unexpected value
  (external input, a failed OS call, a broken invariant) into a crash instead of a handled error; with
  `overflow-checks` on in release builds, arithmetic is the same class. Only `clippy::unwrap_used` was denied, and
  only in the parsers.
- **Seen in**: LINT (PROGRESS item 9), N1 round 3, 2026-10-13: every `expect` hit of the seven crates measured sat in
  unit tests.
- **Search**: `cargo clippy -p <crate> --all-targets --locked`: `[workspace.lints.clippy]` denies `unwrap_used`,
  `expect_used` and `panic` for every shipped crate (LINT-2; lib and bin targets; unit tests allowed through
  `cfg_attr(test, allow(..))` at each root except the custom-action DLL's). Allowed at their root: integration
  tests, examples, test helper binaries, `build.rs`; perfy-testkit, perfy-elevated-tests and xtask keep their own
  `[lints]` tables.
- **Prevention**: the three lints are denied once, in `[workspace.lints.clippy]`, which every shipped crate takes
  (`[lints] workspace = true`); a handled error or an explicit fallback replaces the panic; a const or truly
  unreachable case documents its reason. `perfy-model` `tests/lint_guard.rs` asserts the configuration.
  `indexing_slicing` and `arithmetic_side_effects` stay at crate or module roots (DEC-136).
- **Regression test**: `perfy-model` `lint_guard::the_workspace_denies_the_panic_lints`,
  `lint_guard::every_shipped_crate_takes_the_workspace_lints_and_every_crate_is_classified`; before LINT-2,
  `lint_guard::the_crate_roots_deny_the_panic_lints_for_shipped_code`.
- **Instances**:
  - LINT 2026-10-13: `perfy-model`, `perfy-analyze`, `perfy-gpu-amd`, `perfy-probe`, `perfy` (0 shipped hits; lints
    enabled; `adlx_dump`, `gallery` examples and `build.rs` not covered).
  - LINT 2026-10-13: `perfy-wire` (8 `expect` hits, all in unit tests, now allowed by `cfg_attr(test, ..)`).
  - LINT 2026-10-13: `perfy-replay` (already denied `unwrap_used`; 0 hits in shipped code).
  - LINT-2 2026-11-01: lints moved from the 19 shipped crate roots to `[workspace.lints.clippy]`; effective levels
    unchanged (measured with a probe).

### BC-470 A ranked holder's value attributed to a process without checking that it is that process

- **Class**: a value stored for "the process ranked first" (the largest GPU memory holder, the busiest thread's
  owner) is used as the value of the process a rule is about (the AI process, the game) without joining the
  holder's PID to that process.
- **Seen in**: review R24-F03, 2026-10-10: `workload_cmd::ai_placement` took `gpu.proc.first.*` of every discrete GPU
  as the AI process's memory, so a game holding more VRAM sized AI.vram and the AI.bandwidth ceiling.
- **Search**: `rg -n "gpu\.proc\.|max_busy|thread\.saturated" crates/perfy-analyze/src crates/perfy-collector/src`:
  check each reader of ranked-holder series joins the PID (or owner) to the process the rule names. Correct: the
  mapper's PID join (`Mapped::with`), `ai::AiState::evaluate`, the spill rule's top GPU process (top holder by
  design), the mapper's `t`/`k` owner.
- **Prevention**: the AI process is chosen with `perfy_analyze::workload::ai_members`, shared by the tagger and the
  store side.
- **Regression test**: `perfy-collector` `workload_cmd::tests::a_game_holding_more_vram_is_not_the_ai_placement`;
  `perfy` `a_per_process_gpu_memory_source_is_named_without_its_rank`.
- **Instances**:
  - 2026-10-10: the AI placement of the telemetry advice (fixed).
  - 2026-11-01 N4-DSR-G-02 (delta review G): the label, not the value; evidence lines named `gpu.proc.first.local`
    "Largest user's VRAM" (fixed: `pages::advice::evidence_label` names `gpu.proc.{first,second}.*` by family).

### BC-471 Per-process state reset when the process is only absent from the stored rows

- **Class**: state kept for one process across seconds (a baseline, a reference level) is reset when the process
  has no stored row for a second, although the store keeps only the top rows and an idle process can drop out of
  them while it still exists.
- **Seen in**: review R24-F02, 2026-10-10: `ai::AiState::evaluate` replaced the inference process by the member using
  the most CPU when the runtime had no row between replies, so `offload` by non-local growth no longer held.
- **Search**: `rg -n "process: ProcessKey|process: Option<ProcessKey>|first_seen" crates/perfy-analyze/src`:
  per-process state keyed by a `ProcessKey` and what resets it. Standing exception: the GAME rule's presenting
  streak resets by design on a missing frame target.
- **Prevention**: a process absent from the rows keeps its state for a bounded time after its last row
  (`ai::ABSENT_KEEP_SECONDS` 300 s, `pipeline::VRAM_ABSENT_KEEP_SECONDS` 60 s, both [P]); the seconds without its
  row give no value.
- **Regression test**: `perfy-analyze` `ai_inference::the_inference_process_is_kept_while_it_has_no_row`,
  `ai_inference::an_inference_process_gone_for_long_is_replaced`,
  `fixtures::f9_spill_survives_seconds_without_the_games_row`.
- **Instances**:
  - 2026-10-10: the AI inference process (fixed).
  - 2026-10-10: the spill rule's non-local baseline, `VramTrack` (fixed).

### BC-800 Bulk one-off work on a service's start path, before it serves, with no budget and no stop check

- **Class**: a one-off job whose length grows with the stored data (a rewrite of every older blob) runs on the host's
  start path after the service reported RUNNING and before the pipe and the collection start; the service serves
  nothing and reads no STOP until it ends, so an upgrade, a repair or a STOP waits on it.
- **Seen in**: R2-F02 (N1 round-2 security review), 2026-10-13: `host::migrate_older_store` ran the whole
  `migrate::migrate` (schema steps and blob rewrite) before `Writer::resume`.
- **Search**: `rg -n "fn run_with" -A80 crates/perfy-collector/src/host.rs` (every call before
  `IpcServer::start_spec` and the runtime start) and `rg -n "fn maintain_at" -A20
  crates/perfy-store/src/writer_thread.rs`. Fine: `Writer::resume` (bounded by the stage policy), `db::open`,
  the replay source. Not fixed, follow-up: the daily job's rollup catch-up (`jobs::roll_up`) runs up to `raw_days`
  days times the series in one maintenance pass, holding the writer thread (its vacuum is budgeted, T4-F05).
- **Prevention**: work proportional to the stored data runs in the writer's maintenance passes with a budget per pass
  (`JobPolicy::rewrite_budget`), never between RUNNING and the first served request.
- **Regression test**: `perfy-collector`
  `host::fault_tests::os_a_host_serves_an_older_store_before_its_blobs_are_rewritten`;
  `perfy-store` `migrate::tests::the_writer_rewrites_older_blobs_within_its_budget_per_pass`.
- **Instances**:
  - 2026-10-13: R2-F02, the migration at start (fixed on `wt/n1-f3`: only the schema steps run at start).

### BC-801 A failure that stops every start of the service with no stable trace outside the start's own output

- **Class**: a host start fails at the same step every time (the SCM restarts it per its failure actions), and the
  only record is a free-text line of the collector log; nothing an operator tool reads (`doctor`, the event log by
  a stable code) names the step, so the window and CLI say only "no service".
- **Seen in**: R2-F05 (N1 round-2 security review), 2026-10-13: a schema step of the start-time migration that fails
  every time (disk full, a v0 file with changed objects).
- **Search**: `rg -n "\?;|return Err" crates/perfy-collector/src/host.rs` between `fn run_with` and the runtime
  start. Already reported: `db::open` refusing the store, the data directory checks and the lock, a taken pipe name.
  Not fixed, follow-up: `Writer::resume` failing on a store that opens read-only is logged only.
- **Prevention**: a start step that can fail for a reason stored on disk records a stable code where `doctor` reads
  it (event-log code `store-migrate-failed`, exit cause `migrate` in `host-exits.txt`).
- **Regression test**: `perfy-collector`
  `host::fault_tests::os_a_failed_schema_step_is_recorded_and_reported_by_doctor`.
- **Instances**:
  - 2026-10-13: R2-F05, the start-time schema step (fixed on `wt/n1-f3`).

### BC-802 A count of work to do that includes rows the worker will never do

- **Class**: a plan or progress count counts every row in a state the worker acts on, including rows the worker
  deliberately leaves (undecodable rows without a quarantine origin, rows written by a later build), so the count
  never reaches zero and every run reports work it will not do.
- **Seen in**: track S follow-up 5 (N1 round 2), 2026-10-13: `migrate::Plan::to_rewrite` counted an older session
  summary that does not decode, which `migrate` skips.
- **Search**: `rg -n "to_rewrite|is_noop|pending" crates/perfy-store/src/migrate.rs
  crates/perfy-collector/src/migrate_cmd.rs` and `rg -n "vacuum_pending|rewrite_pending" crates/perfy-store/src`.
  Not instances: `Writer::rewrite_pending` and the vacuum's flag (both end correctly).
- **Prevention**: the count of work to do is defined by what the worker does, with the skipped rows counted apart
  (`Plan::undecodable`, `Plan::newer`).
- **Regression test**: `perfy-store` `migrate::tests::an_undecodable_blob_is_quarantined_and_the_migration_goes_on`,
  `migrate::tests::a_newer_blob_is_counted_apart_from_the_rows_to_rewrite`; `perfy-collector`
  `migrate_cmd::tests::an_undecodable_summary_left_in_place_is_not_work_to_do`,
  `migrate_cmd::tests::a_dry_run_does_not_count_a_newer_blob_as_work`.
- **Instances**:
  - 2026-10-13: track S follow-up 5 (fixed on `wt/n1-f3`); `migrate_cmd::describe` listed a newer blob as "to rewrite".
  - 2026-10-13: freeze review I5, N2 track SVC: `Plan::to_rewrite` counted a blob newer than this build (fixed).

### BC-803 A continuation flag kept only in memory, lost at every restart

- **Class**: a job that runs in bounded passes keeps "continue at the next pass" in a field of the running object;
  a restart (service restart, upgrade, crash) starts the field at its default, so the work waits for the next
  scheduled run although the durable marks show it unfinished.
- **Seen in**: track S follow-up 6 (N1 round 2), 2026-10-13: `Writer::vacuum_pending` started false at every
  `Writer::resume`, so a vacuum stopped at its page budget waited for the next night after a restart.
- **Search**: `rg -n "pending|cursor|rewrite" crates/perfy-store/src/writer.rs crates/perfy-store/src/writer_thread.rs`:
  every bool or `Option` field of `Writer` and the writer thread's `State` that a maintenance step sets and a later
  pass reads. Not continuations: `disk_full`, `pending_events`, `pending_labels`; the rollup catch-up keeps its
  cursor in `job_state` (`rollup/next_series`).
- **Prevention**: a continuation is derived at start from the durable marks of the job, or stored as one.
- **Regression test**: `perfy-store` `jobs::tests::a_restarted_writer_continues_a_vacuum_that_stopped_at_its_budget`,
  `migrate::tests::a_restarted_writer_continues_the_blob_rewrite_at_its_saved_position`.
- **Instances**:
  - 2026-10-13: track S follow-up 6, `vacuum_pending` (fixed on `wt/n1-f3`: set at resume from the marks).
  - 2026-10-13: freeze review I2, N2 track SVC: the blob rewrite's cursor restarted at the first row (fixed:
    saved in `job_state`, `migrate::saved_cursor`).

### BC-820 A capped list that drops entries by age instead of by importance

- **Class**: a list sent or shown under a fixed cap keeps the newest (or oldest) entries, so a rare important entry
  (a setting change) is pushed out by frequent minor ones (agent facts, boot churn) although the cap was meant to
  bound the size, not to choose what matters.
- **Seen in**: proposals P2 finding 2, 2026-10-12, fixed 2026-10-13 by N2 track SVC (D11, DEC-134):
  `advice_wire::events` kept the newest `MAX_EVENTS` = 256 events; the EXPO change would have left Compare's
  Changes after about 4 days. The Timeline reply uses the same function.
- **Search**: `rg -n "MAX_[A-Z_]*" crates/perfy-collector/src | rg "drain|truncate|take\(|len\(\) >"`: every
  `perfy-wire` `MAX_*` list the collector truncates. Not instances: the Timeline's runs, episodes and sessions
  (time range, send a `*_left_out` count), `compare_cmd::MAX_UNITS` (equal-weight samples), Advice items (ranked
  first), `MAX_GAPS` (refuses).
- **Prevention**: a capped list states its ranking; when entries differ in importance, the cap keeps the most
  important first and fills the rest by recency (`perfy_model::change`).
- **Regression test**: `perfy-collector`
  `ipc::advice_wire::tests::setting_changes_older_than_the_cap_of_minor_changes_are_still_sent`,
  `annotations_newer_than_a_setting_change_do_not_push_it_out`,
  `ipc::sessions_wire::tests::a_long_session_older_than_the_cap_of_short_ones_is_still_sent`,
  `every_event_kind_is_worded_and_setting_changes_survive_the_cap`; `perfy-model` `change::tests`.
- **Instances**:
  - 2026-10-13: N2 track SVC, D11 (fixed on `wt/n2-svc`).
  - 2026-10-13: N2 review L-1: 1000 annotations a day pushed a BIOS change out (fixed: annotations rank after
    setting and device changes).
  - 2026-10-13: SESSIONS-PAGE: the protocol 4 `Sessions` reply ranks under its caps from the start.

### BC-821 A string literal whose line continuation was lost, leaving a run of spaces in the text

- **Class**: a long text split over two source lines loses its trailing `\` (an edit by a tool, a scripted rewrite, a
  merge), so the newline and the next line's indentation become part of the string ("until it              succeeds").
- **Seen in**: freeze review Info I4 (N2 track SVC), 2026-10-13: the doctor problem for a failed schema migration
  (`doctor.rs`, R2-F05); a Python `'''` string treats `\` at a line end as its own continuation, so a scripted edit
  drops it.
- **Search**: Grep `"[^"\n]*[a-z,.;:)]   +[a-z(][^"\n]*"` with type rust: literals with a run of three or more
  spaces between words, outside intended column alignment. Intended: `rm_probe.rs` and the GPU bench line align
  columns on purpose; `pages/history/range.rs` two chart explanations were left as a follow-up for track WIN.
- **Prevention**: edit long literals with an editor or tool that does not interpret `\`; after a scripted edit, run
  the search above.
- **Regression test**: `perfy-collector` `doctor::tests::a_failed_schema_migration_is_one_readable_problem`.
- **Instances**:
  - 2026-10-13: freeze review I4, N2 track SVC: `doctor.rs`, `catalogue.rs` `extend_spans` SQL,
    `frametiming/ingest_tests.rs` header (fixed on `wt/n2-svc`).

### BC-840 A heading left-aligned over a right-aligned live column

- **Class**: a table whose values are live cells (`widgets::live::cell`, right-aligned in a fixed width) has plain
  left-aligned headings, so heading and values end at different edges.
- **Seen in**: CPU-UI-1 (observed in use), 2026-10-13: the Min, Max and Value headings of the Now tables.
- **Search**: `rg -n "strong\(\)" crates/perfy/src/ui/pages/now`: every heading row in a grid whose rows use
  `widgets::live::cell` or `value_cell`. Left as they are (no common right edge): the scheduler table and the
  per-core "CPU a" columns.
- **Prevention**: a heading over a live column is drawn with `widgets::live::head` and the width of the cells below,
  at least the heading's own width (the History legend already does, BC-766).
- **Regression test**: `ui_now` `the_process_gpu_and_fan_tables_headings_are_right_aligned_over_their_values`;
  `ui_now_cpu` `the_cpu_tables_headings_are_right_aligned_over_their_values`.
- **Instances**:
  - 2026-10-13: CPU-UI-1 (fixed on `wt/n2-win`: process, fan, GPU, storage, CCD and per-core tables).

### BC-841 A routine series colour that is a status colour

- **Class**: a colour used for ordinary data (a chart line, a swatch, a workload) is close to a status token (the
  warning amber, the error red, the ok green), so a routine value reads as a state.
- **Seen in**: Y-04 (yellow review 2026-10-10), fixed 2026-10-13: chart colour 2 was 19.7 (dark) and 19.2 (light) CIE
  1976 from the warning token, below the palette's own 20.
- **Search**: every colour constant of `palette.rs` against the three tokens of `widgets.rs` (`ok_colour_in`,
  `warn_colour_in`, `error_colour_in`), and `rg -n "from_rgb" crates/perfy/src`. The light warning token is a darker
  shade of the same amber, so only distance (lightness and chroma) can be kept there, not a hue gap.
- **Prevention**: `palette.rs` `the_palettes_stay_apart_from_the_warning_colour`, next to the tests against the ok and
  error hues.
- **Regression test**: `the_palettes_stay_apart_from_the_warning_colour` (crate `perfy`, `palette.rs`).
- **Instances**:
  - 2026-10-13: Y-04 (fixed on `wt/n2-win`: colour 2 dark #FE9C18, light #D28000; light colour 6 #C25024).

### BC-842 A warning shown for a state that is the normal state, or in two places

- **Class**: a warning colour (dot, frame, bar) for a state the user cannot or need not act on, or the same state
  warned in two places, so the colour stops meaning "look here" (BC-480).
- **Seen in**: Y-05 and Y-10 (yellow review), 2026-10-13: the Sensors Agent card and the Now banner both warned about
  a session without an agent; the headroom bars of PPT, TDC, EDC, Tctl and VRAM turned red under any heavy load.
- **Search**: `rg -n "warn_colour|error_colour|widgets::bar" crates/perfy/src/ui/pages`. The Sources table rows were
  already weak (BC-480).
- **Prevention**: a bar is `widgets::bar` only for a limit the user can act on (`cards::levelled_headroom`), else
  `widgets::neutral_bar`.
- **Regression test**: `ui_sensors` `the_no_agent_state_is_yellow_on_now_and_neutral_on_sensors`; `ui_now`
  `headroom_bars_are_coloured_for_memory_and_commit_only`.
- **Instances**:
  - 2026-10-13: Y-05, Y-10 (fixed on `wt/n2-win`: Sensors Agent dot neutral; CPU limit bars and VRAM bar neutral).

### BC-843 A long list in a small scroll area of its own inside a scrolling page

- **Class**: a list whose length grows with the data (up to thousands of rows) sits in a `ScrollArea` with a fixed
  `max_height` inside the page's scroll area, so the wheel scrolls the list or the page depending on the pointer and
  the list is impractical to browse.
- **Seen in**: TL-RUNS-SCROLL (observed in use), 2026-10-12: the Timeline Runs section, up to 4096 runs in 360 points.
- **Search**: `rg -n "max_height\(" crates/perfy/src/ui`. Left as they are by design: the History legend table (at
  most `TABLE_ROWS` rows), the History picker list (modal-style, with a search field), the Timeline classifier
  trace (collapsed, a monospace log).
- **Prevention**: a list that can be long takes `widgets::rows_in_page`, which builds the rows in the visible part of
  the page only.
- **Regression test**: `ui_timeline` `many_runs_add_no_rows_to_the_page` (replaced
  `every_run_is_reachable_by_the_page_scroll_alone`
  when DEC-139 removed the Runs list; `widgets::rows_in_page` stays for the next long list).
- **Instances**:
  - 2026-10-13: TL-RUNS-SCROLL (fixed on `wt/n2-win`).

### BC-844 A sound connection dropped because one answer was late

- **Class**: a late answer is taken for a broken connection, so the pipe is closed and opened again (new hello,
  catalogue, subscription and replay) while the service is already slow, which makes the next answer later still and
  interrupts the live frames.
- **Seen in**: 2026-10-13 (N1 STALE-REPLY made it unnecessary): `PipeSource::fail` dropped the client on a time-out and
  `Session::busy` closed the source, because a late reply would have been taken for the next request's answer.
- **Search**: `rg -n "self.client = None|disconnect\(" crates/perfy/src/ui/source`. Stays: `Session::lose` and the
  `Reconnect` command (real losses and an explicit request).
- **Prevention**: a time-out keeps the pipe (only `Closed` and `NotRunning` drop the client; a write time-out is
  `Closed` already because it may leave a partial frame); the session reads only the live frames until its backoff
  is over and sends `Event::Recovered` when the service answers.
- **Regression test**: `pipe` `os_a_time_out_keeps_the_connection_and_the_next_request_is_answered`, `session`
  `a_query_that_times_out_is_asked_again_on_the_backoff_without_losing_the_connection`, `model`
  `a_recovered_service_ends_the_busy_notice_on_the_same_connection`.
- **Instances**:
  - 2026-10-13: BUSY-1 follow-up (fixed on `wt/n2-win`; `Session::busy` closes the source only if opening timed out).

### BC-845 A table keyed by tag codes that lacks the codes added later

- **Class**: a UI table maps a code set (tag codes) to words with a catch-all arm that prints the code, so a code added
  later shows as `kv growth` or `vram taken` without anything failing.
- **Seen in**: AI.4, 2026-10-13: `timeline::tag_name` had no words for the seven AI tag codes (31-37).
- **Search**: `rg -n '"vram_full"|"air_link"' crates/perfy/src`: every `match` on a tag code in `crates/perfy/src/ui`
  (one table, `timeline::tag_name`). Other pages take names from `perfy_analyze::label::Tag::name`.
- **Prevention**: a test iterates `Tag::all()` and asks for words that differ from the code.
- **Regression test**: `timeline` `every_tag_code_has_words_in_the_timeline`.
- **Instances**:
  - 2026-10-13: AI.4 (fixed on `wt/n2-win`).

### BC-846 A table of fixed-width live cells whose name column is not capped

- **Class**: a table with several fixed-width live columns and a free name column grows with its longest name and
  runs past a narrow window (640 points), because the live cells cannot shrink (BC-305).
- **Seen in**: D15, 2026-10-13: the first Components live table (name, value, minimum, maximum) ended at 647 points.
- **Search**: every `Grid` that holds `widgets::live::cell` in `crates/perfy/src/ui`; the width sweep (`ui_widths`,
  default tier at the layout breakpoints and the narrowest window, `slow_` every 10 points) includes Components. The
  History legend and the process table already cut their names.
- **Prevention**: the name column takes what the value columns leave and cuts the rest, with the full name in the
  hover text; every new page joins the `PAGES` of `ui_widths` and `ui_faults`.
- **Regression test**: `ui_widths` `every_page_fits_the_narrowest_window_in_the_dark_theme` and the light one.
- **Instances**:
  - 2026-10-13: D15 (fixed on `wt/n2-win`).

### BC-847 An administrator command opens a store file the collector can replace with a link

- **Class**: a command an administrator runs on the service's `data\` (where the Perfy SID may create files and hard
  links, threat-model.md TM-41) opens the store through SQLite, which opens `-wal`, `-shm` and `-journal` by name
  and writes `-shm` even for a read-only connection, or renames those files; a hard link or reparse point planted
  there makes the administrator's process write, truncate or move another file.
- **Seen in**: review L1 and L2 of d548748a, 2026-10-13: `datadir::adopt_legacy_store` (the `perfy.v0.db` to
  `perfy.db` move of `migrate`) checkpointed with `TRUNCATE` through a hard-linked `-wal` and renamed with
  `std::fs::rename`, which replaces an existing destination; `diagnostics` changed a hard-linked `-shm` target.
- **Search**: `rg -n "StoreView::open|migrate::plan|checkpoint_truncate|Access::ReadWrite" crates/perfy-collector/src`
  and every `std::fs::rename` or `exists()` on a store path. Not instances: the host and pipe handlers (run as the
  service account), `exits::record`.
- **Prevention**: `datadir::hold_store_files` before SQLite opens anything there, kept until its connections close
  (BC-910); renames through `fsobj::move_plain_file` (checked on the handle that renames, never replaces); presence
  through `datadir::present` (`symlink_metadata`). A `-journal` planted after the check is the residual TM-41 records.
- **Regression test**: `datadir` `a_hard_linked_log_is_refused_and_its_target_unchanged`,
  `a_planted_journal_is_refused`, `a_store_created_before_the_move_is_not_replaced`,
  `query_and_doctor_refuse_a_hard_linked_shared_memory_file`; `migrate_cmd`
  `a_hard_linked_store_file_is_refused_before_the_store_is_opened`; `diagnostics_cmd`
  `a_hard_linked_shared_memory_file_is_refused`; `perfy-win` `fsobj`
  `a_plain_file_moves_without_replacing_and_a_hard_link_never_moves`.
- **Instances**:
  - 2026-10-13: review L1, L2, I1 of d548748a (fixed on `wt/n2-renamefix`: `adopt_legacy_store`, `migrate_cmd::run`,
    `query::run`, `doctor::gather`, `diagnostics_cmd::gather`).

### BC-861 A check of preserved names that a planned rename makes fail

- **Class**: a check that compares a list of names before and after an operation (files kept by an upgrade, keys kept
  by a migration) is not told about a rename that the operation now performs on purpose, so a correct run is
  reported as a failure.
- **Seen in**: the staged upgrade to 0.1.299, 2026-10-13: `Get-PerfyUpgradeProblem` (PerfyAdmin.psm1) reported "the
  data file perfy.v0.db is gone" after the first v1 service renamed it to perfy.db (FZ-6, d548748).
- **Search**: `rg -n "dataFiles|is gone|-cnotcontains" scripts/admin` and `rg -n "LEGACY_DB_FILE|DB_FILE" crates`: only
  this check; doctor and the store reports already use `DB_FILE` and the legacy name.
- **Regression test**: `MsiUpgrade.Tests.ps1`, "the v0 store renamed to perfy.db passes" and "a v0 store without
  perfy.db after the upgrade is gone" (both shells).

### BC-880 Cards of one row sized by their own content

- **Class**: the frames of a row (tiles, cards) are laid out side by side, each in its own column, and each takes the
  height of its own content, so a row looks ragged; a fixed minimum height only hides this until one content
  outgrows it. A text that is cut or wraps differently as a value changes also changes a frame's height from one
  second to the next, and a headline cut with an ellipsis ("37.2 GiB / 61...") is the same family.
- **Seen in**: the live Now strip (0.1.299), 2026-10-13: the GPU tile (VRAM line and bar) was taller than the others
  and the Memory headline was cut.
- **Search**: `rg -n "ui\.columns|horizontal_top|Frame::group" crates/perfy/src` and every row of frames in the
  window. Not instances: Advice items, Compare notes, Now entity blocks, History and Sensors rows (stacked
  vertically or one frame per row).
- **Prevention**: a row of frames is drawn with `widgets::tile::row` (tiles) or `widgets::card_row` (cards): every
  frame is begun and laid out in the same pass, then all are closed at the height of the tallest (at least a floor).
  A headline takes a smaller step of the headline font (`HEADLINE_SIZES`) and is never cut; detail lines keep the
  ellipsis and the full text on hover (BC-766).
- **Regression test**: `crates/perfy/tests/ui_tiles.rs`: `the_tiles_of_a_row_have_one_height`,
  `the_gpu_tile_sets_the_height_of_its_row`, `the_row_height_is_fixed_while_values_change`,
  `no_headline_is_cut_for_realistic_values`, `absurd_values_draw_with_even_rows`,
  `long_headlines_take_a_smaller_step_and_rows_stay_even`; `crates/perfy/tests/ui_cards.rs`:
  `the_cards_of_a_row_have_one_height`, `the_row_height_is_fixed_while_values_change`,
  `absurd_values_draw_with_even_card_rows`, `the_cards_of_a_row_share_the_width_without_overlap` (both themes, several
  widths).
- **Instances**:
  - 2026-10-13: the summary strip of Now (fixed, TILE-2, `widgets::tile::row`).
  - 2026-10-13: the paired cards of Now (`pages/now/mod.rs`; BC-305) fixed by NOW-CARD-HEIGHT on `wt/n2-win2`
    (`widgets::card_row`; each card frame is a node `Card: <title>` that `tests/common/layout.rs` treats as a
    container).

### BC-870 A feature gate that compares the peer's protocol with this build's instead of the feature's

- **Class**: a client decides that a request is not available from an older peer by comparing the peer's protocol
  with its own (`ack.proto_version < PROTO_VERSION`) rather than with the protocol that brought the request, so the
  next version bump silently hides every feature of the previous protocol from a peer that still serves it.
- **Seen in**: SESSIONS-PAGE (before commit), 2026-10-13: with the bump to protocol 4, `source::older_service` and
  `PipeSource::request_v3` would have told a protocol 3 service that the Timeline, Explain, Health and process rows
  need the upgraded service, and the fallback `Hello` accepted only `PREVIOUS_PROTO_VERSION`.
- **Search**: `rg -n "proto_version|PROTO_VERSION" crates/perfy crates/perfy-collector/src/client_cmd.rs
  crates/perfy-agent`: every comparison with a protocol constant in the clients. Not instances: the Settings and
  health lines (print versions), the agent and broker protocols (exact match by design).
- **Prevention**: a gated request names the protocol that brought it (`older_service(ack, since, what)`,
  `PipeSource::request_since(3, ...)`); `fallback_hello` accepts any protocol from `OLDEST_PROTO_VERSION` below this
  build's; a version bump adds a fallback test for each older protocol still spoken.
- **Regression test**: `perfy` `ui_timeline` `a_protocol_3_service_still_serves_the_timeline_and_the_health_section`,
  `source::tests::an_older_service_is_named_with_what_it_lacks`, `source::pipe::tests`
  `os_an_older_service_of_this_build_is_used_over_protocol_3`,
  `only_an_older_known_protocol_of_this_build_falls_back`.
- **Instances**:
  - 2026-10-13: SESSIONS-PAGE, found before commit (fixed on `wt/n2-sessions`; test double `Labelled::older` too).

### BC-890 A window place assumed valid on the monitors that are attached

- **Class**: a window opens at a fixed size and the position the system picks, or at a place stored on another day,
  without asking where the monitors are now: it ends partly off screen (1280 x 800 points at 150 % on a smaller work
  area), under the taskbar, on a monitor that is gone, or at the size of another monitor's scale.
- **Seen in**: observed in use, 2026-10-13: the window opened at 1280 x 800 points at the cascade position and ended
  partly off screen at 150 % scaling.
- **Search**: `rg -n "with_inner_size|with_position|OuterPosition|InnerSize|ViewportBuilder" crates` and every place
  or size read from `ui.toml`. Standing exception: the gallery keeps a fixed 1280 x 800 window (deterministic
  screenshots).
- **Prevention**: a place is accepted only if enough of the window lies on the work area of a monitor attached now
  (the pure `ui::window_place::place` on the monitors of `perfy_win::workarea`); the size is kept in points and
  given in pixels with the scale of its monitor; the rule has tests for a small work area, a removed monitor, a
  maximized window, mixed scales and absurd values.
- **Regression test**: `ui::window_place::tests`; `prefs` `the_page_the_window_and_the_compare_choices_round_trip`;
  `ui_shell` `the_page_and_the_window_place_persist_per_user`.
- **Instances**:
  - 2026-10-13: WINDOW-PLACE (fixed on `wt/n2-win2`; `ui::native_options` and the stored-place restore).

### BC-900 A foreground rule that loses the game when Perfy's own window takes the foreground

- **Class**: a rule keyed on "the foreground process" ends a state of another process (GAME, its PresentMon capture)
  as soon as the user looks at Perfy itself, although that process is still at work: the session, the frame data and
  the limiter advice are lost exactly when the user reads them.
- **Seen in**: next step 29 (GAME-FOCUS), 2026-10-13: GAME and the frame capture ended 5 s after the game left the
  foreground for Perfy's window (analytics.md §4 rule 2, the capture's hold).
- **Search**: `rg -n "session\.foreground|\.foreground ==|foreground\)" crates/perfy-analyze/src
  crates/perfy-collector/src crates/perfy-collect/src`. Stays on the foreground on purpose: the PresentMon start rule
  (`presentmon_target_or_why`); the mapper and scorer only read the stored foreground.
- **Prevention**: the GAME process of the last second is kept as the tested foreground while it presents
  (`workload::presents`) and Perfy's own window is in front (`workload::is_own_window`), or for 5 s behind any other
  foreground; the capture's hold (`perfy-collector` `analytics.rs`) uses the same two helpers.
- **Regression test**: `perfy-analyze` `tests/game_focus.rs`,
  `workload::tests::a_confirmed_game_keeps_game_through_a_short_drop_in_the_foreground`; `perfy-collector`
  `analytics::tests::a_held_target_stays_while_perfy_is_in_front_and_the_game_presents` (default tier).
- **Instances**:
  - 2026-10-13: GAME-FOCUS (fixed on `wt/n2-a`: `workload::WorkloadTagger` and the capture's hold).

### BC-901 A frame-rate floor that hides the games where the limit matters most

- **Class**: a workload rule recognises a game only above a fixed frame rate, so a game that runs slowly (GPU-bound at
  15 fps, a heavy simulator) is never GAME: no session, frame statistics or limiter advice exactly when the advice
  matters most.
- **Seen in**: next step 30 (GAME-LOWFPS, DEC-140), 2026-10-13: the GAME fallback needed >= 30 fps for 10 s; Game
  Mode names no target and the app map is admin-only.
- **Search**: `rg -n "GAME_MIN_FPS|30 fps|fps >=|fps <" crates/perfy-analyze crates/perfy-collector
  crates/perfy-collect docs/design`. Not instances: the PresentMon start rule (no floor), CAPPED and the frame
  scores (use frame times).
- **Prevention**: a frame-rate floor for recognising a workload comes with a second path for low rates that rests on
  other evidence (`workload::flip_or_full_screen`, the dGPU near full load); the seed lists still exclude browsers
  and media players.
- **Regression test**: `perfy-analyze` `tests/game_lowfps.rs` and `tests/frame_inputs.rs`
  `a_low_frame_rate_game_in_flip_mode_is_game_through_the_store` (default tier).
- **Instances**:
  - 2026-10-13: GAME-LOWFPS (fixed on `wt/n2-a`: presenting streak of `workload::WorkloadTagger`).

### BC-910 A file checked by name and then opened by name by another component

- **Class**: code checks what a name refers to (a plain file, one link, its own final path) and then lets another
  component (SQLite, a library, a child process) open the same name without holding anything that keeps the name in
  place; whoever may write in the folder swaps the file for a link between check and open. A check on a handle
  protects only what is done through that handle. A handle opened for attributes only takes no part in the sharing
  checks, so it does not stop a rename even without `FILE_SHARE_DELETE` (measured 2026-10-13).
- **Seen in**: next step 31 (review of f4d9cbd4, Low), 2026-10-13: `datadir::plain_store_files` inspected the store
  files and released them before `query`, `doctor`, `diagnostics` and `migrate` opened the store.
- **Search**: `rg -n "fsobj::inspect|symlink_metadata|plain_store_files" crates`: every check of a path followed by
  an open of the same path by other code. Not instances: `config_file` and `inventory` (read through the checked
  handle); the installer's quarantine (`perfy-broker` `setup::tree`, `rename_no_follow` on the object's handle).
- **Prevention**: `perfy_win::fsobj::hold_plain_file` (read access, sharing read and write but not delete, kept until
  the other component has closed the name); `datadir::hold_store_files` for the store. A read-write SQLite
  connection under such a hold sets `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` (`perfy_store::db::keep_logs_on_close`),
  else its close retries the refused delete of `-wal` and `-shm` for about 2.8 s.
- **Regression test**: `perfy-win` `fsobj` `a_held_file_keeps_its_name_and_stays_usable`; `datadir`
  `held_store_files_cannot_be_replaced_until_released`; `host::fault_tests`
  `os_a_failed_rename_refuses_the_start_and_leaves_the_store_usable`.
- **Instances**:
  - 2026-10-13: STORE-HELD-CHECK (fixed on `wt/n2-b`: the four store commands and `adopt_legacy_store`'s checkpoint).

### BC-911 A ranking or a total computed over a read the store already capped

- **Class**: a reader asks the store for the rows of a range, the store returns at most N in its own order (by start,
  by id), and the reader then ranks them or counts what it left out; past N the ranking only sees the rows that came
  first and the count is wrong, or a read without any cap grows with the range.
- **Seen in**: Sessions review Info items, 2026-10-13: `sessions_wire` ranked the longest sessions among the first
  10 000 of the range by start; `event::load_range` had no row cap at all (also read by Advice and Timeline).
- **Search**: `rg -n "MAX_ROWS|load_range|\.sessions\(|\.episodes\(" crates` and what each caller does with the rows.
  Not instances: Timeline keeps sessions and episodes by start, its own order. Open (Low, follow-up):
  `compare_cmd::sessions` reads the first 10 000 sessions of a window of at most 30 days without saying so.
- **Prevention**: rank in the store's statement, not after a capped read (`labels::longest_sessions`, with
  `count(*) OVER ()`); every capped read returns what it left out (`event::load_range_capped`, newest
  `MAX_EVENT_ROWS` = 50 000, with a note in the Sessions and Timeline replies and an Advice input line).
- **Regression test**: `sessions_wire` `the_ranking_covers_every_session_of_the_range_not_the_first_rows`,
  `an_event_read_over_its_row_cap_keeps_the_newest_and_says_so`; `event`
  `a_capped_read_keeps_the_newest_rows_and_counts_the_rest`.
- **Instances**:
  - 2026-10-13: Sessions review Info items (fixed on `wt/n2-b`).

### BC-930 A grouped name that keeps the subjects and drops what changed

- **Class**: a list entry for a group of events is named by the devices or components it touches ("Memory module 1,
  Network adapter 1 and 4 more") and not by what changed, so an important change (the EXPO memory speed) cannot be
  recognised among boot churn.
- **Seen in**: CMP-CHANGES (P2 finding 1), 2026-10-12: `glossary::change_row` summarised an instance by its name and
  `compare::anchors` joined at most 4 subjects.
- **Search**: `rg -n "summary|ANCHOR_SUBJECTS" crates/perfy/src/ui`: every text that names a group of change events.
  Not instances: the Advice event list and the Timeline show the full row text with values.
- **Prevention**: a change row carries its facts (`glossary::Fact`: name, old and new value, device noun); an anchor
  names facts by field and value and merges the same change of several devices with their count. The anchors' combo
  box truncates its selected text to fit the narrowest window.
- **Regression test**: `ui::pages::compare::tests::a_memory_speed_change_is_named_by_field_and_value`,
  `the_changes_of_one_second_form_one_anchor`.
- **Instances**:
  - 2026-10-13: CMP-NAMES (fixed on `wt/n2-c`).

### BC-931 A live column whose cells do not share a right edge

- **Class**: a heading cannot end at the edge of its values when the values of its column end at different edges:
  each row's cell has the width of its own unit (the scheduler table), or a name of varying width sits left of the
  value in the same cell (the per-core table's "CPU 7" and "CPU 31"). BC-840 left both tables as they were.
- **Seen in**: CPU-UI-1 rest (DEC-134), 2026-10-13.
- **Search**: `rg -n "ui.horizontal\(|width_of\(" crates/perfy/src/ui/pages/now`: every Now table whose rows put a live
  cell after a name in one grid cell, or size the cells of one column by their own rows. The CCD, fan, GPU, storage
  and process tables already use one width per column (BC-840).
- **Prevention**: a column has one width (the widest value or heading) for all its cells; a name beside a value has
  the width of the widest name; the heading is drawn with `widgets::live::head` at the width of the whole cell.
- **Regression test**: `ui_now_cpu` `the_logical_processor_and_scheduler_headings_are_right_aligned_over_their_values`.
- **Instances**:
  - 2026-10-13: CPU-UI-1 rest (fixed on `wt/n2-c`: per-core and scheduler tables).

### BC-932 A new reason code that reaches the window with the tone of a failure and no notice

- **Class**: the collector gains a reason code (here `PartRestarting`, a host part that keeps failing) and the window
  shows it only as a Sources row in the default failure tone, so a state to look at (the collector runs without its
  store or runtime) is neither named nor warned about.
- **Seen in**: R28b-F02 (window part), 2026-10-13.
- **Search**: `rg -n "ReasonCode::" crates/perfy/src/ui`: every `match` on `ReasonCode` and every `_ =>` arm that
  decides a tone or notice (`source_names::reason_sentence` is exhaustive).
- **Prevention**: a reason code that degrades without stopping the collector is listed in `tone::reason_tone`'s
  warning arm; a host part (`source_names::HOST_PARTS`) in that state gets a notice (`sensors::part_notices`).
- **Regression test**: `ui_sensors` `a_restarting_collector_part_is_a_warning_notice`, the narrow-window sweep over
  `wide_status`, `tone::tests::expected_reasons_are_weak_passing_states_attention_and_the_rest_fails`.
- **Instances**:
  - 2026-10-13: R28b-F02 window part (fixed on `wt/n2-c`).

### BC-933 Unchecked indexing or slicing of a collection in the window

- **Class**: `v[i]`, `v[a..b]` or `v[0]` where the index comes from a count, position, widget answer or earlier loop
  and only the author's belief says it is in range; a change to the data (empty chart, no cells, out-of-range pick)
  then panics the page.
- **Seen in**: LINT-1 (DEC-136), 2026-10-13: `clippy::indexing_slicing` found 110 sites in 23 files of `crates/perfy`.
- **Search**: `cargo clippy -p perfy --lib --bins -- -W clippy::indexing_slicing` (also denied in perfy-model,
  perfy-analyze, perfy-gpu-amd, perfy-probe; service crates next, LINT-2).
- **Prevention**: `#![deny(clippy::indexing_slicing)]` in `lib.rs` and `main.rs` of `perfy` (tests allowed); use `get`,
  `get_mut`, `first`, `last`, `split_first` or slice patterns and skip or default when missing.
- **Regression test**: the lint itself (the gate's clippy step);
  `history::chart::tests::a_chart_without_series_has_a_plain_scale_and_one_axis`.
- **Instances**:
  - 2026-10-13: LINT-1 for `crates/perfy` (fixed on `wt/n2-c`).

### BC-940 A list of display units kept by hand beside the formats that write them

- **Class**: a text that tells the user which units the window writes (Settings "Units and time") is typed apart from
  the code that picks the unit (`format::display_scale`, `format::scale_value`), so a unit the format gained is
  missing from the list.
- **Seen in**: LB-17 live audit of 0.1.228, 2026-10-10: Settings listed "kbit/s, Mbit/s, Gbit/s" while History wrote
  "0 bit/s", and "GHz" while Now wrote "48 MHz".
- **Search**: `rg -n "UNITS|UNITS_LINE" crates/perfy/src` and
  `rg -n '"(GHz|MHz|kbit/s|MB/s|GiB)' crates/perfy/src/ui/pages`.
- **Prevention**: a test derives the symbols from `scale_value` over each quantity's magnitudes and requires each as
  a whole word of its Settings line.
- **Regression test**: `crates/perfy/src/ui/pages/settings.rs` `the_units_list_names_every_symbol_the_formats_write`.
- **Instances**:
  - 2026-10-10: Settings clock and network lines (fixed by LB-17).

### BC-941 A control output shown as the reading of a part that is not there

- **Class**: two series share an entity (a board header's speed and duty) and the page shows both as the part's
  reading; with no fan on the header the duty still has a value, and "no fan detected" beside "Duty 100 %" reads as a
  driven fan that does not turn.
- **Seen in**: LB-18 live audit of 0.1.228, 2026-10-10: "CPU_FAN1 no fan detected, Duty 100 %".
- **Search**: `rg -n "is_empty_fan_header|fan\.duty|\.duty" crates/perfy/src/ui`. Fine: generic rows (a fan that has
  a speed), the Kraken pump duty.
- **Prevention**: the duty cell of a header judged empty by `Model::is_empty_fan_header` reads a dash and the hover
  text says it is the board's output.
- **Regression test**: `crates/perfy/tests/ui_now.rs` `the_duty_of_a_header_with_no_fan_reads_a_dash` (both themes).
- **Instances**:
  - 2026-10-10: Now board fan table, `pages/now/cards.rs` `fan_table` (fixed by LB-18).

### BC-942 A window count beside a LIMIT, which reads every row of the range

- **Class**: a capped read returns `cap` rows plus the count of all matching rows in one statement (BC-99) through
  `count(*) OVER ()`; the window function materialises every matching row, blobs included, before `LIMIT` applies. Also:
  data values formatted into SQL text, and a "left out" count that included rows the reader drops after decoding.
- **Seen in**: SOAK-REVIEW-FIX L1, 2026-10-13: `labels::longest_sessions` and `event::load_range_capped`.
- **Search**: `rg -n "OVER \(" crates --glob '*.rs'`; for values in SQL text `rg -n 'IN \(\{' crates --glob '*.rs'` and
  `rg -n 'format!\(\s*"(SELECT|INSERT|UPDATE|DELETE)' crates --glob '*.rs'`. Fine: fixed table or column names.
- **Prevention**: the count is a scalar subquery (or a `UNION ALL` count row) read from an index; capped rows are
  chosen by id first (`id IN (SELECT id ... LIMIT)`); values are bound parameters; plan tests run `EXPLAIN QUERY PLAN`
  (`testutil::query_plan`).
- **Regression test**: `crates/perfy-store/src/event.rs` `the_cap_note_counts_only_range_rows_left_out`,
  `the_capped_read_counts_from_the_index`; `crates/perfy-store/src/labels_tests.rs`
  `the_longest_sessions_and_their_count_hold_above_the_cap`, `the_longest_sessions_statement_has_no_window_pass`.
- **Instances**:
  - 2026-10-13: `longest_sessions` and `load_range_capped` (fixed by SOAK-REVIEW-FIX L1).

### BC-943 A long-lived list of runs that grows with every restart

- **Class**: a supervisor keeps one entry per thread it started and adds an entry per restart without reusing the
  finished one, so a repeating cause grows the list without bound; removing entries is unsafe when other state
  stores indices into it.
- **Seen in**: SOAK-REVIEW-FIX L2, 2026-10-13: `perfy-collect` `runtime.rs` `Supervisor::returned` pushed a `LaneRun`
  per revived hung provider; `PendingRestart::lane` indexes `self.lanes`.
- **Search**: `rg -n "\.push\((run|lane|worker|child|helper)\w*\)" crates --glob '*.rs'` and
  `rg -n "Vec<(Option<)?JoinHandle|Vec<.*Run>|Vec<Child" crates --glob '*.rs'`. Fine: pipe servers drop finished
  workers (`retain(|w| !w.is_finished())`); PresentMon readers are per child run.
- **Prevention**: the new run takes the entry of a finished lane (no handle, member or pending restart) and is
  pushed only when none is free; entries are never removed. `RuntimeStats::lanes` reports the length.
- **Regression test**: `crates/perfy-collect/src/runtime_fault_tests.rs`
  `a_provider_revived_many_times_keeps_the_lane_list_bounded`.
- **Instances**:
  - 2026-10-13: `Supervisor::returned` (fixed by SOAK-REVIEW-FIX L2).

### BC-950 Advice sized from a single extreme sample

- **Class**: a rule sizes or triggers its advice from the maximum of a window, so a one-off event (a stress test, a
  runaway process) sets the advised size, which can exceed what the machine can use (a pagefile larger than RAM).
- **Seen in**: live advice, 2026-10-13: a stress-test run committed 249.5 GiB on 61.6 GiB RAM and D4 advised "at least 235
  GiB" (DEC-142).
- **Search**: `rg -n "peak" crates/perfy-analyze/src/advice`: every rule that reads a `*_peak*` or `max` summary. Left:
  D2 SoC voltage peak (not a size; BC-590, BC-591), AI and GAME VRAM peaks (1.15 x the session maximum is the need).
- **Prevention**: D4 uses the second-highest daily peak without stress-tool seconds (`workload::is_stress_tool`),
  caps the size at the RAM, and above the cap names the holder and advises nothing. A rule that sizes from a window
  states its statistic and cap in advisor.md.
- **Regression test**: `perfy-analyze`
  `advice::rules::tests::d4_advises_nothing_when_only_a_stress_tool_pressed_commit`,
  `d4_names_the_holder_and_advises_no_pagefile_above_the_cap`, `d4_renders_absurd_values_without_a_panic`;
  `perfy-collector` `tests/query_advice.rs` `a_stress_test_spike_advises_nothing_and_names_the_tool`,
  `recurring_pressure_sizes_the_pagefile_from_the_second_highest_day`, `a_single_day_uses_that_day`.
- **Instances**:
  - 2026-10-13: D4 commit-pressure pagefile size (fixed by D4-ROBUST).

### BC-960 A hardware role taken from a fixed position or a proxy instead of the inventory

- **Class**: a rule needs to know which part plays a role (the CCD with 3D V-Cache) and the code takes it from a
  fixed position ("CCD0 = LP 0-15"), hard-wires it off, or uses a proxy (Game Mode off); on another part the rule
  never fires or fires on the proxy alone.
- **Seen in**: X3D-PLACEMENT, 2026-10-13: the mapper built every `CcdInfo` with `vcache: false`, so `x3d_misplaced`
  rested on its "Game Mode off" clause.
- **Search**: `rg -n "vcache|CCD0|ccd0|LP 0-15|ccd_label\(" crates --glob '!**/tests/**'`: every place that names a
  per-die or per-core role and how it gets it. Left: the window's `cpu_view::ccd_label(ccd, false)` (BC-979).
- **Prevention**: compute the role from a measured fact (L3 facts `cpu.pkgP.ccdC.l3_bytes`,
  `perfy_analyze::inventory::vcache_ccd`) with an explicit "unknown" for missing or symmetric L3s; fixtures cover the
  role on the second position and on a symmetric part.
- **Regression test**: `crates/perfy-analyze/src/inventory.rs`
  `the_v_cache_ccd_is_the_one_with_the_strictly_largest_l3`,
  `crates/perfy-analyze/src/mapper_tests.rs` `the_v_cache_ccd_comes_from_the_l3_facts`,
  `crates/perfy-analyze/tests/fixtures.rs` `f4d_parked_ccd1_during_a_game_is_placed`,
  `f4e_symmetric_l3s_never_tag_x3d_misplaced`.
- **Instances**:
  - 2026-10-13: classifier inventory and the `x3d_misplaced` condition (fixed by X3D-PLACEMENT).

### BC-970 A commit whose own tree does not build

- **Class**: a commit is made from a working tree that differs from what is staged (or after an edit a later step
  lost), so the committed tree does not compile although the gate passed on the working tree.
- **Seen in**: X3D-PLACEMENT (28f85690 to 858bf2bf), 2026-10-14: `advice_cmd.rs` lost a closing brace on `main`; the
  Unreleased changelog had 14 bullets (limit 12).
- **Search**: `cargo xtask check` on a clean checkout of `main` (a worktree); the gate's closing note lists paths that
  differ from the index.
- **Prevention**: before a commit the gate's closing note lists no path of the commit; integration runs the gate on
  the combined tree (BC-100).
- **Regression test**: the gate itself; `xtask` changelog test
  `the_committed_changelog_is_valid_and_its_releases_are_registered`.
- **Instances**:
  - 2026-10-14: `advice_cmd.rs` and CHANGELOG.md on `main` (fixed by X3D-REVIEW).

### BC-971 Absence concluded from a list that cannot name every member

- **Class**: a lookup answers "not present" because no entry matches by name, while some entries carry no name (or a
  different key); "no" is then wrong for the members those entries stand for, and advice tells the user to fix
  something in place.
- **Seen in**: X3D-PLACEMENT review M1, 2026-10-14: `GameConfigStore\Children` entries without `MatchedExeFullPath`
  (60 of 87, Store titles) were skipped, so a listed game read "not listed".
- **Search**: `rg -n "is_none\(\)|!.*any\(|not listed|NotListed|GameListing::No" crates --glob '!**/tests/**'`: every
  "absent" verdict over a list from the OS, a driver or the store; does every entry carry the compared key?
- **Prevention**: a membership read counts the entries it could not compare and answers "unknown" when any could
  stand for the item; "no" needs evidence the item is outside what they can be (the agent's `game_listing`).
- **Regression test**: `crates/perfy-win/src/gamestore.rs` `os_a_subkey_without_a_path_is_counted_as_pathless`,
  `crates/perfy-agent/src/sources.rs`
  `pathless_entries_make_an_unnamed_image_unknown_unless_it_is_not_packaged`.
- **Instances**:
  - 2026-10-14: the agent's game listing (fixed by X3D-REVIEW M1).

### BC-972 A registry read that follows a link out of the key it walks

- **Class**: a walk over subkeys opens each without `REG_OPTION_OPEN_LINK`, so a `REG_LINK` subkey is followed and
  the value read comes from another key than the one walked.
- **Seen in**: X3D-PLACEMENT review L2, 2026-10-14: `perfy_win::gamestore` followed a link child (test `followed.exe`).
- **Search**: `rg -n "RegOpenKeyExW\(" crates`. Left: `reg.rs`, `regsetup.rs`, `svcreg.rs` open named keys, not a
  walked list.
- **Prevention**: a walk over subkeys opens each child as itself; a link child then reads as a key without the value.
- **Regression test**: `crates/perfy-win/src/gamestore.rs` `os_a_link_child_is_not_followed`.
- **Instances**:
  - 2026-10-14: the game list walk (fixed by X3D-REVIEW L2).

### BC-973 An index walk over a list that may change while it is walked

- **Class**: a list is read by index (`RegEnumKeyExW`, directory or table position) while another program adds or
  removes entries; indexes shift, an entry is missed or read twice, and a "not found" drawn from the walk is wrong.
- **Seen in**: X3D-PLACEMENT review L4, 2026-10-14: the game list walk missed Game Bar adding an entry mid-read.
- **Search**: `rg -n "RegEnumKeyExW|RegEnumValueW|FindNextFileW" crates`. Left: `svcreg`'s service-key snapshot
  draws no negative answer from one walk.
- **Prevention**: a walk whose result is a negative answer compares a change stamp (count, last-write time) before
  and after and answers unknown if it moved (`Children.changed`).
- **Regression test**: `crates/perfy-win/src/gamestore.rs` `os_a_subkey_added_during_the_walk_marks_the_list_changed`,
  `crates/perfy-agent/src/sources.rs` `an_absent_incomplete_or_unreadable_list_is_unknown`.
- **Instances**:
  - 2026-10-14: the game list walk (fixed by X3D-REVIEW L4).

### BC-974 A whole source read again on every event although it did not change

- **Class**: a handler reads and parses a whole list (registry tree, file) at each event (a foreground change)
  although it rarely changes and a cheap stamp says whether it did; an Alt+Tab burst costs one full read each.
- **Seen in**: X3D-PLACEMENT review L1, 2026-10-14: the agent read all of `GameConfigStore\Children` (87 subkeys) on
  each foreground change.
- **Search**: `rg -n "children\(\)|fn poll|due\(now\)" crates/perfy-agent crates/perfy-collect/src/providers`: reads
  in an event or tick path that walk a list. Left: Game Mode value, BitLocker states (single values on own ticks).
- **Prevention**: an event path reads a list through a cache keyed by a change stamp (`Stamp`), with a periodic 30 s
  re-read for what the stamp cannot see.
- **Regression test**: `crates/perfy-agent/src/sources.rs`
  `the_cached_game_list_is_reused_only_while_the_key_is_unchanged`, `crates/perfy-win/src/gamestore.rs`
  `os_the_stamp_follows_added_subkeys`.
- **Instances**:
  - 2026-10-14: the agent's game list (fixed by X3D-REVIEW L1).

### BC-975 A query read whose size grows with the history, under a fixed time-out

- **Class**: a read for one request is bounded by a count of sessions or days, not by the points it reads; on a heavy
  user's store the request passes its time-out and the page stops loading. Read errors of optional reads became "no
  data", and an interrupted read did not end the job.
- **Seen in**: X3D-PLACEMENT review M3, 2026-10-14: the Advice X3D read covered up to 200 GAME sessions of per-tick
  `cpu.parked` (tens of millions of points, past the 5 s time-out); D4's stress check could load a week of process rows.
- **Search**: `rg -n "SESSIONS_MAX|truncate\(|for s in wanted|read_series\(|proc_seconds\(" crates/perfy-collector/src`:
  what bounds the points of each Advice, Compare or query read? Left: `vram_peaks` (one series), `memory`,
  `soc_voltage`.
- **Prevention**: a request-time read is bounded in seconds of data per series, read in hour slices into fixed buffers
  with `perfy_store::interrupt::check` between them, errors named in the Inputs paragraph, and tested on a synthetic
  store larger than the bound.
- **Regression test**: `crates/perfy-collector/src/advice_cmd.rs`
  `the_x3d_read_of_a_heavy_gamer_is_capped_and_bounded_in_time`, `an_interrupted_x3d_read_ends_the_evaluation`,
  `the_stress_check_loads_at_most_the_bound_of_hours`,
  `the_read_slices_take_the_most_recent_game_seconds_up_to_the_bound`,
  `the_shared_stress_hours_read_at_most_their_budget_of_blocks`,
  `a_failed_block_read_counts_against_the_budget_and_the_others_still_read`; `perfy-store`
  `reader::tests::a_read_next_to_a_gap_or_on_a_block_end_keeps_every_tick_it_covers`,
  `compact::tests::a_compacted_day_followed_by_4h_blocks_is_skipped_only_where_it_ends`,
  `compact::tests::reads_over_compacted_days_equal_the_oracle`,
  `proc_query::tests::a_group_without_its_row_is_read_with_the_widest_span`,
  `proc_query::tests::a_read_decodes_only_the_blocks_that_overlap_it`,
  `reader::tests::a_read_decodes_only_the_blocks_that_can_overlap_it`; `workload_cmd::tests`
  `the_game_vram_read_of_a_heavy_gamer_is_capped_and_bounded_in_time`,
  `the_stress_minute_check_reads_at_most_the_bound_of_hours`,
  `the_cross_scan_of_a_week_of_pressure_reads_at_most_the_bound_of_hours`,
  `the_ai_placement_read_of_a_heavy_user_is_capped_and_bounded_in_time`,
  `the_cross_scan_stops_at_the_evaluations_bound_of_block_reads`,
  `d4_and_the_memory_need_keep_their_reads_when_the_cross_scan_could_spend_the_bound`;
  `advice_drive::tests::the_history_of_a_bounded_number_of_drives_is_read`;
  `slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline` (slow tier).
- **Instances**:
  - 2026-10-14: X3D and game-list reads, D4 stress check (fixed by X3D-REVIEW M3).
  - 2026-10-14: `proc_query::for_each_sealed` decoded a day of blocks before `from` (fixed by N3-BOUND).
  - 2026-10-14: `reader::read_series` decoded every block of the UTC day of `from` (fixed by BOUND).
  - 2026-10-14: H1-02 `workload_cmd::game_vram` read 200 sessions with 64 process-row reads each (fixed by BOUND).
  - 2026-10-14: H1-01 `StressMinutes` had no hour bound, read errors as "no stress tool" (fixed: 48 h, `StressHours`).
  - 2026-10-14: H1-04 `workload_cmd::cross_scan` read 168 hours uninterruptibly, dropping errors (fixed by BOUND).
  - 2026-10-14: `workload_cmd::ai_placement` read every AI session in full (fixed by N4-adv; `ai_image_chain`).
  - 2026-10-15: X.cooling `cool_start_clock` kept every second of a day (N3C-F11; fixed N3C-F01, overhead.md §8.4).
  - 2026-10-16: D11 `advice_drive::read_drives` read every catalogued drive (fixed FILL-HARDEN I2, `DRIVES_MAX` 64).
  - 2026-11-01: three `StressHours` readers each had a 48 h bound (fixed by BOUND-FOLLOW: shared `STRESS_BLOCKS_MAX`
    48).
  - 2026-11-01 N4-COL-01: the shared bound starved D4 and H1-01 (fixed: D4, H1-01, then the scan; BC-2686).

### BC-976 A per-second fact counted over a workload's seconds without checking which process it describes

- **Class**: a series describes "the foreground process" (or another moving subject) and a summary counts it over a
  workload's seconds as if it described the workload's process; seconds where another window had focus are counted
  too, and a majority over several games hides the one the advice is about.
- **Seen in**: X3D-PLACEMENT review M2, 2026-10-14: the `game_listed` verdict was a majority over all GAME seconds of
  all games (a browser on the second screen read as "the game is not listed").
- **Search**: `rg -n "session\.|foreground" crates/perfy-collector/src/advice_cmd.rs
  crates/perfy-collector/src/workload_cmd.rs`:
  every summary of a `session.*` series over sessions.
- **Prevention**: a summary of a per-foreground series joins each second's stored foreground to the process it is
  about (`ProcSecond.foreground`) and answers per subject.
- **Regression test**: `crates/perfy-collector/src/advice_cmd.rs`
  `the_game_listing_counts_each_misplaced_game_while_it_has_the_foreground`,
  `crates/perfy-analyze/src/advice/workload_rules_tests.rs` `the_listing_verdict_is_given_per_misplaced_game`.
- **Instances**:
  - 2026-10-14: GAME.cpu1t game listing (fixed by X3D-REVIEW M2).

### BC-977 A read error cached as an empty result

- **Class**: a lazily filled cache stores `read().unwrap_or_default()`, so an error becomes an empty entry that later
  lookups take as "nothing there" for as long as the cache lives.
- **Seen in**: D4-ROBUST review L3, 2026-10-14: `StressSeconds` cached an unreadable hour as an hour without stress
  tools, so a stress-test second could become the day's typical commit peak.
- **Search**: `rg -n "or_insert_with|unwrap_or_default\(\)|\.ok\(\)\.flatten\(\)|unwrap_or\(None\)"
  crates/perfy-collector/src
  crates/perfy-analyze/src`: caches and optional inputs filled from a read. Left: display-time defaults.
- **Prevention**: a cache keeps `Result` per key and every consumer has an "unknown" branch.
- **Regression test**: `crates/perfy-collector/src/advice_cmd.rs`
  `a_high_second_in_an_unreadable_hour_is_not_a_peak_candidate`.
- **Instances**:
  - 2026-10-14: D4 stress-tool hours (fixed by D4-ROBUST L3); `evaluate` history reads (fixed in M3, BC-975).

### BC-978 A change ranked by its key alone, without its old value

- **Class**: a change event is ranked by the key it touches, so a key that only appears (absent -> value) ranks as a
  changed setting; an upgrade that records a new fact then reports setting changes nobody made.
- **Seen in**: X3D-PLACEMENT review, 2026-10-14: the new `cpu.pkg0.ccd0.l3_bytes` and `ccd1.l3_bytes` were ranked by
  `perfy_model::change::tiers` as two setting changes in Compare and the event cap.
- **Search**: `rg -n "key_tier\(|change::tiers|old: None|old.is_none" crates`.
- **Prevention**: ranking looks at old and new values: a new fact of the setting tier is minor, a count that appears
  stays a device change, a setting that goes away stays a setting change; tests cover both directions.
- **Regression test**: `crates/perfy-model/src/change.rs` `a_new_fact_is_a_minor_change`.
- **Instances**:
  - 2026-10-14: the L3 facts of X3D-PLACEMENT (fixed by X3D-REVIEW).

### BC-979 A new inventory fact shown with its raw key and value

- **Class**: a collector change records a new inventory key and the window shows it through the generic key and value
  fallback ("CPU pkg0 ccd0 l3 bytes", "100663296"), because no label or unit formatting was added with it.
- **Seen in**: X3D-PLACEMENT review, 2026-10-14: `cpu.pkgP.ccdC.l3_bytes` on Sensors; `cpu_view::ccd_label(ccd,
  false)` named no V-Cache CCD although the inventory tells which one it is.
- **Search**: `rg -n "l3_bytes|\"cpu\." crates/perfy-collect/src/inventory_platform.rs` against `KEY_LABELS`,
  `FAMILIES`, `shown_value` in `crates/perfy/src/ui/pages/sensors.rs`; every `ccd_label(` call.
- **Prevention**: a new inventory key ships with its label and value test in `sensors.rs`; a role shown in the window
  comes from the same fact as the analysis (BC-960; `cpu_view::vcache_ccd`).
- **Regression test**: `crates/perfy/src/ui/pages/sensors.rs`
  `the_l3_facts_are_shown_in_mib_with_the_v_cache_ccd_marked`, `crates/perfy/src/ui/cpu_view.rs` (V-Cache CCD from the
  L3 facts on either position).
- **Instances**:
  - 2026-10-14: L3 facts and the three `ccd_label(ccd, false)` calls of Now and History (fixed by X3D-REVIEW).

### BC-980 A periodic request whose cost grows with the whole store

- **Class**: a request a client sends on a timer (the window's 5 s refresh) runs a query over every row of a table
  that grows with the store's age; cheap on a fresh test store, dearer each day on an installed one, so console-host
  measurements miss it.
- **Seen in**: N3 track CPU, 2026-10-14: `Diagnostics` read `StoreView::efficiency` (seven scans, about 13 ms per day
  of data) every 5 s, costing the 0.1.302 service about 10 ms CPU per second.
- **Search**: the requests of `crates/perfy/src/ui/source/session.rs` `refresh` and each page timer, and
  `rg -n "count\(\*\)|sum\(length|count\(DISTINCT" crates/perfy-store/src crates/perfy-collector/src --glob
  '!**/*tests*'`
  for statements reached from a periodic path. Left: `Catalog`, `Inventory` (16 snapshots), `Health`, `Status`.
- **Prevention**: a periodic request reads only bounded ranges (index, LIMIT, open block); a whole-store aggregate is
  computed rarely and reused or kept by the writer. Overhead measurements use a store of several days and a
  connected window (docs/dev/overhead.md section 7).
- **Regression test**: `crates/perfy-collector/src/ipc/tests.rs`
  `diagnostics_reuse_the_stored_totals_for_their_max_age`,
  `a_totals_scan_always_cut_short_is_not_run_again_by_every_request`.
- **Instances**:
  - 2026-10-14: `Diagnostics` stored-sample totals (fixed by N3-CPU-DIAG: `STORED_TOTALS_MAX_AGE` 10 min).
  - 2026-11-03 N4-F01-04: a scan cut short at 3 s stored nothing and reran every request (fixed: own thread,
    `TOTALS_SCAN_MAX` 30 s, `TOTALS_RETRY` backoff).

### BC-990 Stress-test seconds counted as normal use by a purchase rule

- **Class**: a rule that advises a purchase from a time share or recurrence of days counts the seconds in which a
  stress tool ran (OCCT, Prime95, TestMem5, y-cruncher), although Perfy itself advises such a test (D2); the tool
  fills RAM or holds Tctl at its limit by design.
- **Seen in**: bug hunt H1-04, 2026-10-13: three evenings of a memory test met `X.memory`, and all-core load at the
  Tctl limit met `X.cooling` (designed behaviour on Ryzen 7000/9000).
- **Search**: `rg -n "on_seconds|tag_seconds|recurrence\(" crates/perfy-analyze/src/advice`: rules that read
  ON-seconds, tag seconds or recurrence days of MEM, COMMIT, CPU_ALL, GPU or `thermal_limit`. Open: `GAME.gpu` and
  `VR.gpu` could count a frame-presenting GPU stress tool (FurMark) the classifier labels GAME.
- **Prevention**: cross rules read days through `workload_rules::cross_days`, which subtracts stress seconds
  (`WorkloadTelemetry::cross_days`, `workload_cmd::cross_scan`) and counts `thermal_limit` only with `clock_deficit`;
  the item names the tools left out.
- **Regression test**: `perfy-analyze`
  `advice::workload_rules::tests::memory_pressure_from_a_stress_tool_is_left_out_and_named`,
  `commit_pressure_from_a_stress_tool_is_not_a_commit_item`,
  `the_thermal_limit_without_a_clock_deficit_is_not_a_cooling_item`,
  `x_power_names_the_limit_seconds_without_the_stress_seconds` (`tests/workload_advice.rs`); `perfy-collector`
  `workload_cmd::tests::memory_pressure_under_a_stress_tool_is_not_a_memory_item`,
  `the_thermal_limit_alone_or_under_a_stress_test_is_not_a_cooling_item`,
  `power_limit_seconds_under_a_stress_tool_are_not_a_power_item` (`workload_cmd_tests.rs`; replayed stores).
- **Instances**:
  - 2026-10-14: `X.memory`, `X.commit`, `X.cooling` (fixed by H1-04).
  - 2026-10-15 N3A-F02: `X.power` kept stress seconds' power-limit seconds in its numerator (fixed:
    `CrossDay::stress_power`).

### BC-991 Purchase advice not sized to the installed hardware

- **Class**: a purchase text is a fixed product class ("2 x 64 GB DDR5", "the 24 GB VRAM class") although the
  inventory holds what is installed and the store holds what the workload used; the user can be told to buy what
  they own, the wrong generation, or more than the board takes.
- **Seen in**: bug hunt H1-01 (X.memory), H1-02 (GAME.vram), H1-03 (AI.vram), 2026-10-13.
- **Search**: `rg -n "Purchase \{" crates/perfy-analyze/src/advice`: does each text read the inventory value it names
  and a measured need? Fine: `GAME.gpu`/`VR.gpu` tier, `AI.bandwidth`, `X.cooling` (relative class), `GAME.display`.
- **Prevention**: a sized purchase compares a need (a robust peak times a margin, `Peaks::typical`) with the
  installed value and advises nothing, with a note, when it fits or no product of the installed generation holds it.
- **Regression test**: `perfy-analyze`
  `advice::workload_rules::tests::the_ram_kit_is_sized_from_the_typical_daily_peak_and_the_installed_type`,
  `no_ram_purchase_when_the_need_fits_the_installed_ram`, `no_ram_purchase_above_the_boards_maximum`,
  `one_second_of_spill_is_not_a_vram_item`, `the_game_vram_class_comes_from_the_typical_session_of_the_game`,
  `no_gpu_purchase_when_the_game_fits_the_installed_vram`,
  `a_model_tried_once_does_not_size_the_gpu_and_a_fitting_need_buys_nothing`,
  `the_ai_vram_class_comes_from_the_typical_session_above_the_installed_vram`,
  `the_adapter_level_peak_is_a_lower_bound_and_never_a_size`; `perfy-collector` `workload_cmd::tests`
  `the_ram_purchase_follows_the_stored_peaks_and_the_installed_memory`,
  `the_daily_memory_peak_skips_stress_tool_minutes`,
  `the_game_vram_peaks_come_from_the_main_process_per_session`, `the_ai_placement_keeps_a_peak_per_session`.
- **Instances**:
  - 2026-10-14: `X.memory` RAM kit (fixed by H1-01).
  - 2026-10-14: `GAME.vram` GPU class and one-second spill trigger (fixed by H1-02).
  - 2026-10-14: `AI.vram` class from the single highest second and the adapter-level bound (fixed by H1-03).

### BC-992 A server's "busy, retry later" answer handled as a failure

- **Class**: a client treats an answer meaning "slow or busy now" (a server time-out, full queue, per-caller slot
  taken) as a hard error: shows an error, drops the last good answer, or closes the connection, although its own
  time-out is handled as a busy service. BC-603 reached through the server's error code.
- **Seen in**: bug hunt H3-03, 2026-10-13: the query pool's 5 s time-out and "retry later" refusals reached the
  window as `ErrorKind::Server`; `fail()` dropped the pipe and showed the red "cannot reach its service" banner.
- **Search**: `rg -n "ClientError::Server|ErrorCode::(Timeout|Unavailable|QuotaExceeded)" crates`: every mapping of a
  remote error to a local kind. Unchanged: the agent pipe's `QuotaExceeded` refusals end that agent's connection.
- **Prevention**: refusals that clear by themselves end with `perfy_wire::ui::RETRY_LATER`; clients test
  `ErrorReply::is_busy`, not texts; the window maps it to its time-out kind (`From<ClientError> for SourceError`).
- **Regression test**: `crates/perfy/src/ui/source/session.rs`
  `a_refused_status_refresh_makes_the_service_busy_without_a_disconnection`,
  `a_query_the_service_refuses_as_busy_is_asked_again_and_answered`, `other_refusals_are_not_a_busy_service`.
- **Instances**:
  - 2026-10-14: the window's error mapping (fixed by H3-03).

### BC-1000 A string continuation lost by an editing layer

- **Class**: a Rust string literal split with a trailing backslash loses it when written through a tool or merge that
  rewrites escapes; the lines join and the next line's indentation (10 to 25 spaces) lands inside the user-visible text.
- **Seen in**: BOUND track, 2026-10-14: the `perfy-analyze` advice goldens failed; the X.cooling text read "on 2", 22
  spaces, "days".
- **Search**: `cargo xtask licence` (text check of the index) reports a Rust line over 120 characters with a run of 8
  or more spaces after a `"`. Not instances: aligned benchmark line of `perfy-collect` `gpu.rs`, short aligned tests.
- **Prevention**: `xtask/src/textcheck.rs` `lost_continuation` refuses such a line in the gate.
- **Regression test**: `xtask` `textcheck::tests::a_lost_string_continuation_in_rust_is_refused`; `perfy-analyze`
  goldens `workload-advice-early-signals.txt` and `workload-advice-this-machine-week.txt`.
- **Instances**:
  - 2026-10-14: 17 string lines in `perfy-analyze`, `perfy`, `perfy-store`, `xtask`, five SQL ones included (fixed).

### BC-1001 A shared cache refilled while its lock is held

- **Class**: a value shared by the connections (or threads) of a server is cached behind a mutex, and the request
  that finds it stale computes the new value with the lock held; every concurrent request then waits for that
  computation (a whole-store scan), although the old value would do for it.
- **Seen in**: 2026-10-14, review of the pre-release commits (Low): `ipc::handlers::StoredTotals::get` held its lock
  during `StoreView::efficiency` (up to about 0.4 s at 30 days of data).
- **Search**: `rg -n "Mutex<Option<" crates` and each cache's refill: what runs while the guard lives. Standing
  exception: `agent_hub` `known_now` refills its GPU list under the lock with one D3DKMT enumeration (milliseconds, once
  per second); the Advice result is refilled by its own worker with a 60 s deadline, never by a request.
- **Prevention**: refill with the lock released: one refill at a time (`try_lock` on a second lock), the other
  callers take the last value. Exception: while no value was ever stored, a caller waits for the refill in progress
  (at most one refill, bounded; N4-F01R-05) rather than answering a placeholder that reads as a real value. A costly
  refill runs off the request path, on a thread of its own, bounded, one at a time (N4-F01-04, `StoredTotals`); one
  cut short or failed answers with the last value, or the placeholder, stores nothing and waits before the next
  (`TOTALS_SCAN_MAX`, `TOTALS_RETRY`).
- **Regression test**: `crates/perfy-collector/src/ipc/tests.rs`
  `diagnostics_do_not_wait_for_another_requests_scan_of_the_totals`,
  `a_totals_scan_longer_than_the_query_time_out_still_gives_a_diagnostics_reply`,
  `a_failed_totals_scan_still_gives_a_diagnostics_reply`, `a_stale_totals_scan_holds_no_query_thread` (N4-F01-05).
- **Instances**:
  - 2026-10-14: the `Diagnostics` stored-sample totals (fixed by BOUND).
  - 2026-11-01: the totals answered 0 during the first scan, shown as an empty store (fixed by BOUND-FOLLOW, step 45).
  - 2026-11-01: that wait had no bound; now `FIRST_SCAN_WAIT` (1 s) (N4-COL-05;
    `ipc::tests::a_request_before_the_first_totals_waits_for_another_scan_at_most_its_bound`).
  - 2026-11-01: the scanning request failed past the query time-out; scan now cut at `TOTALS_SCAN_MAX` (N4-DSR-F-03).
  - 2026-11-03: a scan failing without an interrupt failed the whole reply with `Internal` (N4-F01-03, probe PR2).

### BC-1002 A busy answer retried silently without end

- **Class**: a client treats every "busy" or time-out answer as temporary and asks again on its backoff, but never
  counts how many came in a row for the same request; a request that the server can never answer in time is retried
  for as long as the window is open, and the user sees only a generic busy notice. The counterpart of BC-992.
- **Seen in**: 2026-10-14, review of the pre-release commits (Low): after H3-03 the status refresh had no count at
  all, and the query count was one counter for every kind.
- **Search**: `rg -n "ErrorKind::Timeout|fn fail|push_front" crates/perfy/src/ui/source`. The agent and the CLI do not
  retry busy answers.
- **Prevention**: a retry on a busy answer counts the consecutive busy answers of that request kind and, past a
  small bound, shows the error with the busy wording (`SourceError::attempts`, `MAX_QUERY_RETRIES`, `BUSY_LIMIT`).
- **Regression test**: `crates/perfy/src/ui/source/session.rs`
  `a_query_that_stays_busy_is_answered_with_its_error_and_not_asked_forever`,
  `a_status_refresh_that_stays_busy_shows_its_error`.
- **Instances**:
  - 2026-10-14: the window's session (fixed by BOUND).

### BC-1003 A test that counts log lines by a text that other lines contain, or jumps a manual clock under a live call

- **Class**: a runtime test waits for "N log lines containing X" where X is also part of another line, or it advances
  the manual clock by more than the watchdog limit while a healthy provider's call may be in progress. The test runs
  ahead of the runtime or the watchdog judges the healthy provider hung; it fails about 1 run in 25 to 100.
- **Seen in**: 2026-10-14, flaky `a_provider_revived_many_times_keeps_the_lane_list_bounded` (N5). Product code was
  correct.
- **Search**: `rg -n "wait_for_log\(" crates/perfy-collect/src` (every needle against the lines the runtime logs) and
  each `advance_micros` of 2 s or more with a second lane alive. Standing: other long steps in `runtime.rs`,
  `runtime_fault_tests.rs` and the replay driver run with the hung provider on the healthy one's lane, or alone.
- **Prevention**: a log needle names the whole line (source prefix and tail); a clock step of the watchdog limit or
  more waits first for every other lane to be idle (`ManualTicker::wait_for_idle`).
- **Regression test**: `a_provider_revived_many_times_keeps_the_lane_list_bounded`, 150 stress iterations
  (`cargo nextest run -p perfy-collect --stress-count 300 --test-threads 12`), and
  `a_hung_power_source_is_given_up_and_the_other_sources_keep_sampling`, 300 stress iterations.
- **Instances**:
  - 2026-10-14: `runtime_fault_tests.rs` revival test (fixed by N5).
  - 2026-11-01: `runtime_fault_tests.rs` hang test of the `power` source (LAP-03; fixed by N4-W2C-01).

### BC-1030 A bit mask or code shown as a bare number

- **Class**: a series whose value is a bit mask or a code (an NVMe critical warning, a classifier role or workload)
  reaches the page through the generic number format ("Critical warning: 4"); a ratio next to it is rounded to a
  whole number ("Available spare: 0" for 5 %).
- **Seen in**: 2026-10-14, bug hunt H2-01 (Medium): Components > Storage health line and the Now drive row.
- **Search**: every `State` metric of the catalogue (`rg -n "State," crates/perfy-model/src/metrics.rs`) against
  `ui::format::state_text`. Left as numbers on purpose: `label.tags`, `label.version`, `gpu.pcie.gen`, `gpu.pcie.width`,
  `cpu.parked`, `*.pid`.
- **Prevention**: a new `State` metric gets its words in `state_text` in the commit that adds it; the health line
  formats every value through `FormatProfile::quantity`, never with its own precision.
- **Regression test**: `crates/perfy/src/ui/format.rs`
  `the_nvme_critical_warning_reads_as_words_not_a_bit_mask`, `the_classifier_codes_of_the_label_series_read_as_words`;
  `crates/perfy/tests/ui_components.rs` `a_low_spare_is_a_share_and_the_warning_is_in_words`.
- **Instances**:
  - 2026-10-14: the drive health line and Now drive row (H2-01); the label series of the History legend.

### BC-1031 A device list ordered by name or id puts the integrated GPU first

- **Class**: a list of the machine's GPUs is sorted by the device's name or PCI id, so the integrated GPU is above
  the discrete one on a PC where its name or id sorts first. Fixed on Now and Sensors by GPU-ORDER; the pages sorted
  separately kept the old order.
- **Seen in**: 2026-10-14, bug hunt H2-02 (Components live table) and H2-12 (Timeline resource lanes), both Medium.
- **Search**: `rg -n "Domain::Gpu|GPU" crates/perfy/src/ui/pages` for every sort or listing of GPU entities. Left: the
  History picker (catalogue order), Advice and Sessions limiter lists (ordered by share).
- **Prevention**: one rule for the place of a GPU, `DeviceNames::gpu_rank` (discrete from the inventory first, then
  the page's own order); a page that sorts GPU entities calls it.
- **Regression test**: `crates/perfy/tests/ui_now.rs` `the_components_gpu_card_lists_the_discrete_gpu_first`,
  `crates/perfy/tests/ui_timeline.rs` `the_discrete_gpu_lane_comes_first_in_both_themes`.
- **Instances**:
  - 2026-10-14: Components live table and Timeline GPU and VRAM lanes (H2-02, H2-12).

### BC-1032 A card that says the same thing twice, or says it in the rule engine's words

- **Class**: a card repeats one fact on two lines in two vocabularies ("Early signals (Low): 4 of the 10 builds" under
  "Early advice: based on 4 builds"), or shows the engine's own terms: the rule id after every title, the score
  formula in a hover text, "classifier version 1" in a page header, "Day-0 checks", "No rule fired".
- **Seen in**: 2026-10-14, bug hunt H2-03 to H2-06 (Medium and Low): the Advice page.
- **Search**: `rg -n "rule fired|Day-0|classifier version|SCORE_FORMULA" crates/perfy/src` and each evidence unit word.
  Standing: the `perfy report` Markdown keeps these terms on purpose (support document); Compare's "classifier version"
  sits in a sentence about comparability.
- **Prevention**: one statement per fact, in the user's words; ids and versions live in hover text or collapsed
  detail; `ui_advice.rs` `the_page_shows_no_internal_codes_in_its_headings_and_empty_states` scans every label.
- **Regression test**: `crates/perfy/tests/ui_advice.rs`
  `the_page_shows_no_internal_codes_in_its_headings_and_empty_states`,
  `scores_are_ranks_with_the_reason_in_words_in_the_description`,
  `a_workload_below_its_minimum_shows_early_signals_without_a_purchase`.
- **Instances**:
  - 2026-10-14: workload card minimum line, evidence unit, rank hover, title ids, header version (H2-03 to H2-06).

### BC-1033 An event list in time order buries the setting change

- **Class**: a list of changes, notes and runs is shown in date order with only a per-kind filter, so the one change
  that matters (an EXPO or BIOS change) sits among dozens of agent-restart changes. The collector keeps the important
  changes (DEC-134) and Compare ranks them, but the other lists dropped that ranking.
- **Seen in**: 2026-10-14, bug hunt H2-15 (Medium): Advice change list, Sessions & events lists, Timeline events.
- **Search**: `rg -n "event_rows|event_text" crates/perfy/src/ui/pages` (every `event_kind`/`event_text` listing);
  Compare uses `meaningful_change` itself.
- **Prevention**: a list of events goes through `glossary::split_minor` / `EventRow::is_minor` and
  `widgets::minor_changes`, which folds the minor changes under "Minor changes (n)".
- **Regression test**: `ui_advice.rs` `a_setting_change_is_not_buried_among_minor_changes_in_both_themes`,
  `ui_sessions.rs` and `ui_timeline.rs` `minor_changes_are_folded_below_the_other_events_in_both_themes`.
- **Instances**:
  - 2026-10-14: Advice, Sessions & events and Timeline event lists (H2-15).

### BC-1034 A duration in raw seconds, an interval joined by a comma

- **Class**: a time is written as seconds with one decimal ("5 400,0 s") although the window writes "1 h 30 min",
  and an interval is "[a, b]", which reads as one number under the decimal comma; a unit follows its number after a
  plain space instead of the no-break space (BC-225).
- **Seen in**: 2026-10-14, bug hunt H2-09 (Medium): the Compare result table.
- **Search**: `rg -n '\{\} s\b|\[\{\}, \{\}\]'` over `crates/perfy/src`, and every `Unit::Second` formatting.
- **Prevention**: seconds go through `FormatProfile::duration` (or a tenth of a second below 10 s), a unit through
  `with_unit`, and the bounds of an interval are joined by "to".
- **Regression test**: `crates/perfy/src/ui/pages/compare.rs` `changes_are_signed_with_their_share_of_a`,
  `crates/perfy/tests/ui_compare.rs` `compare_shows_the_result_table_and_the_not_comparable_frame_above_it`.
- **Instances**:
  - 2026-10-14: Compare means, changes and intervals (H2-09).

### BC-1035 The same quantity in two unit systems or two number styles on one card

- **Class**: one card writes a size through the profile ("14,2 GiB") and the next sentence writes the same bytes by
  hand ("15.2 GB"), so one placement reads as two sizes. A hover text points to a design document instead of saying
  what limits the model.
- **Seen in**: 2026-10-14, bug hunt H2-17 (Medium): the AI inference card of Now.
- **Search**: `rg -n '1e9|1e6|\{:\.[0-9]\}' crates/perfy/src/ui`. Left, by design: the numbers inside advice texts
  (`DECIMAL_POINT_NOTE`), the live limiter hover (`glossary::label_hover`) and the command-line report's numbers.
- **Prevention**: a size or rate in the window is written by `FormatProfile::quantity` or `number` plus `with_unit`;
  a hover text states a meaning, never a document reference (BC-1036).
- **Regression test**: `crates/perfy/tests/ui_now_ai.rs`
  `an_offloaded_model_shows_its_placement_a_warning_and_the_ceiling`,
  `crates/perfy/src/ui/pages/now/ai.rs` `every_limiter_has_a_plain_hover_text`,
  `crates/perfy/src/ui/pages/sensors.rs` `rewritten_inventory_values_follow_the_number_style`,
  `crates/perfy/tests/ui_sensors.rs` `inventory_values_are_written_in_words_in_both_themes`.
- **Instances**:
  - 2026-10-14: the AI card ceiling and limiter hover (H2-17; N5 track uif).
  - 2026-10-14: `in_gib`, `in_volts`, `l3_size` of Sensors and Components now write through `FormatProfile::number`.

### BC-1036 A planning-document id in a text the user reads

- **Class**: a user-facing string ends with "(DEC-101)" or names a rule number and a design file; the user has no
  such document.
- **Seen in**: 2026-10-14, bug hunt H2-13 (Low): the Sensors AMD runtime line; also the AI limiter hover (H2-17).
- **Search**: a line scan of `crates/perfy/src/ui` for "(" + capitals + "-" + digit and "(M" + digit outside comments
  and test modules.
- **Prevention**: `crates/perfy/tests/ui_wording.rs` `no_text_of_the_window_names_a_planning_id` runs the scan in
  every gate; ids belong in comments and commit messages.
- **Regression test**: `crates/perfy/tests/ui_wording.rs` (both tests).
- **Instances**:
  - 2026-10-14: Sensors runtime line "(DEC-101)" (H2-13).

### BC-1037 A scroll area with a fixed height inside a resizable window

- **Class**: a list sits in a `ScrollArea` with a constant `max_height`, so enlarging its window gains nothing.
- **Seen in**: 2026-10-14, bug hunt H2-08 (Low): the History "Add series" picker (380 points).
- **Search**: `rg -n "max_height\(" crates/perfy/src/ui`. The History legend table (`table_height`) and the Timeline
  explain trace (`whole_rows(room, row)`) already size from the room.
- **Prevention**: a scroll area takes `ui.available_height()` minus the rows under it, with a floor
  (`picker::list_height`).
- **Regression test**: `crates/perfy/tests/ui_history.rs`
  `the_picker_list_is_taller_than_the_old_fixed_height_in_a_big_window`; unit test
  `the_list_takes_the_height_the_window_leaves_with_a_floor`.
- **Instances**:
  - 2026-10-14: the series picker (H2-08).

### BC-1038 A second caller of a ranged request that skips the service's rounding (TL-31D)

- **Class**: a request is built at exactly the service's limit (31 days per minute) but the service rounds `from`
  down and `to` up to whole minutes before it checks, so a range not beginning on a whole minute is refused. TL-31D
  fixed the Timeline's request with `timeline::service_range`; the Sessions episode request did not use it.
- **Seen in**: 2026-10-14, bug hunt H2-14 (Low): `sessions::detail_request` for a session of 31 days or more.
- **Search**: `rg -n "TimelineRequest \{" crates/perfy/src` (every constructor); the one in `source/session.rs` is a
  test fixture; `SessionsRequest` has no rounding at the service (`sessions_wire::check`).
- **Prevention**: any request sized to a service limit passes `service_range` for its `per`.
- **Regression test**: `crates/perfy/src/ui/pages/sessions.rs`
  `a_long_session_asks_a_range_the_service_accepts_after_its_rounding`.
- **Instances**:
  - 2026-10-14: the Sessions episode request (H2-14).

### BC-1039 A filter or option row offering things the user never has

- **Class**: a fixed list of every workload feeds a filter, so a user who only games and compiles is offered VR,
  Local AI, Virtual machine and Media, which give an empty page. DEC-138 and DEC-143 set the same rule for the Advice
  cards ("a workload Perfy never saw is never mentioned").
- **Seen in**: 2026-10-14, bug hunt H2-11 (Low): Workload rows of Timeline and Sessions & events, Units row of Compare.
- **Search**: `rg -n "WORKLOAD_FILTER|WORKLOADS" crates/perfy/src`. `COLOURED_WORKLOADS` is a palette, not a choice.
- **Prevention**: a row built from a fixed list asks `advice::offers` with the workloads of the Advice window
  (`advice::seen_workloads`, the DEC-143 rule); the current choice stays, and every workload is offered while the
  answer is unknown.
- **Regression test**: `ui_timeline.rs`, `ui_sessions.rs`, `ui_compare.rs`
  `the_workload_row_offers_only_the_workloads_the_user_runs` and
  `the_units_row_offers_only_the_workloads_the_user_runs`.
- **Instances**:
  - 2026-10-14: Timeline, Sessions & events and Compare filters (H2-11).

### BC-1040 A section drawn for a device the PC does not have

- **Class**: a card draws its section heading and an "absent" line for a vendor device that the service reports
  `NotPresent` ("no NZXT Kraken found" on a PC with an air cooler). "Not supported" belongs on Sensors & coverage.
- **Seen in**: 2026-10-14, bug hunt H2-16 (Low): the "Board, fans and cooler" card of Now.
- **Search**: `rg -n "Expected \{" crates/perfy/src/ui/pages/now` (every `Expected` source). The PawnIO, ADLX and
  PresentMon lines say a missing setup or agent the user can act on (BC-480), and stay.
- **Prevention**: `cards::device_not_present` lists the vendor devices whose absence is normal; the section draws
  only with values or a line to show (`cards::has_content`).
- **Regression test**: `crates/perfy/tests/ui_now.rs` `a_pc_without_a_kraken_has_no_cooling_section_on_now`.
- **Instances**:
  - 2026-10-14: the Cooler heading and Kraken line on Now (H2-16).

### BC-1041 A classifier score charted or listed as the answer

- **Class**: the classifier's pressure scores (0 to 1, "S~") reach the user as percentages ("Peak pressure score: CPU
  100 %") or as nine lines of a chart titled "Saturation scores" next to "Limited by: GPU 62 %", which reads as a
  contradiction; the scores are neither loads nor shares of time.
- **Seen in**: 2026-10-14, bug hunt H2-10 (Sessions page) and H2-18 (History view "What limited my machine?").
- **Search**: `rg -n "label.score|peaks|Peak" crates/perfy/src`. The History picker lists `label.score.*` as series;
  Advice ranks use the score only as an order.
- **Prevention**: the answer to "what limited" is the limiter share in words (`history::limiters`, the Timeline's
  runs), a peak is "at its limit" or "high" (`sessions::peak_word`); the chart keeps the scores with a note on scale
  (since item 296 in the hover text of the shares' line, `limiters::notes`).
- **Regression test**: `crates/perfy/tests/ui_history_views.rs` `the_first_view_states_the_limiter_shares_in_one_line`,
  `the_limiter_shares_say_when_they_are_not_available`; `crates/perfy/tests/ui_sessions.rs`
  `an_opened_session_shows_its_summary_events_and_episodes_in_both_themes`.
- **Instances**:
  - 2026-10-14: Sessions peaks line and the first History view (H2-10, H2-18).

### BC-1042 An evidence source shown as the analysis's code

- **Class**: the evidence list of an advice item shows its source as the engine wrote it ("telemetry mem.commit",
  "inventory memory.0.speed", "fact vsync_quantised"), keys and snake_case words the user does not know.
- **Seen in**: 2026-10-14, bug hunt H2-07 (Medium), the window's part; the item texts are fixed at their source.
- **Search**: `rg -n "Evidence::(telemetry|fact|derived|inventory)" crates/perfy-analyze/src` for the shapes of source;
  all four shapes go through `advice::evidence_label`.
- **Prevention**: a new source shape is added to `evidence_label` with its test.
- **Regression test**: `crates/perfy/src/ui/pages/advice.rs` `evidence_sources_read_in_words`.
- **Instances**:
  - 2026-10-14: the Evidence lists of Advice (H2-07).

### BC-1050 A tight wall-clock bound on a computation in the default tier

- **Class**: a test asserts that a heavy computation (seconds of debug-build work) finishes under a tight bound while
  the default tier runs one test per logical CPU next to other builds; the bound measures the machine's load, and the
  gate fails on a busy machine although nothing regressed.
- **Seen in**: 2026-10-14, next step 45 (BOUND review, Info): the two 2 s asserts of the heavy-gamer Advice
  evaluation and of its GAME VRAM read (2.25 s during a gate run of track svc).
- **Search**: `rg -n "took < |elapsed\(\) < " crates --glob "*tests*.rs"` and the in-file test modules. Standing:
  `advice_cmd.rs` 5 s is the query time-out; bounds on a wait that must not happen (a push that never blocks, a skipped
  read, a stop flush) are large margins over milliseconds.
- **Prevention**: a default-tier bound on a computation is the limit the product needs (the 5 s query time-out), not
  the measured time, and it bounds the CPU time of the reading thread (`perfy_win::sched::thread_cpu_time_us`). The
  tight wall bound lives in a `slow_` twin that runs alone (`threads-required = "num-test-threads"` override of the
  slow profile in `.config/nextest.toml`); other sessions' builds still break it.
- **Regression test**: `crates/perfy-collector/src/workload_cmd_tests.rs`
  `slow_the_advice_of_a_heavy_gamer_under_constant_memory_pressure_stays_under_2_s`,
  `slow_the_game_vram_read_of_a_heavy_gamer_stays_under_2_s` (slow tier), and their default-tier twins at 5 s.
- **Instances**:
  - 2026-10-14: the two BOUND asserts (fixed by N4 track svc).
  - 2026-10-16 (FLAKY-LOAD, step 78): slow twins ran beside other slow tests (median 2.14 s); default-tier bounds
    now use the reading thread's CPU time.

### BC-1051 A reader that knows only the new name of a renamed file

- **Class**: a file gets a new name (FZ-6: `perfy.v0.db` becomes `perfy.db` at the next start), and a command that
  reads it checks only the new name; between the upgrade and the rename it says the data do not exist and sends the
  user to the wrong action.
- **Seen in**: 2026-10-13, bug hunt H4-01 (Low): `query` and `diagnostics` printed "the data directory holds no
  database yet" with only `perfy.v0.db` present.
- **Search**: `rg -n "DB_FILE|is_file\(\)" crates/perfy-collector/src` and the admin scripts' `perfy.db`. The host and
  `migrate` rename it; `Get-PerfyUpgradeProblem` accepts the move (H4-06); the window reads no file.
- **Prevention**: one shared helper (`datadir::missing_store`, `datadir::legacy_store_pending`) says why the file is
  missing; a new reader of the store calls it instead of writing its own "no database" text.
- **Regression test**: `crates/perfy-collector/src/datadir.rs`
  `query_and_diagnostics_name_a_store_still_under_its_old_name`, `an_empty_data_directory_holds_no_database_yet`.
- **Instances**:
  - 2026-10-14: `query`, `diagnostics`, and `doctor.rs` (with BC-1052) (fixed by N4 track svc).

### BC-1052 A new failure recorded under the cause of an older one

- **Class**: a failure added later (the FZ-6 rename) is recorded with the cause of an existing one (`migrate`), so
  the report written for the older failure checks a condition the new one never meets and stays silent.
- **Seen in**: 2026-10-13, bug hunt H4-02 (Medium): a failed rename recorded a `migrate` exit; `doctor` printed only
  "cannot open the database".
- **Search**: `rg -n "exits::record|Cause::" crates/perfy-collector/src` (every record call and each doctor problem that
  reads an exit cause). The schema step, runtime, hung, writer and sink exits each have their own cause.
- **Prevention**: a new reason to stop the start gets its own cause key and its own doctor problem; `part_of`
  lists it, `degraded` leaves it out when the host cannot run without it.
- **Regression test**: `crates/perfy-collector/src/datadir.rs` `doctor_names_a_failed_rename_of_the_v0_store`;
  `host_fault_tests.rs` `os_a_failed_rename_refuses_the_start_and_leaves_the_store_usable`.
- **Instances**:
  - 2026-10-14: the FZ-6 rename, cause `rename` (fixed by N4 track svc).

### BC-1053 A consumer of stored labels that ignores the classifier version that wrote them

- **Class**: stored labels keep the classifier version that wrote them and nothing relabels them; a consumer that
  compares labels across a raise of `CLASSIFIER_VERSION`, or with a recompute by this build, treats every raise as a
  difference (even one that cannot change the labels it reads) or explains the difference by another cause.
- **Seen in**: 2026-10-13, bug hunt H4-03 (Medium): Compare marked every window pair across a raise "Not
  comparable"; H4-04 (Medium): Explain put a version 2 vs 3 difference down to the warm-up history.
- **Search**: `rg -n "\.version\b" crates/perfy-collector/src crates/perfy-analyze/src` (every reader of a stored
  version). The advice rules read labels of the window without comparing versions (left).
- **Prevention**: each raise has its row in `compare_cmd::LABEL_CHANGES` with the workloads it can relabel (a test
  fails when the version is raised without one); a text that explains a difference with a stored label checks its
  version first (`rules_version`, `difference_cause`).
- **Regression test**: `crates/perfy-collector/src/compare_cmd_tests.rs` `every_classifier_version_has_its_row`,
  `the_rules_version_follows_only_the_raises_that_change_the_workload`,
  `builds_across_a_classifier_raise_stay_comparable`; `timeline_tests.rs`
  `a_difference_names_an_older_classifier_version_instead_of_history`.
- **Instances**:
  - 2026-10-14: Compare and Explain (fixed by N4 track svc; the version list in Compare's warning text is a follow-up).

### BC-1054 A per-item limit that refuses the whole request

- **Class**: one item of a batched request (a series of a chart query) exceeds a wire limit, and the service refuses
  the whole request, so every other item disappears too; the item could have been cut or merged within the limit.
- **Seen in**: 2026-10-13, bug hunt H3-06 (Low): `query_means` refused a chart query with `TooLarge` (1100 gaps,
  more than `MAX_GAPS` 1024).
- **Search**: `rg -n "TooLarge|> MAX_" crates/perfy-collector/src/ipc` (every per-item cap check). The request frame
  over 64 KiB is the request itself (left); other lists are capped with a count left out (`capped`, `runs_left_out`).
- **Prevention**: over a per-item wire limit the service shrinks that item (merge, cut with a count) and answers; a
  refusal is for the request as a whole (`handlers::merge_gaps`).
- **Regression test**: `crates/perfy-collector/src/ipc/tests.rs`
  `a_series_with_more_gaps_than_the_wire_carries_is_answered_with_merged_gaps`; `handlers.rs`
  `gaps_over_the_cap_are_joined_across_the_shortest_stretches_of_data`,
  `merged_gaps_cover_every_missing_second_within_the_cap`.
- **Instances**:
  - 2026-10-14: `QuerySeries` and `QuerySeriesMeans` gaps (fixed by N4 track svc); the window's trace source stops at
    `MAX_GAPS` silently (test source only, follow-up).

### BC-1055 A capped list read as complete by the page and by another page

- **Class**: a reply list is capped without saying how many entries were left out, so the page shows its length as a
  total, and another page that derives a statement from it ("No perfy run in the last 30 days") is wrong whenever
  the cap pushed the entries it looks for out.
- **Seen in**: 2026-10-13, bug hunt H3-07 (Low): Advice and Timeline events capped at 256 with no count; annotations
  ranked before runs, so Compare's run labels could vanish.
- **Search**: `rg -n "truncate|select_ranked|capped" crates/perfy-collector/src/ipc` (every capped list of the Advice,
  Timeline and Sessions replies). Timeline runs, episodes, sessions and Sessions lists carry a count; text lists end
  with a "N more" entry (`capped`).
- **Prevention**: a capped list carries its count left out (a field, or a note while the wire has none), and the
  entries another page depends on get a reserve under the cap.
- **Regression test**: `crates/perfy-collector/src/ipc/advice_wire.rs`
  `the_newest_runs_are_kept_ahead_of_notes_under_the_cap`, `runs_beyond_the_reserve_give_way_to_notes`;
  `crates/perfy/tests/ui_advice.rs` `a_capped_change_list_says_how_many_events_it_leaves_out_in_both_themes`,
  `ui_timeline.rs` `a_capped_event_list_says_how_many_events_it_leaves_out_in_both_themes`, `ui_compare.rs`
  `no_perfy_run_is_said_only_when_the_event_list_was_complete_in_both_themes`.
- **Instances**:
  - 2026-10-14: Advice and Timeline events (N4 track svc); the window part by N5 track uif reads the note (BC-1091);
    a count field at the next wire version is a follow-up.

### BC-1056 Data the service left out drawn as data that was never recorded

- **Class**: the service leaves part of a range out of a reply (a cap that keeps the oldest entries, a filter that
  drops other workloads) and the window computes "not recorded" from what the reply does not cover, so recorded time
  is shown as a recording gap.
- **Seen in**: 2026-10-13, bug hunt H3-01 (Medium): the Timeline kept the oldest 4096 runs and the newest hours were
  hatched as Not recorded; H3-02 (Medium): with a workload filter, other workloads' time was Not recorded.
- **Search**: `rg -n "truncate|partition" crates/perfy-collector/src/ipc/timeline_wire.rs` and the Sessions reply (every
  reply list the window turns into coverage). The Sessions reply's sessions are not turned into coverage.
- **Prevention**: a reply never leaves recorded time uncovered without saying so: merge rather than cut
  (`coalesce`, never across a gap), and a filter's left-out time is named; the window draws only gaps the service
  reports, or uncovered time under a filter as neutral.
- **Regression test**: `crates/perfy-collector/src/ipc/timeline_wire_tests.rs`
  `runs_over_the_cap_are_merged_and_cover_the_whole_range`, `a_merged_run_takes_its_main_label`,
  `a_workload_filter_names_the_time_it_leaves_out`; `crates/perfy/tests/ui_timeline.rs`
  `a_workload_filter_draws_its_other_time_as_filtered_out_in_both_themes`.
- **Instances**:
  - 2026-10-14: Timeline runs and workload filter (N4 track svc); window: neutral "Filtered out" lane (N5 track uif).

### BC-1057 A refusal shown under the protocol's code name, or a service failure sent as the caller's error

- **Class**: a client prints the wire error code's Debug name ("server error BadRequest: ...") where a user reads it,
  or a handler maps every error of a computation to BadRequest, so a store failure reads as the user's mistake.
- **Seen in**: 2026-10-13, bug hunt H3-04 (Low): page errors read "server error BadRequest: compare windows lie
  between 2000 and 2200 UTC", and every Compare error, store read failures included, was sent as BadRequest.
- **Search**: `rg -n "\{:\?\}.*code|e\.code" crates/perfy-ipc crates/perfy-collector/src` for code names in Display
  texts; `rg -n "\(ErrorCode::BadRequest, e" crates/perfy-collector/src` for blanket mappings.
- **Prevention**: a handler checks every argument before it reads the store and maps what the store returns to
  Internal; a client never prints a code's Debug name (`refusal_text` gives a sentence per code; the window uses
  `SourceError::page_text`).
- **Regression test**: `crates/perfy-ipc/src/client.rs` `a_refusal_is_worded_without_the_code_name`;
  `crates/perfy-collector/src/ipc/advice_wire.rs` `compare_refuses_the_callers_errors_before_reading`;
  `crates/perfy/src/ui/source/mod.rs` `a_page_words_a_refusal_with_its_subject_and_the_services_sentence`;
  `crates/perfy/tests/ui_timeline.rs` `a_refused_timeline_request_reads_as_a_sentence_in_both_themes`.
- **Instances**:
  - 2026-10-14: the client's error text and the Compare handler (N4 track svc).
  - 2026-10-14: the window's own wording (N5 track uif); Compare's typed start 2000-2200 check is BC-1090.

### BC-1010 A share or a count from too little data shown as normal advice

- **Class**: an advice item fires on the highest share among groups of very different sizes (a 20 s workload beats a
  40 h one), or on one episode, and takes the confidence of the label clarity, so a statistic without a meaningful
  denominator reads as firm advice ("88 % confidence for 20 s").
- **Seen in**: 2026-10-13, bug hunt H1-05, H1-20, H1-21: X.memory and X.commit picked the highest share whatever its
  seconds; X.commit, X.nvme, X.hdd and X.network were never early signals; X.hdd and X.network fired on one episode.
- **Search**: every `finish(..., true)` and every `reduce(|a, b| if b.1 > a.1 ...)` over workloads in
  `workload_rules.rs`; every rule whose condition is `> 0` or `!is_empty()`. Per-workload rules have their evidence
  minima (§6.1); GAME.disk is BC-1014.
- **Prevention**: a workload counts for a cross share only with `CROSS_MIN_SECONDS`; episode items need episodes on
  `EPISODE_DAYS` days, recurrence items `RECURRENCE_DAYS`, else they are early signals with confidence Low; each
  item's summary says how sure Perfy is and why.
- **Regression test**: `perfy-analyze` `workload_rules::tests::a_tiny_workload_gives_no_cross_item`,
  `episode_items_need_several_episodes_on_several_days`.
- **Instances**:
  - 2026-10-14: X.memory, X.commit, X.nvme, X.hdd, X.network (fixed by N4-adv).

### BC-1011 An item that sends the user to another item's fixes without checking that item's state

- **Class**: an advice item says "apply the fixes of <other item>" or queues behind it, while the other item reads a
  different window or is ok and lists no fix; the two cards contradict each other.
- **Seen in**: 2026-10-13, bug hunt H1-06, H1-07, H1-18: X.commit always pointed to D4's free fixes; BUILD.vmcap said
  to raise the WSL memory cap while D4 said to set a lower one; AI.membw always named the BIOS update (D1).
- **Search**: `rg -n "after.push|of D[0-9]|\(D[0-9]+\)" crates/perfy-analyze/src/advice`; for each reference, the state
  of the referenced item. GAME.cpu1t and D5 is BC-1014.
- **Prevention**: a cross reference is made only while the referenced item is advised (`ctx.day0(rule)`), and the
  item states its own step otherwise; a day-0 rule that a telemetry rule contradicts reads the same labels
  (`Telemetry::workload_use`).
- **Regression test**: `perfy-analyze`
  `workload_rules::tests::the_commit_item_does_not_point_to_the_commit_check_while_that_check_is_ok`,
  `the_wsl_cap_step_follows_the_file_and_the_ram`, `ai_memory_bandwidth_purchase_waits_for_expo_while_d2_is_advised`,
  `rules::tests::d4_names_wsl_and_local_models_only_when_they_ran`.
- **Instances**:
  - 2026-10-14: X.commit and D4 (fixed by N4-adv).
  - 2026-10-14: BUILD.vmcap and D4 on the WSL cap, AI.membw and D1 (fixed by N4-adv).

### BC-1012 A step that names software or hardware the user may not have

- **Class**: an advice step names a program, a runtime or a device ("unload idle LLMs", "cap WSL memory", "move the
  game to the NVMe drive") without checking that the user runs or has it, although the labels or the inventory say
  so; the step reads as generic and dilutes the one that applies.
- **Seen in**: 2026-10-13, bug hunt H1-22 (D4 and D2 named local language models and WSL for every user), H1-10,
  H1-23 (BC-1014 for the steps with data Perfy holds).
- **Search**: `rg -n "Ollama|LM Studio|WSL|LLM|NVMe drive" crates/perfy-analyze/src/advice`.
- **Prevention**: a step that names a workload or a device reads `Telemetry::workload_use` or the inventory; without
  them it is worded as a condition ("If you use WSL2, ...").
- **Regression test**: `perfy-analyze` `rules::tests::d4_names_wsl_only_when_it_ran`,
  `d4_names_local_models_only_when_its_cause_does`.
- **Instances**:
  - 2026-10-14: D4 and D2 (fixed by N4-adv).
  - 2026-11-15 (245, AR-01): D4 named local models for any AI second of the 30-day window, while the game held the
    commit (fixed: only when its cause names an inference runtime or AI labels cover most of its high seconds).

### BC-1013 A statement drawn from an input that was not read

- **Class**: an advice text states a measurement or promises a check from an input that Perfy did not read: a
  minimum computed over no sample (the size of the RAM), or a watch over a log that has no source.
- **Seen in**: 2026-10-13, bug hunt H1-15 (D4: "available memory stayed at 61.6 GiB or more" with no `mem.available`
  sample) and H1-08 (D2: "the 14-day stability watch on the System log" while `system_log` is always `None`).
- **Search**: `rg -n "fold\(f64::INFINITY|fold\(0\.0, f64::max|unwrap_or\(ram|\.min\(ram\)" crates/perfy-collector/src`
  and every promise of a future check in the advice texts (`rg -n "Perfy (then|checks|watches|alerts)"`).
- **Prevention**: a minimum or maximum over samples is an `Option`; a promised check names its input, and the text
  changes while the input is absent.
- **Regression test**: `perfy-analyze`
  `rules::tests::d4_without_available_memory_does_not_claim_commit_only_pressure`,
  `d2_promises_the_stability_watch_only_when_the_system_log_is_read`.
- **Instances**:
  - 2026-10-14: D4's available memory and D2's stability watch (fixed by N4-adv).

### BC-1014 A generic step although Perfy holds the data to make it specific

- **Class**: an advice step is written for every user ("unload background VRAM holders (Ollama ...)", "keep the X3D
  configuration", "link with lld", "move the affected game to the NVMe drive"), although Perfy stores what decides it
  (GPU-memory holders, the CPU model and D5 verdict, linkers among the session images, the game's main process, disk
  classes).
- **Seen in**: 2026-10-13, bug hunt H1-09, H1-10, H1-17, H1-19, H1-23.
- **Search**: every `actions.push` with a fixed string in `workload_rules.rs` and `rules.rs`: does the item hold the
  input that would decide it? Kept: VR and BUILD.cpu steps (settings Perfy cannot see).
- **Prevention**: a step with a name or a device in it reads the input that decides it; without the input it is
  worded as a check or a condition.
- **Regression test**: `perfy-analyze` `workload_rules::tests::a_cpu_without_v_cache_gets_no_x3d_step`,
  `the_vram_item_names_the_background_holders_that_were_seen`, `the_link_item_advises_lld_only_when_it_is_not_used`,
  `the_disk_item_needs_a_minute_of_stutter_and_names_the_game`, `ai_purchases_name_no_vendor_stack`.
- **Instances**:
  - 2026-10-14: GAME.cpu1t, GAME.vram, BUILD.link, AI purchases, GAME.disk (fixed by N4-adv).

### BC-1015 An expected gain without a bound, or a step that ignores the measured rate

- **Class**: a ceiling computed from one share with no upper bound (`1 / (1 − H)` reaches 100 × at H = 0.99), or a
  step that changes a limit (raise the frame cap) without comparing the rate Perfy measured with that limit (the
  display refresh).
- **Seen in**: 2026-10-13, bug hunt H1-11, H1-12.
- **Search**: every `item.ceiling` and `words::gain` in `workload_rules.rs` and `rules.rs`: is the ratio bounded by a
  fixed speed-up or a measured limit? Kept: GAME.gpu, VR.gpu, AI.membw, the D2 ceiling and the token ceilings.
- **Prevention**: a gain is bounded by the speed-up of the change or by a measured limit, and a step that lifts a
  limit checks the measured rate against it first.
- **Regression test**: `perfy-analyze` `workload_rules::tests::the_display_gain_is_bounded_whatever_the_headroom`,
  `a_game_at_the_refresh_of_a_vrr_display_gets_nothing_to_change`,
  `a_game_below_the_refresh_gets_the_cap_step_bounded_by_the_refresh`.
- **Instances**:
  - 2026-10-14: GAME.display ceiling and cap step (fixed by N4-adv).

### BC-1070 A whole analysis computed inside a request with a fixed time-out

- **Class**: a pipe request runs an analysis whose cost grows with the stored history (every rule over 30 days of
  labels, sessions, process rows and series) on the query pool, under the 5 s query time-out; a real store passes the
  time-out, so the page shows "the query timed out" every time and `perfy report` fails.
- **Seen in**: 2026-10-14, 0.1.313 (13 days of data): Advice timed out at 5.2 s twice at 20 % CPU.
- **Search**: the pool jobs of `crates/perfy-collector/src/ipc/session.rs` (`on_pool_capped`) and what they call.
  Standing: `Compare`, `Timeline`, `Sessions` and `Explain` read one bounded range each, without the cross-rule scans
  (left on the pool); `Diagnostics` reuses its stored totals (N3-CPU).
- **Prevention**: an analysis over the whole history runs off the request path with its own deadline and the request
  answers from its last result (`ipc::advice_bg`); its parts are timed (`advice_timing`) and logged.
- **Regression test**: `crates/perfy-collector/src/ipc/tests.rs`
  `os_advice_answers_from_the_background_result_within_100_ms`; `ipc::advice_bg::tests`
  `an_evaluation_past_its_deadline_is_interrupted_and_reported`;
  `os_advice_for_a_given_time_is_prepared_by_the_worker_past_the_query_time_out`.
- **Instances**:
  - 2026-10-14: Advice on the installed service (fixed by ADVICE-BG).
  - 2026-10-14: `Advice` with a time (`perfy report --at`) still on the pool (fixed by ADVICE-PARTS; CLI waits 150 s).

### BC-1090 A typed value accepted by the window and refused by the service

- **Class**: the window parses a value the user types (a date, a range) with fewer bounds than the service checks,
  so the request is sent and comes back refused, and the user reads a service error for a typing mistake.
- **Seen in**: 2026-10-13, bug hunt H3-04 (Low): Compare's `parse_start` accepted any four-digit year; the service
  refuses windows outside 2000 to 2200 UTC.
- **Search**: `rg -n "fn parse_" crates/perfy/src` (every parser of user text in `crates/perfy/src/ui`) against the
  bounds of the receiving handler. History's custom range checks 2000-01-01 and the future; the Timeline's goes through
  `timeline::service_range`; the CLI's `--at`, `--from` and `--to` show the service's refusal sentence.
- **Prevention**: a parser whose result is sent names the service's bounds in one constant and refuses outside them in
  words (Compare: years 2000 to 2199, checked in UTC after the zone conversion); the service keeps its own check.
- **Regression test**: `crates/perfy/src/ui/pages/compare.rs`
  `a_typed_start_outside_the_service_years_is_refused_before_sending`; `crates/perfy/tests/ui_compare.rs`
  `a_typed_start_outside_the_service_years_disables_compare_in_both_themes`.
- **Instances**:
  - 2026-10-14: Compare's typed starts (fixed by N5 track uif).

### BC-1091 A number the window needs read back from a sentence of the service

- **Class**: the wire has no field for a fact (here: how many events a cap left out), the service states it in a
  note, and the window parses the number from the note's text. A reworded note silently turns the fact off.
- **Seen in**: 2026-10-14, N5 track uif (H3-07): the left-out count of the Advice and Timeline change lists.
- **Search**: `rg -n "events_left_out|EVENTS_LEFT_OUT_NOTE" crates/perfy/src`. The one reader is
  `glossary::events_left_out`: digits followed by the note's fixed words only, other lines ignored, saturating add.
- **Prevention**: the note's words are pinned in the collector's test (`advice_wire` cap test) and, as a copy, in the
  window's tests; the next wire version carries the count in a field and the reader goes (follow-up of H3-07).
- **Regression test**: `crates/perfy/src/ui/glossary.rs` `the_events_left_out_come_from_the_services_note`.
- **Instances**:
  - 2026-10-14: the events' left-out count (window side, N5 track uif).
  - LD-05 2026-10-16: relabel share at the top of Advice (`glossary::relabel_progress`), from a "labels: <digits>" line
    only; tests `glossary::tests::the_relabel_progress_comes_from_the_labels_line_while_it_runs`, `ui_advice`
    `a_running_relabel_is_said_at_the_top_of_advice_in_both_themes`.

### BC-1092 A wrapping text and inline buttons in one wrapped row

- **Class**: a `horizontal_wrapped` row holds a text that wraps to several lines and buttons after it; the buttons
  land at the end of the text's last line, inside the text's box, and the narrowest-window check reports an overlap
  (a screen reader reads boxes that cross).
- **Seen in**: 2026-10-14, N5 track uif: the Advice item's "Based on <data period>" line and its "Show in History"
  and "Show sessions" buttons; the hand-written fixture had no data period, so no test saw it.
- **Search**: `rg -n -A12 "horizontal_wrapped" crates/perfy/src/ui/pages/advice.rs`, and the pages' rows that mix
  `named_value` with `small_button`; `ui_widths` draws every page at 640 points with the fixtures.
- **Prevention**: a text that can be long is not in the same wrapped row as a button; the fixtures carry the longest
  realistic text of each field.
- **Regression test**: `crates/perfy/tests/ui_widths.rs` `every_page_fits_the_narrowest_window_in_the_dark_theme` and
  `..._light_theme` (the fixture's data period lines).
- **Instances**:
  - 2026-10-14: the Advice item's data period row (fixed by N5 track uif).

### BC-1080 A derived total that leaves out an input it cannot read

- **Class**: a quantity computed as a sum of several readings (the estimated whole-PC power: CPU + every graphics
  card + an allowance) skips an input without a value instead of refusing, so the total reads low and looks firm.
- **Seen in**: 2026-10-14, N5 power track, before commit (PWR-3): the first estimate counted only GPUs with a board
  power series, so without the agent the estimate showed the CPU alone.
- **Search**: every sum over entities or sources in `crates/perfy/src/ui` (`sum()`, `+=` over `series_of`) and every
  derived figure of `ui::power`. Kept: Now's "All drives" rates and the Network tile (they sum the entities that report;
  a drive without a value has its own row saying why).
- **Prevention**: a derived total lists its inputs first and gives no value, with the missing input named, when one of
  them has none; leaving an entity out needs a positive fact (the inventory's `integrated`), never its silence
  (`power::sources`).
- **Regression test**: `crates/perfy/tests/ui_power.rs`
  `a_missing_graphics_card_power_gives_no_estimate_and_names_the_card`,
  `an_opened_session_without_the_card_power_names_it`, `the_power_chart_says_what_it_needs` (DEC-214: before,
  `history_power_says_what_it_needs`).
- **Instances**:
  - 2026-10-14: `ui::power::sources` (fixed before commit, PWR-3).

### BC-1081 Series joined per column on columns narrower than their sampling period

- **Class**: two series with different periods or phases (the collector's CPU group and the agent's GPU group) are
  joined column by column on columns narrower than a period: most columns hold a sample of only one series, so a join
  that needs both gives "no value" for most of the range.
- **Seen in**: 2026-10-14, N5 power track, before commit (PWR-4): History's estimated power over 15 minutes in 1 s
  columns covered 1 min 23 s of a trace of about 1 min 40 s.
- **Search**: every join of several series per column or per tick in `crates/perfy/src/ui`. Kept: `power::ring` (nearest
  sample within 1.5 s of each CPU tick) and `pages::now::strip::summed_ring` (series of one group).
- **Prevention**: a per-column join uses columns of at least twice the longest input period (`power::Grid`, at least
  10 s), or carries each input to the nearest sample within a stated window.
- **Regression test**: `crates/perfy/src/ui/power.rs` `a_range_takes_the_narrowest_columns_that_fit`;
  `crates/perfy/tests/ui_power.rs` `the_power_chart_derives_the_estimated_power_of_the_range_in_both_themes` (DEC-214:
  before, `history_derives_the_estimated_power_of_the_range_in_both_themes`).
- **Instances**:
  - 2026-10-14: `ui::power::derive` and `Grid` (fixed before commit, PWR-4).

### BC-1100 A derived value that steps at a threshold of a noisy input

- **Class**: a continuous estimate takes a term from a class chosen by a hard threshold on an input that hovers
  around it (a load near 10 %), so the estimate jumps from tick to tick while every input it adds up is steady.
- **Seen in**: 2026-10-14, N6 power investigation F1 (record in git history): the rest-of-PC
  allowance switched 40 W / 60 W at 10 % load, a step of 21.6 W at the wall.
- **Search**: `rg -n "IDLE|_BELOW|THRESHOLD|< 0\.[0-9]"` in `crates/perfy-model/src/power.rs` and `crates/perfy/src/ui`
  (every class or tier picked from a measured value that feeds a shown or summed number). Kept: layout-width thresholds,
  the drive spare flag and the memory tile's threshold colours (UIR rule): they choose a layout or a tone, not a number.
- **Prevention**: a term of an estimate that depends on a measured value varies continuously with it (a ramp:
  `power::allowance_w`, 5 % to 25 %, DEC-145), with no state.
- **Regression test**: `crates/perfy-model/src/power.rs` `the_allowance_is_a_ramp_of_the_busiest_load`;
  `crates/perfy/src/ui/power.rs` `a_load_near_ten_percent_moves_the_wall_power_a_little`.
- **Instances**:
  - 2026-10-14: `perfy_model::power::activity` (POWER-GRAPHS F1).
  - 2026-10-14: the power tile's "below the curve's lowest point" note flickered around 100 W DC (POWER-GRAPHS F8:
    `power::ring_bound`); test `crates/perfy/src/ui/power.rs`
    `the_side_of_the_curve_comes_from_the_ring_not_the_latest_tick`.

### BC-1101 Gaps or coverage taken from a fallback input that was not used

- **Class**: a value comes from a preferred series, else a fallback (PPT, else the package power), but its covered
  time subtracts the gaps of every candidate, so a gap of the series not used removes time that has a value.
- **Seen in**: 2026-10-14, N6 power investigation F2: with PPT absent and the package power complete, History drew
  every column but counted 0 s and no energy.
- **Search**: `rg -n "\.gaps\b" crates/perfy/src/ui` (every place that merges the gaps or coverage of several series).
  Kept: `history::gaps::lacking` (a "no data" span is where every series lacks data), `history::cpu`, `history::chart`,
  `history::legend`.
- **Prevention**: the coverage of a value is the coverage of the inputs it was computed from, chosen with the value,
  per column or per tick.
- **Regression test**: `crates/perfy/src/ui/power.rs` `a_column_counts_only_the_gaps_of_the_cpu_series_it_used`.
- **Instances**:
  - 2026-10-14: `ui::power::derive` (POWER-GRAPHS F2).

### BC-1102 An answer from a coarser tier read on columns narrower than its buckets

- **Class**: the window asks columns narrower than a rollup bucket (10 s), the store answers from the minute or hour
  tier because the finer data was deleted, and each bucket lands in the one column that holds its start: most columns
  are empty, so a per-column total reads 1/2 to 1/6 of the truth or a line draws nothing.
- **Seen in**: 2026-10-14, N6 power investigation F3: a 15-minute History range older than 30 days drew no power line
  and gave one sixth of the energy; the same for Sessions older than 30 days.
- **Search**: `rg -n "\.tier\b|columns\.iter" crates/perfy/src/ui` (readers of `SeriesData`/`HistoryData` that need
  filled columns). To check: `pages::history::cpu::Strip::of` (an old range on a wide plot may draw stripes). Kept: the
  charts (a line joins the columns that have data) and the legend.
- **Prevention**: a per-column reader compares the answer's tier with its column width and asks again in columns at
  least one bucket wide, or credits each bucket with its own length (`ui::power::Asked`, `sessions::accept_energy`).
- **Regression test**: `crates/perfy/src/ui/power.rs` `a_coarser_tier_answer_asks_again_in_wider_columns`;
  `crates/perfy/src/ui/pages/sessions.rs` `a_coarser_energy_answer_asks_the_session_again_in_wider_columns`.
- **Instances**:
  - 2026-10-14: `ui::power::Asked` (History, Now's day) and the Sessions energy (POWER-GRAPHS F3).

### BC-1103 A live value and its ring choose a fallback input by different rules

- **Class**: a value shown now and the 15-minute ring beside it are computed from a preferred input with a fallback,
  but by different rules (the live value holds the preferred one for 2.5 periods, then falls back; the ring keeps
  only the ticks of the first series with samples), so the headline steps while the ring drops the same seconds.
- **Seen in**: 2026-10-14, N6 power investigation F4: with PPT missing for 3 s, Now showed the stale PPT, then the
  package power (+21 W), while the ring left those ticks out.
- **Search**: `rg -n "find_map|recent_value|with_sparkline\(" crates/perfy/src/ui` (tiles whose value and sparkline
  choose among several series in `pages/now`). Kept: the CPU, GPU, memory, disk and network tiles (same series).
- **Prevention**: the live value and the ring share one function that picks the input per tick
  (`power::ring_estimates`, `held`).
- **Regression test**: `crates/perfy/src/ui/power.rs` `the_ring_falls_back_per_tick_like_the_live_value`.
- **Instances**:
  - 2026-10-14: `ui::power::ring` (POWER-GRAPHS F4).

### BC-1104 A plain mean of column values shown beside an energy weighted by time

- **Class**: a mean is taken over column values with equal weight while the total beside it weights each column by
  the time it covers, so a column mostly in a gap counts as a full one and the mean disagrees with the energy divided
  by the covered time.
- **Seen in**: 2026-10-14, N6 power investigation F5: History's and the Sessions "mean" read 296 W where the energy
  over the covered time gave 145 W.
- **Search**: `rg -n "RingStats::of|mean" crates/perfy/src/ui/pages` (every average over column means). Kept: the live
  rings (`Model::ring_stats`, `now::strip`, `now::cpu_card`: one sample per tick, equal weights are right).
- **Prevention**: a mean shown with a total comes from that total and its covered time (`Derived::wall_stats`).
- **Regression test**: `crates/perfy-model/src/power.rs` `the_mean_power_is_the_energy_over_the_time_covered`;
  `crates/perfy/src/ui/power.rs` `the_mean_shown_is_the_energy_over_the_covered_time`.
- **Instances**:
  - 2026-10-14: History power and Sessions energy (POWER-GRAPHS F5).

### BC-1105 A column at the edge of a range counted whole

- **Class**: a grid aligned on whole columns starts before the range (and may end after it), and each column credits
  its full width to a total, so the total covers up to one column more than the range shown.
- **Seen in**: 2026-10-14, N6 power investigation F6: "Energy over the range" covered up to one column width before
  the range (2 min on a 24 h range).
- **Search**: `rg -n "covered|width_us\b" crates/perfy/src/ui/pages` (every per-column duration or coverage). Kept: the
  Timeline's uncovered time (from the service's own range).
- **Prevention**: a total over a grid clips each column to the range it reports on (`power::derive` takes the range).
- **Regression test**: `crates/perfy/src/ui/power.rs` `the_energy_covers_the_range_not_the_grid`.
- **Instances**:
  - 2026-10-14: `ui::power::derive` (POWER-GRAPHS F6).

### BC-1106 Day buckets aligned on the Unix epoch labelled as local days

- **Class**: columns or buckets of a day aligned on the Unix epoch start on UTC midnight but are labelled with the
  local date of their start, so "the energy of a day" runs from 01:00 or 02:00 to the same time the next day in
  Central Europe.
- **Seen in**: 2026-10-14, N6 power investigation F7: History's 86 400 s columns (ranges over about 42 days).
- **Search**: `rg -n "86_400|DAY_US" crates/perfy/src/ui` (every division of a time by a day). Kept:
  `format::local_midnight` and `history::chart::cursor_label` (they divide the local time), `now::ai::ceiling_text` (a
  UTC date for the validity of the platform facts).
- **Prevention**: a local day is cut on local midnight (`FormatProfile::local_midnight`), or with columns no wider
  than the zone's offset step (`power::WIDTHS_S`: no day columns, hour columns up to 16 384).
- **Regression test**: `crates/perfy/src/ui/power.rs` `long_ranges_take_hour_columns_on_local_midnight`.
- **Instances**:
  - 2026-10-14: `ui::power::Grid` (POWER-GRAPHS F7).
  - 2026-10-14: `ui::power::Grid` 2 h columns of the 366-day range on UTC even hours (POWER-COVERAGE).

### BC-1110 A per-row test that only depends on the row's process instance

- **Class**: a loop over stored process rows (one row per process per second) repeats, for each row, work that
  depends only on the row's instance (its image name): `is_stress_tool` lowers a copy of the image for each test, and
  building a `ProcSecond` per second copies every row's image.
- **Seen in**: 2026-10-14, ADVICE-PARTS: `advice_cmd::stress_hours` took about 4.6 s of the Advice cross scan's 5.8 s
  on the 14-day measure store (docs/dev/overhead.md §8).
- **Search**: every loop over `read_procs` ticks or `proc_seconds` rows in `crates/perfy-collector/src` that calls an
  image test (`is_stress_tool`, `image_stem`, `is_browser_or_media`, `ai_image_chain`) or copies the image. Kept:
  `workload_cmd::proc_gpu_peak`'s `member` closure, `recompute::proc_seconds` for Explain and `holder_at`, `ai_holder`
  (all bounded to a few seconds or one holder per session).
- **Prevention**: classify the instances of a read once (`view.instances`), keyed by instance id, and look the rows
  up by id; copy an image only for a row that is kept.
- **Regression test**: `crates/perfy-collector/src/advice_cmd.rs` `stress_hours_match_the_holder_of_each_second`;
  time followed by `advice_measure_tests::slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline`
  (slow tier).
- **Instances**:
  - 2026-10-14: `advice_cmd::stress_hours` (ADVICE-PARTS).
  - 2026-11-15: `advice_cmd::stress_hours`, D4's holder scan (245) lowered each row's image in a new map per wanted
    second, and a set without members still counted as wanted (fixed: one key per instance, a reused list per second,
    `SecondSet::is_empty`; measured by `slow_d4_under_seven_days_of_constant_commit_pressure_reads_its_holders_in_bounded_time`).

### BC-1111 Short reads in a loop that decode the same block again

- **Class**: a scan reads a series over one hour at a time, and each read decodes the whole sealed block the hour
  lies in (a 4 h block, or the compacted day of a 1 Hz group), so the hours of one block decode it up to 4 (or 24)
  times; reading N label series per hour multiplies it by N.
- **Seen in**: 2026-10-14, ADVICE-PARTS: the cross scan's per-hour label reads (`timeline::stored` over 48 hours, 15
  label series) took about 1.2 s on the 14-day measure store.
- **Search**: every loop in `crates/perfy-collector/src` that calls `read_series`, `timeline::stored`, `fill_slice` or
  `read_procs` once per hour or per slice (`recent_slices`, `scan_hours`, `HOUR_US` steps). Kept: the one-hour slices of
  `ai_placement`, `game_vram`, `x3d_placement` (bounded at 20 h) and `advice_cmd::StressHours`.
- **Prevention**: a scan over many short ranges groups them by the store's block span (`seal::BLOCK_4H_US`) and reads
  each group once, keeping the memory bound of one block; a per-point record names its series by index
  (`workload_cmd::cross_scan`, `timeline::stored`).
- **Regression test**: `crates/perfy-collector/src/workload_cmd_tests.rs`
  `the_cross_scan_counts_only_the_scanned_hours_of_a_block`; time followed by the slow-tier measure test.
- **Instances**:
  - 2026-10-14: `workload_cmd::cross_scan`, `timeline::stored` (ADVICE-PARTS).

### BC-1112 One status record written by two kinds of jobs

- **Class**: a status that two kinds of jobs update (the Advice worker's evaluations and the pool's evaluations for a
  given time) is one `running` bool and one "last" slot: a job that ends clears "running" while the other still runs,
  and its record replaces the other's.
- **Seen in**: 2026-10-14, ADVICE-BG review (Low): an `Advice` request with a time overwrote the worker's last
  evaluation in `AdviceStatus` and cleared its "running".
- **Search**: `rg -n "running = true|running: bool|last: Option<" crates` (status structs with a `running` bool or a
  single last-result slot set by `started`/`finished` pairs). Kept:
  `perfy_collect::frametiming::supervisor::Report::running` (one producer).
- **Prevention**: a status shared by several producers counts what runs and keeps one record per kind of job
  (`ipc::advice_bg::Evaluations`).
- **Regression test**: `crates/perfy-collector/src/ipc/advice_bg.rs`
  `an_evaluation_for_a_given_time_keeps_the_worker_record`.
- **Instances**:
  - 2026-10-14: `ipc::advice_bg::Evaluations` (ADVICE-PARTS).

### BC-1113 A rate limit measured from the previous run while a run is in progress

- **Class**: a request that brings work forward "at least N after the last run" is measured from the end of the
  previous run; while a run is in progress that end is older (or absent), so the request is due at once and the next
  run starts as soon as the current one ends, with no gap.
- **Seen in**: 2026-10-14, ADVICE-BG review (Low): `advice_bg` `bring_forward` during an evaluation.
- **Search**: schedulers that compare a due time with a last end or last start (`last_end`, `min_gap`, `settle`,
  debounce and backoff timers) in `crates/`. Not the class: the broker supervisor's `settle_interval`.
- **Prevention**: apply a minimum gap when a run ends, to whatever is then due, not only when the request arrives.
- **Regression test**: `crates/perfy-collector/src/ipc/advice_bg.rs`
  `a_change_during_a_run_waits_the_minimum_gap_after_it`.
- **Instances**:
  - 2026-10-14: `ipc::advice_bg::WorkerShared::bring_forward` with `control_loop` (ADVICE-PARTS).

### BC-1130 A rollup column counted as covered because it holds one sample

- **Class**: on the minute and hour tiers a bucket with one valid sample is no gap, so a total that credits each
  column with its width less its gaps counts a partly filled bucket in full: the time at the edges of every stretch
  of data is added at the column's mean.
- **Seen in**: 2026-10-14, verification of POWER-GRAPHS F1-F8: on a fixture with a 10 min gap (444.761 Wh by hand),
  minute answers gave +0.6 to +1.9 % and hour answers +14.9 to +120 %; the same data showed different energies.
- **Search**: `rg -n "covered|width_us|\.gaps\b" crates/perfy/src/ui`, `rg -n "query_series\("
  crates/perfy-collector/src` (per-column duration, coverage or energy from a possibly rolled-up `SeriesData`). Kept:
  `pages::history::chart`, `gaps`, `legend`, `cpu` (no duration), `doctor` (raw tier), `workload_cmd` memory minutes.
- **Prevention**: a duration from a rollup column comes from its sample count and the sampling period, never from its
  width less its gaps (protocol 6 `QuerySeriesCoverage`; over an older service the energy is marked approximate).
- **Regression test**: `crates/perfy-store/src/query_tests.rs` `a_partly_filled_bucket_counts_only_its_samples`;
  `crates/perfy/src/ui/power.rs` `rollup_columns_cover_the_time_of_their_samples`.
- **Instances**:
  - 2026-10-14: `ui::power::derive` (POWER-COVERAGE).

### BC-1150 A spin-wait read as work

- **Class**: a busy time is read as the work that limits, while the busy part is a wait that spins (a frame limiter
  or a render thread polling instead of sleeping), so the limit is misnamed and the spare time it hides reads as none.
- **Seen in**: 2026-10-15, calibration evidence docs/dev/runs/calibration-2026-10-14-game.md (DEC-150): a game capped
  at 60 fps by a spin-waiting limiter was labelled CPU_1T for 53 % of the hour, with a median headroom of 0.01.
- **Search**: `rg -n "cpu_wait|\.c\b|FRAME_BOUND|headroom|max_busy" crates/perfy-analyze/src` (every rule that reads CPU
  busy, CPU wait, idle frame time or a thread's busy share as proof of a limit or of no spare time). Kept: the CPU_1T
  corroborator `C / F >= .9` in `score::cpu_1t`, F3b's spinning render thread (excluded by GPU-bound frames, BC-311).
- **Prevention**: a busy share near 1 alone never names a limit when the frame time is pinned to a round target;
  rules that take spare time from idle time say what they do when the waiting side spins (`SpinWindow`,
  `CAPPED_SPIN`, headroom `1 - GPU busy / F` in spin seconds).
- **Regression test**: `crates/perfy-analyze/src/label.rs`
  `a_frame_time_pinned_for_ten_seconds_is_a_spin_waiting_limiter`,
  `a_varying_or_waiting_or_dropping_game_is_no_spin_limiter`, `spin_headroom_comes_from_gpu_busy`.
- **Instances**:
  - 2026-10-15: `label::capped_test`, `label::frame_verdict` and the headroom (SPIN-CAP).

### BC-1160 A test asserting a tighter range than the provider's contract

- **Class**: an OS test asserts that a live reading lies in its physical range (0-1 for a share), while the provider
  deliberately keeps an implausible reading as read for the runtime's plausibility check (DEC-125), so the test fails
  on a real but implausible reading (PDH under heavy load) instead of on a provider bug.
- **Seen in**: 2026-10-15, gate on main:
  `providers::gpu::tests::os_pdh_provider_samples_twice_with_an_invalid_first_rate`
  failed with `(0.0..=1.0).contains(&v)` under four parallel builds.
- **Search**: `rg -n "\(0\.0\.\.=1\.0\)\.contains|<= 1\.0" crates/perfy-collect/src` against the providers that pass
  implausible values through (`rg -n "plausible_range\(" crates/perfy-collect/src`). Kept: cpu, process and process_gpu
  clamp every ratio to 0-1 themselves.
- **Prevention**: an OS test of a pass-through provider accepts a value in the physical range or outside the
  catalogue's plausible range, never one in between that the provider should have clamped.
- **Regression test**: the two OS tests themselves (`gpu.rs`, `disk.rs`).
- **Instances**:
  - 2026-10-15: `gpu.rs` and `disk.rs` OS tests.

### BC-1170 Process.Kill on a process that has already exited

- **Class**: a script calls `Process.Kill()` on a process that may have exited on its own. Under PowerShell 7 this is
  a no-op; under Windows PowerShell 5.1 it throws `InvalidOperationException`, so the script or test fails in one
  shell only, when timing lets the process exit first.
- **Seen in**: 2026-10-15, track B worktree gate: `scripts/admin/tests/ProbeBatch.Tests.ps1` (`$wrapper.Kill()`)
  failed under `powershell.exe` under build load.
- **Search**: `rg -n "\.Kill\(\)" scripts`. Kept: `PerfyAdmin.psm1` `Stop-PerfyStagedProcess` (already in
  `try`/`catch`).
- **Prevention**: every `Kill()` in a `.ps1` or `.psm1` sits in a `try` that catches `InvalidOperationException`
  (plus a `HasExited` check).
- **Regression test**: `ProbeBatch.Tests.ps1` itself, in both shells (gate step `powershell`).
- **Instances**:
  - 2026-10-15: `ProbeBatch.Tests.ps1`, two calls.
  - 2026-11-02 (W2PR-F06, nearest class: a test whose process tree depends on timing): `ProbeBatch.Tests.ps1` line 634
    indexed a missing inner staged process; fixed to fail that case and go on. Other `[0]` indexings in
    `scripts/admin/tests` read their own tables (kept).

### BC-1180 A quantity shown without its unit when an optional setting is empty

- **Class**: a value whose unit comes from an optional user setting is shown as a bare number when the setting is
  empty, while the setting's field shows a hint that reads like a default.
- **Seen in**: 2026-10-15, observed in use: the estimated power's cost read "about 0.43" on Now (price set, unit empty;
  the Settings hint showed "EUR").
- **Search**: `rg -n "hint_text|price_unit" crates/perfy/src/ui` (every user-provided unit or label). No other
  user-provided unit exists.
- **Prevention**: a hint text names the value used when the field is empty, and the display uses that same value
  (`DEFAULT_PRICE_UNIT`).
- **Regression test**: `crates/perfy/src/ui/power.rs` `a_price_without_a_unit_reads_in_the_default_unit`.
- **Instances**:
  - 2026-10-15: `power::energy_and_cost` (Now power tile, History power, Sessions).

### BC-1190 A staged runner that runs a test meant for another batch

- **Class**: the staged elevated runner selects every test of a binary by a deny-list of name prefixes, so a new test
  that needs a different batch's payload or hardware (here the PawnIO helper on real buses) runs elevated in every
  unrelated batch, before its own gate.
- **Seen in**: 2026-10-15, N3B-F01
  ([N3-review-2026-10-15-intel-msr.md](../security/audits/N3-review-2026-10-15-intel-msr.md)):
  `perfy-elevated-tests` `cs_intel_msr_is_never_loaded_without_its_pin` (B6) was selected by
  `Select-PerfyElevatedTestName`, which skipped only `user_*`.
- **Search**: `rg -n "Invoke-PerfyElevatedTestStep|Select-PerfyElevatedTestName|--exact" scripts` (every step that runs
  a test binary) and `rg -n "fn [a-z0-9_]+\(\)" crates/perfy-elevated-tests` (every test name against the selection).
  Standing: the three callers (`run-elevated-tests.ps1`, `m0b5-batch.ps1`, `m0b5b-batch.ps1`) go through
  `Select-PerfyElevatedTestName`; one `Select-Perfy*TestName` command in `Invoke-PerfyElevatedTestStep`, bound with
  `-Name` only, nothing splatted, and `--exact` in no other function or step script. For a name check that splits source
  at a marker: `rg -n "include_str!\(\"[^\"]*\.rs\"\)" crates xtask` and the `.skip(1)` hits (the source scans of
  BC-2402 read whole items). Steps that start a payload executable (`Invoke-PerfyPawnioBatchStep`,
  `Invoke-PerfyStagedTask`, `Invoke-PerfyRmProbeStep`, `Invoke-PerfyProbeServiceStep`, the MSI steps) are reached by a
  `v9_` test through `module_call`, so the elevated-test step refuses the payloads they act on.
- **Prevention**: the runner selects by an allow-list, the `v9_*` tests only (the name's last segment,
  case-sensitive, so `tests::pawnio::v9_x` is selected by design); a batch that needs other tests selects them with a
  function of its own after its gate. `Assert-PerfyElevatedTestPayload` (N4-DSR-B-01) refuses a payload that holds
  the broker, `rm_probe.exe`, a PawnIO module, an MSI package, a reparse point or a file its step does not name; that
  covers the staging folder only (an installed or repository-built broker stays reachable), so the review of each
  `v9_` test before its batch is staged is the control (N4-W2P-03). A test that starts the broker, a helper or
  hardware is named `pawnio_*`; the name check `xtask/src/elevnames.rs` (DEC-169; run by the gate, `cargo xtask
  hardening` and `cargo xtask stage`) is a lint over the crate's Rust tokens: it enforces the three prefixes, allows
  the broker's name, PawnIO, a step function of the module and the SDK probe only in a `pawnio_` test (never in a
  helper or constant a `v9_` test could call), refuses a test calling another test or running one in a child process
  (`current_exe`), a test name defined twice, a module file after any visibility, `include` in any form, a path
  attribute, the identifier `test` outside the plain marker and `#[cfg(test)]`, `impl` and `macro_rules` inside a
  test body and `non_local_definitions`, and requires the gate's debug test binary list to equal the names found;
  a `pawnio_*` test refuses to start the broker outside a step of `PAWNIO_TEST_STEPS`; `cargo xtask hardening` runs
  the `--list` comparison from each release test binary before printing its hash.
- **Regression test**: `scripts/admin/tests/ElevatedRunner.Tests.ps1` (both shells, gate step `powershell`): only
  `v9_*` selected (`tests::pawnio::hw_in_a_module`, mixed case, other prefixes and `v9_mod::pawnio_x` are not), `-Inc`
  and a splatted key refused, the payload refusals (`-WhatIf`); `ElevatedSeams.Tests.ps1` for the `-PinnedSha256`
  seam; `xtask` `elevnames::tests::the_elevated_test_crate_passes_the_check`, the gate step `elevated test names`,
  `elevnames::tests::every_refused_layout_is_refused_by_its_rule` (42 refused layouts, the reviews' cases added over
  time; until DEC-169 the crate's `user_the_name_check_refuses_a_broker_start_outside_a_pawnio_test`),
  `elevnames::tests::a_manifest_with_another_target_or_a_build_script_is_refused` (until DEC-169
  `user_the_library_is_the_crates_only_target`).
- **Instances**:
  - 2026-10-15: `cs_intel_msr_is_never_loaded_without_its_pin`, renamed
    `pawnio_intel_msr_is_never_loaded_without_its_pin`.
  - 2026-11-01, N3F-F03: the deny-list selected `tests::pawnio::hw_in_a_module` and any other prefix; fixed by the
    allow-list, the parser check, the name check.
  - 2026-11-01, N4-BRK-01: the name check passed a `v9_` test starting the broker through a helper or a split name.
  - 2026-11-01, N4-DSR-B-01: a `v9_` test could reach the staged broker through `module_call`; `rm_probe.exe` staged
    beside them (fixed: `Assert-PerfyElevatedTestPayload`).
  - 2026-11-01, N4-DSR-B-02: the name check stripped three visibilities, matched `include!(` only, skipped `//` lines
    (fixed: token check, body to its matching brace, `--list` comparison).
  - 2026-11-01, N4-W2P-02: the payload guard skipped a subfolder it could not list (fixed: BC-2711).
  - 2026-11-01, N4-W2P-05: `m0b5b-batch.ps1` went on to start `rm_probe.exe` after a refusal (fixed: BC-146).
  - 2026-11-01, N4-W2P-01: a `cfg_attr(not(debug_assertions), test)` marker hid a `v9_` test from the debug-build check
    (fixed: `test` only in the plain marker and `#[cfg(test)]`; hardening lists each release binary).
  - 2026-11-01, N4-W2P-03: the scope of the payload refusal was overstated in docs; names built from `needles()`
    passed (fixed: scope stated, name helpers callable only by the check and the `user_` tests).
  - 2026-11-02, W2PR-F03: a second `batch_problems` and a `v9_` test calling a `user_` test passed (fixed: each helper
    defined once, no code calls a test).
  - 2026-11-03, N118-SR-01: an `impl` or `#[macro_export]` macro inside a `pawnio_` test body is visible outside it
    (fixed: refused, six layouts added). Search: `rg -n "^\s{8,}impl |macro_export" crates/perfy-elevated-tests`.

### BC-1210 An age shown against the previous connection's data or clock after a reconnection

- **Class**: an age ("label stale (435 s)", "As of ..., 7 min ago", "no reading for 7 min from X") is computed between
  the UI clock and the newest sample the window holds, when that sample does not describe the current service yet:
  the service replays its 15-minute live ring from the oldest frame on every subscription (ipc.md §6.5), and between
  "Reconnect" and the connection the previous values stay and age. The age reads as a service fault.
- **Seen in**: 2026-10-15, observed in use: Settings, Reconnect, the top bar read "label stale (435 s)". Reproduced in
  `crates/perfy/tests/ui_reconnect.rs`.
- **Search**: `rg -n "stale|data_age|micros_since|\.age\(|last_valid_tick|asked_at|ASK_EVERY" crates/perfy/src/ui`,
  then, for each hit, whether it reads the live rings or a timestamp that belongs to a connection
  (`Model::connected_at`, `Model::waiting_for_data`). Kept: Advice's "Computed N ago" and the health "result computed N
  ago" (service timestamps), the Pause banner, Timeline/Sessions/Compare requests (keyed by `connected_at`), History,
  the reconnect and busy countdowns and `range_end`.
- **Prevention**: an age of live data is shown only while `!Model::waiting_for_data()`; a value kept in egui memory or
  a page's state that says "when" or "whether I asked" carries the `connected_at` of its connection. The wait is
  bounded (`tone::FIRST_READING_US`), so a stream that stays behind reads stale afterwards.
- **Regression test**: `ui_reconnect.rs` (`reconnect_does_not_show_a_stale_label_while_the_ring_is_replayed`,
  `reconnect_shows_no_age_anywhere_on_now_while_the_ring_is_replayed`,
  `a_replay_that_never_catches_up_reads_stale_after_the_start_up_window`,
  `a_stall_after_the_replay_caught_up_still_reads_stale`, `a_new_connection_asks_for_the_health_counters_at_once`);
  `model.rs` (`the_replay_of_the_ring_after_a_connection_reads_as_waiting_not_as_old` and four more).
- **Instances**:
  - 2026-10-15: limiter lines, `Model::current`, "As of", `absence_reason`, `absence_tone`, health `ask`
    (RECONNECT-STALE).

### BC-1220 A placeholder written for a tool shown to the user as content

- **Class**: a file that a check needs to be non-empty carries a placeholder ("- Nothing yet."), and the window draws
  the file as it is, so the placeholder reads as an empty section in the product.
- **Seen in**: 2026-10-15, observed in use: Settings, About, Changelog listed "Unreleased / Nothing yet.".
- **Search**: `rg -n "Nothing yet|placeholder" CHANGELOG.md docs crates/perfy/src xtask/src installer`. Only the
  changelog (`xtask/src/changelog.rs` needs 1 to 12 bullets in `Unreleased`).
- **Prevention**: text compiled into the window from a file that a check shapes goes through a filter that drops what
  only satisfies the check (`changelog::shown`).
- **Regression test**: `changelog.rs` `an_unreleased_entry_without_a_change_is_not_shown`; `ui_pages_other.rs`
  `about_hides_an_unreleased_section_without_a_change`.
- **Instances**:
  - 2026-10-15: About's changelog (ABOUT-UNRELEASED).

### BC-1200 A chart that follows whichever entity is extreme at the moment

- **Class**: a tile or card draws the history of the entity that is highest (busiest, hottest) in the current frame,
  so the plotted history changes entity whenever the ranking changes; and a chart without a labelled axis cannot be
  read as a time series.
- **Seen in**: 2026-10-15, observed in use: the Storage tile's sparkline; `strip::storage` took the drive with the
  highest current active time every frame.
- **Search**: `rg -n "max_by|\.max\(\)|busiest" crates/perfy/src/ui/pages/now` against tiles that pick one entity. Kept:
  GPU (`primary_gpu` ranks by kind, VRAM, vendor sensors, mean load), CPU, Memory, Network, Frames, Power.
- **Prevention**: a tile that shows one entity's history picks it by a property of the whole window (`followed_drive`:
  highest mean over the 15-minute ring), the current value only as the tie-break; every sparkline carries its time
  axis ("15 min", "now") and a hover with the time and value.
- **Regression test**: `ui_tile_chart.rs` (`the_storage_tile_follows_one_drive_whatever_the_busiest_now`,
  `every_sparkline_has_a_time_axis_in_both_themes`,
  `hovering_a_sparkline_shows_the_time_and_the_value_under_the_pointer`).
- **Instances**:
  - 2026-10-15: the Storage tile (TILE-CHART).

### BC-1300 A constant of the development machine used as every machine's default

- **Class**: a value measured or specified for the development machine (its PPT, its TjMax, its core layout) is the
  default the classifier or the advice applies when a machine gives no value, so every other CPU gets wrong tags or
  texts without any error.
- **Seen in**: 2026-10-15, cpu-support.md CS-F01 and CS-F02: `Inventory::ppt_prior_w = 200.0` set
  `probable_power_limit` on an Intel load at 240 W and never fired on a 9700X at 88 W; `tags::DEFAULT_CHTC_C = 95.0`
  gave a 7800X3D (TjMax 89 °C) no thermal tag.
- **Search**: `rg -n "200\.0|95\.0|9950|X3D|ccd0|CCD0|32\b" crates/perfy-analyze/src --glob '!*tests*'` for numeric
  defaults and layout assumptions, then each hit against its use. Kept: `Inventory::reference_machine()` (fixtures), the
  V-Cache CCD from the L3 facts (X3D-PLACEMENT), `advice::cpus` rows (per model).
- **Prevention**: a machine fact the classifier needs comes from the inventory, the measured series or the CPU facts
  table per model; without it the rule is not applicable, never evaluated against this machine's value.
- **Regression test**: `cs_f01_an_intel_load_at_240_w_with_steady_clocks_gives_no_power_tag`
  (`tests/cpu_support.rs`), `probable_power_limit_needs_a_measured_limit_or_a_plateau` and
  `thermal_limit_takes_the_facts_tjmax_and_never_a_constant` (`tags.rs`).
- **Instances**:
  - 2026-10-15: `ppt_prior_w` and `DEFAULT_CHTC_C` (CPU-SUPPORT A6).
  - 2026-11-11 (215 CPU-BASELINE, DEC-195): the build's `target-cpu=x86-64-v3` (DEC-08: "this CPU supports" it), so
    every executable would stop at its first AVX2 instruction on CPUs Windows 11 supports without AVX2 (Gemini Lake
    Celeron and Pentium Silver, Pentium Gold G5400/G6400). Searched: `.cargo/config.toml` rustflags and `[env]`
    C/C++ flags (no `/arch`), and `rg -n "target_feature|is_x86_feature_detected|core::arch|std::arch"` over
    `crates` and `xtask`: only `__cpuid` and `_rdtsc`, which every x86-64 CPU has; no other instance. Regression test: `the_cpu_level_runs_on_every_windows_11_cpu`
    (`xtask/src/envpins.rs`).

### BC-1400 Lost clock blamed on the cooler while a measured power limit held

- **Class**: a second counts as a cooling problem (thermal limit with lost clock speed) although a measured power or
  current limit (`ppt_limit`, `tdc_limit`, `edc_limit`, `pl1_limit`, `pl2_limit`, `current_limit`) held in the same
  second, so the advice blames the cooler for clock that the limit, or a heavier load, cost.
- **Seen in**: 2026-10-15, N3 classifier review N3C-F03: the cross scan of X.cooling compared every `thermal_limit`
  second with the learned cool-start clock (DEC-152), at PPT 198.7 of 200 W as well.
- **Search**: `rg -n "ThermalLimit|ClockDeficit|thermal_deficit" crates --glob '!*tests*'`, then each count of thermal
  or lost-clock seconds that feeds advice (`workload_cmd::CrossCount::hour`, `workload_rules::cross_days`). Kept: the
  classifier's own tags (`tags.rs`) and the Explain list (`pipeline.rs`).
- **Prevention**: `workload_rules::MEASURED_POWER_LIMITS` is the one list; a cooling count takes a second only when
  none of them holds in it, and a rollup bound takes off, per minute bucket, the power-limit seconds that may lie
  within the bucket's lost-clock seconds (N3A-F07, BC-1600).
- **Regression test**: `seconds_at_a_measured_power_limit_are_not_a_cooling_deficit` (`workload_cmd_tests.rs`),
  `a_thermal_limit_at_a_measured_power_limit_is_not_a_cooling_item` (`tests/workload_advice.rs`).
- **Instances**:
  - 2026-10-15: the cross scan and the rollup bound of X.cooling (N3C-F03).

### BC-1500 Classifier state whose history outlasts the recompute's warm-up

- **Class**: a tag rule keeps a reference from the start of a run, a session or a process (a first-seconds median, a
  baseline) for as long as it lasts; the offline recompute behind Explain replays only the 300 s before the explained
  second, so inside a longer run it takes the reference from the replay's first seconds and the explanation differs
  from the stored label, without a note when only tags differ.
- **Seen in**: 2026-10-15, review N3C-F01: `tags::EpisodeClock` (reference of `clock_deficit` and the plateau rule of
  `probable_power_limit`); Explain 700 s into a 900 s all-core run showed no `clock_deficit`. The cross scan's rebuilt
  reference (15 min preroll, N3C-F15) is the same class.
- **Search**: `rg -n "first_|baseline|reference|_run:" crates/perfy-analyze/src/{tags,ai,pipeline,label,workload}.rs`
  for state that a reset or the end of a run clears but nothing else bounds, each against `WARM_UP_SECONDS` (300 s).
  Open: `SmrState::first_writes` (`smr_cliff`), `AiState::shared_baseline` (`offload`) and `AiState::kv_reference`
  (`kv_growth`) can differ in Explain beyond about 300 s; now noted by the "differs" check. Bounded within the warm-up:
  run counters, throttle/plateau/SMR windows, hysteresis tracks, the workload tagger's streaks.
- **Prevention**: a reference that lives longer than the warm-up is stored with the labels (`label.clock.reference`)
  and taken by a recompute for the run under way at its start; Explain compares state, dominant, workload and tags
  with the stored record and prints the stored tags when they differ. A state taken from storage is trusted for the
  first `SMOOTHING_WINDOW` evaluated seconds, never decided from the cold replay's own gate; a stored absence is a
  value (`Some(None)`), distinct from a missing series (`None`).
- **Regression test**: `explain_takes_the_stored_reference_of_a_run_that_began_before_its_range`,
  `a_tag_difference_is_noted_with_the_stored_tags` (`timeline_tests.rs`),
  `a_run_under_way_when_a_recompute_starts_takes_the_stored_reference` (`tags.rs`),
  `a_run_that_began_before_a_block_keeps_its_reference_in_the_cross_scan` (`workload_cmd_tests.rs`),
  `a_run_that_starts_in_the_first_seconds_of_a_replay_takes_the_stored_reference`,
  `a_label_without_a_stored_reference_is_told_from_a_missing_series` (`tags.rs`),
  `the_recompute_reads_a_missing_reference_apart_from_a_missing_series` (`timeline_tests.rs`), default tier.
- **Instances**:
  - 2026-10-15: `EpisodeClock` in Explain and the cross scan (N3C-F01, N3C-F15); `smr_cliff` B0, the AI `offload`
    baseline and the `kv_growth` reference (open: noted by Explain's tag comparison).
  - 2026-10-15: the stored reference ignored by the replay (N3K-F01): the replay's own smoothed score held the gate
    shut and "no reference stored" was not told from "no series". Search: `rg "stored_reference|opening|lead_lost"`.

### BC-1501 A limit or a clock accepted by a rule when it is finite, without its plausible range

- **Class**: a rule compares a reading with a device limit, or uses a clock, after checking only that the value is
  finite; a placeholder (a 0 °C limit, a 0 MHz glitch second) then sets a tag every second, while another reader of
  the same value (the episode clock, the cross scan) treats it as no reading, so the readers disagree.
- **Seen in**: 2026-10-15, review N3C-F04 and N3C-F05: Tctl 55 °C with a cHTC of 0 °C gave `thermal_limit` in 58 of
  60 seconds; a 0 MHz second set `clock_deficit`.
- **Search**: `rg -n "finite\((\w+\.)*(\w*limit\w*|tjmax\w*|wctemp\w*|freq\w*)\)|limit_c|tjmax|freq_mhz|20_000"
  crates/perfy-analyze/src crates/perfy-collector/src --glob '!*tests*'`, then each comparison against a limit or use of
  a clock. Kept: the power and current limits (`ppt_limit`, `tdc_limit`, `edc_limit`, PL1, PL2, GPU power cap) are
  checked `> 0` (any positive value is a real setting); the WAN rate (user input); the UI's CPU card, which only shows
  the limit.
- **Prevention**: `signals::temperature_limit_c` (50-150 °C) and `signals::clock_mhz` (above 0, at most 20 GHz) are
  the only way a rule or an advice reader takes a temperature limit or a clock.
- **Regression test**: `an_implausible_temperature_limit_is_no_limit` and `an_absurd_clock_is_no_reading` (`tags.rs`),
  `temperature_limits_and_clocks_have_a_plausible_range` (`signals.rs`),
  `an_implausible_limit_makes_no_cool_start` (`workload_cmd_tests.rs`), default tier.
- **Instances**:
  - 2026-10-15: the package-temperature limits, thermal limits, NVMe WCTEMP, package clocks, stored reference, cross
    scan clock and cool-start limits (N3C-F04, N3C-F05).

### BC-1502 Whether a source is present, decided from one second's sample

- **Class**: a rule that applies only when a source is absent (an inference standing in for a measurement) tests the
  source on the current second; one missing sample (stale, contended, dropped) then lets the inference fire beside
  the measured tag whose window still holds, and the timeline shows two tags for one limit.
- **Seen in**: 2026-10-15, review N3C-F06: on Intel, one second without an MSR sample set the inferred
  `probable_power_limit` beside `pl1_limit`.
- **Search**: `rg -n "\.(sdk|msr|frames)\b.*is_(some|none)\(\)" crates/perfy-analyze/src`, then each test that chooses
  between a measured rule and an inference. Kept: the CPU_ALL score's coverage term (`score.rs`), which describes that
  second's inputs by design.
- **Prevention**: a source counts as present for the window its measured tags use (`tags::Recent`, 5 s after its last
  value).
- **Regression test**: `n3c_f06_one_missing_msr_second_sets_no_probable_power_limit` and
  `one_missing_sdk_second_sets_no_probable_power_limit` (`tests/cpu_support.rs`), default tier.
- **Instances**:
  - 2026-10-15: the Intel limits and the SDK's PPT value in `probable_power_limit` (N3C-F06).

### BC-1503 An inferred value explained as a measurement

- **Class**: a value Perfy infers (a limit named from package power) is merged with the measured ones before the
  Explain line is written, so the line says the device reported what Perfy inferred, and two inferences of the same
  physical limit set two tags.
- **Seen in**: 2026-10-15, review N3C-F07: the unnamed power bit with package power at PL1 = PL2 = 125 W gave
  `pl1_limit` and `pl2_limit`, both "the processor reported ... limiting".
- **Search**: the Explain lines of `tags.rs`, `ai.rs` and `pipeline.rs` that say "reported", "measured" or name a
  device's bit, against the inputs each counts. The plateau rule, `x3d_misplaced`, `ecore_misplaced` and
  `ccd_split_game` already say "(inferred)".
- **Prevention**: inferred hits are kept apart from reported ones (`ThrottleSample`) and worded "(inferred)"; equal
  limits count once. Mirror case: the "inferred from other readings" certainty sentence goes with a limit the
  classifier infers, not with a workload's Medium cap (`workload_rules::finish_as` takes them apart, N4-ANL-06).
- **Regression test**: `n3c_f07_an_inferred_pl1_is_worded_as_inferred_and_pl1_equal_to_pl2_sets_one_tag`
  (`tests/cpu_support.rs`), default tier.
- **Instances**:
  - 2026-10-15: `pl1_limit`, `pl2_limit` (N3C-F07).
  - N4-ANL-06 2026-11-01 (mirror case): VR.gpupower worded a read power limit as inferred (fixed: `finish_as`); test
    `workload_gpu::tests::a_vr_week_at_the_power_limit_gives_the_vr_item_at_medium_at_most`, golden
    `workload-advice-gpu-power.txt`.

### BC-1504 A vendor's rule, words or source applied without the vendor check

- **Class**: a rule, an Explain text or a missing-source name meant for one CPU vendor (E-cores, P-cores, the Ryzen
  Master SDK) is applied from a structural fact (two efficiency classes, no `sdk` series) that another vendor's part
  can have too, so the trace names hardware or software that part does not have (cpu-support.md §7.1).
- **Seen in**: 2026-10-15, review N3C-F08 (the 9950X3D with two classes gave `x3d_misplaced` and `ecore_misplaced`)
  and N3C-F10 (an Intel machine without the broker listed the Ryzen Master SDK as missing).
- **Search**: `rg -n "E-core|P-core|V-Cache|CCD|Ryzen Master|RyzenMasterSdk|IntelMSR" crates/perfy-analyze/src --glob
  '!*tests*'`, then each against the vendor or V-Cache fact it needs. GPU vendor (PG-10): `rg -n "FSR|DLSS|XeSS|Smart
  Access|Adrenalin|AMD Software|Radeon|GeForce|NVIDIA|CUDA|ROCm" crates/perfy-analyze/src --glob '!*tests*'`, each text
  against the PCI vendor of the GPU it concerns. For the window: strings with "CCD", "Ryzen Master", "DIMM", "E-cores"
  or "Tctl" in `crates/perfy/src/ui` outside tests. Advice texts are covered by cpu-support.md §7.1, CS-F03.
- **Prevention**: a vendor's rule checks `inv.cpu.vendor` (and the V-Cache fact where it matters) as `ccd_split_game`
  does; a vendor's source is named through the inventory. A GPU vendor's name or tool is chosen by the PCI vendor of
  the primary GPU (`rules::gpu_vendor`, `rules::smart_access_memory`), with a neutral text for another vendor.
- **Regression test**: `n3c_f08_ecore_misplaced_is_for_intel_hybrids_without_v_cache` and
  `n3c_f10_intel_without_the_broker_misses_the_msr_reads_not_the_sdk` (`tests/cpu_support.rs`), default tier;
  `smart_access_memory_is_named_only_with_an_amd_processor_and_an_amd_card` (`tests/advice.rs`) and
  `the_upscaling_step_follows_the_gpu_vendor` (`tests/workload_advice.rs`).
- **Instances**:
  - 2026-10-15: `ecore_misplaced` on AMD and with a V-Cache CCD, the missing-source name on Intel (N3C-F08, N3C-F10).
  - PG-10 2026-11-01: GAME.gpu said "Enable FSR" on every GPU; D3 said "Smart Access Memory" on any non-Intel CPU.
  - PG-05 2026-11-01: on AMD parts with two core types (Zen 4c, Zen 5c) the V-Cache CCD rule took the larger-L3 group
    (fixed: `inventory::vcache_group`; D13 neutral names); left to other crates: `Layout::from_topology` one-core
    groups and the window's "P-cores"/"E-cores N" labels on AMD (`cpu_view::kind`). Tests:
    `mapper::tests::only_ccds_can_hold_the_v_cache`,
    `cpu_rules::tests::d13_on_an_amd_part_with_two_core_types_uses_neutral_names`.
  - N4-ANL-02 2026-11-01: `rules::primary_gpu_device` ranked only GPUs with a device id, so an integrated AMD GPU
    became primary over a discrete card without one (fixed: every GPU ranked); test `tests/advice.rs`
    `a_discrete_card_without_a_device_id_stays_the_primary_gpu`.
  - CP2-11 2026-11-01: on Intel the window listed Ryzen Master SDK and PawnIO items as missing and tags read "CCD
    parked" (fixed: `cards::not_for_this_cpu`, `tag_name`, `power::Sources::intel`). Tests: `ui_cpu_families`
    `now_names_no_amd_only_source_as_missing_on_intel_in_both_themes` and
    `the_pawnio_line_names_the_intel_readings_in_both_themes`, `ui_timeline`
    `a_parked_group_is_worded_by_the_cpu_in_both_themes`, `ui_power`
    `a_missing_cpu_power_names_the_sdk_on_amd_only_in_both_themes`,
    `timeline::tests::a_parked_group_is_worded_by_the_cpu`,
    `power::tests::a_missing_cpu_power_names_the_sdk_on_amd_only`.

### BC-1505 An inference that names one cause where its evidence allows two

- **Class**: an inferred tag passes a second whose distinguishing reading is missing (no temperature to rule out a
  thermal limit) and its Explain line still names one cause, so the trace states more than Perfy saw.
- **Seen in**: 2026-10-15, review N3C-F09: AMD without the SDK, 150 W steady, clock 5300 then 4800 MHz: the plateau
  rule named a power limit that a part at its temperature limit shows the same way.
- **Search**: the Explain lines of `tags.rs`, `ai.rs` and `pipeline.rs` marked "(inferred)", against the conditions that
  pass when an input is missing (`_ => true`, `unwrap_or(true)`, `is_none_or`). `x3d_misplaced`, `ecore_misplaced` and
  `ccd_split_game` need every input they name.
- **Prevention**: a rule that passes a second without one of its readings keeps that fact with the second and words
  the cause it could not exclude ("a power or a temperature limit").
- **Regression test**: `a_plateau_without_a_temperature_says_power_or_temperature` (`tags.rs`), default tier.
- **Instances**:
  - 2026-10-15: the plateau rule of `probable_power_limit` (wording, N3C-F09).

### BC-1506 A version's description that misses a change it covers

- **Class**: several changes join one version number, but the comments and documents that list what the version
  changed name only the first ones, so a reader of stored labels of that version cannot tell which rules wrote them.
- **Seen in**: 2026-10-15, review N3C-F14: the version 6 comments of `record::CLASSIFIER_VERSION` and
  `compare_cmd::LABEL_CHANGES` missed the A7 tags 38-43; analytics.md §11.1 stopped at version 5.
- **Search**: `rg -n "CLASSIFIER_VERSION|LABEL_CHANGES|since SPIN-CAP" crates docs/design` (every place that lists the
  versions).
- **Prevention**: a change that joins an existing version adds itself to each list in the same commit;
  `the_design_names_the_current_classifier_version` fails when analytics.md does not start its list with the current
  version.
- **Regression test**: `the_design_names_the_current_classifier_version` (`record.rs`), default tier.
- **Instances**:
  - 2026-10-15: version 6 (N3C-F14).

### BC-1660 A text fragment that brings its own article or the other vendor's term into its sentence

- **Class**: a fragment chosen by a match (a profile name, a limit name, a part category) carries an article or a
  vendor term, and the sentence that inserts it adds its own article or does not check the vendor ("the the", or
  AMD's name on an Intel machine).
- **Seen in**: 2026-10-15, N3 advice review N3A-F09: D2's step for a kit of unknown profile kind read "Enable the the
  rated (EXPO or XMP) profile in the BIOS.", also on Intel boards.
- **Search**: `rg -niP "\b(the|a|an|of|to|in|on|at|for|and|is) \1\b"` over the goldens and `crates/*/src`, and `rg -n
  '=> "(the|a|an) ' crates/perfy-analyze/src/advice` (fragments that start with an article), each against the sentence
  that inserts it. Kept: the Sensors page's "rated 6000 MT/s (EXPO or XMP)" (the module's own rating).
- **Prevention**: `words::problems` reports an article or short word written twice in one clause, so every wording
  test finds it; the fragment carries the article and the sentence does not.
- **Regression test**: `perfy-analyze` `a_kit_of_unknown_profile_kind_is_named_once_and_per_vendor`
  (`tests/advice.rs`, goldens `advice-cpu-i9-13900k-unknown-profile.txt` and
  `advice-cpu-ryzen-7-7700x-unknown-profile.txt`),
  `words::tests::an_article_written_twice_is_found_and_two_sentences_pass`.
- **Instances**:
  - 2026-10-15: D2's `profile_text` (N3A-F09).

### BC-1640 A wording check that recognises one phrasing of what it forbids

- **Class**: a test-time check of the shown texts looks for the forbidden content in one sentence shape (a verb
  directly followed by a setting name and a digit), so the same content in another common phrasing passes the gate
  that a specification relies on (cpu-support.md §7.1: no setting values).
- **Seen in**: 2026-10-15, N3 advice review N3A-F06: `words::setting_values` flagged "Set PL1 to 253 W" but passed
  "Set the power limit to 125 W.", "Undervolt the processor by 50 mV." and similar.
- **Search**: `rg -n "fn problems|forbidden|never_say" crates` (the checks over shown texts): `words::problems`, the
  never-say tests of `tests/advice.rs`, `tests/workload_advice.rs` and `perfy` `ui_cpu_families.rs`, the window's
  `support::every_text_is_plain_words`. Codes, ids and keys are matched per word; never-say lists match a substring.
- **Prevention**: the value check reads a clause for a setting by any of its names, a number with a unit or a sign,
  and an imperative verb at the clause's start or after a comma or a conjunction, unless the clause opens as a
  description; its test keeps a list of phrasings of each kind. N3V-F01: the gerund counts, a modal or suggestion
  ("you may", "consider") makes an instruction, and a value linked to the setting's name ("a PL1 of 300 W") counts
  without a verb unless the clause holds a reviewed description verb.
- **Regression test**: `perfy-analyze`
  `words::tests::values_for_the_settings_the_user_decides_are_found_and_descriptions_pass`.
- **Instances**:
  - 2026-10-15: `words::setting_values` (N3A-F06).
  - 2026-10-16: `words::setting_values` passed modals, gerunds and valued-name phrasings (N3V-F01).
  - 2026-10-16: `words::doubled_words` passed "the (the" and "to, to" (N3V-F02).

### BC-1630 A shown text built outside the family wording and outside the wording checks

- **Class**: a text the user sees is built next to the family-aware code instead of through it (a rule's base title
  where the card carries the family's title, a list of every vendor's limit names), and it is not among the texts the
  never-say tests read, so it shows another vendor's term without any test failing.
- **Seen in**: 2026-10-15, N3 advice review N3A-F05: AI.membw's purchase on Intel read "queued behind Memory profile
  (EXPO)"; X.power's evidence read "PL1 0 s, PL2 0 s" on AMD and "PPT 0 s" on Intel.
- **Search**: `rg -n "RuleId::D[0-9]+\.title\(\)" crates` (day-0 titles used outside their cards), the "see ..."
  pointers in the advice texts, and the texts the window, wire and report show that the never-say tests did not read
  (`TelemetryItem::user_texts`, `Item::user_texts`, the evidence values). The "see ..." pointers are per vendor.
- **Prevention**: `advice::family_title` is the one source of the family titles; `TelemetryItem::user_texts` includes
  the titles a purchase is queued behind; the never-say tests read the evidence values too.
- **Regression test**: `perfy-analyze` `a_purchase_queued_behind_the_memory_profile_names_the_intel_card_on_intel`
  and `workload_texts_on_other_cpus_never_name_what_the_family_lacks` (`tests/workload_advice.rs`);
  `day_0_texts_on_other_cpus_never_name_what_the_family_lacks` (`tests/advice.rs`).
- **Instances**:
  - 2026-10-15: AI.membw's queued purchase on Intel and X.power's evidence (N3A-F05).

### BC-1620 A purchase category that the installed platform cannot take

- **Class**: a purchase names a category by family ("a processor with more cores on the same socket") without
  checking that such a part exists for the machine's platform, so the processor with the most cores of its socket is
  told to buy one that would need another board.
- **Seen in**: 2026-10-15, N3 advice review N3A-F04: BUILD.cpu advised more cores on a Ryzen 9 7950X (the most of AM5)
  and an i9-13900K (the most of LGA1700); the committed goldens held both.
- **Search**: `rg -n "Purchase \{" crates/perfy-analyze/src/advice` (every purchase text) against the platform limit it
  implies. Kept: the RAM kit (`memory_kit` reads the board's maximum and slots), the GPU, cooler, display, SSD and
  hard-disk categories.
- **Prevention**: the CPU facts table carries each row's socket and each socket's processor with the most cores;
  `CpuSpec::larger_on_socket` is the one test; without a row the socket is unknown and no CPU purchase is named.
- **Regression test**: `perfy-analyze` `a_cpu_purchase_is_named_only_when_the_socket_has_more_cores`,
  `an_intel_week_gives_the_power_limit_board_and_family_texts` and
  `a_ryzen_week_gives_the_ppt_ccd_split_and_designed_limit_texts` (`tests/workload_advice.rs`),
  `cpus::tests::the_larger_processors_of_a_socket_share_its_vendor_and_socket`.
- **Instances**:
  - 2026-10-15: BUILD.cpu's purchase category (N3A-F04).

### BC-1600 A sum of per-tag or per-resource second counts used as the seconds in which any of them held

- **Class**: the rollups keep a count of seconds per tag (and ON-seconds per resource), not per combination; a rule
  that adds the counts of several tags (or of several resources of one kind) to get the seconds in which any of them
  held counts a second twice when two hold together, so a share and a day test double.
- **Seen in**: 2026-10-15, N3 advice review N3A-F01: X.power used `pl1 + pl2 + ppt + probable`; at Intel's default
  profile (PL1 = PL2) 17 % read "In 35 % of the 4.3 h ...", Advised. N3A-F07: X.cooling's rollup bound subtracts the
  sum of the six measured-limit tags of the whole day.
- **Search**: `rg -n "day_tag|tag_seconds|on_seconds|Cond::On" crates/perfy-analyze/src/advice
  crates/perfy-collector/src` (sums over several tags or resources of one kind). Kept: dominant seconds, the ON-seconds
  of CPU_ALL, MEM, COMMIT and MEM_BW (one resource each), the scan's hour ranking (a weight; its power part uses the
  bound below).
- **Prevention**: a count of seconds with any of several tags comes from the per-second labels (the cross scan counts
  each second once) or from a lower bound of the union (`workload_rules::power_union_bound`, per minute bucket for the
  hours not read); a share of several resources of one kind uses the busiest one (`Agg::on_max`).
- **Regression test**: `perfy-analyze` `a_second_at_pl1_and_pl2_counts_once_in_x_power` and
  `the_vram_of_two_gpus_full_in_the_same_seconds_counts_once` (`tests/workload_advice.rs`); `perfy-collector`
  `a_second_at_pl1_and_pl2_counts_once_in_the_scan` and `the_power_limit_seconds_of_an_unread_hour_count_once`
  (`workload_cmd_tests.rs`).
- **Instances**:
  - 2026-10-15: X.power's seconds at a power limit; GAME.vram, AI.vram, VR.airlink and the VRAM trend (N3A-F01).
  - 2026-10-15: X.cooling's rollup bound (N3A-F07: per minute bucket, min(thermal, deficit, largest single limit));
    tests `the_cooling_bound_takes_a_second_at_several_limits_off_once` (`tests/workload_advice.rs`),
    `the_cooling_bound_of_an_unread_hour_takes_a_limit_off_once_within_the_thermal_seconds` (`workload_cmd_tests.rs`).

### BC-1610 A text that states a condition the rule only assumed because its input was missing

- **Class**: a rule treats a missing input as the favourable case (an unknown temperature as below the limit) to
  decide, and the advice text then states that case as read, so a cause Perfy could not tell apart is named as the
  only one.
- **Seen in**: 2026-10-15, N3 advice review N3A-F03: the plateau rule sets `probable_power_limit` without a
  temperature condition when none is read (`tags.rs`, `cool` defaults to true); X.power then said "its temperature
  stayed below its limit", where a Zen 4 part held at its designed 95 °C has the same signature.
- **Search**: `rg -n "stayed below|was below|read from|reported" crates/perfy-analyze/src/advice` (texts that state a
  reading) against the inputs their rule reads, and `rg -n "unwrap_or\(true\)|=> true,|is_none_or"
  crates/perfy-analyze/src/advice` (defaults for a missing input). Kept: X.vrm (the PROCHOT tag requires the processor's
  thermal bit clear in the same MSR sample), X.cooling (its tag needs a temperature reading). The classifier's default
  stays (`tags.rs`, classifier review open question 2; this fix is option (a) for the advice).
- **Prevention**: the cross scan carries whether the inferred seconds had a temperature reading
  (`CrossDay::probable_read`, `probable_temp`); X.power names a power limit only with readings in at least 90 % of
  them, else "a power or temperature limit", confidence Low. A reading counts only with every input the rule needs:
  the temperature and its limit (N3V-F05).
- **Regression test**: `perfy-analyze`
  `an_inferred_limit_without_a_temperature_says_power_or_temperature_at_low_confidence` (`tests/workload_advice.rs`),
  `perfy-collector` `an_inferred_limit_without_a_temperature_reading_names_power_or_temperature`
  (`workload_cmd_tests.rs`), `a_temperature_without_its_limit_names_power_or_temperature`.
- **Instances**:
  - 2026-10-15: X.power's inferred summary and ceiling (N3A-F03).
  - 2026-10-16: the scan's `probable_temp` counted a temperature without a limit (N3V-F05).
  - 2026-10-16: X.power said "its temperature was not read" also without the scan's rows (N3V-F06).

### BC-1650 A ceiling that names a gain beyond the bound the advice itself states

- **Class**: an item's ceiling describes the gain of a change (a higher limit, a faster part) without checking it
  against the bound the same item or the specification sets (Intel's default profile, the official memory speed), so
  it implies a step that the advice says it never gives; a clause that holds for some models only is shown on all.
- **Seen in**: 2026-10-15, N3 advice review N3A-F08: X.power's ceiling "A higher PL1 would let long all-core work run
  up to the clock of its first seconds" was shown at Intel's 2024 profile (PL1 = PL2 = 253 W), which the note next to
  it calls "the upper bound Perfy describes" (cpu-support.md §7.1).
- **Search**: `rg -n "ceiling = Some" crates/perfy-analyze/src/advice` against the bound of each item. Kept: D2, D9,
  D12, D11, X.cooling, the AI and GAME ceilings (from measured shares and facts), X.power's AMD ceilings (no profile
  bound exists for AMD).
- **Prevention**: the workload rules receive the broker's limits (`WorkloadInputs::power_limits`); X.power's ceiling
  for a measured limit comes from `workload_cpu::intel_ceiling`, which compares the reading with Intel's figure for
  the model (default profile, else maximum turbo power) and gives none without either; the stability clause follows
  the row's default profile.
- **Regression test**: `perfy-analyze` `x_power_names_a_higher_pl1_only_below_intels_figure`
  (`tests/workload_advice.rs`); golden `workload-advice-intel-hybrid-week.txt`.
- **Instances**:
  - 2026-10-15: X.power's ceiling and Intel note (N3A-F08).
  - 2026-10-16: X.power's inferred ceilings on Intel shown without the broker's reads (N3V-F07, `intel_gain`; test
    `x_power_inferred_on_intel_names_a_higher_limit_only_up_to_intels_figure`).
  - 2026-10-16: X.power's PL2 ceiling promised more than a short-term limit sustains (N3V-F09; test
    `x_power_words_a_higher_pl2_by_its_time_window`).

### BC-2100 A rule id shown as the name of an item

- **Class**: a text for the user names an advice item by its rule id (`D5`, `GAME.cpu1t`) instead of its title.
- **Seen in**: 2026-10-15, live audit 0.1.352 LC-08: the Advice page showed "After: D5", "Evidence of GAME.cpu1t (5)".
- **Search**: `rg -n "item.id|.after|of {id}" crates/perfy/src`; the wording check `advice::words` of `perfy-analyze`
  refuses codes such as "D4" in summaries, actions and notes. Kept: the rule id as hover text and accessibility name
  (H2-05), as the heading prefix of `perfy report` items and in `perfy-analyze` debug text.
- **Prevention**: `advice::title_of` is the one way to name an item from an id; it falls back to the id only when the
  answer has no such item.
- **Regression test**: `perfy` `ui_advice` `after_and_the_collapsible_headers_name_items_by_title_in_both_themes`,
  `report` `the_after_line_names_items_by_title`.
- **Instances**:
  - 2026-10-15: the Advice page's "After" and collapsible headers, the report's "After" (LC-08).

### BC-2101 A window extreme stated as the present value

- **Class**: a text states the largest (or smallest) value of a multi-day window as what the machine has now, so it
  disagrees with the live figure other pages show.
- **Seen in**: 2026-10-15, live audit 0.1.352 LC-07: D12 said "Windows can use 61.6 GiB" (largest `mem.total` of 30
  days) while Now and Components showed 61.4 GiB.
- **Search**: `rg -n "f64::max|f64::min|fold\(|reduce\(" crates/perfy-collector/src/advice_*.rs
  crates/perfy-analyze/src/advice`, then whether each figure is stated as current. Kept: `available_min_bytes`,
  `pagefile_usage_peak`, daily commit peaks, per-session peaks, tag-second maxima (named as extremes).
- **Prevention**: a figure about the machine itself (size of RAM) comes from the latest usable sample; a window
  statistic keeps "lowest", "peak" or "most" in its text.
- **Regression test**: `perfy-collector` `the_ram_of_the_summary_is_the_latest_total_of_the_window`.
- **Instances**:
  - 2026-10-15: `MemorySummary::ram_bytes` was the window maximum (LC-07).

### BC-2102 A fact the user fixes read from a periodic snapshot, and a Refresh answered from a kept result

- **Class**: advice built on a fact that the user changes in Windows (a service started, a power plan selected) is
  computed from the hourly inventory snapshot, and Refresh asks for the result the service kept (up to 10 minutes
  old), so the advice stays after the fix and states the snapshot's state as the present.
- **Seen in**: 2026-10-15, live audit 0.1.352 LC-06 and observed in use: D5 said "Start the amd3dvcacheSvc service" for
  a service running for minutes, and Refresh did not discard the advice.
- **Search**: `rg -n "g.need|g.note" crates/perfy-analyze/src/advice` (every inventory key a rule turns into an action
  the user performs) against the families that `perfy_collect::inventory::refresh_volatile` and the agent's facts read
  again. Re-read at each evaluation: `power.*`, `x3d.*`, `pagefile.*`, `path.*`, `game_mode`, `bitlocker.*`. Not
  re-read: `wsl.config` (N3L-F07: the service's `USERPROFILE` lies under the Windows folder; reading it through the
  agent is open, sensors.md §12), `vbs.state`, `hvci.state` (change at the next boot, which takes a snapshot),
  `bios.*`,
  `board.*`, `cpu.*`, `memory.*`, `gpu.*`, `display.*`, GPU driver versions, OEM tool facts.
- **Prevention**: a fact is in `perfy_model::inventory::VOLATILE_FAMILIES` when the user can fix it and expects
  Refresh to show it; an item that cites one says when the inventory was taken (`derived inventory taken`); Refresh
  asks for the advice as of now, which the service evaluates after reading the families again and keeps.
- **Regression test**: `perfy-collector` `advice_refresh`
  `a_service_started_since_the_snapshot_clears_the_advice_and_the_item_says_when`,
  `a_reading_that_hangs_or_panics_leaves_the_stored_snapshot`; `ipc::advice_bg`
  `a_refresh_reads_the_machine_and_replaces_the_kept_result_a_past_time_does_not`; `perfy` `ui::pages::advice`
  `a_refresh_in_preparation_keeps_the_answer_and_ends_with_the_new_one`.
- **Instances**:
  - 2026-10-15: D5 and Refresh (LC-06).

### BC-2103 An item advised without a step to take

- **Class**: a rule ends in the advised state but gives no free step, no purchase and no item to wait for, so the
  user reads a finding as advice and cannot act on it.
- **Seen in**: 2026-10-15, observed in use: "Advised: Main thread limits the game ..." with no step. GAME.cpu1t on an X3D
  part added no step when Windows lists the game and the X3D configuration is in place.
- **Search**: `rg -n "State::Advised;|Phase::Advised" crates/perfy-analyze/src/advice` against the branches that push an
  action; the replayed fixtures through the `NO_STEP_NOTE` text in the goldens. X.power on Intel and AMD is information
  only by design (N3A-F02).
- **Prevention**: `evaluate` (day-0) and `settle_steps` (telemetry) show an advised item without step as information
  with `NO_STEP_NOTE`; the `golden` helpers of the `advice` and `workload_advice` tests assert that no advised item
  is left without a step.
- **Regression test**: `perfy-analyze` `workload_rules::tests`
  `a_main_thread_limit_on_an_x3d_part_always_has_a_step_and_a_frame_cap_above_the_refresh`,
  `an_advised_item_without_a_step_is_information_and_not_counted` (`advice::tests`, `workload_rules::tests`);
  goldens `workload-advice-*-week.txt`.
- **Instances**:
  - 2026-10-15: GAME.cpu1t, D14 (BIOS step to the board's Intel default profile), X.power (ADVICE-ACTION).

### BC-1801 A chart whose past changes as time advances

- **Class**: a live chart whose drawn history is not a fixed function of the past: its value scale follows the
  extremes of the visible window, its samples are aggregated into columns placed relative to the moving window edge,
  or the series it draws is chosen again at every frame; the user sees old values move.
- **Seen in**: 2026-10-15, observed in use on Now's 15-minute tile sparklines: the scale was the window's minimum and
  maximum (`sparkline_range`), and `decimate` placed 60 columns from the window's start.
- **Search**: `rg -n "include_y|y_bounds|sparkline_range|chart_runs" crates/perfy/src/ui` and the min/max folds next to
  them: does the range or a point's place depend on the other points or on the window's start, and is the series drawn a
  stable choice? Kept: History's labelled axes (they rescale when the range changes), History power plot (from 0),
  Timeline (bins aligned to the local clock), Compare and Sessions (no sliding chart).
- **Prevention**: a scale is a function of stepped values only (`tile::sparkline_range`: zero-based, the top moves at
  1, 2, 5 x 10^n steps of the display unit; temperatures at multiples of 10 degrees C), never of the window's
  extremes; a sample is drawn at its own time and value (`tile::chart_runs`, no aggregation), so it only moves left.
- **Regression test**: `widgets::tile` unit tests (`the_top_moves_only_when_the_maximum_crosses_a_step`,
  `past_values_keep_their_height_when_a_new_value_stays_under_the_top`,
  `a_sample_keeps_its_height_and_only_moves_left_as_time_passes`, `a_gap_breaks_the_area`).
- **Instances**:
  - TILE-SCALE 2026-10-15: the tiles' value scale and column placement (no column any more).
  - TILE-DRIVE 2026-10-15: the Storage tile re-chose its drive every frame (fixed: kept until another mean is 25 %
    higher, `Model::followed_disk`; test `the_followed_drive_switches_only_for_a_clearly_busier_one_or_a_lost_one`).
  - HISTORY-GRID 2026-11-12 (item 238, observed in use): Measurements' live rounds asked `now - span .. now`, and the
    store places columns from the range's start, so every 15 s round moved every column boundary: a column's minimum
    and maximum changed for the same moment and the heat strip's empty columns moved. Fixed: a live range ends on the
    column grid counted from the epoch (`history::query::on_grid`; test `live_ranges_keep_their_columns_on_one_grid`).
    Search added: every query or bucketing of a range ending at `now` (`checked_add_micros(-` next to a `now`, `px`,
    `bucket` or `columns`): are its boundaries a function of the epoch, not of the moving edge?
  - HISTORY-GRID 2026-11-12 (item 238, class review): the History navigator's refresh asked `[start, now)` in 400
    columns (fixed: `navigator::on_grid`, columns a step of the store's tiers from the epoch; test
    `the_navigator_columns_stay_on_one_grid`).
  - HISTORY-GRID 2026-11-12 (item 238, class review): the Timeline's run merging past 4 096 runs binned from the
    request's start with a width from the run count (fixed: epoch bins, width from the range's length,
    `timeline_wire::coalesce`; test `a_live_range_keeps_its_merged_runs_from_round_to_round`).

### BC-1802 A text cut with an ellipsis that removes a value

- **Class**: a line that keeps its height by cutting what does not fit (BC-766) removes data the user came for (the
  second CCD's load, the total of "VRAM 4.1 / 16.0 GiB", the end of a title), without saying so.
- **Seen in**: 2026-10-15, live audit of 0.1.352, LC-09: Now's summary tiles ("CCD 0 (V-Cache) 35.0 %, CCD 1 ...",
  "VRAM 4.1 / 1...", "Power (estim...").
- **Search**: `rg -n "\.truncate\(\)|named_value_truncated|TextWrapMode::Truncate" crates/perfy/src/ui`. Kept:
  `live::cell` (a fixed-width cell with a bleed, full text in the node and hover), the History legend, Compare,
  Components and the Now cards' row labels (full text in the node's value and on hover).
- **Prevention**: a tile's texts wrap to the rows they need (`live::block_growing`, up to `tile::MAX_LINE_ROWS`),
  lines that are long by nature reserve their rows (`Secondary::lines`), and `live::elided` says when a block was cut.
- **Regression test**: `ui_tiles` `no_text_of_a_tile_is_cut` (every line of every tile at 1920, 1280 and 800 points
  in both themes).
- **Instances**:
  - LC-09 2026-10-15: the summary tiles' lines and title.
  - LD-08 2026-10-16: the Bottlenecks disk lane "Disk D: <HDD model>…" cut at 1 600 px at 150 %: a disk with
    letters is labelled by letters and medium (`timeline::lane_labels_with`, `DeviceNames::disk_short`), full name on
    hover; a GPU lane is cut below 1 067 points with its name on hover (LUI-30, kept). Tests
    `timeline::tests::disk_lanes_are_labelled_by_their_letters_and_medium`, `ui_timeline`
    `a_disk_lane_is_labelled_by_its_letters_and_medium_in_both_themes`.

### BC-2000 A catalogue series the service no longer collects shown as a failing reading

- **Class**: the catalogue is append-only, so it keeps the series of every device the service ever read; a page that
  draws every catalogue series of a domain shows the series of a device that is gone (a USB stick removed, a virtual
  disk detached, an adapter taken out) as a failing reading in the warning colour, although the source is Ok.
- **Seen in**: 2026-10-15, live audit of 0.1.352 LC-01: Now's Disks card drew three blocks of 8 rows (two USB sticks and
  "Msft Virtual Disk"), each value "-" with an amber "no reading for 25 s from GPU and disk counters".
- **Search**: `rg -n "series\.values\(\)|by_domain|series_of" crates/perfy/src/ui` (pages that list catalogue series)
  and the texts of a series without a sample (`no_sample_text`, `absence_reason`, `row_tone`). Kept: Now tiles, Sensors
  & coverage, the History picker (the user chooses; earlier data is history).
- **Prevention**: `Model::not_collected`: a series without any sample since the connection, past its first 10 s,
  while its source is Ok and delivers other series (or is not listed by the status), is not collected now; Now draws
  no row for it. `cards::gone`: a drive, adapter or GPU without any current reading is one weak line ("<device>: no
  activity data" or "not connected (no reading for 6 min 14 s)") and its block returns with its next reading. A source
  that is not Ok, or Ok without delivering anything, keeps its rows and its reason.
- **Regression test**: `perfy` `ui_now` `a_drive_that_never_reported_is_one_calm_line`,
  `an_unplugged_drive_collapses_to_one_line_and_expands_when_it_returns`,
  `a_gpu_that_disappears_collapses_to_one_line_and_expands_when_it_returns`.
- **Instances**:
  - 2026-10-15: Now's generic cards (`domain_rows_where`), the board's inputs and fan table, the CPU card (LC-01).
  - 2026-10-15: the Components page's live values (LC-02, `components::shown`).
  - 2026-10-15 (observed in use, LC-01): an unplugged drive or vanished GPU kept its 8 rows (fixed: `cards::gone`). A
    single network adapter that disappears with no other series of its source keeps its rows (not told apart from a
    stalled source).
  - 2026-10-17 (observed in use): the power estimate counted a disabled integrated GPU as a card without board power
    (fixed: `power::sources` leaves out a GPU a present inventory does not list; with no snapshot it still counts);
    test `ui_power` `a_disabled_igpu_no_longer_in_the_inventory_is_no_card_of_the_estimate`.
  - 2026-11-01, live audit of 0.1.448 LE-11: History's default charts charted gone devices (fixed: `views::charts`
    leaves out `Model::not_collected` series; `HistoryState::settle_defaults`; `DeviceNames::gone_gpu`). Search:
    `rg -n "series\.values\(\)" crates/perfy/src/ui/pages/history`. Tests: `ui_now`
    `the_default_charts_leave_out_a_drive_the_service_no_longer_reads_in_both_themes`,
    `device_names::tests::a_gpu_the_inventory_no_longer_lists_is_named_as_not_present`.
  - N4-UI-03 2026-11-01 (review of LE-11): `Model::name_devices` named a GPU "(not present)" from a stale snapshot
    though it was reporting (fixed: only while `Model::not_collected` holds for every series of the entity). Search:
    `rg -n "gone_gpu|\(not present\)|inventory does not list" crates/perfy/src`. Tests: `model::tests`
    `a_gpu_whose_series_report_is_not_named_not_present`,
    `a_gpu_is_named_not_present_while_none_of_its_series_reports`, `ui_now`
    `a_reporting_gpu_the_inventory_does_not_list_is_not_named_not_present_in_both_themes`.

### BC-2001 A live-value column sized for "ordinary" values that real readings of this machine exceed

- **Class**: a fixed-width live-value column (BC-600) takes the width of the unit's ordinary values; where a metric's
  normal range on a real PC is wider, its readings are cut with an ellipsis, or fill the gap between two columns so
  that they touch.
- **Seen in**: 2026-10-15, live audit of 0.1.352 LC-10: Components read "Memory: Page faults" Max "1 533 79..." and
  "26 160 /s1 036 092 /s"; per-second rates were sized for 99 999 /s and storage rates for 999.9 MB/s.
- **Search**: `ordinary()` in `widgets/live.rs` against the ranges of the metrics of each unit (`rg -n
  "Unit::PerSecond|Unit::BytePerSecond" crates/perfy-model/src/metrics.rs`), and every table whose width comes from
  `unit_width` alone (`rg -n "unit_width|table_width|rows_width" crates/perfy/src/ui`). Kept: temperatures, power,
  clocks, memory sizes and network rates (one character over extends into the gap).
- **Prevention**: `live::HIGH_RATES` (seven digits for counters reaching millions per second) and storage rates sized
  for 99 999.9 MB/s; the Components live tables measure the texts they show (`components::value_column_width`, up to
  16 characters, never narrower than in an earlier frame).
- **Regression test**: `perfy` `ui_components` `rates_in_the_millions_fit_their_columns`, unit
  `widgets::live::tests::rates_in_the_millions_are_sized_for_seven_digits`.
- **Instances**:
  - 2026-10-15: Components live tables, Now's memory, scheduler and storage rows (LC-10).
  - 2026-11-01, live audit of 0.1.448 LE-06: "Handles 170…" (every `Unit::Count` sized for "9 999"; fixed:
    `live::HIGH_COUNTS` for `proc.handles` and `proc.threads`). Search: `rg -n "Unit::Count"
    crates/perfy-model/src/metrics.rs`. Tests: `ui_now`
    `a_handle_count_in_the_hundreds_of_thousands_shows_whole_in_both_themes`,
    `widgets::live::tests::handle_counts_in_the_hundreds_of_thousands_are_sized_for_seven_digits`.
  - 2026-11-05, the visual system (DEC-174): the CPU card's limit rows "101.2 ... /200.0 ..." (watts and amperes sized
    for "99.9"; fixed: `Unit::Watt` and `Unit::Ampere` "999.9", `Unit::Celsius` "109.9"). Tests: `ui_now_cpu`
    `the_package_limit_values_fit_their_cells`,
    `widgets::live::tests::power_current_and_temperature_cells_hold_three_digits`.

### BC-2200 A generic demotion pass that also lowers alerts

- **Class**: a pass over every item meant to lower advised items (shown as information when they offer no step)
  selects them by "asks for action" (`State::fires`, which includes `Alert`), so an alert whose step list ends empty
  leaves "To act on" and the badge: the pass fails open for the most severe state.
- **Seen in**: 2026-10-15, review N3L-F06 (N3-review-2026-10-15-livefix-advice): day-0 `settle_steps` (ADVICE-ACTION)
  turned an alert without a step into information; D2 and D3 got `after: D1` before D1 could be lowered.
- **Search**: `rg -n "fires\(\)|Phase::Advised|State::Alert" crates/perfy-analyze/src/advice` (passes over all items
  that change a state).
- **Prevention**: a generic pass that lowers a state names the one state it lowers; an alert without a step stays an
  alert and `Advice::without_step` names it, so the `golden` helper of the `advice` tests fails. Passes that read
  another item's state (`after: D1`) run after the passes that change it.
- **Regression test**: `perfy-analyze` `advice::tests`
  `an_alert_without_a_step_stays_an_alert_and_is_named_as_a_rule_bug`,
  `memory_and_bar_wait_for_the_bios_update_only_when_it_is_advised_with_a_step`.
- **Instances**:
  - 2026-10-15: day-0 `settle_steps` and the D1 queue of D2 and D3 (N3L-F06).

### BC-2201 A thread per request that waits on a source that can hang, without a limit

- **Class**: a request path starts a thread for a read that can hang (registry, SCM, a file or a DACL on a stalled
  volume), waits for it with a time-out and leaves it running; the next request starts another one on the same hung
  call, so threads, stacks and handles grow with the request rate for as long as the source hangs.
- **Seen in**: 2026-10-15, review N3L-F01 (N3-review-2026-10-15-livefix-advice): the LC-06 Advice refresh
  (`advice_refresh::make`) spawned `perfy-advice-refresh` at each evaluation; 50 calls left 50 threads.
- **Search**: `rg -n "thread::Builder|thread::spawn" crates/*/src` for spawns followed by `recv_timeout` that do not
  join.
- **Prevention**: a read that can hang runs under a single-flight guard (a flag set before the spawn and cleared by a
  drop guard in the thread, also on a panic); while it is set, callers use the last good value and say so. The thread
  still running is counted where the stop counts its threads left running.
- **Regression test**: `perfy-collector` `advice_refresh::tests`
  `a_hung_reading_called_50_times_leaves_one_thread_and_the_next_reads_once_it_ends`,
  `the_inputs_paragraph_says_whether_the_facts_were_read_again`.
- **Instances**:
  - 2026-10-15: the LC-06 Advice refresh (N3L-F01).
  - 2026-11-17 (item 265): the disk-health provider dropped the pending read of a disk that left the
    enumeration, so each return of a hung disk started one more read thread; the read is kept (at most 64)
    until its thread returns. Regression test: `perfy-collect`
    `a_disk_that_leaves_and_comes_back_while_its_read_is_out_gets_no_second_read`.

### BC-2202 A partial reading written back on the stored snapshot it was read with

- **Class**: a writer of a few families of the inventory merges them into the snapshot it read earlier and sends the
  whole result to the store; when another writer stored a newer snapshot in between, the store records the older
  facts again as change events.
- **Seen in**: 2026-10-15, review N3L-F05: the LC-06 Advice refresh sent the snapshot read at the start with its
  volatile families replaced; a memory change stored meanwhile came back as `memory.<i>.configured_speed` events,
  which D2's stability watch reads.
- **Search**: `rg -n "latest_inventory\(\)|inventory::latest\(|\.inventory\(|record_inventory\(" crates/*/src` (a stored
  snapshot read, changed and sent back).
- **Prevention**: a partial reading goes to the store as its families and items (`inventory::FamiliesReading`); the
  writer merges them onto `latest` inside its transaction (`record_families_with`), stamps the row with the reading's
  time, and stores nothing when the latest snapshot is newer.
- **Regression test**: `perfy-store` `inventory::tests`
  `a_reading_of_some_families_is_stored_onto_the_latest_snapshot_without_its_older_facts`,
  `a_reading_older_than_the_latest_snapshot_or_without_one_stores_nothing`; `perfy-model` `inventory::tests`
  `a_family_replaces_its_own_placeholder_only`; `perfy-collector` `advice_refresh::tests`
  `a_reading_on_an_older_snapshot_stores_only_the_facts_read_again`.
- **Instances**:
  - 2026-10-15: the LC-06 Advice refresh (N3L-F05).

### BC-2203 A blocking send to the writer's bounded queue from a thread that must end within its bounds

- **Class**: a request-driven or deadline-bounded thread (a pipe request, the Advice evaluation) queues a store write
  with the blocking `FrameSender` send; when the writer stalls and its queue is full, the thread waits outside every
  time-out and interrupt, and whatever waits for that thread stops with it.
- **Seen in**: 2026-10-15, review N3L-F04: the LC-06 Advice refresh stored its reading with `FrameSender::inventory`
  on the evaluation thread, which the Advice worker's control thread joins.
- **Search**: `rg -n "\.inventory\(|\.event\(|\.episode\(|\.session\(|send_processes\(|try_event\("
  crates/perfy-collector/src crates/perfy-collect/src`; sort callers into producer threads (back-pressure by design,
  AGENTS.md section 15 counts their stall as the writer's) and bounded threads. `Annotate` and `Mark` use `try_event`.
- **Prevention**: a bounded thread queues with a `try_` send (`try_event`, `try_inventory_families`) and drops the
  write on a full queue; the drop does not change what the thread answers.
- **Regression test**: `perfy-store` `writer_thread::tests`
  `a_families_reading_on_a_full_queue_is_refused_without_waiting`; `perfy-collector` `advice_refresh::tests`
  `a_full_writer_queue_does_not_hold_the_evaluation` (`writer_thread::unread`).
- **Instances**:
  - 2026-10-15: the LC-06 Advice refresh (N3L-F04).
  - 2026-11-09: the settings changes of #87/#88 (S6-M1): `SetRecording`'s flush and `SetRetention`'s `set_policy` used
    `FrameSender::ask` (a blocking send) on the pipe session thread while holding the lock that `Settings` replies and
    the host loop take. Fixed with `FrameSender::try_flush` and `try_set_policy` (a full queue answers at once; the
    refused policy is kept and sent again from the host loop by `Control::retry_pending`), and the state lock is no
    longer held across a change's waits (a separate lock orders the changes). Regression tests: `perfy-store`
    `writer_thread::tests::a_flush_or_policy_on_a_full_queue_is_refused_without_waiting`; `perfy-collector`
    `settings_control::tests::changes_never_wait_for_a_full_writer_queue`. Search of the same date (`rg -n
    "\.(inventory|event|episode|session|send_processes|flush|set_policy|status|register_series|relabel|try_event)\("`
    and `rg -n "sync_channel|SyncSender"` over `crates/perfy-collector/src` and `crates/perfy-collect/src`), every
    send to a bounded queue from a pipe session thread or the host loop:
    - fixed: the start's recording-state event (`host.rs`, `recording_record`) now uses `try_event`;
    - bounded already: `WriterHandle::status` (host loop, `try_send` until its deadline), `Annotate` and `Mark`
      (`try_event`), the Advice refresh (`try_inventory_families`), the query pool (`try_send`, `Busy`),
      `RuntimeEvents::send_and_wait` (unbounded log, bounded wait);
    - producer threads, back-pressure by design: the runtime sink (supervisor: frames, process rows, lifecycle
      events, the Hold's flush, which the session waits for at most `HOLD_WAIT`), the inventory thread (store and
      `FactsTap`), the online classifier (episodes, sessions, frames) and the relabel worker (its stop is bounded).

### BC-2204 A request slot shared by every caller, which each new request replaces

- **Class**: a costly evaluation that clients request by key (a time) has one slot for all callers; each request with
  another key replaces the slot and starts a full evaluation as soon as the worker is free, so one caller keeps the
  worker busy without a gap and another caller's request is replaced before its answer is kept.
- **Seen in**: 2026-10-15, review N3L-F03: `Worker::timed` (ADVICE-PARTS); with LC-06 every Refresh click sends a new
  `at`, and another reader's request could keep a Refresh at "Reading the machine again".
- **Search**: `rg -n "slot|Option<Timed>|replaces" crates/perfy-collector/src/ipc` (shared slots and caches keyed by a
  client value).
- **Prevention**: requests that mean the same thing (the advice as of now, whatever `at` within the window) share one
  slot that a request joins while it waits or runs and that answers from its result for a minimum gap after it ended;
  requests for different keys take a slot each, at most `TIMED_SLOTS` (4); a new key never replaces a slot that
  waits, runs or holds an answer not yet read, and a due periodic evaluation can run between two queued requests.
- **Regression test**: `perfy-collector` `ipc::advice_bg::tests`
  `one_evaluation_serves_every_reader_asking_for_now_within_the_gap`,
  `a_request_for_another_time_does_not_starve_a_refresh`, `evaluations_as_of_now_start_at_least_the_gap_apart`,
  `two_readers_alternating_two_times_are_both_answered_and_the_kept_result_is_refreshed`,
  `a_time_beyond_the_slots_waits_until_an_answer_is_read`,
  `a_request_for_a_given_time_past_the_deadline_is_refused_with_the_reason`.
- **Instances**:
  - 2026-10-15: the advice as of now in `Worker::timed` (N3L-F03).
  - 2026-10-16: the advice as of other times: readers of different times replaced each other (TIMED-SLOT,
    N2-review-2026-10-14-late L1 and I1).

### BC-2300 A slow series judged late by a fixed short bound instead of its own period

- **Class**: a series whose source samples it every 30 s or 10 min is judged by a bound made for the sources that
  sample each second (the first 10 s of a connection, a period learned from two samples): with no sample in the
  window's replayed minutes it reads as a failing reading ("no reading for 36 s", warning colour), and with one
  sample it never goes stale, although the service reads it on time.
- **Seen in**: 2026-10-16, live audit of 0.1.361 LD-02: Now's Disks card showed five amber "no reading for 36 s from
  SATA health (SMART)" rows for a healthy HDD (read every 10 minutes; the replayed ring held about 10 minutes, LD-03).
- **Search**: `rg -n "starting\(|FIRST_READING_US|period_us|recently_valid|freshness\(" crates/perfy/src/ui` (every age
  or absence judged against a fixed bound): can a series of a slow source (`perfy_model::metrics::SLOW_SOURCES`) meet it
  before its period?
- **Prevention**: `perfy_model::metrics::SLOW_SOURCES` gives the period of every source slower than once a second
  (NVMe health 30 s, drive fill 60 s, SMART 10 min; `perfy-collect` tests pin the cadences); `Model::period_of` takes
  the learned period, else that one, for `freshness` and `recently_valid`; `Model::first_sample_late` calls a series
  late only once the window's data holds none over 2.5 of its periods; `tone::row_tone`, `cards::no_sample_text` and
  `Model::not_collected` use it.
- **Regression test**: `perfy` `ui_now` `smart_rows_wait_for_their_own_period_before_they_read_as_late`, unit
  `ui::model::tests::a_slow_series_is_old_only_after_its_own_period`; `perfy-collect`
  `the_health_cadences_are_the_ones_the_window_waits_for`, `the_fill_cadence_is_the_one_the_window_waits_for`.
- **Instances**:
  - LD-02 2026-10-16: Now's value rows, `Model::not_collected`, `Model::freshness` and `recently_valid`. Kept: the
    cards' expected-source lines, `sources::part_means`, History's gaps, inventory facts, Wi-Fi (sampled each second).

### BC-2301 A statistic labelled with its ring's nominal span while the ring holds less

- **Class**: a minimum, maximum, mean, share or growth computed over the window's live ring is labelled with the span
  the ring holds when full ("15 min"), while a window just opened holds only what the service replayed (about 10
  minutes on a machine with many sample groups, whose ring is capped by frame count) and then what came since.
- **Seen in**: 2026-10-16, live audit of 0.1.361 LD-03: the CPU tile's "15 min: min 0.6 %, max 100.0 %, mean 26.7 %"
  in a window opened 10 minutes earlier matched the last 600 to 660 seconds.
- **Search**: `rg -n "15 min|15.u.a0.min|last 15 minutes|RING_SPAN" crates/perfy/src/ui`: is the figure read from the
  window's rings (then it takes `cards::ring_span*`) or from the service (then the service states its span)?
- **Prevention**: `Model::ring_start` (the connection's oldest tick while the rings cover less than 15 minutes);
  `cards::ring_span_start` ("Since 08:05:12" or "15 min") for statistics lines, `ring_span_words` in sentences,
  `ring_span_heading` for column headings, `ring_hover` for hover texts. Accessible names keep "15 min".
- **Regression test**: `perfy` `ui_now` `the_statistics_say_the_span_the_window_holds_in_both_themes`,
  `a_tile_gives_its_15_minute_statistics`, unit
  `ui::model::tests::the_rings_start_at_the_oldest_tick_until_they_cover_15_minutes`.
- **Instances**:
  - LD-03 2026-10-16: Now's tile statistics, cards' hover texts, GPU and storage Min/Max hovers, CPU card headings,
    lifetime counters' growth, Power tile note, Components headings, Sensors & coverage cost headings. Kept: History
    and Measurements (the page's range), Compare's "15 min" side, Bottlenecks span buttons, accessible names.

### BC-2302 Parts rounded on their own shown beside their rounded total

- **Class**: a total and the parts it is the sum of are each rounded to the same unit on their own, so the parts shown
  can add up to one unit more or less than the total shown beside them.
- **Seen in**: 2026-10-16, live audit of 0.1.361 LD-06: Now's Power tile read "238 W" over "CPU 136 W, Graphics 19 W,
  Rest of PC 60 W, PSU loss 24 W" (239 W).
- **Search**: `rg -n "watts\(|with_unit\(" crates/perfy/src/ui` next to a sum, and shares listed to add up to 100 %.
  Kept: shares of different seconds that are not meant to add up (a second can hold several resources, BC-1600).
- **Prevention**: `power::whole_parts` rounds the parts to whole units that add up to the rounded total (largest
  remainder); a split shown beside its total takes it.
- **Regression test**: `perfy` unit `ui::power::tests::whole_parts_add_up_to_the_rounded_total`, `ui_power`
  `the_tile_estimates_the_wall_power_from_the_cpu_and_the_graphics_card_in_both_themes`.
- **Instances**:
  - LD-06 2026-10-16: the Power tile's lines and its hover text's DC split.

### BC-2303 A cursor the readout names that the charts no longer draw

- **Class**: a page keeps a chosen point (a second under a cursor) in one part so a button stays reachable, while the
  parts that show it (the charts' line, the tables' values) drop it with the pointer: the readout says "Cursor:
  08:17:18" over charts without a line and tables reading "–".
- **Seen in**: 2026-10-16, live audit of 0.1.361 LD-11: Measurements after a click on a chart and the pointer moved
  away.
- **Search**: `rg -n "held|pinned|hover_pos|cursor" crates/perfy/src/ui/pages`: does every part that shows the point
  keep it as long as the readout names it? Kept: Bottlenecks keeps its selected second; Now has no cursor.
- **Prevention**: one cursor for the readout, the charts and the legend tables: `HistoryState::cursor_x` follows the
  pointer on a chart and is, off the charts, the second the readout holds (`cursor_held`, within the page range),
  drawn on every plot (`ChartView::pinned`) and named by each chart's node.
- **Regression test**: `perfy` `ui_history_chart`
  `a_cursor_set_on_a_chart_stays_drawn_and_filled_when_the_pointer_leaves_in_both_themes`.
- **Instances**:
  - LD-11 2026-10-16: Measurements' cursor after a click or a hover.

### BC-2500 A commit that stores ticks without the rows queued to commit with them

- **Class**: rows queued to commit with the next stage row (events, episodes, sessions) stay in memory while another
  transaction stores the ticks they belong to; a crash between that transaction and the next stage commit keeps the
  ticks and loses the rows, and the restarted writer never queues them again.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-store` `recovery_tests::slow_kill_harness_200_iterations`
  failed once under load ("56 episodes stored, 57 expected"): `Writer::seal_group` sealed the ticks of a finished block
  in its own transaction without the pending labels and events.
- **Search**: `rg -n "Transaction::new_unchecked|BEGIN IMMEDIATE" crates/perfy-store/src` and what each stores from the
  writer's memory.
- **Prevention**: `seal_group` stages everything pending first when it has ticks to seal and events or labels are
  pending (one more commit), so no tick is stored without the rows queued with it (storage.md §5, analytics.md).
- **Regression test**: `perfy-store` `recovery_tests::a_seal_keeps_the_labels_queued_with_the_ticks_it_seals`
  (deterministic), and the kill harness (default and slow tiers).
- **Instances**:
  - 2026-10-16: the seal of a finished block (FLAKY-LOAD).

### BC-2501 A test that expects a time-budgeted pass to finish its work

- **Class**: a test asserts how much work one pass does when the pass stops at a wall-clock budget (200 ms); on a
  loaded machine the budget ends the pass earlier and the count is lower, although nothing regressed.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-store` `migrate::tests::a_maintenance_pass_rewrites_older_blobs`
  expected the default budget (4096 rows or 200 ms) to rewrite three blobs in one pass.
- **Search**: `rg -n "budget.time|_BUDGET_TIME|Budget \{" crates` and the tests that count the work of one pass.
- **Prevention**: a test of what a pass does sets an unlimited time budget, or loops passes until the work is done;
  the time limit has its own test with a zero budget.
- **Regression test**: `perfy-store` `migrate::tests::a_maintenance_pass_rewrites_older_blobs`,
  `the_writer_rewrites_older_blobs_within_its_budget_per_pass` (the time limit).
- **Instances**:
  - 2026-10-16: the maintenance pass test (FLAKY-LOAD).

### BC-2502 An exact count expected from a limiter that refills while the records arrive

- **Class**: a test floods a token bucket in real time and expects the exact count at which the run ends; the
  allowance refills while the records arrive, so a loaded machine ends it at a higher count, and a predicate waiting
  for the exact text never matches.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-broker`
  `broker::supervisor::tests::a_helper_that_keeps_flooding_is_ended` waited for "stopped: 241 samples over 24 a
  second dropped in this run".
- **Search**: `rg -n "dropped in this run|faster than" crates --glob "*tests*.rs"`. Kept:
  `a_sustained_flood_ends_the_run` charges every record at one `Instant`; the status flood and first-flood event tests
  match a prefix only.
- **Prevention**: a real-time flood test checks the bound (more drops than `MAX_DROPPED`), not the count; exact counts
  belong to tests that charge the bucket with given instants.
- **Regression test**: `perfy-broker` `broker::supervisor::tests::a_helper_that_keeps_flooding_is_ended`,
  `a_helper_that_floods_while_the_services_settle_is_ended` (`ended_as_a_flood`).
- **Instances**:
  - 2026-10-16: the two `flood-long` tests (FLAKY-LOAD).

### BC-2503 A connection-limit test that depends on when the server acts

- **Class**: a test of a connection refused above the limit either writes to it as if it were served (the server may
  close it before the write, which then fails) or opens it after a wait that gives up silently (the server may not
  count the first connection yet); on a loaded machine either order happens.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-broker`
  `broker::server::tests::os_connections_above_the_limit_are_closed`
  wrote the third client's Hello with `unwrap()` (`WriteFile` error 232 after a 300 ms pause); the `perfy-ipc` twin
  went on after 5 s without asserting that the first connection counted.
- **Search**: `rg -n "MAX_CONNECTIONS|max_connections|QuotaExceeded" crates --glob "*test*"`.
- **Prevention**: a refused connection's write may fail (ignored, the close is asserted); a wait for the server's
  state asserts it, with a hang guard of seconds rather than a time the server must keep.
- **Regression test**: the two `os_connections_above_the_limit_are_closed` tests (`perfy-broker` `broker::server`,
  `perfy-ipc` `server`).
- **Instances**:
  - 2026-10-16: the broker's third connection and the IPC listener's second (FLAKY-LOAD).

### BC-2504 A process taken for ended when its pipe closed

- **Class**: a test sees a child's pipe close and checks at once that the process is gone; the child closes its
  connection before its process ends (and a process object stays queryable while a handle is open), so on a loaded
  machine the check runs before the end.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-agent` `os_closing_the_supervisor_closes_its_worker` asserted
  `session_of(worker).is_err()` right after the fake collector saw the worker's pipe close.
- **Search**: `rg -n "session_of\(|running\(|Seen::Closed" crates --glob "*test*"`.
- **Prevention**: wait for the process end itself (its exit code, or the process snapshot polled within the hang
  guard), never infer it from another event.
- **Regression test**: `perfy-agent` `os_closing_the_supervisor_closes_its_worker`.
- **Instances**:
  - 2026-10-16: the worker of a closed supervisor (FLAKY-LOAD).

### BC-2505 The process's CPU time taken for the cost of one thread's work

- **Class**: a test bounds the CPU cost of work done on its own thread by the process's CPU time; under `cargo test`
  every test of the binary runs in that process, so the other tests' work is counted and the bound fails, although
  nextest (one process per test) passes it.
- **Seen in**: 2026-10-16, review N3-review-2026-10-15-relabel §7.1: `perfy-collector`
  `relabel_worker::tests::the_pacer_keeps_the_work_within_its_budget` failed under `cargo test` with 12 threads.
- **Search**: `rg -n "process_cpu_time_us|cpu_time_us\(" crates`.
- **Prevention**: `perfy_win::sched::thread_cpu_time_us` (`GetThreadTimes` of the calling thread) for the cost of work
  on one thread; the process time only for what the process as a whole costs.
- **Regression test**: `perfy-win` `sched::tests::os_a_thread_cpu_time_leaves_out_the_other_threads`; the pacer test.
- **Instances**:
  - 2026-10-16: the relabel pacer test (FLAKY-LOAD).

### BC-2506 A runtime test that reads the next frame after the clock passed the grace of pending ticks

- **Class**: a test moves the manual clock past the grace of ticks a hung or slow call held up, lets the call return,
  and takes the next frame; the supervisor closes such a frame by the clock with the reports that reached it before
  its next look, so whether the second provider of the lane is in it depends on the scheduling.
- **Seen in**: 2026-10-15, FLAKY-LOAD (step 78): `perfy-collect`
  `runtime::tests::faults::a_slow_on_event_under_the_event_limit_is_not_a_hang` took the first frame after the 3 s
  `on_event()` call and expected both providers' series.
- **Search**: `rg -n "advance_micros\([2-9]_|advance_micros\([0-9]+_000_000\)" crates/perfy-collect/src` and then
  whether a frame is read.
- **Prevention**: after a clock jump past pending ticks, read frames until the first tick after the jump and assert on
  that frame.
- **Regression test**: `perfy-collect` `runtime::tests::faults::a_slow_on_event_under_the_event_limit_is_not_a_hang`.
- **Instances**:
  - 2026-10-16: the slow `on_event()` test (FLAKY-LOAD).

### BC-2511 A timer thread in a test races the setup it must follow

- **Class**: a helper thread sleeps a fixed time and then acts (interrupts, stops, cancels), assuming the test's setup
  has finished by then; under load the setup takes longer than the sleep, so the action lands on the setup itself.
- **Seen in**: 2026-10-16, the combined gate after the FLAKY-LOAD integration: `perfy-store`
  `view::tests::an_interrupt_stops_the_running_statement_of_a_scoped_view` panicked with "view: Interrupted" at its
  `StoreView::open` (stopper after 200 ms, 16 test threads).
- **Search**: `rg -n "thread::spawn" crates` and the sleep-then-act bodies (a spawned thread whose body is a fixed sleep
  followed by one action on shared state).
- **Prevention**: the acting thread waits for the signal that the setup it must follow is done (a channel send after
  the step), never for a duration; keep the overall elapsed bound as the hang guard. An action the target does not
  latch (a SQLite interrupt between the open and the statement's start is lost) is repeated until the test is done.
- **Regression test**: `perfy-store` `view::tests::an_interrupt_stops_the_running_statement_of_a_scoped_view`.
- **Instances**:
  - 2026-10-16: the view interrupt test.

### BC-2512 A foreign service change attributed to the vendor component under observation

- **Class**: a change detector around a window of third-party activity attributes every change in the window to that
  activity, so an unrelated actor's routine change (a transient service created and deleted by its own software)
  triggers the reaction meant for the observed component: here a permanent, administrator-only disable of the source.
- **Seen in**: 2026-10-16 (observed in use, step 86, after the 0.1.361 install) and the 0.1.382 staged upgrade: the PawnIO
  helper was disabled with `UnexpectedSideEffect` because a peripheral vendor utility's transient driver service
  `<vendor>LLAccess<hex>` disappeared while the helper initialised.
- **Search**: `rg -n "side_effects|fn diff" crates/perfy-win/src crates/perfy-broker/src` (snapshot comparisons that
  attribute every difference): `perfy_win::scm::diff` and `perfy_win::svcreg::diff` behind `broker::effects`, and
  `rm_probe`'s copies.
- **Prevention**: split the differences by attribution before reacting: a change the observed component cannot need
  for the guarded act (loading a driver deletes no foreign service) is recorded as a foreign change and never
  triggers the reaction; the guarded object's own disappearance and every appearance, configuration and driver-state
  change stay reactions. Name the foreign changes in the passed-check record.
- **Regression test**: `perfy-broker` `broker::effects::tests::a_foreign_service_that_disappears_is_no_side_effect`,
  `broker::supervisor::tests::a_foreign_service_that_disappears_does_not_disable_the_source`, and the disappearance
  cases of `perfy-win` `scm::tests::diffs_report_new_vanished_and_changed_services` and
  `svcreg::tests::registry_writes_to_service_keys_are_side_effects`.
- **Instances**:
  - 2026-10-16: a peripheral vendor utility's transient service disabled PawnIO twice (fixed 2026-10-17, DEC-154; the mark is
    cleared by a staged re-enable step once a release carries the fix).

### BC-2509 One source's read error that drops what every source of the read gave

- **Class**: a read that loops over several sources (drives, devices) returns at the first store error with `?`, and
  its caller passes every source without data, so one bad series costs the advice of the others (AGENTS.md §15).
- **Seen in**: 2026-10-14, review N2-review-2026-10-14-fill I3: D11's `read_drives` returned at a store error on one
  drive's fill or write query, and `optional` passed all drives without days.
- **Search**: `rg -n "for .* in .*entries|for \(.*\) in listed" crates/perfy-collector/src/advice_*.rs
  crates/perfy-collector/src/workload_cmd.rs` (Advice reads that loop over sources with `?` inside). Kept: the mandatory
  inputs `soc_voltage` and `disks` (D2, D3): a store error ends the evaluation; making them per source changes the
  evaluation's contract (proposed as a next step).
- **Prevention**: an optional multi-source read keeps a per-source error (`DriveRead::errors`), passes that source
  without data and names it in the Inputs paragraph; an interrupted job still ends the read (`optional`).
- **Regression test**: `perfy-collector`
  `advice_drive::tests::a_store_error_on_one_drive_leaves_the_other_drives_their_days`.
- **Instances**:
  - 2026-10-16: D11's drive history (FILL-HARDEN I3).
  - 2026-11-17 (item 264): a daily job or a compaction that failed returned its error without the corrupt
    rows its steps had found, so they were not quarantined; `jobs::run_daily_into` fills the caller's
    report. Regression test: `perfy-store`
    `a_failed_daily_job_quarantines_the_corrupt_rows_its_steps_found`.

### BC-2507 A bounded read ranked by one sum of weights that serve different purposes

- **Class**: a read limited to the N heaviest units (hours, days) ranks them by one sum of several kinds of seconds,
  each read for its own purpose; a kind abundant on some machines (long power-limited builds) outweighs a short unit
  another purpose needs (a stress-tool hour), which is then not read.
- **Seen in**: 2026-10-15, review N3V-F04: `workload_cmd::scan_hours` ranked hours by MEM ON + COMMIT ON +
  `thermal_limit` + power-limit seconds; with more than 48 heavier build hours a 10-minute stress test was not read.
- **Search**: `rg -n "sort_by\(\|a, b\| b\.|truncate\(MAX_|take\(max_" crates/perfy-collector/src` (bounded selections
  of the Advice reads).
- **Prevention**: rank by the weights in the order of what the read is for first (stress-relevant seconds, then
  power-limit seconds), so a later kind only takes the reads the first leaves.
- **Regression test**: `perfy-collector`
  `workload_cmd::tests::power_limited_hours_do_not_push_a_thermal_hour_out_of_the_scan`.
- **Instances**:
  - 2026-10-16: the cross scan's hour ranking (N3V-F04).

### BC-2508 A fact of Perfy's compiled table stated as a fact of the world

- **Class**: an advice text states what exists or fits ("no processor with more cores fits this board") from Perfy's
  compiled table (offline, dated, unverified), so a reader takes the table's gap for a fact about the market.
- **Seen in**: 2026-10-15, review N3V-F03: BUILD.cpu's note for the processor with the most cores of its socket in the
  table; the basis was named in the item's sources only.
- **Search**: `rg -n "fits|the most |no processor|does not support|fastest" crates/perfy-analyze/src/advice --glob
  '!*_tests.rs'` (texts that state what exists, fits or is the most of a kind).
- **Prevention**: a text drawn from a compiled table names the table ("Perfy's table of processors lists none ...").
- **Regression test**: `perfy-analyze` `an_intel_week_gives_the_power_limit_board_and_family_texts`,
  `a_ryzen_week_gives_the_ppt_ccd_split_and_designed_limit_texts` (`tests/workload_advice.rs`) and their goldens.
- **Instances**:
  - 2026-10-16: BUILD.cpu's most-cores note (N3V-F03).

### BC-2510 A test that requires consecutive ticks from a runtime that skips late ticks

- **Class**: a test of a live path (a subscription, a sink) requires the ticks it receives to be consecutive seconds;
  the collector runtime runs the latest tick at a late wake-up and skips the missed ones by design
  (`perfy_collect::schedule`), so on a loaded machine a second is missing from the output, store and push alike.
- **Seen in**: 2026-10-16, FLAKY-LOAD (step 78, SG6 track's note): `perfy-collector` `tests/ipc.rs`
  `os_subscribe_continues_without_hole_or_duplicate` failed once under load.
- **Search**: `rg -n "windows\(2\)" crates --glob "*test*"` with `+ 1` or `+ S`.
- **Prevention**: a live test compares what it received with what the product stored for the same range (no hole
  relative to what was produced) and requires rising ticks (no duplicate); consecutive seconds only with a manual
  clock.
- **Regression test**: `perfy-collector` `tests/ipc.rs` `os_subscribe_continues_without_hole_or_duplicate`.
- **Instances**:
  - 2026-10-16: the subscription test (FLAKY-LOAD).

### BC-2513 An activity test that reads a subdivision counter and misses work outside it

- **Class**: activity is taken from the counters of a subdivision (the PDH GPU engine classes 3D and Compute) while a
  real load runs outside those classes (Vulkan compute on this driver: overall utilisation 0.97, 3D 0.008, Compute
  0). The second reads as no work, and everything gated on activity loses it: the idle gate thins the process rows,
  so the workload rules cannot see the process either.
- **Seen in**: 2026-10-16, calibration run A (step 83, M10A-F02): a local LLM entirely on the GPU (LM Studio) labelled
  IDLE in 111 of 119 s.
- **Search**: `rg -n "util_3d|util_compute" crates/perfy-analyze/src crates/perfy-collector/src` (uses of the engine
  utilisations as an activity measure). Kept: per-process GPU attribution (engine counters only) and the D12 iGPU read
  (3D by design).
- **Prevention**: an adapter's busyness is `GpuSignals::busy` (the highest of the overall `gpu.util`, 3D and Compute
  readings present); a new activity use of an engine counter alone needs a reason why work outside that engine does
  not matter. When several sources offer one quantity, the highest reading of the second counts.
- **Regression test**: `perfy-analyze` `a_gpu_only_llm_invisible_to_the_engine_counters_is_not_idle`
  (`tests/ai_inference.rs`, fixture `in_vram_engines_invisible`) and
  `the_overall_gpu_utilisation_is_the_highest_of_its_sources` (`mapper_tests.rs`).
- **Instances**:
  - 2026-10-16: the idle gate, the GPU score and MEM_BW's offload test under a GPU-only LLM (#83).

### BC-2514 Growth of a shared resource read as pressure, without asking who chose it

- **Class**: growth of a spill-over resource (non-local GPU memory over its baseline, `s`) is read as the resource
  being exhausted, although the same growth is how a program deliberately splits its work (a partial LLM offload
  loads its CPU layers' host buffers into non-local memory); a chosen placement is labelled as the limit it avoided.
- **Seen in**: 2026-10-16, calibration run A (step 84, M10A-F01): partial offload labelled VRAM-dominant with `spill`
  in 117 of 117 s (testing.md requires never VRAM there).
- **Search**: `rg -n "baseline" crates/perfy-analyze/src` (rules that turn growth over a baseline into a pressure
  verdict). Kept: the AI `offload` by-shared arm (names the placement), Memory Compression growth, KV growth (gated on
  `offload`).
- **Prevention**: a growth signal that means pressure needs its pressure precondition beside it (dedicated memory
  full, or evictions rising, or stutter with the growth); while it is absent and the process visibly works the other
  side (saturated CPU threads), the growth is a placement. A fixture from the captured window of each side
  accompanies the rule.
- **Regression test**: `perfy-analyze` `a_partial_offloads_host_buffers_are_not_a_vram_spill` (`tests/ai_inference.rs`,
  fixture `partial_offload_host_buffers`) and `host_buffers_of_a_cpu_gpu_split_are_not_a_spill_below_full`
  (`score.rs`); `offload_1_3x` stays VRAM-dominant.
- **Instances**:
  - 2026-10-16: the VRAM spill gate under a partial LLM offload (#84).

### BC-2515 A documented classifier input that the live mapper leaves at its placeholder

- **Class**: a rule input (an inventory field or a signal) is described as filled, and the synthetic inventory and
  fixtures fill it, but the live path (`Mapper::inventory`, `Mapper::gpus`) writes a constant placeholder or nothing.
  Every rule gated on it is silently off on real data while every fixture test passes.
- **Seen in**: 2026-10-16, review note gpu-power-tag GP-01 and GP-04 (#79): `power_cap_w` was 0.0 for every GPU and
  `hotspot_limit_c` was never assigned, so the GPU `power` and `thermal` tags could not fire.
- **Search**: fields of `Inventory`, `GpuInfo`, `DiskInfo`, `NetInfo` and the `*Signals` structs that the mapper sets to
  a constant or leaves to `Default` (`..GpuSignals::default()`, literal `0.0`, `false`, `None` in `mapper.rs`), compared
  with their doc comments and analytics.md §3.1. Kept (listed as not collected): `pagefile: false`,
  `rated_bytes_per_s`,
  `observed_p999_bytes_per_s`, `power_throttle`, `thermal_throttle`, `gpu_committed_bytes`; `vm_commit_bytes` and
  `vm_working_set_bytes` (filled later from the `vmmem` rows); `ram_bytes: 0` (read only by `vm_at_cap` without
  `vm_cap_bytes`, which the live path always sets; a latent instance if that changes).
- **Prevention**: an input that a rule reads either has a live-path test through `Mapper` with stored series and
  facts, or is listed as not collected in analytics.md §3.1 and in the mapper's doc comment; a doc comment never
  promises a value the live path does not write.
- **Regression test**: `perfy-analyze` `the_live_path_tags_a_gpu_at_its_power_or_hotspot_limit` (`mapper_tests.rs`).
- **Instances**:
  - 2026-10-16: the GPU board power cap and hotspot limit (#79).

### BC-2630 A vendor or device writer that only review keeps from being called

- **Class**: the hardware-safety rule (DEC-107, AGENTS.md §6: Perfy writes nothing to a device beyond what reading
  needs) rests on review alone where the code holds a writer entry point next to the readers it calls: a vtable whose
  writer slots sit beside the getters, an SDK class with setters, a DLL whose exports a literal name resolves, a
  device-control call that takes any code. An edit that calls the writer compiles and passes every test.
- **Seen in**: N4-GPUCAP-07 (2026-10-31, independent review of #79): `perfy-gpu-amd` holds
  `IADLXManualPowerTuningVtbl` (`SetPowerLimit`, `SetTDCLimit` next to the getters) and
  `IADLXGPUTuningServicesVtbl` with `ResetToFactory`; no test kept them unused (the cooler path had one, SG5-06).
- **Search**: each vendor FFI crate and device-control path: `rg -n "\)\(" crates/perfy-gpu-amd`, `rg -n "c\"ADL"
  crates`, `rg -n "\"nvml|proc_address" crates/perfy-gpu-nvidia/src`, `rg -n "(->|\.)[A-Z][A-Za-z]*\("
  crates/perfy-broker/shim/rm_shim.cpp`, `rg -n "DeviceIoControl\(" crates`, and PawnIO calls.
- **Prevention**: every place that can reach a vendor or device writer has a default-tier test that lists the entry
  points its production code names and fails on one outside an allow-list of readers, and on a listed one no longer
  used, so a new entry point needs a deliberate change of the list and its review.
- **Regression test**: `perfy-gpu-amd` `vendor_calls_tests::only_the_listed_adlx_and_adl_getters_are_called` and
  `the_scan_sees_every_form_of_a_writer_call`; `perfy-broker`
  `rmsdk::tests::the_shim_calls_only_the_listed_sdk_readers`;
  `perfy-gpu-nvidia` `ffi::tests::only_the_names_of_the_symbol_table_are_resolved`; `perfy-win`
  `device::tests::device_io_control_is_reached_only_through_the_allow_list`. Each fails when a writer call is added.
- **Instances**:
  - 2026-11-01: the ADLX tuning and metric slots and ADL exports (N4-GPUCAP-07), the Ryzen Master shim, the NVML
    names, `DeviceIoControl`.

### BC-2631 A metric lost until the next reopen because one read at open failed

- **Class**: a source declares a metric only from what one read at open returned, so one transient failure at open
  removes it until the next reopen although every later read would give it; or a value is produced only through a
  read it does not need, so that read's failure removes it too (AGENTS.md §15).
- **Seen in**: N4-GPUCAP-02 (2026-10-31, independent review of #79): the agent's GPU source declared the board power
  limit and the hotspot limit only from the ADLX tuning read at open; one failed `Monitor::power_limits` removed both
  until the next reopen.
- **Search**: `rg -n "fn declare|fn add_|unsupported.push|Unsupported \{" crates/perfy-agent/src` (the declarations a
  source builds at open and the read each value comes from). Kept: the ADLX `IsSupported*` flags, an ADL open refusal.
  Open: `add_adl` after a failed ADL GPU list at open (`Transient`: memory activity stays unsupported until reopen) and
  the NVIDIA trial reads at `nvidia.rs` `declare`; a retry is a change of the ADL and NVIDIA paths.
- **Prevention**: a source derives each optional value from the input it needs only, and declares a metric when it
  first becomes known (`declare_known_caps`), not only at open; the new declaration is sent before the values that
  use it.
- **Regression test**: `perfy-agent` `gpu::tests`:
  `a_failed_or_garbage_power_limit_re_read_never_sends_a_stale_or_wrong_cap`,
  `the_power_and_hotspot_limits_are_declared_and_sent`, `a_power_limit_first_known_at_a_re_read_is_declared_then_sent`;
  `gpus::tests::a_vendor_declaration_that_changes_is_sent_again_before_its_samples`.
- **Instances**:
  - 2026-11-01: the GPU power and hotspot limits (N4-GPUCAP-02); the ADL memory activity and NVIDIA trial reads at
    open (open).

### BC-2640 The first device of a kind taken for the one in use

- **Class**: with two or more devices of one kind (two discrete GPUs, two disks, two network adapters), a rule takes
  the first one in entity or inventory order for the device the workload uses, so the evidence of the device in use
  (its frame times, the model's memory) is credited to another device.
- **Seen in**: PG-06 (platform gaps, 2026-11-01): `Inventory::dgpu` (first discrete GPU in entity order; `gpu/<PnP
  instance id>` sorts `VEN_1002` before `VEN_10DE` whichever card renders) received PresentMon's GPU busy, the HAGS
  bias, the coverage terms, the frame verdict's exclusions and the GAME-LOWFPS load test; the AI rule looked for the
  top VRAM holder on that card only.
- **Search**: `rg -n "dgpu\(\)|position\(\|g\| g\.kind|\.first\(\)" crates/perfy-analyze/src crates/perfy-collector/src
  crates/perfy/src --glob '!*tests*'`, then each use against the device the rule is about: a frame-related use takes the
  render GPU (`Inventory::render_gpu`), a model-related use the card the model is on (`AiState::model_gpu`), a rule over
  every device looks at each one, and a value summed over adapters may keep the first card.
- **Prevention**: "the dGPU" of a frame-related rule is the second's render GPU (`ScoreContext::render_gpu`, once per
  second); the MEM_BW offload rule and the COMMIT and MEM_BW causes read `ScoreContext::model_gpu`; `Inventory::dgpu`
  stays only as their fallback and where the value is the same on any card.
- **Regression test**: `tests/fixtures.rs` `f22_the_game_on_the_second_discrete_gpu_is_credited_to_it` and
  `f22b_a_model_on_the_second_discrete_gpu_is_ai_by_its_memory`, `tests/properties.rs`
  `the_render_gpu_is_a_discrete_adapter_in_range_or_none`; F1-F21 unchanged.
- **Instances**:
  - PG-06 2026-11-01 (`CLASSIFIER_VERSION` 8): `score.rs`, `pipeline.rs` and `workload.rs` uses. Kept: `workload.rs`
    VR, `game_target`, `ai_process` (per-process engine use), `ai.rs`, `tags.rs`. Open: the advice's
    `Ctx::discrete_gpu` (`advice/workload_rules.rs`) should take the card the rollups name as limited on two discrete
    cards; open (N4-ANL-11): `rules::gpu_vendor` with two discrete cards of different vendors (no wrong text found,
    every upscaling step names FSR); the window's `primary_gpu` is another crate's.

### BC-2641 A summary that counts one set of records and dates it with another

- **Class**: a summary line puts a count of one set of records (the sessions) next to the days or the date range of
  another (every day with a labelled second), so it reads as if the counted records spread over days they did not run
  on; fixing one such line alone makes it disagree with the other lines that state the same days (BC-322).
- **Seen in**: live audit of 0.1.448 (LE-27, 2026-11-01): Advice's data period said "47 min of local AI use in 14
  sessions on 8 days, 2026-10-06 to 2026-10-31" while the 14 sessions were all on 2026-10-16
  (`advice/workload_history.rs` `data_period`).
- **Search**: `rg -n "sessions?, .* on |sessions on|\"session\", \"sessions\"|time_of\(|days\.len\(\)|first.*last|from
  .* to " crates/perfy-analyze/src crates/perfy-collector/src crates/perfy/src --glob '!*tests*'` (texts and fields that
  count records and give days or a range): do the count and the days come from the same records, and do the other lines
  of the same item state the same days? Kept, each one fact of one set: the cross-workload data period, the trend lines,
  the recurrence counts, the collector's inputs line.
- **Prevention**: one rule for a workload's days: the days its sessions ran on (`workload_history::session_days`, a
  session over midnight counts both days), the labelled days only without a stored session. `Agg::on_session_days`
  applies it to the aggregate the rules and the section read, `data_period` to the evidence line; an aggregate
  without the stress-tool seconds keeps only the session days with seconds left (`Agg::on_clean_session_days`,
  N4-ANL-04), or the days with seconds left when no session day has any (N4-DSR-D-04). `words::problems` reports
  "over 0 days" in every advice text.
- **Regression test**: `workload_history::tests::the_data_period_counts_the_days_of_the_sessions`,
  `workload_rules::tests::a_section_s_days_are_the_days_of_its_sessions`,
  `an_item_s_share_and_its_data_period_name_the_same_days` and
  `the_commit_item_counts_the_days_its_data_period_names` (X.commit counts the days of the whole use since
  DEC-213).
- **Instances**:
  - LE-27 2026-11-01: the data period of every workload item, `WorkloadSection::days` (advice text, Advice page,
    report) and the "over N days" of the shares (`words::time_of`).
  - N4-ANL-04 2026-11-01: cross-workload items took days from every session though their time excludes stress-tool
    seconds (fixed: `on_clean_session_days`); test
    `workload_rules::tests::a_day_of_stress_tool_sessions_only_is_no_day_of_the_cross_items`.
  - N4-DSR-D-04 2026-11-01: `on_clean_session_days` could be empty ("over 0 days") when every session ran a stress
    tool (fixed: days with seconds left stay; `words::problems` check). Tests: `workload_rules::tests`
    `the_cross_items_keep_the_clean_days_when_no_session_day_has_clean_seconds`,
    `words::tests::a_time_over_no_day_is_found_and_a_count_of_no_day_passes`.

### BC-2642 A lookup that scans the whole history, made once per entry of that history

- **Class**: a check walks a history (change events, sessions, days) and, for each entry, looks a value up by scanning
  every entry again, so its run time grows with the square of the history; a key that flaps makes a long history out
  of a short time.
- **Seen in**: review N4-ANL-05 (2026-11-01, probe P4, release build): after #85a, D3's change evidence and the D2
  stability watch rebuilt device lists per change, and `advice::devices::Family::value` scanned every event: D3 39 ms
  and 424 ms over 3 000 and 10 000 changes, the watch 158 ms and 1.51 s. The collector passes up to 400 days of change
  events (`advice_cmd::CHANGE_DAYS`) to the evaluation that runs every 10 minutes.
- **Search**: in the readers of change events of `perfy-analyze` (`advice/devices.rs`, `advice/watch.rs`, D3 and D5 in
  `advice/rules.rs`), every lookup inside a loop over the events or their times (`.iter().filter`, `.iter().find`,
  `min_by`, `latest(`). Left to the window's crate: `perfy` `glossary::event_rows` groups each event by a scan of the
  rows built so far (quadratic, not measured).
- **Prevention**: a history read more than once is indexed once (per key, sorted by time) and searched by time; a
  loop over the times looks only at the times that can matter.
- **Regression test**: `advice::watch::tests::slow_d3_and_the_stability_watch_stay_fast_over_10000_change_events`
  (slow tier, 2 s per check in a debug build).
- **Instances**:
  - N4-ANL-05 2026-11-01: `advice::devices::Family` keeps events per key, sorted, with a binary search
    (`Family::changes_at`); the watch pairs modules only at times that can start it (`starts_watch`).

### BC-2680 A rate or a work time measured over an interval that spans a sleep

- **Class**: a quantity divides by, or counts, QPC time (and so `std::time::Instant` time) across a sleep of the PC,
  while what it measures (the TSC, a process's cycles or CPU time) did not advance during the sleep: a TSC frequency
  calibrated from an anchor taken before the sleep reads too low, so every CPU time derived from it is too high; a
  work time measured on the wall clock counts the sleep as work. A Resume event that only restarts the deltas
  (BC-05) leaves such an anchor or step in place.
- **Seen in**: LE-01 (live audit of 0.1.448, 2026-11-01): `self.cpu.time` was stored 66 to 142 times too high after a
  12-day sleep (`providers/self_cost.rs`), and `frame.capture.cpu` read 0.098-0.219 logical processors in a game.
- **Search**: `rg -n "tsc\(\)|tsc_hz|cycle_time|_rdtsc" crates` (TSC calibrations and cycle-to-time conversions), `rg -n
  "get_or_insert|first_|started: Instant|origin: Instant" crates` (anchors taken once and used in a rate) and `rg -n
  "elapsed\(\)" crates` (wall-time intervals counted as work or busy time, each read for a division or a sum). Open: the
  Perfy health card's "Collector CPU ... since it started" (`crates/perfy/src/ui/pages/health.rs`, LE-21, window track).
- **Prevention**: `perfy_collect::tsc::TscClock` is the one TSC calibration of shipped code: it starts again on
  `restart()` (Resume) and at a reading whose interval disagrees with the calibrated rate by more than
  `MAX_DISAGREEMENT_S` (1 s) or whose TSC or QPC went back. A wall-time duration counted as work is capped at a bound
  no awake step reaches (`STEP_COUNTED_MAX` for `relabel_worker::Pacer::end_step`).
- **Regression test**: `perfy-collect` `tsc::tests` (`a_sleep_the_clock_was_not_told_about_restarts_the_calibration`,
  `a_calibration_made_across_a_sleep_is_dropped_at_the_next_interval`,
  `a_counter_that_goes_back_restarts_the_calibration`, `any_readings_give_no_frequency_or_a_finite_positive_one`),
  `providers::self_cost::tests::a_sleep_with_a_resume_event_keeps_the_cpu_time_per_tick` and
  `a_sleep_without_a_resume_event_keeps_the_cpu_time_per_tick`,
  `frametiming::provider::tests::the_capture_cpu_is_right_after_a_sleep_with_or_without_a_resume_event`;
  `perfy-collector` `relabel_worker::tests::a_step_that_spans_a_sleep_counts_at_most_the_step_bound`.
- **Instances**:
  - 2026-11-01: the self-cost and frame-capture TSC calibrations and the relabel pacer's step (LE-01); the health
    card's CPU share since the start (open, LE-21).

### BC-2681 State bound once at start to series that register later

- **Class**: a consumer builds its binding of series (ids to roles, resolutions, instance indexes) once from the
  series registered at start, while providers register more later (an agent's declaration, a device change, the
  broker's first samples). The later series reach the store, but the consumer drops their values for the life of the
  process, and every result built on them is silently off on real data while each fixture, which registers everything
  at once, passes.
- **Seen in**: LE-02 (live audit of 0.1.448, 2026-11-01): the online classifier's `Layout` was built by
  `analytics::prepare` at service start; the agent declares its GPU series minutes later, so no stored live label had
  the GPU `power` tag of #79 while Explain, which binds every stored series, had it.
- **Search**: `rg -n "registration\.|providers\(\)|Layout::new|prepare\(" crates` (structures built from `Registration`
  or the series of the start) and `rg -n "HashMap<SeriesId" crates` (consumers keying values by series id), checked for
  an id registered after the start (`FrameSink::register_series`). Open: the `--record` trace header lists the series of
  the start (documented, counted as `unknown_samples`; a fix needs a trace format change).
- **Prevention**: a consumer that binds series also takes the registrations after start, or reads the catalogue when
  it needs it; a test registers some series after the consumer started and checks that their values are used. A
  binding extended later never moves an index that existing state holds (`extended_layout` admits only new series of
  bound entities and devices that rank after all of their kind). The test registers the late series through the
  host's own sink (`FrameSink::register_series` of `runtime::Sink`), not through the consumer's method alone
  (N4-COL-03).
- **Regression test**: `perfy-collector`
  `analytics::tests::series_registered_after_the_start_reach_the_online_classifier`,
  `the_extended_layout_never_moves_an_instance_index`;
  `timeline::tests::a_missing_agent_tag_is_put_down_to_the_missing_readings`.
- **Instances**:
  - 2026-11-01: the online classifier's binding, resolutions and idle-gate inventory (LE-02); the trace header (open).
  - 2026-11-01: the LE-02 test called `Online::register` directly, so removing the sink's call left every test
    passing (N4-COL-03; fixed: the harness registers through `runtime::Sink`).
  - 2026-11-01: `extended_layout` named series of the start as held out with a wrong cause in the log (N4-COL-06;
    fixed: `Online::late`; `analytics::tests::a_binding_names_no_entity_of_the_start_as_held_out`).

### BC-2682 A check on the compared items computed from another population

- **Class**: a check or summary that qualifies a set of items (the units Compare compares, the sessions a line
  counts) is computed from a wider or different population (every labelled second or day of the window), so it passes
  or fails whatever the items are.
- **Seen in**: LE-05 (live audit of 0.1.448, 2026-11-01): Compare called a Gaming and a Compiling session
  "Comparable" because `compare_cmd::mix` read the label rollups of the whole windows.
- **Search**: the inputs of every "comparable" check and of every count printed next to a population
  (`rg -n "label_rollups\(|fn mix|coolant_c|sessions on|days" crates/perfy-collector/src crates/perfy-analyze/src`),
  each against the population its text names. Latent: `compare::Side::coolant_c` must be the units' mean when a
  coolant series exists. Open (LE-27): the AI history line takes its days from labelled seconds, its count from
  sessions.
- **Prevention**: a check over compared items reads the items' own records, weighted as the statistics it guards are
  (per unit for Compare's means); the test uses items of different kinds inside look-alike windows.
- **Regression test**: `perfy-collector` `compare_cmd::tests::units_of_different_workloads_are_not_comparable_
  whatever_the_window_mix`, `the_mix_of_one_workload_units_is_comparable`; `perfy-analyze`
  `compare::tests::sides_with_the_same_time_mix_and_another_unit_mix_are_not_comparable`.
- **Instances**:
  - 2026-11-01: Compare's workload mix (fixed, LE-05); the coolant mean (latent); the AI history's days (open, LE-27).
  - 2026-11-01: mix weighed seconds while means weigh units (N4-COL-02; fixed: per-unit workload shares checked too).

### BC-2683 A device-level reading filed under a process chosen by another measure

- **Class**: a reading of a whole device (the adapter's dedicated VRAM, a disk's throughput) is attributed to the
  session's "main process", chosen by another measure (largest CPU share), so a busy unrelated process is named as
  the holder of the device's load.
- **Seen in**: LE-08 (live audit of 0.1.448, 2026-11-01): the AI.vram evidence named MsMpEng.exe and xtask.exe while
  the inference server held the memory (`advice_cmd::vram_peaks`).
- **Search**: every use of a session's main process next to a device-level series
  (`rg -n "main_process\(|main_image\(|top\.iter\(\)" crates/perfy-collector/src`), and every text naming the process
  of a per-process line (`rg -n "main process" crates docs/design`, N4-DSR-G-03).
- **Prevention**: a per-process line takes the process's own series (`gpu.proc.*`, the process rows); an
  adapter-level figure is worded as the device's, with the process only as context.
- **Regression test**: `perfy-collector` `workload_cmd::tests::the_ai_vram_history_names_the_inference_process_and_
  its_own_memory`, `advice_cmd::tests::vram_peaks_are_grouped_by_the_main_process_of_each_session`.
- **Instances**:
  - 2026-11-01: the AI sessions of the VRAM history (fixed, LE-08); its GAME sessions' wording (fixed, analyze track).
  - 2026-11-01: the AI line cites the process's own memory, `gpu.proc.first.local` (integration of the LE-08 parts;
    `workload_history::tests::an_ai_line_gives_the_inference_process_own_memory`).
  - 2026-11-01: AI process chosen by local plus non-local memory hid a resident one (N4-COL-08; fixed: local memory;
    `workload_cmd::tests::the_ai_process_of_a_session_is_the_holder_with_the_most_local_memory`).
  - 2026-11-02: the Inputs line, docs, advisor.md 12.2a and ui.md 3.7 said "per main process" (fixed, N4-DSR-G-03).

### BC-2684 A source left out of the status list when it cannot start

- **Class**: a host that cannot build or start a source (factory or start call fails) logs a line and leaves the
  source out, so no status names it and readers cannot tell "no such device here" from "not reported by this service".
- **Seen in**: SIDE-01 (laptop spec, 2026-10-31): `runtime::providers` dropped failing native factories (`wlan`,
  `nvme`, `ata`, `emi`) and the hosts dropped `presentmon` when its capture did not start.
- **Search**: every start path that turns a factory or start error into a log line (`rg -n "not started" crates`).
  Left as is (decided): the broker client without the broker service (BrokerNotRunning shows in Sources).
- **Prevention**: a source that cannot start keeps a provider that reports its reason
  (`perfy_collect::provider::Unstarted`, built by `runtime::from_factories`).
- **Regression test**: `perfy-collector` `host::fault_tests::os_a_source_whose_factory_fails_has_its_reason_in_the_
  status`, `runtime::tests::a_failing_factory_leaves_its_source_with_its_reason`,
  `os_every_native_factory_reports_the_source_of_its_row`; `perfy-collect` `provider::tests::an_unstarted_source_
  reports_its_factory_error_at_every_sample`.
- **Instances**:
  - 2026-11-01: the native factories and the PresentMon capture (fixed, SIDE-01); the broker client (open, decision).
  - 2026-11-01: the console PresentMon capture lost its reason (N4-COL-07; fixed: `console_capture` returns the
    `ProviderError`). Open: an `Unstarted` source failing transiently is never retried.

### BC-2685 An undocumented identifier format read under one assumed meaning

- **Class**: a name the OS forms without documenting its parts (the PDH `Processor Information` instance `A,B`) is
  parsed under the one meaning this machine shows, so the items another meaning would name are dropped on machines
  with several processor groups or NUMA nodes.
- **Seen in**: PG-07 (platform gaps spec, 2026-11-01): `providers/cpu.rs` read `A,B` as (group, number below 64), so
  instances "0,64" to "0,127" or "1,x" had no `cpu.busy`.
- **Search**: parsers of OS instance or object names whose parts the code interprets
  (`rg -n "split_once\(','\)|parse_instance|instance" crates/perfy-collect/src/providers`).
- **Prevention**: an identifier whose meaning varies by machine is mapped by a rule chosen from the data
  (`InstanceMap::choose`), with a test per known meaning and a property test over random machines; a name that maps
  nothing is ignored, never guessed.
- **Regression test**: `perfy-collect` `providers::cpu::tests::one_node_over_two_groups_named_by_node_index_maps_
  the_second_group`, `two_nodes_in_one_group_named_by_node_index`, `the_chosen_map_recovers_the_scheme_of_the_names`,
  `garbage_instance_names_give_a_partial_map`, `any_instance_string_parses_without_a_panic`;
  `hw_cpu_layout_and_clock_ranges`.
- **Instances**:
  - 2026-11-01: the CPU provider's PDH instances (fixed, PG-07).

### BC-2686 A peak taken from the candidates a bound let through, read as the peak of all

- **Class**: a walk from the highest candidate down (a day's commit or memory peak) skips candidates a bound of reads
  left unchecked and takes the next checked one, so a lower bound, or nothing, is reported as the value; a spent
  bound then reads as "no pressure".
- **Seen in**: N4-COL-01 (2026-11-01): after BOUND-FOLLOW (dbaad73b) shared one bound of 48 block reads, a heavy store
  left D4 no reads and D4 said "the pressure does not recur" (Ok, High).
- **Search**: every walk over ranked candidates whose check can be "not checked" or "unknown"
  (`rg -n "NotChecked|not checked|candidate" crates/perfy-collector/src`). By design: candidates whose process rows
  did not read fall to the next one (L3, BC-977); H1-04's unread hours are BC-2730.
- **Prevention**: an unchecked candidate ends the walk without a value and is counted
  (`MemorySummary::peak_days_not_checked`, `MinutesRead::days_not_checked`); a rule concludes "no" only when every day
  was checked, and "yes" from checked days only as a lower bound (D4: the second-highest of two or more checked days).
- **Regression test**: `perfy-collector` `advice_cmd::tests::a_day_whose_peak_candidate_is_not_checked_gives_no_
  peak`, `one_checked_day_of_three_gives_d4_no_typical_peak`,
  `workload_cmd::tests::a_memory_peak_not_checked_for_a_stress_tool_leaves_the_need_unsized`,
  `d4_and_the_memory_need_keep_their_reads_when_the_cross_scan_could_spend_the_bound`; `perfy-analyze`
  `advice::rules::tests::d4_with_peaks_not_checked_does_not_say_that_the_pressure_does_not_recur`,
  `d4_with_one_checked_day_and_days_not_checked_gives_insufficient_evidence`.
- **Instances**:
  - 2026-11-01: D4's and H1-01's peak walks (fixed, N4-COL-01).
  - 2026-11-01: D4 took one checked day as the typical peak (N4-DSR-F-02; fixed: insufficient evidence).

### BC-2730 A block not read counted as a block without what the reader looks for

- **Class**: a reader that checks blocks of data for something (a stress tool in the process rows of an hour) counts a
  block it did not read (refused by a bound, beyond its own bound, or unreadable) as a block without that thing, so a
  conclusion (a time share, a recurrence, a purchase) rests on unchecked seconds.
- **Seen in**: N4-DSR-F-01 (delta review F, probe P1d, 2026-11-01): after N4-COL-01 (81831acd) H1-04's cross scan was
  refused the hours of a stress-test run, counted them as normal use, and X.cooling advised a cooler at High.
- **Search**: every reader whose check of a block can be "not read" and what its caller does with that block
  (`rg -n "NotChecked|not_checked|Ok\(None\)|refused|not_read" crates/perfy-collector/src crates/perfy-analyze/src`).
  Not instances: peak walks (BC-2686), L3 (BC-977), D11's drive-days beyond its bound, bounded reads of GAME.vram, AI
  and X3D placement.
- **Prevention**: the reader passes what it did not check (`CrossDay::unchecked`, `MemorySummary::
  commit_high_not_checked`); the rule takes its verdict with and without those seconds (`workload_rules::
  settle_unchecked`; D4's 60 s) and, when they differ, gives no purchase or fix: an early signal at Low, or
  insufficient evidence, naming the time and hours. A bounded reader reads in rank order.
- **Regression test**: `perfy-collector` `workload_cmd::tests::a_stress_test_in_hours_the_bound_refused_gives_no_
  cooling_purchase`, `slow_the_review_p1d_store_gives_no_cooling_purchase_from_a_stress_test` (slow),
  `hours_refused_without_lost_clock_seconds_keep_the_cooling_verdict`, `the_cross_scan_reads_its_highest_ranked_
  hours_first`, `hours_not_read_count_lost_clock_only_up_to_their_own_clock_deficit`,
  `advice_cmd::tests::high_seconds_not_checked_for_a_stress_tool_count_apart`; `perfy-analyze`
  `advice::workload_rules::tests::lost_clock_seconds_not_checked_for_a_stress_tool_give_no_cooling_purchase`,
  `memory_and_commit_seconds_not_checked_for_a_stress_tool_leave_an_early_signal`,
  `power_limit_seconds_not_checked_for_a_stress_tool_leave_an_early_signal`,
  `thermal_seconds_of_hours_read_count_from_their_labels`, `time_not_checked_without_its_hours_names_no_zero_hours`,
  `advice::rules::tests::d4_needs_its_60_s_of_pressure_from_seconds_checked_for_a_stress_tool`.
- **Instances**:
  - 2026-11-01 (N4-DSR-F-01): H1-04's cross scan and the cross items (fixed).
  - 2026-11-01 (N4-DSR-F-01 sweep): D4's 60 s of commit at 90 % could rest on unchecked hours (fixed).
  - 2026-11-01 (d2160070, N4-F01-06): marking unread hours by `thermal_limit` changed some verdicts (fail-safe, kept).
  - 2026-11-03 (N4-F01-02, PR6): read seconds counted as not checked, "in 0 hours" (fixed: `Unchecked::thermal`).
    Search: `rg -n "saturating_sub\(c\.|_read|_unread" crates/perfy-analyze/src/advice`.
  - 2026-11-03 (N4-F01R-01, Q1): an upper bound counted as lost clock gave a High cooler at 18.2 % (fixed:
    `Unchecked::lost_clock`). Left: a day without a row takes `min(thermal_limit, clock_deficit)`.

### BC-2733 Rows grouped by arrival time, and "no rows this tick" written as a zero value

- **Class**: a per-second value of a source whose rows arrive late and in bursts is computed from the rows that
  arrived during the tick, so a tick between two bursts writes a measured 0 and the next tick's counts and
  percentiles cover about two seconds.
- **Seen in**: FPS-GAP (2026-11-02, 0.1.760): a game at a 60 fps cap read `frame.fps` = 0 in single seconds;
  PresentMon's output arrives in bursts (sensors.md §8) and `frametiming/provider.rs` wrote 0 for an empty tick.
- **Search**: every provider or reducer that drains a queue, pipe or buffer filled by another thread or process per
  tick, and what it writes for an empty batch (`rg -n "mem::take|drain\(|take_before|is_empty\(\)"
  crates/perfy-collect/src crates/perfy-collector/src crates/perfy-agent/src`), and every `0.0` written for a missing
  input (`rg -n "=> out.put\([^,]*, 0\.0\)|unwrap_or\(0\.0\)"`). Open (FPSGAP-2): `frame.dropped` (I3) and the medians
  and `frame.time.p99` (I4) of a two-second tick.
- **Prevention**: a tick without rows from a bursty source writes no value (STALE) until the source is known to have
  nothing: `FrameProvider` writes 0 only from the second empty tick after frames (`HOLD_TICKS`), or after a child's
  start-up allowance (`START_HOLD_TICKS`). FPSGAP-2: group frames by present time (`Row::qpc`, bounded as in BC-124).
- **Regression test**: `perfy-collect` `frametiming::supervisor::ingest_tests`:
  `a_tick_between_two_output_bursts_of_a_steady_game_writes_no_zero_rate`, `a_two_second_stall_reads_no_value_then_
  zero`, `a_game_that_stops_presenting_reads_no_value_then_zero`, `the_start_up_allowance_is_bounded_then_reads_zero`,
  `a_restart_mid_capture_gets_the_start_up_allowance_again`, `a_held_tick_invents_no_frame_value`.
- **Instances**:
  - 2026-11-02 (FPS-GAP): I1 (0 between bursts) and I2 (0 at a child's start-up) fixed; I3, I4 open (FPSGAP-2).

### BC-2740 A sample without a value of one source erases another source's reading in a shared slot

- **Class**: two sources write the same metric on the same entity, the consumer keeps one value per (metric, entity)
  per second and takes the last sample in feed order, so a source without a value erases the other's valid reading.
- **Seen in**: PawnIO UX design study (TCTL, 2026-11-02): `cpu.tctl` comes from rmsdk and pawnio into the mapper's
  `CpuField::Tctl`; `Values::put` replaced the slot with `None` too, so a pawnio gap removed the Ryzen Master Tctl.
- **Search**: the metrics with more than one catalogued source (`docs/design/metrics.md`) against the mapper's `READS`
  and `field`, and every consumer that merges the series of one metric
  (`rg -n "series_of\(|\.all\(|filter\(\|e\| e.metric ==" crates`). Checked, no conflict: `gpu.power.board`,
  `gpu.vram.used`, `gpu.util.memory`, `disk.temp`; `gpu.util` takes the maximum (#83).
- **Prevention**: `Values::put` keeps a present value over a missing one for every field (`value.or(previous)`);
  between two present values the later one in feed order counts (no precedence is documented for `cpu.tctl`).
- **Regression test**: `perfy-analyze` `mapper::tests::a_source_without_a_value_does_not_erase_another_sources_tctl`,
  `mapper::tests::a_second_source_without_a_value_does_not_erase_a_disk_temperature`.
- **Instances**:
  - 2026-11-02 (TCTL): the mapper's `Values::put` for every field but `gpu.util` (fixed).

### BC-2400 A text that names a script or step that does not exist

- **Class**: a user-facing text (an advice action, a notice, a guide) names a script, step or command as if it
  existed, after the plan for it changed, so the user looks for something that is not there.
- **Seen in**: SG6 preparation (SG6D-F04, 2026-10-16): D1's action named prepare-bios-update.ps1, never written and
  dropped from V1 by DEC-148 item 1.
- **Search**: every `*.ps1` name in the sources of the shipped crates against `git ls-files`; advisor.md, conventions.md
  and gate-checklists.md for the same names.
- **Prevention**: a text names only a script that the repository holds; the test below fails on a `.ps1` name in a
  shipped crate's sources that no tracked script has.
- **Regression test**: `perfy-analyze` `advice::rules::tests::every_script_a_shipped_text_names_exists`.
- **Instances**:
  - 2026-10-16: D1's BitLocker action (fixed, SG6D-F04).

### BC-2401 An access check run as a privileged account taken for a standard account's

- **Class**: a check that opens an object to learn whether it is exposed to non-administrators runs as an account the
  object's DACL always admits (for PawnIO, `D:P(A;;GA;;;SY)(A;;GA;;;BA)`: SYSTEM, or the Administrators group
  enabled), and reports the open as an exposure: a false alarm and an exit code that blocks a step. An elevated token
  without the Administrators group is refused, so its open still answers (N3-SG5R-01).
- **Seen in**: SG5-F08 (2026-10-05, fixed 2026-10-16): `perfy-collector doctor` run elevated printed "EXPOSED" for
  PawnIO and exited with 1.
- **Search**: `rg -n "exposure::check" crates` and the other opens that judge rights by their result, then every rule
  that decides from a token whether an account is privileged
  (`rg -n "S-1-5-32-544\"|SE_GROUP_ENABLED|\.elevated\b|is_privileged" crates xtask`). Not instances: checks that
  refuse an elevated process on purpose (agent `not_elevated`, `AgentOffer::Elevated`, `vendor::signer_path_allowed`,
  the `Trust::for_tests` seams); `S-1-5-32-544` as a DACL constant (`sddl.rs`, `secdesc.rs`, `groups.rs`, `plan.rs`).
- **Prevention**: an exposure check names the account it ran as, decides "privileged" with the one rule
  `perfy_win::token::is_privileged` (SYSTEM, or Administrators enabled and not deny-only; `TokenElevation` does not
  count), and a privileged account's open is "not checked"; an unreadable token is "not classified" (doctor, window)
  or privileged (`perfy-probe`). Two tests keep the rule one copy (N4-PRIV-05); a copy with raw flag values
  (0x4, 0x10) is not covered.
- **Regression test**: `perfy-win` `token::tests::privileged_tokens_are_system_or_enabled_administrators`,
  `os_this_process_reads_as_not_privileged`; `perfy-collector` `doctor::tests`:
  `a_privileged_doctor_does_not_open_the_device_and_reports_no_exposure`,
  `an_unreadable_token_still_opens_the_device_and_the_line_says_so`,
  `privileged_tokens_are_system_or_enabled_administrators`, `os_this_process_reads_as_not_privileged`,
  `the_classification_is_the_shared_rule_on_any_token`, `the_privileged_account_rule_has_one_copy`; `perfy`
  `ui::local::tests::a_privileged_window_does_not_open_the_device`, `ui_sensors`
  `a_privileged_window_s_pawnio_line_is_not_checked_in_both_themes`; `perfy-probe`
  `tests::an_unreadable_token_is_privileged_and_a_read_one_follows_the_rule`.
- **Instances**:
  - 2026-10-16: doctor's PawnIO line (fixed, SG5-F08).
  - 2026-10-31: the window's local facts (fixed, #94); copies in doctor and `perfy-probe` replaced (N3-SG5R-06).
  - 2026-11-01 (N4-PRIV-05): no test kept the rule one copy (fixed: the two one-copy tests).

### BC-2402 A source scanner that skips test code up to a heuristic end marker

- **Class**: a test that scans production source text for a forbidden call leaves out `#[cfg(test)]` code up to a
  marker that is not the item's own end (the next `}` at column 0, or everything after the first `#[cfg(test)]`), so
  production code after a test item is never scanned.
- **Seen in**: N3-SG5R-07 (2026-10-19): the SG4-F15 scanner `perfy-collector/tests/process_creation.rs` missed a
  `Command::new` after a one-line braced item, a `];` or `};` item or a multi-line attribute; the broker's SG3B-F09
  scanner is the same code. Earlier: SG5-F19 (2026-10-05).
- **Search**: `rg -n "cfg\(test\)\]\"" crates xtask` and `rg -n "\"[^\"]*cfg\(test" crates xtask` (a scanner matching
  the marker in a string), `rg -n "cfg\(test\)" scripts xtask`, then each test that reads Rust sources
  (`rg -n "read_to_string|include_str!\(\"[a-z_./]*\.rs\"\)" crates xtask` in test code). Whole-file and test-file
  scans, and `xtask`, are not affected.
- **Prevention**: a scanner ends the skip at the item's own end (the `}` closing its first block, or the `;` / `,` at
  its own level, with strings, characters and comments read as such); where unsure it ends early (a loud false
  positive, never a missed line). One reader per crate, `src/source_scan_tests.rs` (`without_test_items`), in
  `perfy-broker`, `perfy-agent`, `perfy` and `perfy-gpu-amd` (adds `blanked`, BC-2630); the collector's
  `tests/process_creation.rs` has its own.
- **Regression test**: `perfy-collector` `tests/process_creation.rs`: `a_test_item_is_left_out_up_to_its_own_end`,
  `a_test_match_arm_or_field_ends_at_its_comma`; `source_scan_tests::test_items_are_left_out_up_to_their_own_end` in
  `perfy-broker`, `perfy-agent`, `perfy`; `perfy-broker`
  `broker::tests::the_scanner_sees_the_production_code_after_each_test_item_form`.
- **Instances**:
  - 2026-10-19: the collector's process-creation scanner (fixed, SG4-F15, N3-SG5R-07).
  - 2026-10-19: the broker, PawnIO helper, setup, agent and window scans (fixed).

### BC-2600 A file scan that reads the content but not the path

- **Class**: a scan of committed or published files looks for a forbidden value in each file's content only, so a
  file whose name or folder carries the value (a computer name, a user name, a serial number) passes and its path is
  published with it.
- **Seen in**: N4-LIC-04 (2026-11-01, review of `cargo xtask snapshot`, 30a79e32): `leak::files_problems` (leakcheck,
  gate V1, snapshot tree check) ran `found_in` on the content only.
- **Search**: each scan over files (`rg -n "found_in|fn [a-z_]*problems" xtask/src`): what it reads of each file
  (content, path, both), whether a forbidden value can sit in a name, and whether messages that print a name print
  the value. The licence scan checks names by design.
- **Prevention**: a leak scan checks the path and the content of each file; a path holding an identifier is shown
  with the value replaced (`scrub_bytes`).
- **Regression test**: `xtask` `leak::tests::identifiers_in_a_path_are_found_and_never_shown`.
- **Instances**:
  - 2026-11-01: `leak::files_problems` (fixed).

### BC-2610 A process created while handles are inheritable inherits them

- **Class**: a process is created with `bInheritHandles` TRUE and no `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` (every
  `std::process::Command` does so) while its creator holds an inheritable handle not meant for that child (a helper's
  pipe end created on another thread, or a handle the creator inherited). The child holds it for life: a pipe reader
  never sees end of stream (the collector's `stop_child` would hang, SG4-F15) and the creator's files stay open.
- **Seen in**: SG3B-F09 (2026-10-04, broker helper pipes) and SG4-F15 (2026-10-05, collector PresentMon child); both
  added the scans of BC-2402. Recorded as a class 2026-10-31 (#97; N3-SG5R-11).
- **Search**: process creation, `rg -n "CreateProcess|ShellExecute|WinExec|CreateUserProcess" crates xtask`,
  `rg -n "_wsystem|_w?popen|_w?spawn|_w?exec" crates xtask`,
  `rg -n "process::Command|Command::new\(|Command as |use std::process::\{" crates xtask tests` and
  `rg -n "helper::spawn|spawn_in\(|spawn_piped\(|spawn_with_output\(|start_program\(" crates`; inheritable handles,
  `rg -n "bInheritHandle|DuplicateHandle|SetHandleInformation|HANDLE_FLAG_INHERIT" crates xtask`,
  `rg -n "CreatePipe|CreateNamedPipe|security_attributes" crates xtask` and
  `rg -n "OpenProcess\(|OpenThread\(|Open(Mutex|Event|Semaphore|FileMapping|JobObject|WaitableTimer)W\(" crates`
  (the inherit argument must be 0); scripts, `rg -n "UseShellExecute|Start-Process" scripts`. For each creation with
  `bInheritHandles` TRUE outside tests, ask which handles can be inheritable in its creator then. Standing: the one
  `CreateProcessW` is `perfy-win` `helper::spawn_inner`; `perfy run` and the agent's `start_worker` use
  `std::process::Command` by design; `helper::inheritable_pipe` is the only code making handles inheritable.
- **Prevention**: a process that makes handles inheritable creates every process through `perfy_win::helper`, whose
  `CreateProcessW` inherits exactly its handle list; the collector and broker are held to it by their scans (BC-2402)
  sharing `perfy-collector/tests/support/process_scan.rs` (N4-PRIV-01). Where nothing must be inherited use
  `helper::spawn`, `spawn_in` or `start_program` (`bInheritHandles` FALSE). `std::process::Command` only for a child
  meant to get the creator's standard handles (`perfy run`, the agent supervisor). All four shipped binaries are
  scanned over their code and linked first-party crates (N4-PRIV-02). Pipes and other objects are non-inheritable
  (`SecurityDescriptor::attributes`, null, 0); `HANDLE_FLAG_INHERIT` only on the child's end, by `inheritable_pipe`.
- **Regression test**: `perfy-collector` `tests/process_creation.rs`:
  `the_collector_creates_no_process_but_the_presentmon_child`, `perfy_win_creates_processes_only_in_its_helper_module`,
  `listed_and_renamed_imports_are_found_under_their_rule`, `a_module_tree_follows_the_mod_declarations`,
  `inheritable_handles_and_helper_paths_are_found`; `perfy-broker`
  `broker::tests::the_broker_creates_processes_only_through_the_piped_helper_spawn`,
  `each_form_of_another_creation_is_found`; `perfy_setup` `tests::sources_use_no_forbidden_api`; `perfy-win`
  `helper::tests`: `only_the_listed_pipe_ends_are_inherited`, `a_pipe_end_the_parent_keeps_is_never_inheritable`,
  `every_pipe_end_is_closed_on_every_path`, `a_started_program_inherits_nothing_where_std_command_inherits_the_pipe`;
  `perfy` `ui::local::tests::the_window_starts_programs_without_inheritance`, `each_form_of_a_creation_is_found`;
  `perfy-agent` `supervisor::tests::the_agent_creates_only_its_worker_and_makes_no_handle_inheritable`,
  `each_form_of_a_creation_or_an_inheritable_handle_is_found`.
- **Instances**:
  - 2026-10-04/05: SG3B-F09 and SG4-F15, the hazard without an instance (scans added).
  - 2026-10-31: the window started the agent and Explorer through `std::process::Command` (fixed, #97:
    `helper::start_program`).
  - 2026-11-01 (N4-PRIV-01): the broker's per-line scan missed list imports, renamed names and `pawnio.rs` (fixed).
  - 2026-11-01 (N4-PRIV-02): the window's and agent's scans had the same gaps and skipped the GPU crates (fixed).
  - 2026-11-01 (#97 open item): `inheritable_pipe` made both ends inheritable (fixed: only the child's end).

### BC-2620 An undo that sets a fixed state instead of the state recorded before the change

- **Class**: a revert, disable, restore or cleanup step puts a setting back to a fixed value (the opposite of its own
  change, or the Windows default) instead of the value its step found before the change, so a machine where the
  value differed before (a log already enabled, an account outside a group, a folder that existed) is changed.
- **Seen in**: N3-F07R-03 (2026-10-19): `dns-log-disable` ran `wevtutil sl ... /e:false` whatever `dns-log-enable`
  found; step 96 (2026-10-31, 6031a270): `dd2-user-log-users-revert` added the reader to Performance Log Users
  (S-1-5-32-559) even if never a member (TM-64).
- **Search**: every revert, disable, restore, remove, undo and cleanup step under `scripts/admin`
  (`rg -n -i "revert|restore|disable|undo|cleanup|Remove-Perfy|Clear-Perfy" scripts/admin`) and the state changes of
  BC-145's search (`rg -n "Stop-Service|\.Start\(\)|SetValue\(|DeleteValue\(|SetAccessControl|Set-PerfyGroupMember|
  Set-PerfyUserLogUsersMember|Invoke-PerfyWevtutil|dism|Move-PerfyQuarantine" scripts/admin`): find where the state
  before is recorded and check the undo restores exactly that record. Then the documents that tell the user how to
  undo a step (`rg -n -i "disable it again|to undo|to revert|add.* back" docs`).
- **Prevention**: the step records the state it finds, before the change, in an admin-only marker
  (`Save-PerfyAdminStateMarker`: `C:\ProgramData\PerfyAdmin-state`, atomic, owner Administrators, protected DACL); the
  undo reads it (`Read-PerfyAdminStateMarker`), undoes exactly its step's change, removes the marker once the state
  reads back as recorded, and with a missing, planted or invalid marker changes nothing and fails. BC-145 covers the
  in-run `finally`.
- **Regression test**: `scripts/admin/tests/Dd2Membership.Tests.ps1` (both shells): a reader outside the group stays
  outside after the revert; a member is added back; a missing or planted marker changes nothing; `PerfyAdmin.Tests.ps1`:
  the marker helpers and DNS log restore; `ProbeBatch.Tests.ps1`, `MsiStep.Tests.ps1`: see the instances.
- **Instances**:
  - N3-F07R-03 2026-10-19: `dns-log-disable` (fixed in 8203e527).
  - 96 2026-10-31: `dd2-user-log-users-revert` (fixed: marker `dd2-log-users-<SID>.json`; no marker, no change).
  - 96 2026-10-31: probe-folder cleanups did not restore a quarantined `ProgramData\Perfy` (fixed:
    `Get-PerfyQuarantineRestoreAction`; `ProbeBatch.Tests.ps1`).
  - 96 2026-10-31: `sandbox-feature-enable`'s undo disabled the feature whatever it found (fixed: `sandbox.undo`,
    `Get-PerfySandboxUndo`; `MsiStep.Tests.ps1`).

### BC-2621 A limit or failure of one item that ends a loop over independent items

- **Class**: a cleanup or copy loop over independent items (case folders, staging folders, accounts) stops at the
  first item that reaches a limit (`break`) or throws, so later items are left as they were and a rerun stops at the
  same item.
- **Seen in**: N4-PS-06 (review N4, 2026-11-01): the 64 MiB results cap of `std-account-remove` was counted across
  case folders and `break` ended the loop, so later folders were neither copied nor deleted.
- **Search**: `rg -n "\bbreak\b" scripts/admin scripts/dev` and every `foreach` of a cleanup, copy or removal whose body
  can throw; does one item's limit or error leave the others untouched? Other `break`s in `scripts/admin` end waits.
- **Prevention**: limits are per item; a failing item is recorded (and kept when what failed protects it) and the loop
  goes on; the step fails once at the end naming every item.
- **Regression test**: `scripts/admin/tests/MsiStep.Tests.ps1` (both shells): 64 MiB and one byte in the first of two
  case folders; `PerfyAdmin.Tests.ps1` (a folder held open is left, the next removed); `ElevatedSeams.Tests.ps1`
  (`-OwnerSid` refused while elevated); `StepScripts.Tests.ps1` (cleaning steps pass `-Result`).
- **Instances**:
  - N4-PS-06 2026-11-01: `Remove-PerfyStandardTestAccount` (fixed: per-folder cap, loop goes on).
  - 2026-11-01: `Remove-PerfyOldStaging` stopped at the first unremovable folder (follow-up, fixed under W2S-F05).
  - W2S-F05 2026-11-03: an unremovable folder failed later staged runs (fixed: `try` per folder, `staging-cleanup`
    step outside the exit code, seam `-OwnerSid`).

### BC-2622 A test seam that replaces a listing but not the action taken on its entries

- **Class**: a test seam supplies the list of objects a function acts on (accounts, process IDs) while the action
  itself (a deletion, a kill) stays the real call, so a test acts on the host with whatever the list names, and an
  assertion about the outcome is forced by the seam instead of measured.
- **Seen in**: N4-PS-11, N4-PS-04 (review N4, 2026-11-01): `Stop-PerfyAccountProcess -Processes` called the real
  `Stop-Process -Id` on the seam's IDs and returned 0; the `-Accounts` seam of `Remove-PerfyStandardTestAccount` led
  to a real ADSI deletion.
- **Search**: in `scripts/admin/PerfyAdmin.psm1`, every parameter a test passes in place of a production read
  (`Assert-PerfyNoTestSeam` names, `-TestSeam`, `-List`, `-Accounts`, `-Processes`, `-Products`): does the function
  then change or end the named objects through a real call, and is its result read back?
- **Prevention**: a step's OS calls sit in one table (`$script:StandardCommand`, `$script:GroupCommand`) and a test
  replaces reads and actions together through `-TestSeam`, refused in an elevated session; the outcome is read back
  through the same calls. A seam that keeps a real action lists only the test's own objects or unused IDs (3, 7, 11).
- **Regression test**: `scripts/admin/tests/MsiStep.Tests.ps1` (both shells): the removal through a fake SAM, process
  table and profile list records the order of every call.
- **Instances**:
  - N4-PS-11, N4-PS-04 2026-11-01: `Stop-PerfyAccountProcess -Processes`, `Remove-PerfyStandardTestAccount -Accounts
    -Processes` (fixed: `-TestSeam` replaces lists and actions together).
  - N4-PS-03 2026-11-01: the account calls of `New-PerfyStandardTestAccount` join `$script:StandardCommand`.

### BC-2623 A local variable that reuses a parameter's name

- **Class**: a function assigns a local variable whose name differs from one of its parameters only by case
  (`$admin` and `-Admin`); PowerShell names ignore case, so the assignment replaces the parameter's value.
- **Seen in**: track N4 fixes (2026-11-01): `New-PerfyStandardTestAccount` stored a membership in `$admin`, replacing
  `-Admin` (`BA`), so the case folder's SDDL was invalid and `New-PerfyProtectedFolder` refused it.
- **Search**: an AST scan of every function in the tracked scripts for an assignment to a variable whose name equals a
  parameter's, case-insensitively (a parser walk over `FunctionDefinitionAst` parameters and `AssignmentStatementAst`
  targets); a hit in another case is reviewed, one in the same case is a deliberate default or normalisation.
- **Prevention**: a local variable never reuses a parameter's name in any case; code meaning to replace a parameter's
  value assigns it under its own spelling.
- **Regression test**: `scripts/admin/tests/MsiStep.Tests.ps1` (both shells): creation through `-TestSeam` with every
  check passing returns the password and a genuine case folder.
- **Instances**:
  - 2026-11-01: `New-PerfyStandardTestAccount` `$admin` (fixed: `$inAdministrators`).

### BC-2650 A status added to a helper's start sequence exceeds the supervisor's status burst

- **Class**: a helper sends its start's statuses back to back and the supervisor charges each to the run's
  `StatusBucket` (4 a second, burst 4); a status added to the start passes the burst, so an honest start ends as a
  status flood, restarts with backoff and reaches `CrashLoop`. Also when a `Resume` follows the loop's statuses closely.
- **Seen in**: N3F-F01 (2026-10-15): the PawnIO helper's `msr failed=` line made five statuses on an Intel CPU with a
  failed MSR; the helper's tests used `FakeChannel`, which has no bucket.
- **Search**: `rg -n "State::Starting|State::Running" crates/perfy-broker/src/broker` (every helper's start) and what
  precedes each `Resume`'s start (`rg -n "Command::Resume" crates/perfy-broker/src/broker`). The rmsdk helper sends 2
  statuses at start, at most one per attempt 250 ms apart: within the burst.
- **Prevention**: a helper's start sends at most `StatusBucket::BURST` statuses, load's included; more evidence goes on
  an existing line (the devices line's `!<mask>`). A start repeated by a `Resume` first waits until the bucket is full
  (`pawnio_helper::RESUME_QUIET`, derived from `StatusBucket`); a test replays the statuses with times into the real
  bucket.
- **Regression test**: `perfy-broker` `broker::pawnio_helper::tests::the_start_fits_the_supervisors_status_burst`,
  `broker::pawnio_helper::tests::a_resume_after_two_late_loop_statuses_fits_the_status_burst`,
  `broker::supervisor::pawnio_tests::the_intel_helper_start_fits_the_status_burst`.
- **Instances**:
  - 2026-11-01: the PawnIO helper's `msr failed=` line on Intel (fixed, N3F-F01: a mask on the devices line).
  - 2026-11-01: a PawnIO `Resume` after two late loop statuses (fixed, N4-BRK-03).

### BC-2651 A saved state consumed before the restore that can fail

- **Class**: code that changes a state for a step (a thread's affinity) saves the original, and its restore takes the
  saved value out (`Option::take`) before the call that can fail; after a failed restore the original is gone, the
  next step saves the changed state as the original, and the restore error discards the step's valid results.
- **Seen in**: N3B-F02, N3F-F04 (2026-10-15): `intel_msr::ThreadPinning::restore` took `saved` before
  `SetThreadGroupAffinity`; after a refusal `read_cycle` returned the error instead of its samples and the loop sent
  `Unavailable{Transient}` for the whole PawnIO helper.
- **Search**: `rg -n "fn restore|\.take\(\)" crates --glob '!*tests*'` and every save-change-restore of OS state
  (`rg -n "set_thread_affinity|pin_thread|SetThreadPriority|SetPriorityClass" crates`). Other `.take()` hits
  (`pending.take()`, `setup/jobs.rs` `restore_*`, `advice_timing.rs`) do not restore.
- **Prevention**: the original is taken once and kept until a restore succeeds (`ThreadPinning::original`, `pinned`);
  a restore error is counted and reported (bit 7 of the devices line's mask), never discarding verified results.
- **Regression test**: `perfy-broker` `intel_msr::tests`: `a_failed_restore_keeps_the_original_for_the_next_one`,
  `a_failed_restore_keeps_the_samples_and_is_counted`, `a_restore_sets_the_affinity_from_before_the_first_pin`,
  `a_restore_without_a_pin_calls_nothing`, `os_thread_pinning_restores_the_original_affinity_after_two_cycles`;
  `pawnio_helper::tests`: `a_failed_affinity_restore_at_the_start_is_named_on_the_devices_line`,
  `a_failed_affinity_restore_in_the_loop_leaves_every_source_running`.
- **Instances**:
  - 2026-11-01: the IntelMSR lane's thread pinning (fixed, N3B-F02, N3F-F04).

### BC-2652 A model-specific register read on models it was not checked for

- **Class**: a hardware read whose register or field is defined per CPU or chip model is gated by the vendor (or by
  nothing), so it runs on models and guests that may not implement it: a value with another meaning, or a driver fault.
- **Seen in**: N3B-F04 (2026-10-15): the IntelMSR lane read `IA32_PERF_STATUS` (0x198) on every `GenuineIntel` model,
  while 0x1A2, 0x606, 0x610 and 0x64F were read on listed models only.
- **Search**: every register the broker reads per CPU or chip model: `rg -n "fn msrs_for|fn model_listed|ccd_offset|
  fn detect_cpu|fn detect_superio|fn smbus_ready|is_spd5118" crates/perfy-broker/src crates/perfy-model/src`.
- **Prevention**: a model-specific register is read only on the models of a checked list, or behind the CPUID bit that
  documents it (an unlisted model reads 0x19C and 0x1B1); a part with nothing to read is a state with its reason.
- **Regression test**: `perfy-broker` `intel_msr::tests::an_unlisted_model_reads_the_architectural_thermal_msrs_only`,
  `the_model_list_chooses_the_msrs`, `a_model_without_an_msr_to_read_has_no_lane_device`,
  `pawnio_helper::tests::an_unlisted_model_without_a_thermal_sensor_makes_no_msr_call`.
- **Instances**:
  - 2026-11-01: 0x198 on Intel models outside the list (fixed, N3B-F04).

### BC-2653 A vendor's hardware module loaded, or its bus waited for, on a CPU it does not serve

- **Class**: a privileged helper loads a hardware module, or waits for a bus mutex every period, on every CPU vendor
  although the module and bus serve one vendor's chipset; its initialisation touches another vendor's device, a load
  failure ends the helper for the sources that do apply, and the wait contends with other tools.
- **Seen in**: N3B-F03 (2026-10-15): `Module::serves` admitted SmbusPIIX4 (reads PCI 00:14.0, an xHCI controller on
  Intel) on every vendor, and a non-AMD CPU bus waited for `Global\Access_PCI` every second.
- **Search**: `rg -n "fn serves|fn served|modules_to_load|with_bus|with_bus_retried" crates/perfy-broker/src`, then each
  module load and bus cycle against the vendor and family it serves. A vendor-only selection also missed AMDFamily17 on
  AMD families outside 17h-1Ah (N4-BRK-02).
- **Prevention**: a module serves a vendor (`Module::serves`) and a bus is waited for only when its module serves the
  CPU (`Devices::served`); modules to load are chosen by the same predicate (`modules_to_load`), so a load and its bus
  cannot disagree; an unserved bus's device is absent with the reason.
- **Regression test**: `perfy-broker` `pawnio_helper::tests::an_intel_run_waits_for_no_pci_or_smbus_mutex`,
  `an_intel_board_without_the_amd_modules_never_calls_them`,
  `buses_whose_module_does_not_serve_the_cpu_are_never_waited_for`, `the_cpu_bus_reads_smn_on_amd_only`,
  `os_the_real_cpu_identity_chooses_the_lane_and_the_modules`, `amd_family17_loads_only_where_the_helper_reads_smn`;
  `pins::tests::intel_msr_is_not_pinned_and_serves_intel_only`.
- **Instances**:
  - 2026-11-01: SmbusPIIX4 and the PCI and SMBus waits on Intel and Hygon CPUs (fixed, N3B-F03).
  - 2026-11-01: AMDFamily17 under `Global\Access_PCI` on AMD families outside 17h-1Ah (fixed, N4-BRK-02).

### BC-2660 An adapter-type bit left unchecked: a device that is not a GPU passes the GPU filter

- **Class**: a filter that decides from a device's type bits whether it is a GPU tests only the bits it knew when
  written, so a device class defined later (a compute-only MCDM adapter, an NPU) that also sets an accepted bit
  (`RenderSupported`) passes it and becomes a GPU in every path built on the filter.
- **Seen in**: NPU-EXCLUDE (2026-11-01): `perfy_win::d3dkmt::is_hardware_render` named bits 0 to 6 of the header's 0
  to 13 (*inferred*: no NPU here).
- **Search**: `rg -n "is_hardware_render|adapter_type\(\)|adapter_type::|RENDER_SUPPORTED" crates`. Its five callers
  (`providers::gpu::inventory`, the agent's GPU list, `perfy-gpu-amd` `dump.rs`, the probe twice) change with it;
  `inventory_platform::gpu_kind` runs after the filter.
- **Prevention**: `d3dkmt::classify` is the one place that reads the deciding bits; it names every header bit
  (`adapter_type::KNOWN`) and checks excluding bits before `RenderSupported`; `is_hardware_render` is `classify(flags)
  == AdapterClass::Gpu`. In the collector `providers::gpu::place` is the one placement (GPU, compute-only, ignored;
  a compute-only PCI display controller with RenderSupported stays a GPU) and PDH sources ignore
  `Inventory::non_gpu_luids`.
- **Regression test**: `perfy-win` `d3dkmt::tests::a_compute_only_adapter_is_not_a_hardware_render_gpu`,
  `filter_drops_software_and_indirect_display_adapters`, `classify_follows_the_header_bits`,
  `os_every_adapter_has_a_class`, `hw_this_desktop_has_its_amd_gpus_and_no_compute_adapter`; `perfy-collect`
  `providers::gpu::place_tests::*` (`an_mcdm_display_class_gpu_stays_a_gpu`) and
  `providers::process_gpu::tests::a_compute_only_adapter_adds_nothing_to_a_process`.
- **Instances**:
  - 2026-11-01: `is_hardware_render` accepted compute-only adapters (fixed, NPU-EXCLUDE).

### BC-2661 A local-time conversion that ignores "Adjust for daylight saving time automatically"

- **Class**: a conversion from UTC to local time takes the zone by key name (`TimeZoneKeyName`, or Windows calls that
  look the zone up in the registry) and applies the zone's daylight time, while the user turned the setting off and
  Windows' clock stays on the base bias, so shown times are an hour ahead of that clock during daylight time.
- **Seen in**: N4-WIN-01 (2026-11-01): with `DynamicDaylightTimeDisabled` set, `GetTimeZoneInformationForYear` and
  `SystemTimeToTzSpecificLocalTimeEx` keep the registry daylight rules (measured, build 26300). That the setting
  writes the flag and zeroes the dates is *inferred*; a check with the setting off is open.
- **Search**: `rg -n "TimeZoneKeyName|GetTimeZoneInformation|SystemTimeToTzSpecificLocalTime|
  DynamicDaylightTimeDisabled|GetDynamicTimeZoneInformation|FileTimeToLocalFileTime|daylight_adjustment|ToLocalTime|
  offset_at\(" crates xtask scripts`. Standing (N4-DSR-E-02): `tz::zones` and `tz::by_key`
  (`EnumDynamicTimeZoneInformation`) have the flag clear and only tests call them
  (`rg -n "tz::zones|tz::by_key|EnumDynamicTimeZoneInformation" crates xtask`); only `tz::current` carries the
  setting, so another caller taking the clock's zone from them is an instance.
- **Prevention**: with the flag set, `perfy_win::tz` returns the zone's own fields from `rules_for_year`
  (`Zone::own_rules`) and converts with `SystemTimeToTzSpecificLocalTime`; the window drops the table's daylight rule
  when the current zone has the flag and its own fields have no daylight time.
- **Regression test**: `perfy-win` `tz::tests::os_with_daylight_adjustment_off_a_zone_keeps_its_base_bias_all_year`,
  `os_with_the_flag_set_and_the_listed_dates_both_conversions_agree_in_every_zone`; `perfy`
  `ui::tz::tests::without_daylight_time_a_zone_keeps_its_base_bias_all_year`,
  `os_the_daylight_setting_is_read_without_error`, `with_the_setting_off_and_no_own_daylight_time_the_window_keeps_
  the_base_bias`, `with_the_setting_off_and_own_daylight_time_the_table_rule_stays`,
  `with_the_setting_on_the_table_rule_stays`, `when_the_own_fields_cannot_be_read_the_table_rule_stays`.
- **Instances**:
  - 2026-11-01 (N4-WIN-01): `perfy_win::tz::rules_for_year` and `to_local_us` (fixed).
  - 2026-11-01 (N4-WIN-01): `ui::tz::TimeZone::system` (fixed; decision tests added by N4-DSR-E-01).

### BC-2662 An error code read as a benign device answer on the strength of an assumed status mapping

- **Class**: a device query turns chosen Win32 error codes into a benign answer (an empty slot, no device) because a
  comment says the driver's NTSTATUS arrives as those codes; where the mapping is wrong, an unrelated failure is read
  as the benign answer and the error is lost.
- **Seen in**: N4-WIN-03 (2026-11-01): `perfy_win::battery::is_no_battery` accepted ERROR_FILE_NOT_FOUND (2), but
  `RtlNtStatusToDosError` gives 433 for STATUS_NO_SUCH_DEVICE (measured), so a failing tag query became `Ok(None)`.
- **Search**: `rg -n "CodeKind::Win32, [0-9]|c == 2 \|\| c == 3|ERROR_FILE_NOT_FOUND|reports as|STATUS_" crates`; for
  each code set taken as benign, where the code comes from (a Win32 API itself or a driver NTSTATUS through a mapping)
  and whether that mapping is measured. Not-found codes of file, pipe, mutex and registry opens (2, 3, 123, 161) come
  from those APIs and are fine.
- **Prevention**: a code set that turns a device error into a benign answer names the status it stands for and the
  measured Win32 code, and an os_ test pins the mapping with `RtlNtStatusToDosError`.
- **Regression test**: `perfy-win` `battery::tests::only_the_no_battery_answers_of_a_tag_query_mean_an_empty_slot`,
  `os_windows_reports_the_battery_classs_no_device_status_as_error_433`.
- **Instances**:
  - 2026-11-01 (N4-WIN-03): `battery::is_no_battery` accepted ERROR_FILE_NOT_FOUND (fixed).

### BC-2670 A value read at one exact column of columns narrower than the sampling period

- **Class**: a value at a time (a cursor, a hover) is read from the one column that holds that time, while the query
  asks more columns than the series has samples, so the value reads "no data" at many positions although every second
  has a sample. The single-series counterpart of BC-1081.
- **Seen in**: LE-12 (LD-11, live audit of 0.1.448, 2026-11-01): Measurements' "At cursor" read "no data" for Load and
  Tctl on a gap-free 15-minute range (one column per pixel: a quarter of the columns empty at 1600 px, 60 % at 2 400).
- **Search**: every conversion of a time to a column and every lookup of one column by index in `crates/perfy/src/ui`
  (`rg -n "i128::from.data.px.|c.index == |binary_search_by_key.&col"`, `rg -n "nearest_value|column_at|fn reach"`,
  `rg -n "column_at\(|reach\(" crates/perfy/src/ui`). Index-comparing property tests of `cpu_view` and `history::cpu`
  are fine (same columns by construction).
- **Prevention**: a value at a time takes its column, or the nearest column with a sample within one sample period
  (median distance between neighbouring sampled columns, at most 64 columns, or the source's known period when slower
  than 1 s, `perfy_model::metrics::slow_period_us`); "no data" only inside a gap or farther from any sample.
- **Regression test**: `history::tests::the_value_at_the_cursor_takes_the_nearest_sample_within_its_period`,
  `history::cpu::tests::the_hover_value_takes_the_nearest_column_within_the_sample_period`, `ui_history_chart`
  `at_cursor_reads_a_value_at_every_pixel_where_the_series_has_samples_in_both_themes`,
  `history::cpu::tests::the_hover_reads_no_value_inside_a_gap`, `the_hover_reads_what_at_cursor_reads_at_every_column`,
  `history::tests::a_slow_series_without_a_gap_has_a_value_at_every_column`, `ui_history_chart`
  `a_smart_temperature_reads_a_value_between_its_samples_in_both_themes`.
- **Instances**:
  - 2026-11-01: `legend::at_cursor`, `chart::column_at`, `cpu::Strip::value_at` (fixed, LE-12).
  - 2026-11-01 (N4-UI-04): the heat strip hover read the edge sample inside a gap (fixed: gap check).
  - 2026-11-01 (N4-UI-05): `chart::reach` capped at 64 columns for slow sources (fixed: `slow_period_us`).

### BC-2671 A bitset or exact integer decoded from a value that travelled as f32

- **Class**: a stored integer whose bits matter (a tag bitset, a code, an identifier) is read back from a reply that
  carries values as `f32` (24 significant bits): above 2^24 the low bits are rounded away and the decoded value is
  wrong while it looks exact.
- **Seen in**: LE-25 (live audit of 0.1.448, 2026-11-01): `perfy export` wrote "commit_high+offload+vram_taken+?" for
  every second with a local-AI tag (bits 31 to 36).
- **Search**: every decode of a set or code from a series value in `crates/perfy/src` (`rg -n
  "Tags::from_bits|clock_reasons_text|nvme_warning_text|state_text"`) and which path each value takes. Live frames are
  `f64` (exact to 2^53); NVML clock reasons and the NVMe warning stay below 2^24; History's process id is exact
  below 2^24.
- **Prevention**: an integer whose bits matter is never decoded from `f32` beyond 2^24; take it from a reply that
  carries it exactly (for tags, the Timeline's names), replacing the float only when its own `f32` rounding equals it.
- **Regression test**: `perfy` `cli::export::tests::tags_above_the_float_precision_are_exported_exactly`.
- **Instances**:
  - 2026-11-01: `perfy export`, `label.tags` (fixed, LE-25: `export::tag_names`, `exact_tags`).

### BC-2672 An average over an interval that counts a sleep while the averaged quantity does not

- **Class**: a rate or share is a total divided by elapsed time from a clock that runs during a sleep (service
  `Instant` uptime, QPC) while the total does not grow then (CPU time): after a long sleep the average reads far too
  low.
- **Seen in**: LE-21 (live audit of 0.1.448, 2026-11-01): the health card read "Collector CPU below 0.01 % of the
  machine since it started" after a 12-day sleep. The collector-side counterpart (TSC calibrated across a sleep, LE-01)
  belongs to the collector track.
- **Search**: every division by the service's uptime or a span that includes sleep in `crates/perfy/src`
  (`rg -n "uptime_us|cpu_time_us"`); an uptime shown as a duration is fine.
- **Prevention**: an average over time is measured over awake time: two readings of one connection with short steps (a
  longer step is a sleep or stall and restarts the measurement), or a time source that stops during a sleep.
- **Regression test**: `ui_sensors_cost`
  `the_collector_cpu_share_counts_the_awake_time_of_the_connection_in_both_themes`.
- **Instances**:
  - 2026-11-01: `pages::health` collector CPU (fixed, LE-21: `Model::collector_cpu`).

### BC-2673 One state worded by each page on its own

- **Class**: a state every page meets (service not connected, reply not arrived) gets its own sentence on each page:
  four wordings for one state, a page that says nothing, and summaries counting results never computed.
- **Seen in**: LE-28 (live audit of 0.1.448, 2026-11-01, disconnected): Now showed its title only, other pages had
  three wordings, and Sensors & coverage said "0 of 8 components supported".
- **Search**: every page's text for a missing reply or connection (`rg -n "connection to the service|needs the
  service|Loading the|Waiting for" crates/perfy/src/ui/pages`).
- **Prevention**: `app::not_connected_text` gives every page's line; a summary of checks says "Not checked now" when
  nothing was checked.
- **Regression test**: `ui_shell` `every_page_says_it_needs_the_service_in_one_wording_in_both_themes`,
  `support::tests::a_summary_without_any_check_counts_nothing`, `ui_now`
  `without_a_collector_now_shows_no_waiting_lines`.
- **Instances**:
  - 2026-11-01: Now, Measurements, Bottlenecks, Sessions & events, Components, Advice, Hardware support (fixed, LE-28).

### BC-2731 A Windows-managed change of a non-driver service read as a vendor side effect

- **Class**: a side-effect detector treats a whole attribute of every service (its type) as a sign of driver
  registration, although only some bits can load kernel code; Windows changing the other bits of its own services
  triggers a permanent, administrator-only disable of the source. Sibling of BC-2512 (by whose service), here by what
  the change can do.
- **Seen in**: 0.1.760 (2026-11-02): `HKLM\SOFTWARE\Perfy\PawnioDisabled` = "UnexpectedSideEffect: ... service
  P9RdrService_<luid> changed type" (Windows' per-user Plan 9 redirector instance, SCM type 0xF0 or 0xE0, registry `Type`
  0xE0); CCD, DIMM and board sensors were off.
- **Search**: every comparison of service types or driver bits (`rg -n "kind != |kind & SERVICE|SERVICE_DRIVER|
  changed type|\"Type\"" crates/perfy-win/src crates/perfy-broker/src`) and every user of `scm::diff` and
  `svcreg::diff` (`rg -n "scm::diff|svcreg::diff" crates`). Standing: `svcreg::diff`'s `Type` value is not exempted
  (SVC-F01: a real write moves the key's last-write time). Remaining (DEC-165): a per-user service instance created at
  sign-in during a helper start still disables (unlikely; exempting it is a separate decision).
- **Prevention**: classify a change by what it can do for the guarded act (loading kernel code): a driver bit, an image
  path, a start type, a new service and a driver state change stay reactions; a bit change on a Win32-only service is
  recorded and named in the passed-check record. One predicate (`scm::is_win32_only`: a Win32 bit and nothing outside
  0x3F0, so undocumented bits fail closed, SVC-F03) for every "is this a driver" test; DEC-165.
- **Regression test**: `perfy-win` `scm::tests::a_win32_only_type_change_is_recorded_not_a_side_effect`,
  `a_type_change_with_a_driver_bit_is_a_side_effect`,
  `a_type_change_with_an_undocumented_bit_or_no_win32_bit_is_a_side_effect`,
  `a_state_change_of_a_type_that_is_not_win32_only_is_a_side_effect`,
  `a_user_service_image_path_or_start_type_change_is_a_side_effect`,
  `svcreg::tests::a_win32_only_type_value_change_is_a_side_effect`; `perfy-broker`
  `broker::effects::tests::a_win32_only_type_change_is_no_side_effect`,
  `broker::effects::tests::a_configured_type_change_disables_through_the_registry`,
  `broker::supervisor::tests::a_user_service_type_change_does_not_disable_the_source`.
- **Instances**:
  - 2026-11-02: `P9RdrService_<luid>` disabled PawnIO on 0.1.760 (fixed, 106 SVCTYPE, DEC-165; mark cleared by a staged
    re-enable step once a release carries the fix).

### BC-2750 A lasting stop shown as a per-row error

- **Class**: a source switched off until someone acts (Perfy's safety stop after a side effect, a source turned off
  in the configuration) is drawn with the states of a fault: error colour, a "source error" on every row it feeds and
  a "not read" limitation on every component, so one calm state reads as dozens of alarms and none says how to turn
  it on.
- **Seen in**: PawnIO design study (0.1.760, 2026-11-02): the broker switched PawnIO off
  (`Disabled{UnexpectedSideEffect}`); `tone::reason_tone` gave it the error colour, Now drew about 45 "source error"
  rows and the hardware report showed the safety stop as missing support.
- **Search**: every place that turns a source status into a state, tone or word
  (`rg -n "SourceStatus::|reason_tone|status_tone|status_word|expected_absence|reason_phrase" crates/perfy/src`): the
  tones (`ui::tone`), Sensors & coverage, the Hardware support card and report (`ui::support`, `cli::hwreport`), Now's
  rows and absence lines, Components and Measurements.
- **Prevention**: one classification, `tone::standing` (Reads, Off, NotHere, Passing, Fault), with an exhaustive match
  over the reason codes and the golden table `crates/perfy/tests/golden/standing.txt`; every page draws a source's state
  from it (DEC-166).
- **Regression test**: `perfy` `ui::tone::tests::every_reason_code_has_one_standing`,
  `ui::tone::tests::a_safety_stop_is_off_and_to_look_at_where_the_user_can_act`; `ui_off`
  `the_now_page_has_one_off_notice_and_no_source_error_in_both_themes`,
  `components_show_one_off_line_instead_of_dashes`;
  `support::tests::a_source_switched_off_is_one_cause_and_no_limitation`; `hwreport`
  `a_source_switched_off_reads_off_in_the_report`.
- **Instances**:
  - 2026-11-02: `tone::reason_tone` gave `UnexpectedSideEffect`, Hung and Panicked the error colour (fixed: `standing`).
  - 2026-11-02: Sensors & coverage row read "Unavailable" with the error dot (fixed: "Off", command, copy button).
  - 2026-11-02: Hardware support counted CPU, Memory and Board sensors as partial (fixed: `State::Off`,
    `LineKind::Off`).
  - 2026-11-02: Now drew a red line per card and about 45 "source error" rows (fixed: one off notice, `left_to_line`).
  - 2026-11-02: Components drew a row of dashes per PawnIO series (fixed: one weak "off" line per card).

### BC-2751 A sentence that promises a behaviour the code does not have

- **Class**: a reason sentence of the window says what Perfy does about a state (stops, retries, gives up) and the
  supervisor that owns the state does something else, so the user waits for nothing or acts on a false premise.
- **Seen in**: PawnIO design study (UX-DESIGN 1.10, 2026-11-02): `source_names::reason_sentence(CrashLoop)` said "Perfy
  stopped restarting it" while the broker's and frame-timing supervisors keep restarting at their longest backoff.
- **Search**: the window's sentences about what Perfy does next (`rg -ni "gave up|gives up|stopped (re)?trying|stopped
  restarting|no longer retr|not retried|never retried|retries it" crates/perfy/src crates/perfy-model/src
  crates/perfy-analyze/src`) against their supervisors. True as worded: Hung, Panicked, Contended, Transient,
  PartRestarting ("about every 20 minutes", `exits`).
- **Prevention**: the sentence names the retry and its pace; a test reads the supervisors' backoff constants.
- **Regression test**: `perfy` `ui::source_names::tests::the_crash_loop_sentence_says_perfy_keeps_restarting`.
- **Instances**:
  - 2026-11-02: `reason_sentence(CrashLoop)` (fixed: "Perfy restarts it about once a minute").
  - 2026-11-06 (#150): decided: 10 minutes between starts (`crash_loop_retry` in both supervisors; test reads it).

### BC-2752 A vendor's own word for a part used for another vendor's part

- **Class**: a label built from a vendor-neutral fact (the collector's group kind `p_cores` or `e_cluster`) is worded
  in one vendor's terms whatever the CPU, so an AMD part reads "P-cores", "E-cores 1", "thread", words
  cpu-support.md §7.1 forbids for AMD.
- **Seen in**: review of another track (2026-11-02): `cpu_view::CpuFacts::kind` mapped the kinds to Intel's names on
  every vendor; an AMD part with two efficiency classes (Ryzen AI 9 HX 370, cpu-support.md §5.4) read "P-cores" and
  "E-cores 1" on Now, Measurements and Sensors & coverage.
- **Search**: every place that turns a CPU fact or topology group into words
  (`rg -n "P-core|E-core|\"CCD|SMT|thread" crates/perfy/src`): `cpu_view`, `pages::sensors::inventory_groups`,
  `pages::timeline::tag_name` (`ecore_misplaced` is raised on Intel hybrid only, N3C-F08), `pages::now::strip`,
  `cpu_card`.
- **Prevention**: the vendor-specific kinds are Intel's only (`(Some("p_cores"), Vendor::Intel)`); any other vendor
  reads the neutral "Core group N" (cpu-support.md §5.4) and "faster cores" or "slower cores".
- **Regression test**: `perfy` `ui::cpu_view::tests::an_amd_part_with_two_core_types_names_neutral_core_groups`,
  `ui::pages::sensors::tests::the_core_group_kind_is_worded_by_the_vendor`.
- **Instances**:
  - 2026-11-02: `CpuFacts::kind` and the inventory row of the kind (fixed).

### BC-2710 A process created without a working folder runs in its creator's

- **Class**: a process is created without a working folder (`CreateProcessW` with null `lpCurrentDirectory`,
  `std::process::Command` without `current_dir`), so it runs in its creator's folder, chosen by whoever started the
  creator; a child with more privilege than that folder's writers then resolves relative paths and DLLs there.
- **Seen in**: N4-DSR-C-01 (delta review C, 2026-11-01): `perfy_win::helper::start_program` with `cwd` `None` gave
  Explorer the window's folder, so a window started from an elevated terminal started an elevated Explorer in a folder
  standard users can write (DLL loading there is *unverified*).
- **Search**: process creation as in BC-2610 (`rg -n "CreateProcess|process::Command|Command::new\(|Command as "
  crates xtask`, `rg -n "start_program\(|spawn_in\(|spawn_piped\(|spawn_with_output\(|helper::spawn" crates`); for each
  creation in shipped code, does it name a folder, and if not, who chose the creator's folder and does the child have
  more privilege than its writers; scripts, `rg -n "WorkingDirectory|Start-Process|ProcessStartInfo" scripts`.
- **Prevention**: `spawn_inner` requires the folder. `start_program` takes the Windows folder
  (`GetSystemWindowsDirectoryW`) or the caller's folder that holds the program, and refuses any other. A process
  created by another path with more privilege than its creator's folder writers names an admin-only folder.
- **Regression test**: `perfy-win` `helper::tests::os_a_started_program_runs_in_the_windows_folder_or_its_own`,
  `a_program_s_folder_is_the_windows_folder_or_its_own`,
  `a_piped_helper_starts_in_its_folder_with_its_arguments_environment_and_policies`.
- **Instances**:
  - 2026-11-01 (N4-DSR-C-01): `helper::start_program` without a folder, the window's Explorer start (fixed).

### BC-2711 A module read whose error does not stop it in the staged run

- **Class**: a function of `scripts/admin/PerfyAdmin.psm1` reads with a cmdlet whose errors are non-terminating
  (`Get-ChildItem`, `Get-Item`, `Get-FileHash`, `Get-Acl`, `Get-CimInstance`) and names no error action. Module
  functions do not see the entry script's `Stop` when the bootstrap runs it with the call operator
  (`xtask/src/stage.rs`), so the error is skipped and a partial or empty read passes as "no such file". The behaviour
  tests run with `-File`, where the module sees `Stop`, so they need `-ErrorAction Continue` to show it.
- **Seen in**: SG1S-F02 (2026-10-04, BC-30): CIM reads. N4-W2P-02 (2026-11-01): `Assert-PerfyElevatedTestPayload`
  skipped an unlistable subfolder and passed a payload holding `perfy-broker.exe` there.
- **Search**: `rg -n "Get-ChildItem|Get-Item |Get-FileHash|Get-Acl|Get-Cim" scripts/admin/PerfyAdmin.psm1`, a read
  without `-ErrorAction`; then the writes and counted listings (W2PR-F01): `rg -n "Copy-Item|Remove-Item|New-Item|
  New-Service" scripts/admin/PerfyAdmin.psm1` without `-ErrorAction`, and `rg -n "SilentlyContinue"
  scripts/admin/PerfyAdmin.psm1` where an empty answer counts as "nothing there" (it hides "access denied"). Standing:
  `SilentlyContinue` is fine for a single object whose `$null` is checked, or housekeeping; `Test-Path` writes no
  error; `Get-PerfyMachineState` listings are kept until a staged run shows what the elevated session lists.
- **Prevention**: every CIM and file-system read of the module names its error action, `Stop` unless a missing object
  is a valid answer ([conventions.md](conventions.md#6-powershell)); every `Copy-Item`, `Remove-Item`, `New-Item` and
  `New-Service` names `Stop`; the parser checks of `ProbeBatch.Tests.ps1` refuse the others.
- **Regression test**: `ElevatedRunner.Tests.ps1` (both shells): the payload guard with `-ErrorAction Continue` on an
  unlistable subfolder stops with `DirUnauthorizedAccessError`; `PerfyAdmin.Tests.ps1`: same for the bundle check;
  `ProbeBatch.Tests.ps1`: the parser checks; `MsiStep.Tests.ps1`: an unlistable case-folder root stops removal and
  creation, and a `Remove-Item` without `Stop` is flagged.
- **Instances**:
  - SG1S-F02 2026-10-04: seven CIM reads of the module (fixed; BC-30).
  - N4-W2P-02 2026-11-01: the payload guard, `Assert-PerfyBundle`, `Get-PerfyFileProblem` and others (28 reads fixed).
  - W2PR-F01 2026-11-02: eight writes and three case-folder root listings (fixed).
  - W2S-F04 2026-11-03: `Get-PerfyStandardFolderCandidate` read an unreadable root as missing in PowerShell 7 (fixed:
    `Get-Item -ErrorAction Stop`, only `ItemNotFoundException` is missing).

### BC-2700 A count of running workers decremented after the worker's call

- **Class**: a shared count of workers in progress (a bound on how many may wait at once) is incremented before a
  worker's call and decremented by a statement after it; a panic unwinds past that statement, the count never comes
  down, and after as many panics as the bound every later worker is refused as busy until the process restarts.
- **Seen in**: LAP-05 (2026-11-01, track w2collect): `perfy_collect::inventory::read_with_wait` decremented
  `WAITING_READS` after `tx.send(read())`, so after `MAX_WAITING_READS` (2) panics every bounded read was `TimedOut`
  (*inferred*).
- **Search**: `rg -n "fetch_add\(1" crates` and, for each count a later `fetch_sub` brings down, whether the
  decrement runs on every exit of the worker (a guard's `Drop`), panics and early returns included. Guards already
  used: broker and pipe-server connection counts (`Active`, `ActiveGuard`); lifetime counts are never decremented.
- **Prevention**: a bounded count of workers in progress is held by a guard value whose `Drop` decrements it, created
  with the increment and moved into the worker; no decrement statement after the call.
- **Regression test**: `perfy-collect` `inventory::tests::a_read_that_panics_frees_its_place_among_the_waiting_reads`.
- **Instances**:
  - 2026-11-01 (LAP-05): `inventory::read_with_wait`, now `wait_for` (fixed: the `Waiting` guard).

### BC-2701 A limit of waiting workers shared by reads of independent sources

- **Class**: a limit on how many workers may wait at once (places for reads that cannot be cancelled) is shared by
  reads of independent sources. A read that never returns keeps its place until the process ends; once a source has
  used the places, other sources' reads are refused as busy, so one stuck driver stops unrelated facts
  (AGENTS.md section 15, one failure, one source).
- **Seen in**: N4-W2C-02 (2026-11-01): LAP-05 put the battery reads under `MAX_WAITING_READS` (2); in the reviewer's
  probe two stuck battery reads made `x3d.driver` and the OEM tool probes read without a version (not seen on hardware).
- **Search**: `rg -n "fetch_add\(1|static [A-Z_]+: Atomic" crates` for counts of workers in progress that have a
  limit, and which sources share each. Current places (`inventory::Places`, one per kind of read): `FILE_READS` (2),
  `battery::BATTERY_READS` (1), `WSLCONFIG_READS` (1, R14-F01), `DRIVER_IMAGE_READS` (`MAX_WAITING_DRIVER_IMAGE_READS`
  2, two threads read it, W2S-F02), `OEM_TOOL_READS` (1).
- **Prevention**: each kind of read that can block for good has places of its own (`inventory::Places`); a read that
  finds its places taken does not start and says why (`battery.error` = "an earlier battery read is still waiting").
- **Regression test**: `perfy-collect` `inventory::battery::tests::a_stuck_battery_read_holds_only_the_battery_place`;
  `inventory::tests::a_stuck_wslconfig_read_leaves_the_driver_image_and_oem_tool_reads_working`,
  `inventory::tests::a_driver_image_read_during_another_still_reads_the_image`.
- **Instances**:
  - 2026-11-01 (N4-W2C-02): `inventory::wait_for` shared by file and battery reads (fixed).
  - 2026-11-02 (W2CR-F01): `FILE_READS` shared by `.wslconfig`, the X3D driver image and OEM tools (fixed).
  - 2026-11-03 (W2S-F02): one driver-image place for two reader threads (fixed: 2 places).

### BC-2702 A device count of 0 written when no device could be read

- **Class**: a count of devices is taken over the devices whose read succeeded and written as a fact even when every
  read failed; the 0 is the value of a PC without such a device, so a reader of the count alone takes a laptop for a
  desktop.
- **Seen in**: N4-W2C-04 (2026-11-01): two refused battery interfaces gave `battery.count` = 0 beside
  `battery.error`, where a failed listing gives no count (laptop.md R1, *not measured*).
- **Search**: every count fact of the inventory
  (`rg -n "\.count\"" crates/perfy-collect/src crates/perfy-collector/src`) and what it counts when the listing or
  a device read fails; the other `MAX_` bounds of `crates/perfy-collect/src/inventory*.rs`. Kept: `disk.count`
  counts drive numbers that open (`providers::disk::keyed_disks`); its reader (`advice_drive::hard_disk`) reads a
  missing disk as "not a hard disk".
- **Prevention**: a count of 0 is written only when every device read succeeded; with a failed read and nothing found
  the count is left out and the error fact says why; a positive count with an error beside it is a lower bound.
- **Regression test**: `perfy-collect`
  `inventory::battery::tests::no_count_is_written_when_no_system_battery_could_be_read`,
  `inventory::battery::tests::a_listing_longer_than_the_interfaces_read_is_an_incomplete_read`,
  `providers::battery::tests::a_truncated_interface_listing_is_an_incomplete_static_read`.
- **Instances**:
  - 2026-11-01 (N4-W2C-04): `inventory::battery::battery_items` (fixed).
  - 2026-11-02 (W2CR-F05): more than `MAX_BATTERIES` (8) interfaces read without an error (fixed: `read_listed`).

### BC-2703 A provider's values indexed by a list that its description has filtered

- **Class**: a provider builds `describe()` by dropping the series whose catalogue description fails
  (`filter_map(... .ok())`) but writes values by the position in the unfiltered list, so a missing catalogue row moves
  every later value into the next series and drops the last, without an error.
- **Seen in**: N4-W2C-06 (2026-11-01): `BatteryProvider` kept `described` unfiltered and `describe()` filtered (not
  reachable with the current catalogue).
- **Search**: `rg -n "filter_map\(.*metrics::desc" crates`, plus the multi-line forms (W2CR-F03)
  `rg -U -n "filter_map\([^;]*metrics::desc" crates` and `rg -n -A1 "if let Ok\(.*\) =\s*$" crates` near
  `metrics::desc`; for each filtering `describe()`, how `sample()` indexes. Kept, each guarded by a test that every
  series of its fixed list is described: `frametiming/provider.rs`, `agent_source.rs`, `self_cost.rs`,
  `disk_health.rs`.
- **Prevention**: a provider whose series list changes keeps each series with its description in one list that
  `describe()` and the writes both index; a fixed list is checked whole (`describe().len()` equals the list's length).
- **Regression test**: `perfy-collect`
  `providers::battery::tests::a_series_without_a_description_moves_no_value_into_the_next_series`;
  `frametiming_child::the_provider_writes_the_reduced_second_and_nothing_without_a_target` (a length check).
- **Instances**:
  - 2026-11-01 (N4-W2C-06): `providers::battery::BatteryProvider` (fixed).

### BC-2760 A check run on a file read again after its bytes were hashed

- **Class**: a tool reads a file, hashes or packs those bytes, then runs a further check on the file by path: check
  and hash are of two reads, so a file changed in between passes under the hash of unchecked bytes. Also when a check
  a later tool relies on runs in only one of the tools that produce the hash.
- **Seen in**: W2PR-F02 (2026-11-02): `cargo xtask hardening` ran the elevated test binary's name check from the path,
  and `cargo xtask stage` skipped the name check for a staged `perfy_elevated_tests-*.exe`.
- **Search**: every place in `xtask/src` that hashes bytes it read (`rg -n "sha256\(&" xtask/src`) and every check of
  the same file after that read. Fine: `msi.rs` (hashes from the copy, again after the lint), `icon.rs`, `licence.rs`.
- **Prevention**: a check of an executable runs on the bytes hashed or staged, and each check a staged payload relies
  on runs in `cargo xtask stage` itself. Since DEC-169 neither `hardening` nor `stage` executes a built binary
  (BC-2800):
  the name check reads the source and the staged test binary is tied to it by the record of its hardening build,
  keyed by the SHA-256 of the staged bytes.
- **Regression test**: `xtask` `hardening::tests::a_staged_elevated_test_binary_needs_the_record_of_its_build`,
  `elevnames::tests::the_name_check_record_ties_a_staged_binary_to_its_checked_build`; until DEC-169
  `a_staged_elevated_test_binary_without_a_passing_name_check_is_refused` and
  `the_name_check_starts_nothing_in_an_elevated_session` (W2S-F01).
- **Instances**:
  - 2026-11-02 (W2PR-F02): `hardening::run` and `stage` (fixed).
  - 2026-11-03 (W2S-F01): the fix started a copy under `target\` before the elevation refusal (fixed, then removed).
  - 2026-11-03 (118 NAMECHECK-XTASK, DEC-169): `name_check_of` and `stage::is_elevated` removed; nothing is run.

### BC-2800 A check that ships inside, or runs, the code it checks

- **Class**: a check of code that will run privileged lives in that code, or is performed by running it: its helpers
  and the names it looks for ship with the checked code where a test can reach them, and a tool that checks a built
  binary by executing it runs a file from a user-writable folder, possibly elevated, on whatever bytes it holds.
- **Seen in**: W2PR-F03 (2026-11-02: a second `batch_problems` took the check body's exemption; a `v9_` test read a
  name through a `user_` test), W2S-F03 (2026-11-03: a `v9_` test started its own binary with `--exact
  tests::user_...`),
  W2S-F01 and W2S-F07 (2026-11-03: `stage` and `hardening` started a copy under `target\name-check`).
- **Search**: every check of `perfy-elevated-tests` and staged payloads (`rg -n "name.check|current_exe|Command::new"
  xtask/src crates/perfy-elevated-tests`) and every check that runs a built binary
  (`rg -n "Command::new\((exe|path|&exe)" xtask/src`). Kept: the gate's `elevated test names` step runs the debug test
  binary with `--list`, non-elevated.
- **Prevention**: a check of code that runs elevated lives outside it (`xtask`), reads its source, and runs no built
  binary in `hardening` or `stage`; a staged binary is tied to the checked source by a record of its build (SHA-256,
  commit, clean inputs) and the stage step checks the committed source again (DEC-169). Inside the crate, token rules
  refuse listed forms of a child run (N118-SR-02: `current_exe` outside the planted-DLL test, process arguments, a
  test's name in a literal); unseen forms rest on the `PAWNIO_TEST_STEPS` check and the staging-folder refusal.
- **Regression test**: `xtask` `elevnames::tests::every_refused_layout_is_refused_by_its_rule`,
  `elevnames::tests::the_accepted_layouts_pass_with_their_names`,
  `elevnames::tests::the_name_check_record_ties_a_staged_binary_to_its_checked_build`,
  `hardening::tests::a_staged_elevated_test_binary_needs_the_record_of_its_build`.
- **Instances**:
  - 2026-11-03 (W2PR Q1, W2S-F01, W2S-F03, W2S-F07): the crate's name check and `hardening::name_check_of` (fixed,
    DEC-169).

### BC-2820 A missing input read as a measured zero in a conclusion that needs every input to be low

- **Class**: a classifier rule concludes from the absence of load (IDLE, "the CPU is not busy") and reads a missing
  input as `false` or 0, so a second whose inputs were not collected reads as an idle PC (analytics.md §1: a missing
  signal never counts as zero load).
- **Seen in**: LV-03 (2026-11-03, live audit of 0.1.798): under build load only `emi`, `nvme`, `power` and
  `analytics` were stored for three seconds; `pipeline::idle_gate` pushed missing inputs as `false`, so they were
  stored as IDLE with confidence 0.
- **Search**: the decisions of `crates/perfy-analyze/src/{pipeline,score,label,tags,workload,ai,signals,session,
  mapper}.rs` that read an `Option` as `false` or 0 (`rg -n "unwrap_or\(0\.0\)|unwrap_or\(false\)|map_or\(0\.0|
  map_or\(false|is_none_or|!.*is_some_and"`), keeping those whose result is a conclusion of absence. Fine: Explain
  texts, partial sums needing one of a pair, MEM without `h` (§5 lower bound), confidences, `ccd_misplaced` and AI
  phase rules (BC-1505), VRAM `host_buffers`, the tagger without a process section.
- **Prevention**: a rule that concludes from low load names the input it needs and gives no result (unlabelled, a
  dropped term) without it; Explain lists the input as missing. Fixed: a second without CPU busy time and process
  section is unlabelled unless another condition makes it ACTIVE; CPU_1T's gate term is dropped when `u` is missing.
- **Regression test**: `perfy-analyze` `tests/missing_inputs.rs`: `a_stalled_second_stores_no_label`,
  `a_long_stall_is_the_same_gap_as_dropped_seconds`, `cpu_1t_is_not_scored_without_busy_time`,
  `explain_says_a_stalled_second_has_no_label`, `a_second_without_cpu_inputs_is_labelled_when_another_input_is_active`,
  `a_second_with_processes_and_no_busy_time_is_judged`.
- **Instances**:
  - 2026-11-03 (LV-03): `pipeline::idle_gate` (via `Classifier::step_detailed`) and `score::cpu_1t` (fixed).
  - 2026-11-03 (LV-SR-01): `pipeline::judged` took the process section thinned off the
    10 s IDLE grid for a missing one (fixed;
    `missing_inputs::an_idle_pc_without_busy_time_keeps_a_label_off_the_process_grid`).
  - 2026-11-03 (LV-SR-03): an unlabelled second reset the classifier, so a 1 to 3 s stall
    dropped the CPU hysteresis (fixed: `SHORT_STALL_SECONDS`;
    `missing_inputs::a_short_stall_keeps_the_limit_of_a_build`,
    `a_long_stall_is_the_same_gap_as_dropped_seconds`).
  - 2026-11-03 (RND-SR-01): any measured input judged a second off the process grid
    (fixed: `SecondInput::processes_thinned`;
    `missing_inputs::a_stall_with_other_inputs_still_present_stays_unlabelled`).

### BC-2840 A read that did not happen reported as a finding about the thing read

- **Class**: a bounded or fallible read that did not run, did not end or failed for a reason unrelated to its target
  (a timeout, a busy pool of places, a thread that could not start, an invalid path, a drive not ready) is mapped to
  the same value as a read that found something ("present", "unreadable") or nothing ("absent"), so the fact states
  something nobody observed.
- **Seen in**: 2026-11-03, a flaky `perfy-collect`
  `inventory::oemtool::tests::each_vendor_gets_only_its_own_tools_absent_under_empty_folders` under build load:
  `oemtool::probe_file` mapped `FileRead::TimedOut` and `Refused("read thread: ...")` to `Present(None)`, so advice
  D10 read a skipped read as an installed tool (cause: BC-2841).
- **Search**: every user of `read_with_wait`, `read_file_no_follow`, `wait_for` and `Places`
  (`rg -n "read_with_wait|read_file_no_follow|wait_for\(|Places::new|FileRead::" crates`) and the value written when
  the read did not happen; then `rg -n "let Ok\(.*\) = .*open|unwrap_or\(None\)" crates/perfy-collect crates/perfy-win`
  for opens whose error becomes "absent". `present` from an SCM query (`x3d_items`, `vantage_items`) is fine.
- **Prevention**: a read that did not happen has its own value (`FileRead::NotRead(NotRead)`: `Waited::TimedOut`,
  `Busy`, `Thread`, an invalid path, a `CreateFileW` error other than not found, access denied, sharing or lock
  violation), never folded into a finding; a fact family states it through its error key (`oemtool.error` =
  `<key>: not checked, <reason>`) or a `not checked` value, which readers (D10) take as "not known".
  `std::fs` open errors go through `inventory::open_failure`.
- **Regression test**: `perfy-collect`
  `inventory::oemtool::tests::a_tool_whose_read_did_not_happen_is_not_reported_present`,
  `inventory::oemtool::tests::a_tool_path_that_is_not_a_drive_path_is_not_checked`,
  `inventory::tests::os_a_driver_image_whose_open_fails_is_not_read_rather_than_absent`,
  `inventory::tests::a_stuck_wslconfig_read_leaves_the_driver_image_and_oem_tool_reads_working`.
- **Instances**:
  - 2026-11-03: `read_with_wait`, `read_file_no_follow`, `oemtool::probe_file`, `wslconfig_value`,
    `platform::read_driver_image` (fixed).
  - 2026-11-03: `perfy-win` `display::monitors` read any EDID failure as `display.<i>.edid` = `absent` (fixed: only
    `CR_NO_SUCH_REGISTRY_KEY`; `display::tests::only_a_missing_hardware_key_reads_as_no_edid`,
    `perfy-collect` `inventory::tests::a_monitor_whose_edid_read_failed_is_not_without_an_edid`).

### BC-2841 A worker's place released after its result is delivered

- **Class**: a worker holding a place in a bounded count (BC-2700's guard) sends its result first and frees the place
  afterwards; the caller wakes and makes its next call before the worker has run its last statements, finds the place
  taken and is refused as busy although no read is in progress (one place, two sequential reads suffice).
- **Seen in**: 2026-11-03, the flaky `oemtool::tests::each_vendor_gets_only_its_own_tools_absent_under_empty_folders`:
  `inventory::wait_for` dropped its `Waiting` guard after `tx.send(read())`; `OEM_TOOL_READS` has one place, so the
  Lenovo probe was `Busy`, which BC-2840 stored as `present`.
- **Search**: every guard or flag that frees a place in a worker that also delivers a result
  (`rg -n "let _[a-z_]+ = [a-z_]+;|drop\((ends|guard|slot|waiting)" crates` and the `send(` next to it). Fine:
  `advice_refresh::read_once`, the query pool's slots (`ipc/session.rs`), the pipe servers' connection guards.
- **Prevention**: a worker frees its place before it delivers its result (`inventory::wait_for` drops the guard when
  `read` returns, before the send; a panic still frees it); the seam `inventory::wait_for_then` runs code on the
  worker after the delivery, standing for a preempted thread.
- **Regression test**: `perfy-collect` `inventory::tests::a_read_gives_its_place_back_before_its_result_arrives`.
- **Instances**:
  - 2026-11-03: `inventory::wait_for` (fixed).

### BC-2860 An admin-held state recorded before a step judged as a failure of the step

- **Class**: a staged step's checks read a state an administrator holds on purpose (a side-effect mark the broker
  wrote earlier, kept until deleted) as if the step had caused it, so a step that changed nothing about it fails
  several checks and the one action that clears it is not named.
- **Seen in**: UPGRADE-PRIOR-OFF (#124, staged `msi-upgrade-pawnio`, 2026-11-03): `PawnioDisabled` was set before the
  upgrade; `pawnio-helper-running`, `helper-mitigations-PawnioHelper` (BC-2861) and `machine-state` failed for it.
- **Search**: every check of `scripts/admin/PerfyAdmin.psm1` that reads `RmsdkDisabled` or `PawnioDisabled`, or a
  helper state those marks decide
  (`rg -n "RmsdkDisabled|PawnioDisabled|Get-PerfyHelperRunningProblem|Get-PerfyExpectedHelperRole" scripts/admin`).
  Fine: the install step (no Broker), the uninstall checks (keep both marks, SG5-F14), `pawnio-reenable`.
- **Prevention**: a step reads admin-held states before it acts, records each as its own passed step with the action
  that clears it (`Add-PerfyPriorMarkStep`, `Get-PerfyPriorMarkHelperJudgement`, `-PriorMarks`), and judges only what
  it changed; a state appearing during the step is still a failure.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells): the prior-mark steps, the helper
  judgement under a prior mark, `machine-state` with `-PriorMarks`, `-WhatIf` with and without a prior mark;
  `StepScripts.Tests.ps1`: marks are read before msiexec.
- **Instances**:
  - 2026-11-03 (#124 UPGRADE-PRIOR-OFF): `Invoke-PerfyMsiUpgradeStep` (fixed).
  - 2026-11-03 (ADM-SR-02): under a prior mark, a helper process was judged for mitigations only (fixed:
    `Add-PerfyMarkedHelperProblem`).

### BC-2861 A failure text that names the evidence of one rule when another rule raised the expectation

- **Class**: a check expects something for one of several reasons and fails with a fixed text that names one reason,
  so a failure raised by another reason points the reader at evidence that does not exist.
- **Seen in**: UPGRADE-PRIOR-OFF (#124, 2026-11-03): `helper-mitigations-PawnioHelper` said "the broker events show
  this helper Running" while the role came from the R25b-F01 rule (PawnioDir set and PawnIO driver running).
- **Search**: failure texts of `scripts/admin/PerfyAdmin.psm1` written with `-Ok $false` and a built detail
  (`rg -n "Ok .false -Detail \('" scripts/admin/PerfyAdmin.psm1`; 12 hits, 11 name the one condition they test).
- **Prevention**: a rule that raises an expectation returns its reason with it and the failure quotes it
  (`Get-PerfyHelperExpectation`: "expected because ...").
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1`: the 2026-11-03 events give a PawnIO role from the
  driver rule whose failure names that rule; with `PawnioDisabled` set no PawnIO process is expected.
- **Instances**:
  - 2026-11-03 (#124): `Invoke-PerfyHelperMitigationCheck`, `Get-PerfyExpectedHelperRole` (fixed).

### BC-2862 A state held in memory because its record could not be written, reported as if it were recorded

- **Class**: a component keeps a state that an administrator clears by deleting its persistent record; when the record
  cannot be written it holds the state in memory and reports it as the recorded one, so the published remedy (delete
  the record) finds nothing and the state stays until the process restarts.
- **Seen in**: OFF-EDGE (#120, follow-up of #108 OFFUX, 2026-11-03): `broker::supervisor::Run::disable` published the
  same `Disabled{UnexpectedSideEffect}` when `RmsdkDisabled` or `PawnioDisabled` could not be written; the window
  showed a `reg.exe delete ... /v PawnioDisabled /f` that finds nothing.
- **Search**: the writes of a state an administrator clears
  (`rg -n "set_string|\.disable\(|persist" crates/perfy-broker/src crates/perfy-collector/src`) and every surface that
  shows the command or mark (`rg -n "off::command|COPY_COMMAND|stop_explanation|value_name" crates/perfy/src`; only
  the Sensors & coverage row shows the command). Fine: `setup::jobs`, the console host's `MemoryStore`.
- **Prevention**: a state with a published remedy says in its detail when its record is missing ("<value> not
  written") and the component keeps trying to write it (every recheck, and once more at a stop, ADM-SR-01); the state
  carries that as a structured value (`CODE_MARK_NOT_WRITTEN`, collector `StopNotRecorded`, DEC-173; never only the
  detail, DEC-166) so every surface can leave the remedy out.
- **Regression test**: `perfy-broker`
  `broker::supervisor::tests::a_mark_that_cannot_be_written_is_said_and_written_again_at_the_recheck`,
  `a_stop_while_the_mark_is_unwritten_writes_it_once_more`, `a_stop_whose_last_write_fails_says_the_hold_ends`,
  `an_unwritten_stop_carries_its_code_and_the_written_one_zero`; `perfy-collector`
  `broker_client::tests::the_unwritten_mark_code_alone_makes_a_stop_not_recorded`,
  `both_providers_forward_a_stop_whose_mark_is_not_written`, `the_agents_gpu_status_is_the_source_status`,
  `an_agents_stop_not_recorded_is_transient`, `a_received_reason_never_is_one_only_the_collector_derives`; `perfy`
  `ui_off`: `a_stop_not_recorded_shows_no_command_and_says_what_ends_it_in_both_themes`,
  `the_now_notice_of_a_stop_not_recorded_says_so_in_both_themes`, `the_command_comes_with_the_recorded_stop_only`.
- **Instances**:
  - 2026-11-03 (#120 OFF-EDGE): `broker::supervisor::Run::disable` (fixed in the broker).
  - 2026-11-04 (#120, DEC-173): Sensors & coverage showed the `reg.exe delete` command (fixed: `StopNotRecorded`).
  - 2026-11-04 (#120 security review L-1, I-1): a peer could send `StopNotRecorded` itself (fixed:
    `ReasonCode::received` turns it into `Transient` in `absent_reason`, `agent_gpu`, `agent_cooler`).
  - 2026-11-03 (ADM-SR-01, #120 review): the broker loop returned at a stop without a
    last write, and staged steps that restart the broker or delete its mark ignored such a hold (fixed:
    `Get-PerfyUnwrittenHoldProblem`; `MsiUpgrade.Tests.ps1`, `PawnioReenable.Tests.ps1`).
  - 2026-11-03 (ADM-SR-07): a newer "recorded" event or a flood of 200 events cleared a
    hold (fixed: only the mark in the admin-only key ends a hold; a capped read is a hold).

### BC-2830 A seed list that names only the program the user starts

- **Class**: a workload rule recognises a tool by its own image or by an ancestor in the same second's snapshot, and
  its seed list names only the program the user starts; processes doing the work under another parent or outliving
  their starter (a compiler server, a PDB server, a cache daemon) are never counted, so the seconds read as OTHER.
- **Seen in**: DEC-172 (2026-11-03, workload-coverage.md): `dotnet build` left `VBCSCompiler.exe` without its parent;
  `mspdbsrv` and the `sccache` server outlive their starters; GCC under `make`, Go, Unreal and Unity workers were not
  counted.
- **Search**: for each seed list of `crates/perfy-analyze/src/workload.rs` (`BUILD_EXACT`, `RENDER_EXACT`,
  `AI_PREFIXES`, `BROWSER_MEDIA`, `is_vm_process`, `is_ovr_server`) list the vendor's helper, worker and daemon images
  and check which are reached only through `Tree::in_tree` (`rg -n "in_tree\(" crates/perfy-analyze/src`); the
  inventory is docs/design/workload-coverage.md §3 and §4.
- **Prevention**: a seed list names every image that does the work, with its source in workload-coverage.md; a daemon
  or worker gets its own entry.
- **Regression test**: `perfy-analyze` `workload::tests::a_detached_compiler_server_is_build`,
  `build_tools_of_every_ecosystem_are_recognised`, `the_render_seed_list_is_sorted_and_counts_children`.
- **Instances**:
  - 2026-11-03 (DEC-172): BUILD missed `vbcscompiler`, `mspdbsrv`, the `sccache` server and 15 tool families (fixed).

### BC-2850 A row whose right-aligned part is drawn after the left parts, without reserving its width

- **Class**: a row draws its left-hand texts first and then a right-aligned part in what remains; when the left texts
  are wider than the room they run under the right-aligned part (egui does not clip a row) and overlap it.
- **Seen in**: LV-04 (2026-11-03, live audit of 0.1.798): in a 640 pt window the top bar's "Medium confidence" was
  drawn over "Times in UTC+01:00" on every page.
- **Search**: `rg -n "right_to_left|Align::Max" crates/perfy/src` for a right-aligned part laid out after other
  content in the same row (`widgets::live::cell` reserves its width first: fine); Now's limiter line gets the same rule.
- **Prevention**: a row lays out its right-aligned part first and gives the rest the room left of it; a text that can
  be long gives way (an optional field left out, then an ellipsis).
- **Regression test**: `crates/perfy/tests/ui_shell.rs`
  `the_top_bar_leaves_the_time_offset_clear_at_the_narrowest_width`,
  `the_longest_live_label_is_cut_before_the_time_offset`.
- **Instances**:
  - 2026-11-03 (LV-04): `App::top_bar` (fixed; `widgets::limiter_fields` leaves out the confidence, then cuts).

### BC-2851 A table, card or one-line heading sized by its content instead of the page

- **Class**: a part of a page takes the width of its content (fixed columns, a grid of figures, a collapsing header's
  one-line text) and does not give way on a narrower page; it runs past the page, is clipped by the scroll area, and
  widens every card after it (egui grows the page to the widest child), so their texts wrap at an unseen width.
- **Seen in**: LV-05 (2026-11-03, live audit of 0.1.798, 640 pt): Components' live tables lost Min and Max and cut
  drive names, Perfy's own cost card had figures outside the page, Sessions & events' headings ran past the edge.
- **Search**: `rg -n "Grid::new|CollapsingHeader::new\(" crates/perfy/src/ui/pages` for tables of fixed columns and
  headers with a text built from data. Fine: Now's tables (WideForm), fixed short headers, the Sources table (PA-16).
- **Prevention**: a table measures its widest row against `ui.available_width()` and drops optional columns (then
  cuts names) when it does not fit; a figure row goes one per line; a data header uses `widgets::header_text`, its
  whole text in `widgets::whole_header_name`.
- **Regression test**: `ui_components` `the_live_tables_drop_their_ranges_at_the_narrowest_window`; `ui_sessions`
  `a_long_session_heading_is_cut_inside_the_narrowest_window`; `ui_sensors_cost`
  `the_relabel_line_wraps_in_a_narrow_window`; `ui_widths` `every_page_drawn_whole_fits_the_narrowest_window_{dark,light}_{machine,fixture}`.
- **Instances**:
  - 2026-11-03 (LV-05): `components::live_table`, `sensors::own_cost`, `sessions::sessions_part`, Advice's evidence
    headers (fixed).

### BC-2852 A per-unit fact labelled as the group's total

- **Class**: an inventory fact holding the value of one member of a group (one core's L2, one module's speed) is
  labelled with the group's name only, next to a fact that is the group's total, so it reads as the group's figure.
- **Seen in**: LV-06 (2026-11-03, live audit of 0.1.798): Components read "L2 cache, CCD 0 (V-Cache): 1 MiB" next to
  "L3 cache, CCD 0 (V-Cache): 96 MiB"; `cpu.pkgP.ccdC.l2_bytes` is one core's (or an E-core cluster's shared) L2
  (sensors.md §3.2, `inventory_platform::group_items`).
- **Search**: the group facts the window labels (`sensors::cpu_fact_label`, `sensors::KEY_LABELS` for the
  `memory.N.*`, `gpu.N.*`, `disk.N.*` families) and the Know your PC slots (`learn/slots_more.rs`) for a member's value
  under the group's name. Per-instance labels ("Memory module 1") are fine.
- **Prevention**: a fact's label says what unit it measures when the group also has totals ("L2 cache per core", "per
  cluster"); the inventory key's doc comment is the reference.
- **Regression test**: `perfy`
  `ui::pages::sensors::tests::the_l2_size_of_a_core_group_is_labelled_per_core_or_per_cluster`.
- **Instances**:
  - 2026-11-03 (LV-06): `sensors::cpu_fact_label` (fixed).

### BC-2853 A minimum, maximum or mean of identifiers

- **Class**: a statistic (15-minute minimum and maximum, a range, a mean) is computed and shown over a series whose
  values name something (a process id) rather than measure it; the figure is meaningless ("2892 | 2892 | 38128").
- **Seen in**: LV-09 (2026-11-03, live audit of 0.1.798): Now's GPU card read "Second GPU memory user (PID) 2892 |
  2892 | 38128".
- **Search**: every place that shows a statistic of a series (`rg -n "ring_stats|state_text\(" crates/perfy/src/ui`)
  for a filter that left identifiers in.
- **Prevention**: a statistic asks `format::has_range(metric, value)`; a new identifier series ends in `.pid` or is
  added to `format::is_identifier`; state codes show dashes as on Now.
- **Regression test**: `ui_now_ai` `process_ids_have_no_minimum_or_maximum_in_both_themes`;
  `ui::format::tests::identifiers_and_state_codes_have_no_range`.
- **Instances**:
  - 2026-11-03 (LV-09): `now::cards::ring_cells`, `stats_text`, `history::legend`, `components::live_table` (fixed).

### BC-2854 A difference worded by its sign where it rounds to zero

- **Class**: a text chooses its words or sign by the sign of an unrounded difference ("headroom" or "over", "+" or a
  minus) and prints the difference rounded, so a value just across zero reads "0.0 °C over" or "-0.0".
- **Seen in**: LV-10 (2026-11-03, live audit of 0.1.798): Now's CPU card read "Tctl 95.0 °C of 95.0 °C (0.0 °C over)"
  at the HTC limit (`now::cpu_card::tctl_parts`).
- **Search**: texts built from the sign of a difference (`rg -n "headroom|over\)|\"\+|MINUS" crates/perfy/src/ui`).
  Compare's `signed` and `metric_value` already drop the sign of a value that rounds to nothing.
- **Prevention**: compare the rounded difference, or a threshold of half the last shown digit, before choosing the
  words ("at the limit" below 0.05 °C).
- **Regression test**: `perfy` `ui::pages::now::cpu_card::tests::tctl_at_its_limit_reads_at_the_limit`.
- **Instances**:
  - 2026-11-03 (LV-10): `now::cpu_card::tctl_parts` (fixed).

### BC-2855 A sentence that names a source of data that was never received

- **Class**: a fixed sentence says where shown data comes from ("the last status the service sent") and is drawn on a
  condition (not connected) that also holds when nothing was ever received, so it claims data that does not exist.
- **Seen in**: LV-13 (2026-11-03, live audit of 0.1.798): disconnected from the first frame, the Hardware support card
  read "Not connected: these states come from the last status the service sent" above rows "Not known yet".
- **Search**: sentences about earlier data in the window (`rg -n "last (status|sample|inventory|advice)|from the last"
  crates/perfy/src/ui`); Now's "No live values; last sample at ..." is drawn only with a sample.
- **Prevention**: a sentence about held data is chosen on whether the data is held, not on the connection alone
  (`support::disconnected_line`: "no status received from the service yet").
- **Regression test**: `ui_support` `a_window_without_a_service_draws_the_card_not_checked`,
  `the_copied_lines_say_what_the_card_says_without_a_service`; `hwreport`
  `without_any_status_the_report_does_not_claim_a_last_one`.
- **Instances**:
  - 2026-11-03 (LV-13): `pages::support::body`, `cli::hwreport::copy_text` and `render` (fixed).

### BC-2856 A nested scroll area sized by what is left of the view

- **Class**: a scroll area inside the page's scroll area gets a maximum height but no minimum; egui gives it the part
  of the view left below its start, at least `min_scrolled_height` (64 points), so the same box is tall near the top
  and a few lines high when the page is scrolled to its end.
- **Seen in**: LE-17 (live audits of 0.1.448 and 0.1.798): Bottlenecks' opened classifier trace showed about 4 of its
  53 to 58 lines at the bottom of the page.
- **Search**: `rg -n "ScrollArea::" crates/perfy/src/ui` for a vertical scroll area inside a page. Fixed: the Explain
  trace; Measurements' legend tables (*inferred, not reproduced*). Pages' own scroll areas and popup lists are fine.
- **Prevention**: a nested vertical scroll area sets `min_scrolled_height` with `max_height`.
- **Regression test**: `ui_timeline` `the_opened_trace_takes_the_pages_height_under_the_lanes`.
- **Instances**:
  - 2026-11-03 (LE-17): `timeline::explain_panel`, `history::legend` (fixed).

### BC-2857 A clamp whose upper bound can fall below its lower bound

- **Class**: `f32::clamp`, `f64::clamp` or `Ord::clamp` with bounds computed from sizes or data; when the content is
  larger than its room (or a bound is NaN) the upper bound falls below the lower one and the call panics ("min > max,
  or either was NaN"), which the page guard turns into a failed page.
- **Seen in**: LAP-06 (2026-11-03, slow hostile-data campaign with the laptop overlay):
  `history::chart::paint_cursor_label` clamped to `[left + 2, max(right - width - 2, left)]`, which falls below the
  lower bound for a label almost as wide as the plot.
- **Search**: `rg -n "\.clamp\(" crates/perfy/src` with bounds that are not constants (52 calls on 2026-11-03).
- **Prevention**: compute the upper bound as `upper.max(lower)` from the lower bound actually passed, and check
  finiteness of size-derived bounds first (`chart::label_left`).
- **Regression test**: `perfy`
  `ui::pages::history::chart::tests::a_cursor_label_wider_than_its_plot_starts_at_its_left_edge`;
  `ui_faults` `slow_every_page_draws_hostile_data_campaign`.
- **Instances**:
  - 2026-11-03 (LAP-06 campaign): `history::chart::paint_cursor_label` (fixed).

### BC-2858 A report that writes the wire's codes and counts where the window shows words and other counts

- **Class**: a CLI report renders a reply's fields as they come (state codes, a device's PCI id, one line per status
  entry, every catalogue source) while the window names and counts the same data its own way, so report and page
  disagree for one machine.
- **Seen in**: LV-08 (2026-11-03, live audit of 0.1.798, `cli/report.md`, `cli/hw.md`): "GPU 1002:7550" where Advice
  names the card; "LIMITED"; "pdh: ok" twice; "22 sources listed, 1 not ok" against the window's "20 of 21 Ok".
- **Search**: the fields of `cli::report` and `cli::hwreport` that the window also shows. Kept by design: change
  events' and evidence's inventory keys, items' scores and the order line (quoted as recorded for an issue, H2-05).
- **Prevention**: a report line the window also shows goes through the window's naming function
  (`glossary::share_name_with` with the inventory, `sensors::merged_sources`; the hardware report counts the status's
  sources and names a catalogue-only source after it).
- **Regression test**: `report` `the_report_names_states_devices_and_sources_as_the_window_does`; `hwreport` summary
  tests and goldens; `perfy-analyze`
  `advice::watch::tests::post_bios_pairs_gpus_by_identity_after_the_integrated_gpu_is_turned_off`
  (golden `advice-after-bios-igpu-off.txt`).
- **Instances**:
  - 2026-11-03 (LV-08): `cli::report::Writer::workload` shares, the appendix, `cli::hwreport::render` summary (fixed).
  - 2026-11-03 (LV-08, rest): `advice::watch::gpu_name` showed "1002:13C0" in post-BIOS notes (fixed: snapshot name).

### BC-2863 A PowerShell loop variable that is a typed parameter under another case

- **Class**: PowerShell variable names ignore case, so `foreach ($source in @($Source))` assigns each item to the
  parameter `$Source`; when the parameter carries a type or validation attribute (`[string[]]`, `[ValidateSet]`) each
  assignment is converted, and the loop body works on a converted value. Typed counterpart of BC-2623.
- **Seen in**: ADM-SR-01 (2026-11-03, before commit): `Get-PerfyUnwrittenHoldProblem`'s `-Source` and its loop
  variable (`$source + ': '` became an array, no event text matched).
- **Search**: an AST scan of `scripts\**\*.ps1` and `*.psm1` for an assignment or `foreach` variable whose name equals
  a typed or validated parameter of the same function under another case (78 files on 2026-11-03: no other).
- **Prevention**: a loop variable never reuses a parameter's name in any case.
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` "an unwritten hold is a problem" and the
  `-Source rmsdk` case.
- **Instances**:
  - 2026-11-03 (ADM-SR-01): `Get-PerfyUnwrittenHoldProblem` (fixed before commit).

### BC-2870 A series described for every device of a protocol that only some devices can fill

- **Class**: a provider lists the series of a whole protocol or bus for every device it finds, while some are fed by
  data only some devices have; the others become described series never written, and `Now` shows a described series
  without a value as a source problem (an amber "no value" line) on a source that works.
- **Seen in**: LV-01 (2026-11-03, live audit of 0.1.798): the SATA hard disk showed "Wear - no value" because
  `disk.wear` comes from ATA statistics page 7, listed only by solid-state drives, and `ATA_METRICS` described it for
  every ATA disk.
- **Search**: every `Provider::describe` of `perfy-collect`. Fine (series built from what the source found, or all
  written whenever it answers): `gpu`, `battery`, `power`, `disk` PDH, `net`, `memory`, `process`, `cpu`, `disk_fill`.
- **Prevention**: describe per device from what it was seen to offer (`Slot::offered`, decided from one read when the
  disk is found); local indexes are the running sum of the described series of the devices before
  (`DiskHealth::write` returns the next index). Kept: NVMe `disk.throttle.time` and `disk.written` are always
  written (0 s when thermal management is unsupported cannot be told from "never throttled").
- **Regression test**: `disk_health` `ata_wear_is_described_only_for_drives_that_offer_it`,
  `local_indexes_follow_each_drives_own_series`, `ata_series_without_data_on_a_successful_read_are_not_described`,
  `nvme_temperature_is_described_only_when_the_drive_reports_it`.
- **Instances**:
  - 2026-11-03 (LV-01): ATA `disk.wear` on a hard disk (fixed).
  - 2026-11-03 (LV-01): ATA SMART series (5, 197, 198, 199), `disk.temp` without data, NVMe `disk.temp` at 0 K (fixed).

### BC-2880 An advice step that presumes a state its evidence does not show

- **Class**: an advice rule matches the values of a fact it knows and sends every other value (a read that did not
  happen, no user profile, a missing key, a partial reading) to the arm of one particular state, so the action
  presumes a file, version or tool nobody observed. The reader-side counterpart of BC-2840.
- **Seen in**: OEM-SR-02 (2026-11-03, security review of the OEM read changes): BUILD.vmcap's `_` arm ("Raise the
  memory line of the [wsl2] section in %USERPROFILE%\.wslconfig") took `wsl.config` = `not checked`, `no user
  profile` and a missing key.
- **Search**: advice rules matching an inventory value with a catch-all arm
  (`rg -n 'Some\("absent"\)|Some\("present"\)|"not checked"|_ =>' crates/perfy-analyze/src/advice`): does the
  catch-all state one case? And rules comparing an inventory version (`rg -n "is_below|parse_version"
  crates/perfy-analyze/src/advice`; OEM-SR-01). D4's "state is not known" arm and D1's BIOS comparison are fine.
- **Prevention**: an action follows only the values that show its premise; the catch-all covers every case it can
  stand for (BUILD.vmcap says "Raise" only for `sha256:*`, `unreadable`, `too large`; D10 gives a note and no update
  when `oemtool.error` names the tool).
- **Regression test**: `perfy-analyze`
  `advice::workload_rules::tests::the_wsl_cap_step_raises_a_line_only_when_the_value_shows_a_file`,
  `advice::oemtool::tests::a_low_version_with_a_folder_not_checked_gives_a_note_and_no_update`.
- **Instances**:
  - 2026-11-03 (OEM-SR-02): `workload_rules` BUILD.vmcap action (fixed).
  - 2026-11-03 (OEM-SR-01): D10's update advice from a partly checked tool (fixed in `perfy-analyze`; the collector
    does not yet write `oemtool.error` for it).

### BC-2881 A platform term chosen by the processor's vendor alone where the platform generation decides it

- **Class**: a text picks a vendor term (a memory profile, a BIOS setting) by testing "Intel or not" and gives every
  other machine AMD's current term, so an older AMD platform, or an unknown vendor, reads a term that does not exist.
- **Seen in**: #113 D2-DOCP (2026-11-03): D2's title read "Memory profile (EXPO)" on any non-Intel processor; on AM4
  with DDR4 the profile is XMP (some boards say DOCP). Five other texts used the same test.
- **Search**: the vendor tests that choose a term (`rg -n 'CpuVendor::Intel' crates/perfy-analyze/src/advice` and
  `rg -n '"(EXPO|XMP)' crates`), each against the platforms on its "otherwise" side. Kept: fTPM/PTT and SVM/VT-x tests
  (one term per vendor); `ui::pages::sensors` `profile_rating` ("EXPO or XMP" for a DDR5 module of unknown
  kind; a DDR4 one reads "XMP" since #130).
- **Prevention**: one function names the memory profile per platform (`rules::memory_profile`: XMP on Intel, EXPO on
  AM5, XMP or DOCP on AM4, from `memory.<i>.type` else the CPU socket, `None` otherwise); texts take the name from it
  and word the unknown case ("the memory profile").
- **Regression test**: `perfy-analyze` `advice::rules::tests::the_memory_profile_is_expo_on_am5_with_ddr5`,
  `the_memory_profile_is_xmp_or_docp_on_am4_with_ddr4`, `the_memory_profile_is_xmp_on_intel`,
  `an_unknown_platform_names_no_memory_profile`, `d2_on_am4_names_xmp_or_docp_and_never_expo`; goldens
  `advice-empty.txt`, `advice-this-machine-m2b.txt`.
- **Instances**:
  - 2026-11-03 (#113 D2-DOCP): `family_title` (D2), `rules::d1` flash step, D2's unknown-kit step,
    `watch::profile_name`, `workload_cpu::profile_name`, D9 slot note (fixed).

### BC-2882 A shown text that names a workload by its classifier code, once per workload

- **Class**: a text built in `perfy-analyze` or the collector for the window names a workload by `Workload::name()`
  (`GAME`, `BUILD`), which the window names "Gaming", "Compiling" (DEC-129), and repeats a sentence per workload where
  one would list them.
- **Seen in**: LV-07 (2026-11-03, live audit of 0.1.798, frame `r4-cmp-01`): Compare's "Not comparable" reason read
  "Workload mix differs: GAME is 82 % ... Workload mix differs: BUILD is 8 % ...".
- **Search**: `rg -n "\.name\(\)" crates/perfy-analyze/src crates/perfy-collector/src` for a `Workload` in a text the
  window, report or CLI shows. Open: `compare_cmd::Filter::text` ("GAME sessions", on the Compare page). Kept:
  `WorkloadAdvice::render` (rule ids), Explain (DEC-129 keeps codes), the classifier's mapping message.
- **Prevention**: texts for the user take the name from `advice::words::workload_name` (the same names as `perfy`
  `ui::glossary::workload`); a check that differs for several workloads is one sentence that lists them.
- **Regression test**: `perfy-analyze`
  `compare::tests::a_mix_that_differs_in_several_workloads_is_one_warning_with_display_names`,
  `advice::words::tests::every_workload_code_has_the_windows_display_name`; `perfy-collector`
  `units_of_different_workloads_are_not_comparable_whatever_the_window_mix`.
- **Instances**:
  - 2026-11-03 (LV-07): `compare::compare` workload mix warnings (fixed).
  - 2026-11-08 (#130): `compare_cmd::Filter::text` ("GAME sessions" on Compare), the Timeline filter note
    (`timeline_wire::other_workloads_note`, "Only Game is shown" from `explain::workload_text`), two Advice
    missing-input texts and one evidence line (`workload_rules`: "GAME sessions", "AI sessions", "a typical AI
    session") and the report's inputs appendix (`advice_cmd`) (fixed: `words::workload_name`, "gaming", "local
    AI"). Searched: string literals naming a workload code before session, run, time, second or workload
    (`rg -n '"[^"]*\b(GAME|BUILD|AI|VR|VM|MEDIA|RENDER|OTHER)\b (session|run|time|second|workload)'`); VR is its own
    display name.

### BC-2883 A share and its data period counted over different times

- **Class**: a finding states a share of one part of the data ("12 % of 47 min of local AI use over 1 day") while the
  item's data period ("Based on ...") names the whole data ("150 h of use on 19 days"), so the share reads as one of
  the whole period.
- **Seen in**: LV-12 (2026-11-03, live audit of 0.1.798, frame `r1-adv-04`): X.commit.
- **Search**: cross-workload items (`RuleKey::Cross*` in `advice/workload_rules.rs`) whose summary quotes
  `words::time_of` of one workload, against the period `workload_history::annotate_cross` gives every cross item.
  Fine: X.power (own denominator), X.cooling, X.nvme, X.hdd, X.network, X.vrm (counts or durations).
- **Prevention**: an item whose share is of another time than the window's whole use carries that time as its
  data period (`workload_history::use_period` first, then `annotate_cross` adds the window's whole use in
  brackets when it differs). The wider form, a finding and its cause or recurrence over different seconds, is
  BC-2956.
- **Regression test**: `perfy-analyze`
  `advice::workload_rules::tests::the_commit_items_share_and_data_period_are_of_the_whole_use`,
  `a_day_of_stress_tool_sessions_only_is_no_day_of_the_cross_items`; goldens
  `workload-advice-early-signals.txt`, `workload-advice-this-machine-week.txt`.
- **Instances**:
  - 2026-11-03 (LV-12): X.commit and X.memory data periods (fixed).
  - 2026-11-15 (278, DEC-213): X.commit and X.memory became whole-PC rules; their data period is the whole use
    without the stress-tool seconds, with the window's whole use in brackets when that differs (fixed).

### BC-2890 A wall-clock interval of product work in a replay at maximum speed

- **Class**: a replay at maximum speed advances its clock as soon as the lanes are idle, while the work behind the
  frames (the classifier's label frames, the writer's queue) runs behind it by hours of trace time; product work
  scheduled on the wall clock but done as of the replay clock (a seal, the daily job) then runs mid-trace, ahead of
  queued frames, and what a replay stores changes under load.
- **Seen in**: 111 LOAD-TESTS (2026-11-04): `perfy-collector` `workload_cmd` tests replaying days of fixtures failed in
  full gates (73 to 82 s under load). The writer's maintenance pass (`store_thread::MAINTENANCE_EVERY`, 60 s of wall
  time) sealed the label group's block ahead of queued label frames (122 of 480 labels kept). Inferred, not
  reproduced alone; the N4-DSR-F-01 review harness hit the same.
- **Search**: every wall-clock interval or deadline the console host and runtime run during a replay (`rg -n
  "Instant::now|recv_timeout|_EVERY|_WAIT" crates/perfy-collector/src/host.rs crates/perfy-collector/src/replay
  crates/perfy-collect/src/providers/replay.rs crates/perfy-collector/src/store_thread.rs`): does it read the replay
  clock or change stored data? Fine: status line, store checks, stop-file watch, relabel worker, `drive_at_max_speed`'s
  `IDLE_WAIT` (a hang guard), the runtime's watchdog.
- **Prevention**: a replay at maximum speed runs the writer's maintenance at start only
  (`store_thread::Cadence::AtStart`) and the host waits for that pass before the runtime starts; live sources and
  recorded-pace replays keep the 60 s interval (`Layout::maintenance_every`).
- **Regression test**: `perfy-collector` `host::replay_maintenance_tests::
  a_replay_at_maximum_speed_keeps_every_label_with_a_maintenance_interval_of_1_ms` (default tier).
- **Instances**:
  - 2026-11-04 (111 LOAD-TESTS): the writer's 60 s maintenance during a maximum-speed replay (fixed).

### BC-2891 A test that gives a background thread a fixed wall-clock window

- **Class**: a test waits a fixed wall-clock time (a sleep, a short time-out, a polling window) for work another
  thread does, often at below-normal priority, and asserts the result or a bound only slightly above the work's own
  time; under parallel load the thread gets less CPU and the test fails though the product is right. Narrower form of
  BC-87.
- **Seen in**: 111 LOAD-TESTS (2026-11-04), full gates and `NEXTEST_TEST_THREADS=32`: four tests (see the Regression
  test field) failed under load.
- **Search**: `rg -n "get_waiting\(|pool.run\(Duration::from_millis|elapsed\(\) < Duration::from_millis|
  sleep\(Duration::from_(millis|secs)\(" crates --glob "*tests*"` and the `mod tests` of
  `crates/perfy-collector/src/ipc`: does the asserted result need another thread to have run within the wait, and
  what is each bound's margin over the work it bounds?
- **Prevention**: wait for the event (the scan's end `StoredTotals::wait_idle`, a job's start signal, a count) with a
  long cap instead of a fixed window; keep a bound test's relation by seconds, not milliseconds.
- **Regression test**: the fixed tests, run 5 times at `NEXTEST_TEST_THREADS=32`:
  `ipc::tests::a_totals_scan_longer_than_the_query_time_out_still_gives_a_diagnostics_reply`,
  `ipc::tests::a_panic_in_the_totals_scan_thread_still_ends_the_scan`,
  `ipc::advice_bg::tests::evaluations_as_of_now_start_at_least_the_gap_apart`, `tests/console.rs`
  `the_host_runs_for_the_given_duration_and_stops_cleanly`.
- **Instances**:
  - 2026-11-04 (111 LOAD-TESTS): the four tests above (fixed).
  - 2026-11-04 (111 LOAD-TESTS): `ipc::tests::a_stale_totals_scan_holds_no_query_thread` and
    `ipc::pool::tests::a_bounded_stop_leaves_a_long_job_and_drops_the_queue` (fixed).
  - 2026-11-04 (111 LOAD-TESTS): `relabel_worker_tests.rs` `no_block_is_planned_while_the_disk_is_full` sleeps 1 s
    (not fixed, other track's file; proposed: poll `worker.status()` up to 30 s).
  - 2026-11-15 (item 271): `perfy-broker` `supervisor_tests.rs`: `run_survives_a_held_supervisor` slept 1.5 s after
    the 3.3 s hold for the backlog and the helper's last status (now waits on a subscription for the Running after
    the third Unavailable, up to 30 s); `a_crashing_helper_is_restarted_until_crash_loop` slept three
    `crash_loop_retry` for the next start (now polls the start count, up to 30 s) (fixed).

### BC-2900 A layout record measured once and kept while the width stays the same

- **Class**: a part that did not fit (BC-305) records the width it needed, keyed by the width it was offered, and the
  layout reads the record while that width does not change; a part wider only for a moment keeps the narrower layout
  until the window is resized, which a maximised window never is.
- **Seen in**: observed in use on 0.1.818 (2026-11-04): a fullscreen window did not create the second column; resizing
  down and up fixes it. Now's `Fit` kept the cards' needs per page width with no way out.
- **Search**: `rg -n "request_discard|get_temp::<f32>|insert_temp" crates/perfy/src/ui`: what makes each record
  measured again, and can narrower content at the same width ever lift it? Fine: `components::value_column_width`
  (grows only, BC-600), `history::chart` axes (measured every frame).
- **Prevention**: a layout record that narrows the layout expires: `widgets::remeasure` (2 s), only while a discarded
  pass cannot be noticed (no pointer button in use, no popup open, pointer outside the window or moving: the pass after
  a discard hit-tests the discarded layout). A record that only widens a column for stability is not of this class.
- **Regression test**: `ui_widths` `now_tables_take_their_wide_form_back_when_they_fit_again`; the columns' test is
  now `now_keeps_its_columns_while_a_card_is_wider_for_a_moment` (BC-2912).
- **Instances**:
  - 2026-11-04: Now's columns and board card (`pages::now::Fit`) (fixed; removed 2026-11-06, BC-2912).
  - 2026-11-04: `widgets::WideForm` (Now's GPU, storage and CPU tables) (fixed).
  - 2026-11-04: Measurements' `history::legend::kept_width` (fixed through `widgets::remeasure`).

### BC-2901 An age judged without a period counts as current forever

- **Class**: a value's age is compared with its series' measured sampling period (the shortest gap between samples),
  and a series with one sample has none; the check falls back to "current", so a value read once hours ago still counts
  as fresh.
- **Seen in**: observed in use on 0.1.818 (2026-11-04): unplugged USB drives showed many "stale: no sample for 19446 s"
  lines; a one-sample read-latency series kept `Model::freshness` Fresh, so `cards::gone` did not see the drive as gone.
- **Search**: `rg -n "period_of\(|period_us" crates/perfy/src/ui`; what does a `None` period mean at each use? Fine:
  `power::held`, `history::chart::live_tail`, `Model::first_sample_late`.
- **Prevention**: judge an age by `Model::judged_period` (measured period, else the slow source's, else one second);
  `None` may mean "no age judgement" only where the exact tick is needed (`power::held`).
- **Regression test**: `ui_now` `an_unplugged_drive_with_a_series_of_one_sample_collapses_to_one_line`.
- **Instances**:
  - 2026-11-04: `Model::freshness` (fixed).
  - 2026-11-04: `Model::recently_valid`, `recent_value` and `cards::gone`'s test (fixed).

### BC-2902 A position counted over other items than the ones shown

- **Class**: a "n of m" position (rank, place, count) is computed over a set or in an order other than the list on
  screen (hidden items, another sort key), so the list starts at "2 of 2" or counts up and down.
- **Seen in**: LV-11 (live audit of 0.1.798, 2026-11-03): Advice's "Rank 2 of 2 in Gaming" was the first item shown;
  across workloads "Rank 2 of 2" stood above "Rank 1 of 2" (the page orders by state, cost class, then score).
- **Search**: `rg -n '"[^"]*\{[a-z_]*\} of \{[a-z_]*\}' crates/perfy/src`: do both numbers come from the list as
  drawn? Totals (Sensors & coverage, Hardware support, the CPU card's limit line, the power tile) are fine.
- **Prevention**: compute a shown position from the items as drawn, after the filter and in their order.
- **Regression test**: `ui_advice` `scores_are_ranks_with_the_reason_in_words_in_the_description`; `advice` unit test
  `a_rank_is_the_place_among_the_scored_items_shown`.
- **Instances**:
  - 2026-11-04: `advice::rank` (fixed, DEC-173).

### BC-2903 A line led by a dot that wraps under its dot

- **Class**: a status line drawn as one wrapped row that starts with a dot (or another mark) then its text: when the
  text is longer than the row its next line starts at the row's left edge, under the dot, and the text's node starts
  left of the dot.
- **Seen in**: the visual system (DEC-174, 2026-11-05): with Inter at 14 points, Now's absence lines wrapped under their
  dot at 1280 points; `ui_now` `an_absence_line_takes_the_tone_of_its_reason` found no dot before the text.
- **Search**: `rg -n -B3 'widgets::dot\(ui' crates/perfy/src/ui`: is the dot the first item of a `horizontal_wrapped`
  row? Lines that put the text in a column of its own are fine.
- **Prevention**: draw such a line with `widgets::with_dot` (the dot, then the content in a wrapped row of its own: a
  hanging indent); a line whose dot comes and goes keeps `dot_space` (BC-571).
- **Regression test**: `ui_shell` `a_line_led_by_a_dot_wraps_under_its_text`; `ui_now`
  `an_absence_line_takes_the_tone_of_its_reason`.
- **Instances**:
  - 2026-11-05: absence lines (`now::cards::absences`), Advice age line, Compare notes, Components health lines, Now AI
    limiter and notes, "No agent" line, Sensors & coverage configuration line (fixed with `with_dot`).

### BC-2905 A named font family used before the fonts that bind it are in effect

- **Class**: a `FontFamily::Name` used in the frame that installs the fonts defining it: egui applies new fonts from
  the next frame, and epaint panics on a family it does not bind ("is not bound to any fonts").
- **Seen in**: the visual system (DEC-174, 2026-11-05): the first frame set the embedded fonts and drew the side bar in
  the medium weight; the gallery panicked before its first image.
- **Search**: `rg -n 'FontFamily::Name|fonts::medium\(\)|fonts::semibold\(\)' crates/perfy/src`: can it run before the
  fonts are in effect?
- **Prevention**: widgets ask `fonts::medium_in(ctx)` and `fonts::semibold_in(ctx)`, which fall back to `Proportional`
  while the family is unbound; the look is installed only once `fonts::embedded_in_effect` holds.
- **Regression test**: every UI test draws the first frames of a new context (a panic fails them); the gallery's first
  image.
- **Instances**:
  - 2026-11-05: `kit::nav_item`, `widgets::card_heading`, the look's text styles (fixed before commit).

### BC-2904 A page that changes its view and keeps its scroll offset

- **Class**: a page showing one of several views in the same scroll area (a list, then an item opened from it) keeps
  the previous view's offset, so the new view opens scrolled down with its top (title, "Back") out of sight.
- **Seen in**: Know your PC (DEC-174, 2026-11-05): a lesson opened from the bottom of "All topics", or by "Next
  topic", opened at the list's offset.
- **Search**: `rg -n 'open = Some|open = None|selected = ' crates/perfy/src/ui/pages`: does each view switch inside one
  scroll area go back to the top? Measurements' "Back" (a range history) and pages without sub-views are fine.
- **Prevention**: the page keeps the view it drew last and, on a change, scrolls to its top without animation
  (`ui.scroll_to_cursor_animation(Some(Align::TOP), ScrollAnimation::none())` before the first widget).
- **Regression test**: `ui_learn` `a_lesson_opened_from_the_bottom_of_the_lists_starts_at_its_top` (420-point window).
- **Instances**:
  - 2026-11-05: Know your PC (`LearnState::drawn`, fixed).

### BC-2906 A guard that holds a component to changes other software makes at the same moment

- **Class**: a control comparing the machine before and after a component runs attributes every difference in the
  window to the component, while other software (Windows at boot, a vendor updater, WSL) changes the same kind of
  state on its own cycle: it stops a working component for a change it did not make.
- **Seen in**: 2026-11-05: after a restart the broker disabled the Ryzen Master SDK because Windows set
  `IsolationSession` to automatic at boot; the two earlier PawnIO stops (a vendor utility's driver service, a Windows feature's `P9RdrService`) were
  of the same kind: three false stops out of three.
- **Search**: the comparisons of `broker::effects`, `perfy_win::scm::diff`, `perfy_win::svcreg::diff` and the probe's
  `rm_probe` (a one-off M0b record, not a guard): for each kind of difference, does other software make it on its own?
- **Prevention**: attribute a difference only when the component could have made it: its own driver and services,
  services in its folders, and any kernel driver (the threat); record the rest by name (DEC-176).
- **Regression test**: `broker::effects` tests `an_unrelated_win32_service_that_changes_its_start_type_is_foreign`,
  `a_moved_image_or_account_or_a_related_service_still_disables`,
  `a_new_driver_disables_and_a_new_unrelated_win32_service_does_not`.
- **Instances**:
  - 2026-11-05: `broker::effects::compare` (fixed, DEC-176). Earlier partial fixes: BC-2512, BC-2731.

### BC-2907 A diagnostic run in another configuration than the code it diagnoses

- **Class**: a step that reproduces a production failure runs the component in a configuration other than the
  production one (a control variant, another DLL search, a test seam), so its result says nothing about the failure.
- **Seen in**: `rmsdk-diag` (#148, 2026-11-06): the first staged run used the helper variant `enabled-set`, the M0b
  control that fails in `Init` with 87 by design (BC-64), instead of `preload`, the broker helper's configuration.
- **Search**: `rg -n '\$variant = |\$Variants = |--variants' scripts/admin`: for each step that diagnoses a production
  failure, is its configuration the production one? Capability campaigns (`rm-probe.ps1`, `m0b5b-batch.ps1`,
  `m0b5c-batch.ps1`) have the variants as their subject.
- **Prevention**: a diagnostic step names the production configuration, and a test pins it.
- **Regression test**: `scripts/admin/tests/RmsdkDiag.Tests.ps1`, "the diagnostic variant".
- **Instances**:
  - 2026-11-06: `Invoke-PerfyRmsdkDiagStep` (fixed).

### BC-2909 A vendor call that reports success with values that are not readings

- **Class**: a vendor library returns success with a record of zeros or nonsense; each value lies inside its metric's
  physical range (DEC-125 holds 0 for a power, current, voltage), so the record is stored and shown as readings and the
  status reads ok.
- **Seen in**: #152 (2026-11-06): with AMD Software's own Ryzen Master SDK client stopped, `GetCPUParameters` returned
  success with a PPT limit of 0.2 W, TDC and cHTC limits of 0, an EDC limit of 193.3 A and every value 0; Now showed
  them for about five minutes.
- **Search**: vendor readers whose record carries values that cannot all be possible together (limits, a sum and its
  parts): `rg -n "fn read|from_raw" crates/perfy-broker/src/broker crates/perfy-gpu-amd/src
  crates/perfy-gpu-nvidia/src`: can a record of zeros pass? Not judged yet: ADLX and NVML records and PawnIO chip
  reads (zeros are possible readings there); follow up when one returns a false success. A judge on one kind of
  nonsense misses the others: a record that a caller zeroes before the call holds 0 in every field the vendor did
  not fill, so judge every one of its readings as well as its limits, not one field, and judge the readings apart
  from the fields that are not readings (clock settings), so that a filled setting cannot make a record of zeros
  pass. Zero-initialised vendor records:
  `rg -n "memset|zeroed\(\)" crates/perfy-broker/shim crates/perfy-broker/src crates/perfy-gpu-amd/src
  crates/perfy-gpu-nvidia/src`. For temperatures, check where 0 is the value of "not read"
  (`rg -n "temperature|deci|kelvin" crates/perfy-collect/src/providers crates/perfy-model/src/board.rs`).
- **Prevention**: judge the record where it is read, on facts no hardware breaks (a PPT limit of at least 1 W; no
  reading or clock setting of a running CPU is exactly 0), and turn a failed record into a failed read with its
  reason; a fact one CPU might lack (one other limit at 0) drops that value only, as does a reading of exactly 0
  beside readings that are not 0 (a Tctl of 0.000 °C needs sub-zero cooling). Judge a value from both sides: a
  limit above any CPU's (the store's bound for its unit) drops that value only, since a setting can raise a limit
  that high too. When the judges lead to different treatments (a record skipped, a failed read that restarts the
  vendor code), the one that names the state comes first: a record whose every reading is 0 is unfilled whatever
  its limits, so the same unfilled state never gets two treatments.
- **Regression test**: `rmsdk_helper` tests `a_record_with_impossible_limits_is_a_failed_read_not_a_sample`,
  `a_record_is_refused_on_a_low_ppt_limit_or_two_low_limits`, `a_record_whose_every_reading_is_0_is_refused`,
  `each_reading_of_exactly_0_is_dropped_and_any_other_kept`, `the_helper_sends_no_reading_of_0` (item 292; the
  three fail on the judge before the fix, and on one that drops only a Tctl of 0 and counts the clock settings as
  readings); `a_limit_above_the_ceiling_of_its_unit_is_dropped_and_the_readings_kept` (item 292 review L3, fails
  before the fix), `limits_up_to_the_ceiling_of_their_unit_are_kept`,
  `the_ceiling_of_each_limit_is_the_stores_bound_for_its_reading`;
  `a_run_of_the_records_of_2026_11_06_is_skipped_and_the_helper_keeps_running` (follow-up review I-2, fails on the
  previous order with `a_record_whose_every_reading_is_0_is_refused` and
  `every_refusal_detail_starts_with_the_prefix_the_staged_steps_allow`).
- **Instances**:
  - 2026-11-06: the Ryzen Master SDK record (`rmsdk_helper::judge`, fixed).
  - 2026-11-16 (item 292, D4): records stored 2026-11-08 to 2026-11-10 in runs of up to 21 minutes: Tctl 0 °C,
    PPT 0 W, TDC and EDC 0 A and core voltage 0 V, some beside a TDC limit of 3 910.9 A or an EDC limit of 9.8e8 A,
    which the low-limit judge let through; the 7-day CPU temperature chart of Measurements fell to 0 °C (found with
    `perfy export` of `cpu.tctl` over 7 days: only the `rmsdk` source held zeros, the `pawnio` Tctl none; the
    rollups and the window only showed them). The collector stores 10 of the record's 16 fields, so the exports
    do not show the clock settings and four readings of those records. Fixed in `rmsdk_helper::judge`: a record
    whose every reading is 0 is a failed read whatever its limits and clock settings, and in any other record each
    reading and clock setting of exactly 0 is dropped. Other zero-initialised records: ADL `AdapterInfo` and NVML
    `PciInfo` (identity, not readings), the shim's identity and diagnostics records (staged probe), and its own
    `CpuRecord`, which it fills field by field from `CPUParameters`. Checked in the code, not affected: D3DKMT GPU
    temperatures (0 is the "not
    reported" sentinel, absent), the NVMe composite temperature (0 K absent), CCD temperatures (valid bit 11),
    Intel core temperatures (valid bit 31), ACPI thermal zones (0 K is out of range, flagged IMPLAUSIBLE), NVML (an
    error code, not 0, when not read). Checked in 8 days of stored data (2026-11-08 to 2026-11-15, every stored
    temperature series of the development PC): no value at or below 0.5 °C from the `pawnio` Tctl (lowest 42.5),
    CCDs, DIMMs (SPD5118), the Kraken coolant, ADLX and D3DKMT GPU temperatures, NVMe and SATA drives; the 12
    unnamed NCT6687D-R inputs (`board.temp`, temp4 to temp15) read 0 throughout: unconnected inputs, BC-286, which
    Now and Components hide (`Model::is_unconnected`).
  - 2026-11-16 (item 292, security review L3): the limits were judged from below only (`MIN_LIMIT`; the store's
    `P_LIMIT` reaches 1e9), so the same SDK failure stored a TDC limit of 3 910.9 A, an EDC limit of 9.8e8 A and a
    PPT limit of 7.8e8 W. Fixed in `rmsdk_helper::judge`: a limit above the store's bound for its unit (3 000 W,
    3 000 A, 200 °C) is dropped. Checked, not instances: the Intel PL1 and PL2 limits and the PL1 time window are
    decoded from fields of fixed width (`board::msr::pkg_power_limit`), which `P_LIMIT` covers.
  - 2026-11-16 (item 292 follow-up review I-2): the low-limit judge ran before the zero judge, so a record of zeros
    with a PPT limit below 1 W or two low limits (the #152 record of 2026-11-06 itself: every value 0, TDC and cHTC
    limits 0, a PPT limit of 0.2 W) was a failed read, five of which restarted the helper and initialised the SDK
    again, while the same record with plausible or high limits was skipped (item 292 review L1). The reason for the
    difference was never established. Fixed: the zero judge runs first (`rmsdk_helper::judge`); the low-limit
    judge keeps the records with a reading that is not 0, or none present. Searched: the PawnIO helper's two
    treatments of a Super I/O cycle, a failed cycle for an all-0xFF image (SG5-F05) and a contended one, cannot
    meet: a held bus mutex reads nothing, and a busy controller is one whose page register does not read 0xFF
    (`PAGE_FREE`), which a floating range does.

- **Class**: the number of columns (or another shape) follows what a part measured in an earlier pass (a card wider
  than its column), and that record depends on what was drawn before (forms inside adapting parts, values, widths the
  window passed through), so one window width gives different layouts depending on the way to it, and the layout
  jumps during a resize.
- **Seen in**: observed in use on 0.1.878 (2026-11-06: the columns jumped around), the third report of Now's columns after
  BC-305 and BC-2900. Reproduced by `ui_now_columns` (widen by 20 points and narrow again). Two measured loops fed
  each other: `now::Fit` and each card's `WideForm`.
- **Search**: `rg -n "request_discard|WideForm::new|insert_temp" crates/perfy/src/ui`: does the record change a shape
  outside the part that measured it? `WideForm` in Now's CPU card and History's legend tables (the part's own form) and
  `history::legend::kept_width` (BC-2900) are fine.
- **Prevention**: a page's shape comes from its width alone (`now::per_row`, fixed thresholds chosen from measured full
  forms, DEC-178), never from a measurement; a part adapts only inside its own frame (`WideForm`) and what still does
  not fit is clipped at its column's edge (`widgets::card_columns`). A measured width counts everything the part draws
  (`cards::entity_block` left out its frame's stroke, fixed).
- **Regression test**: `ui_now_columns` (widening and narrowing from 640 to 2 400 points, both themes); `ui_widths`
  `now_keeps_its_columns_while_a_card_is_wider_for_a_moment`; `now::tests::sections_per_row_follow_the_page_width`,
  `a_wider_page_never_has_fewer_columns`.
- **Instances**:
  - 2026-11-06: Now's columns and board card (`now::Fit` removed; the board's inner columns are a `WideForm`) (fixed).
  - 2026-11-06: the GPU and storage blocks' measured width lacked the frame's stroke (fixed).

### BC-2928 A device code of this machine copied into a fixture

- **Class**: a test fixture or example takes a real value from this PC that leakcheck did not know as an identifier:
  a device's instance path (the generated `6&...&0&...` part, which carries the slot path) or a monitor's EDID code.
  Each one names this PC's parts beyond their model, and it reaches every published snapshot.
- **Seen in**: 2026-11-09, the privacy audit (#183): the GPU's instance path in four test files and the monitor's EDID
  code in two, already in both published snapshots, while the other fixtures used invented values (`ABC 1234`).
- **Search**: leakcheck itself, which now reads every present device's instance path of depth 4 or more and USB
  serials, and every monitor Windows has seen (`Enum\DISPLAY`). Searched 2026-11-09: the six files above (fixed);
  `npu_shift_tests.rs` holds a depth-3 path from another machine's PCI root (`3&11583659`, the same on most PCs),
  which the rule leaves out.
- **Prevention**: the leakcheck categories "device instance ID" and "monitor EDID code" (xtask `leak.rs`).
- **Regression test**: the gate's leakcheck step (it fails on the old values; checked 2026-11-09).
- **Instances**:
  - 2026-11-09: the GPU instance path and the monitor EDID code (fixed; the published snapshots keep them).

### BC-2927 Package 0 taken for the whole CPU

- **Class**: a CPU value, label or count reads the first package (`cpu/pkg0`, `cpu_package(0)`, `kind(0, ..)`,
  `group_label(0, ..)`, the first package series found) as if it were the machine's, so a machine with two
  processors shows one processor's load as the CPU load, repeats group and core names, and counts one processor's
  cores.
- **Seen in**: 2026-11-09, #59's kittest with two packages (#182): Now's headline read package 0's load (30 % while
  the machine averaged 40 %), "All cores" twice, cores 0-3 twice, Components "Cores = 4".
- **Search**: `rg -n "pkg0|cpu_package\(0|kind\(0, |label\(0, |package == 0"` over
  `crates/perfy/src` and `crates/perfy-analyze/src`. Searched 2026-11-09: `cpu_view::Topology` label, kind, V-Cache and core-name methods (fixed: they take the
  package; names carry "(P2)" on several processors, DEC-190); Now's package block, group table, per-core table,
  scheduler table and CPU tile (fixed); Measurements' group lines, their colours and per-core titles (fixed); the
  heat strip's group labels (fixed); model entity labels (fixed); Components' cores and logical processors (fixed:
  machine totals, "Cores, processor 2"). Searched again 2026-11-09 for #184, adding `crates/perfy-collector/src`
  and `crates/perfy-collect/src`: the classifier's package-level readings (fixed: `mapper::Values` per package,
  combined over every package; `Layout::package` stays the entity the CPU labels are stored on); X.cooling's clock
  scan (`workload_cmd::ClockSeries`, fixed: every package, the clock package's clock as the classifier reads it;
  #193 also the cool-start limits and the stored reference clock of `cool_start_clock` and `reference_since`); the
  broker's MSR and SDK series on `cpu/pkg0` (`broker_client`, read from one package; `advice_cpu`'s D14 reads them
  there; recorded in cpu-support.md §1.1); `record::entity_of`, `recompute` and `workload_cmd::reference_since`
  (the label entity, correct). Left, each correct or recorded in cpu-support.md §1.1: D5 and lesson 1.3 (package
  0's L3 facts, single-socket V-Cache parts); `cards::missing_what` and
  timeline's "cores parked" (`kind(0, 0)`, a word choice that holds on every package of a server part); test
  fixtures and examples that build one package on purpose. The power estimate (`power::sources`: one CPU power
  series, the first package's load) was fixed by #185, the Measurements navigator (`navigator::series`: the first
  package's load) by #186.
- **Prevention**: the per-package accessors of `cpu_view` take the package; `CpuSeries::machine_load` is the one
  machine-wide load of the window; the processors are learnt from the series keys (`Model::cpu_facts`), not from an
  inventory fact alone.
- **Regression test**: `perfy` `ui_two_sockets` (eleven tests, both themes, each failing on the old code; #185:
  `the_power_estimate_adds_every_processors_cpu_power_in_both_themes`,
  `a_processor_without_power_is_left_out_and_named_in_both_themes`; #186:
  `the_navigator_reads_every_processors_load_in_both_themes`); `navigator::tests::
  the_overview_draws_the_machines_mean_and_highest_load_by_logical_processors`; `power::tests`
  `several_processors_add_their_cpu_power_and_one_without_a_value_is_left_out`,
  `the_load_of_several_processors_is_the_machines`, `a_range_on_two_processors_adds_both_and_names_the_one_left_out`;
  `cpu_view::tests::two_processors_mark_every_group_and_core`,
  `the_keys_alone_tell_two_processors_and_one_stays_unmarked`; `perfy-analyze`
  `mapper::tests::two_processors_give_the_machine_wide_load`, `two_processors_give_the_readings_of_every_package`,
  `a_temperature_comes_with_the_limit_of_the_package_nearest_it`,
  `a_limit_hit_by_the_second_processor_only_is_classified`; #193:
  `two_processors_give_each_packages_readings_and_the_clock_packages_values`,
  `the_package_clock_is_the_busiest_packages`, `a_garbage_or_missing_limit_on_one_package_does_not_hide_the_others`,
  `the_power_limit_pairs_each_packages_power_with_its_own_ppt_limit`,
  `a_garbage_value_on_one_package_leaves_the_other_classified`, `sparse_package_numbers_are_two_packages`,
  `a_package_with_values_and_no_limits_is_compared_with_tjmax`; `perfy-collector`
  `workload_cmd::tests::the_clock_series_of_every_package_are_read`, `the_clock_of_a_second_is_the_busiest_packages`.
- **Instances**:
  - 2026-11-09: Now, the CPU tile, Measurements, the heat strip, the entity labels and Components (fixed, #182).
  - 2026-11-09: the classifier's package-level readings (temperatures, throttle bits, PPT, PL1 and PL2, package
    clock and power) and X.cooling's clock scan read package 0 only (fixed, #184).
  - 2026-11-09, review of #184: its combination judged validity more loosely than the tag rules (a garbage cHTC or
    a package without its own limit chose the wrong package), paired a package's power with another's PPT limit,
    took the lowest (possibly idle) package's clock; the cool-start limits and the stored reference clock were read
    from `cpu/pkg0` only (fixed, #193: each package judged in the tag rules, the busiest package's clock).
  - 2026-11-09: the power estimate read one CPU power series and the first package's load, under-reporting two
    sockets (fixed, #185).
  - 2026-11-09: the Measurements navigator drew the first package's load (fixed, #186).

### BC-2926 Two hosts that each build their own list of the same providers

- **Class**: the service and the console host each assembled the providers fed by the agent; a provider added to
  one list (`nvml`, CP.1) was missing from the other. The tests and the development runs use the console host, so
  they all passed while the installed service never stored the source.
- **Seen in**: 2026-11-09, the third T4 session (#170, 0.1.947): Sensors & coverage said "This version of
  the service does not report NVIDIA GPU (NVML)"; `crates/perfy-collector/src/service.rs` registered `adlx` and
  `adl` only, `main.rs` all three.
- **Search**: every provider registration in both hosts (`rg -n "providers\.(push|extend)|Provider::new\("
  crates/perfy-collector/src/service.rs crates/perfy-collector/src/main.rs`). Searched 2026-11-09: the agent's
  providers (fixed); the OS providers (`runtime::providers`) and the broker's (`broker_client`) already come from
  one function each; frame timing differs on purpose (the service attaches to the installed PresentMon, the console
  host to a given process).
- **Prevention**: `agent_hub::providers` is the one list of the agent's providers; both hosts extend theirs with it.
- **Regression test**: `perfy-collector` `agent_hub::tests::the_agent_providers_cover_every_agent_source_including_nvml`
  and `agent_hub::tests::both_hosts_take_the_agent_providers_from_the_one_list` (fails on the old service.rs).
- **Instances**:
  - 2026-11-09: the service's agent providers, without `nvml` (fixed).

### BC-2925 A cause stated from a missing list entry rather than from what is known

- **Class**: the window states a cause from the absence of something (no status entry for a source, a generic
  reason code, a token that is elevated) and picks the most general cause, while what it knows points to another:
  an agent source is missing because no agent runs, a broker source because the broker service is not installed,
  PresentMon's `NotPresent` is a feature not installed, an elevated built-in Administrator has no standard window.
  The text is then wrong, and a component can even read as Supported with the good dot.
- **Seen in**: 2026-11-09, the T4 session (Windows Server 2025, Core feature only, built-in Administrator): the
  GPU row read "Supported" and "not known. This version of the service does not report NVIDIA GPU (NVML)"; the CPU
  and Board sensors rows "This version of the service does not report Board sensors (PawnIO)"; the Frames tile
  "Frame timing (PresentMon): the device or data source is not present"; the agent banner "This window runs as
  administrator ...: open Perfy from a standard window to start it".
- **Search**: `rg -n "does not report|not reported by|not in the status|version of the service|older service"
  crates/perfy/src`; every `None` arm of `Model::source_status` and `Input::statuses.get` (`rg -n "source_status\(|
  statuses.get\(" crates/perfy/src`); every use of `ReasonCode::describe` and `reason_sentence` for `NotPresent`
  of a source that is a feature (`presentmon`); every refusal of `AgentOffer`. Searched 2026-11-09:
  - `ui::support::got` (the Hardware support card, also `perfy report --hardware` and "Copy these lines"): fixed
    through `source_names::unlisted`.
  - `pages::now::cards::absence_reason` (the Now cards' lines and the Frames tile): the unlisted broker sources
    and PresentMon's `NotPresent` fixed; `reason_phrase` (value rows) says "not installed" for PresentMon.
  - `pages::sensors::reason_line` (the Sources table): PresentMon's `NotPresent` fixed through
    `source_names::source_reason_sentence`.
  - `ui::local::AgentOffer::refusal`: the built-in Administrator without a split token fixed; the refusals start in
    lower case after their colon.
  - Sensors & coverage's Agent line named the agent's GPU sources "ADLX, ADL" without NVML: fixed.
  - Not instances: `cli::hwreport`'s "not in the status" (a fact of the status, with the codes); the `None` arms of
    `Model::not_collected`, `tone::absence_tone` and the row states (no cause stated); `pawnio`'s `NotPresent`
    ("PawnIO not configured", the broker's own detail).
  - Not determinable in the window: whether the machine is a virtual machine (the inventory has the maker and model,
    no hypervisor fact), so no virtual-machine sentence.
- **Prevention**: a missing status entry goes through `source_names::unlisted` (agent source and no agent, broker
  source, else this service does not have it); a reason a source narrows goes through
  `source_names::source_reason_sentence`.
- **Regression test**: `perfy` `ui_support::an_nvidia_gpu_without_an_agent_is_not_checked_and_says_why_in_both_themes`,
  `ui_support::without_the_hardware_broker_the_rows_say_it_is_not_installed_in_both_themes`,
  `ui_support::the_sources_table_says_that_frame_timing_is_not_installed_in_both_themes`,
  `ui_now::optional_features_not_installed_are_named_as_such_in_both_themes`,
  `ui_agent_autostart::the_built_in_administrator_is_told_to_sign_in_with_a_standard_account`,
  `local::tests::the_built_in_administrator_is_told_to_sign_in_with_a_standard_account` (each fails without the
  fix).
- **Instances**:
  - 2026-11-09: the Hardware support card, Now's absence lines and Frames tile, the Sources table, the agent
    refusal (fixed).

### BC-2924 A state that can be judged only after a delay, shown as its opposite until then

- **Class**: the window can tell that a device is gone only after the first seconds of a connection (its first
  sample may still come), and until then draws it as present: rows or chart lines that disappear a few seconds
  later. The safe order is the reverse: leave out what has no current reading while the state cannot be judged, and
  add it when it reads.
- **Seen in**: 2026-11-09, observed in use: on Now, USB sticks seen earlier showed their rows for about 10 s before
  folding into "Not connected"; Measurements also charted them by default for those seconds (LE-11 rebuilt the
  defaults afterwards).
- **Search**: every use of the start window (`rg -n "tone::starting|FIRST_READING_US|not_collected" crates/perfy/src`).
  Searched 2026-11-09: the device blocks of the Disks, Network and GPU cards and Measurements' default charts
  (fixed, `Model::awaiting_first_reading`); the "no sample yet" rows and calm tones of the first seconds are the
  intended order (a present sensor whose first reading is late is shown calm, never removed); the late-first-sample
  rule (LD-02) only delays a warning.
- **Prevention**: `Model::awaiting_first_reading` names the state; a device block waiting for its first current
  reading is drawn neither as rows nor as gone, and a default chart leaves out a waiting series while another of
  the chart reads (old data as a whole keeps every series).
- **Regression test**: `perfy` `ui_now::a_drive_that_never_reported_is_one_calm_line`,
  `ui_now::a_gpu_that_disappears_collapses_to_one_line_and_expands_when_it_returns` and
  `ui_now::the_default_charts_leave_out_a_drive_the_service_no_longer_reads_in_both_themes` (each fails in the first
  seconds without the fix).
- **Instances**:
  - 2026-11-09: Now's device blocks and Measurements' default charts (fixed).

### BC-2923 A cleanup between test cases that fails silently

- **Class**: test cases share one machine and rely on a cleanup step to start from the same state; the cleanup
  fails without an error (a command whose exit code is ignored, a folder whose descriptor refuses the remover), so
  every later case runs on the leftovers and tests something other than what it says, while still reporting results.
- **Seen in**: 2026-11-09, `scripts/dev/sandbox-cases.ps1` (#169): the baseline uninstall keeps
  `C:\ProgramData\Perfy` with the service's descriptor; `rmdir /s /q` as the Sandbox's administrator could not
  remove it and said nothing, so from the second case on the planted fixtures went onto an existing Perfy folder
  (the first full run with 0.1.947).
- **Search**: every cleanup between cases in the test scripts (`rg -n "rmdir|Remove-Item|Invoke-PlantRemoval|cleanup"
  scripts/dev scripts/admin/tests`). Searched 2026-11-09: the Sandbox cases (fixed); the standard-user cases stop at
  the first case that changes the product and name the recovery; the behaviour tests use a new temporary folder per
  test.
- **Prevention**: the cleanup re-owns and grants the folder to Administrators by SID before removing it, removes
  every `Perfy*` entry (quarantine folders too), and each case records `startedClean` from the state before its
  plant, so a dirty start shows in the result.
- **Regression test**: the Sandbox run (`startedClean: true` for every case in `sandbox-cases-<UTC>.json`, run
  2026-11-09T12:07Z).
- **Instances**:
  - 2026-11-09: the Sandbox cases' plant removal (fixed).

### BC-2922 A retry inside the process whose state caused the failure

- **Class**: a tool fails because of state that earlier work left in its own process (a cache, a dynamic assembly,
  a loaded module); the caller retries in the same process, which fails the same way, and the retry passes only
  when the failure was a true one-off.
- **Seen in**: 2026-11-09, the gate's PowerShell step (`xtask/src/powershell.rs`, #163's retry of BC-2915):
  PSScriptAnalyzer 1.25.0, analysing every tracked script in one `pwsh.exe`, threw twice in a row on
  `scripts/admin/PerfyAdmin.psm1` ("Object reference not set", then "You cannot have more than one dynamic module in
  each dynamic assembly") in three of four gates of #173, while the same file alone passed in 15 s with no finding.
- **Search**: every retry in xtask and the scripts (`rg -n "retry|re-run|attempt" xtask/src scripts --glob
  '!*.md'`): is the retried work stateful within the process? Searched 2026-11-09: the analyzer loop (fixed); the
  gate's other steps run each tool in its own process; the staged scripts' retries (msiexec, service queries) start
  a new process or query the OS each time.
- **Prevention**: a tool crash is retried in a new process; the analyzer's retry lists the file
  (`powershell-retry:`) and `analyze` runs it again in a new `pwsh.exe` with `PERFY_PSSA_LAST=1`, where a crash
  fails the step.
- **Regression test**: `xtask` `powershell::tests::one_analyzer_crash_is_retried_in_a_new_process_with_a_visible_note_and_the_step_passes`
  (counts the analyzer's process ids: two),
  `powershell::tests::a_second_crash_in_the_new_process_fails_the_step_with_both_messages`.
- **Instances**:
  - 2026-11-09: the gate's analyzer retry (fixed).
### BC-2921 A test harness that stops meeting a precondition the product added later

- **Class**: a test script that is not part of the per-commit gate builds its own inputs (an account, a folder, a
  property) to the product's rules of the day; when the product later adds a check on those inputs, the script keeps
  passing the old shape, and its next run fails every case on the new check instead of testing what it was written
  for.
- **Seen in**: 2026-11-09, `scripts/dev/sandbox-cases.ps1` (#169): the Sandbox's planting account, made with ADSI
  and never signed in, was passed as `READER_SID`; `PerfyConfigure` refuses a reader with no profile, so the baseline
  install and every case after it ended with 1603 ("has no profile on this machine"). The script had not run since
  that check was added.
- **Search**: every script that creates an account or passes `READER_SID` (`git grep -n "READER_SID\|Create('User'"
  -- scripts`). Searched 2026-11-09: the staged flows pass the signed-in user's SID; `msi-standard-user.ps1` passes a
  fixed fake SID on purpose (T7, a property that must be ignored); the std-account flow's account is not a reader.
  That one instance only.
- **Prevention**: the script creates the account's profile with a first logon (`Start-Process -Credential
  -LoadUserProfile`) and records `readerProfile` in its result; a script outside the gate is run, not only parsed,
  after a change to the precondition it feeds (here: the Sandbox run of #169).
- **Regression test**: the Sandbox run itself (`sandbox-cases-<UTC>.json` records `readerProfile: true` and the
  baseline's exit code); the gate only parses the script and runs it with `-WhatIf`.
- **Instances**:
  - 2026-11-09: `sandbox-cases.ps1` planting account without a profile (fixed).

### BC-2920 A PowerShell function's progress line mixed into its return value

- **Class**: in PowerShell everything a function writes to the output stream is part of its result; a function that
  logs a progress line with Write-Output (or a helper built on it) and then `return $value` hands its caller an array
  of the line and the value.
- **Seen in**: 2026-11-09, `Expand-PerfyPackage` in `scripts/dev/nvidia-session.ps1` (item 12): `Write-Step` uses
  Write-Output, so the caller got `@('<time> extraction exit code 0', '<folder>')` and `Get-ChildItem` refused the
  log line as a path ("A drive with the name '23' does not exist"); found by a local probe-only dry run before the
  bundle went out.
- **Search**: every tracked script, with an AST scan for functions that `return` a value and call `Write-Step` or
  `Write-Output` outside an `Out-Host` pipeline or an assignment (`git ls-files 'scripts/*.ps1' 'scripts/*.psm1'`).
  Searched 2026-11-09: that one instance only.
- **Prevention**: progress lines in a value-returning function go to `Out-Host`; the session scripts' test runs the
  same AST scan.
- **Regression test**: `scripts/dev/tests/NvidiaSession.Tests.ps1` (the BC-2920 scan over `cloud-nvidia.ps1` and
  `nvidia-session.ps1`; it fails on the unfixed line).
- **Instances**:
  - 2026-11-09: `Expand-PerfyPackage` (fixed).

### BC-2919 A dialog the engine builds partly, linked as if every control existed

- **Class**: Windows Installer creates only some controls of an engine-driven dialog (the Error dialog creates only
  the buttons a message needs); a Control_Next link to a control that was not created makes the dialog fail with
  internal error 2814, so the user sees "unexpected error" instead of the message.
- **Seen in**: 2026-11-08, the 0.1.900 package was double-clicked on a machine without the VC runtime: instead of
  the launch condition's message, error 2814 with arguments `PerfyErrorDlg, ErrorText, A` (the seven buttons were in
  one tab cycle; Microsoft's Error Dialog page says their focus should not be linked through Control_Next).
- **Search**: the dialogs whose controls the engine creates or drops itself (`rg -n "ErrorDialog|FilesInUse|KeepModeless" installer/perfy.wxs`) and every Control_Next of the golden tables (`installer/expected/tables.txt`, `[Control]`). Searched 2026-11-08: the Error dialog (fixed: the buttons TabSkip, no Cancel flag, as WiX's standard ErrorDlg); FilesInUse is created whole by the engine (its list is filled, not dropped); no other dialog is engine-built.
- **Prevention**: the MSI lint's `tab_order` rule: on the Error dialog no button has or is a Control_Next and
  Control_First is ErrorText; on every dialog each Control_Next names a control of the same dialog.
- **Regression test**: `perfy-msi-lint` `rules::tests` (the reviewed tables pass; the mutations "error dialog button O
  is in the tab order", "links to the error dialog button A", "names a missing next control", "the error dialog's
  first control"); the 0.1.900 tables fail the rule with one problem per linked button.
- **Instances**:
  - 2026-11-08: `PerfyErrorDlg` (fixed, package 0.1.934 and later; to be seen in full UI in the Sandbox run).

### BC-2916 Two runs of a build-and-test step sharing one target directory

- **Class**: a step that builds and then executes binaries in the shared `target` folder can run twice at once
  (an orphaned process whose shell was killed, a second session); each run rebuilds and starts the same files, so
  both fail in ways that say nothing about the code (DLL initialisation failures 0xc0000142 in test processes, a
  red gate).
- **Seen in**: 2026-11-08: a gate whose shell was killed kept running as an orphan; a second `cargo xtask check`
  in the same checkout collided with it.
- **Search**: `rg -n 'env!\("CARGO"\)' xtask/src` (every cargo child of xtask). The gate is the only command that
  also runs the freshly built executables for tens of minutes; the others (`hardening`, `msi`, `manifests`,
  `screenshots`, `bench-format`, `graph`, `inventory`) only build, and cargo serialises builds with its own lock on the
  build directory. A build running while a gate's tests execute is not covered (open point). Searched 2026-11-08.
- **Prevention**: `cargo xtask check` takes an exclusive lock for the whole run, per target directory
  (`CARGO_TARGET_DIR`, else the checkout's `target`): `xtask-check.lock`, opened with share mode 0 and kept open
  until the process ends, so the operating system releases it when the process dies and no stale lock exists. A
  second run is refused at once, before any step, with `another cargo xtask check is running in this checkout (pid N,
  started <UTC>); wait for it or stop it`, read from `xtask-check.owner`, which the holder writes after taking the
  lock.
- **Regression test**: `xtask` `checklock::tests`: `a_second_lock_on_the_same_directory_is_refused_with_the_holders_details`
  (fails when the share mode is not 0), `the_lock_is_free_again_once_the_first_is_dropped`,
  `different_directories_do_not_block_each_other`,
  `a_lock_held_by_another_process_is_refused_and_freed_when_that_process_dies`,
  `a_refusal_without_an_owner_file_still_says_what_is_wrong`,
  `the_target_directory_is_cargos_variable_or_the_checkouts_target`.
- **Instances**:
  - 2026-11-08: `cargo xtask check` (fixed).

### BC-2915 A tool's own crash taken as a finding, or retried silently

- **Class**: a gate step runs an external analyzer over many files and treats "the analyzer threw" like "the file
  has a finding" (a red gate with nothing to fix, 40 minutes lost), or hides the crash behind a silent retry (the
  flakiness is never seen and never counted).
- **Seen in**: 2026-11-08: the PowerShell step of `cargo xtask check` failed with `Object reference not set to an
  instance of an object.` thrown by `Invoke-ScriptAnalyzer` (PSScriptAnalyzer 1.25.0) on a file that passes on a
  re-run; an earlier fix retried silently up to three times (PROGRESS item 135).
- **Search**: `rg -n "Invoke-ScriptAnalyzer" -g "*.rs" -g "*.ps1" -g "*.psm1"` (one instance, the gate step) and
  `rg -n "attempt|retry|retried" xtask/src` (no other retry). The other gate tools (`cargo deny`, `cargo vet`,
  `cargo nextest`) report findings and failures through one exit code and are not separable; they are not instances.
  Searched 2026-11-08.
- **Prevention**: a throw is told from a finding inside the snippet (`try`/`catch` per file): a throw is analysed once
  more and printed as `powershell: PSScriptAnalyzer crashed on <file> (<message>); re-run once` (also when the step
  passes); a second throw on the same file fails the step with both messages (fail closed); findings are never
  retried.
- **Regression test**: `xtask` `powershell::tests`: `one_analyzer_crash_is_retried_with_a_visible_note_and_the_step_passes`,
  `a_second_crash_on_the_same_file_fails_the_step_with_both_messages`, `a_finding_fails_the_step_and_is_never_retried`,
  `a_clean_file_is_analysed_once_and_passes`, `a_missing_script_fails_the_step_without_calling_the_analyzer`,
  `notes_keeps_only_the_recovered_crash_lines` (the snippet runs in `pwsh.exe` with a stand-in
  `Invoke-ScriptAnalyzer`; the first two fail with the old snippet).
- **Instances**:
  - 2026-11-08: the PowerShell step's analyzer loop (fixed).

### BC-2914 A security check written against one Windows edition's default ACLs

- **Class**: a check that refuses any non-admin writer carries an exception for the standard entry of a system
  folder as Windows 11 sets it; another edition (Windows Server) or version sets the same right through another
  trustee or flag, and the check refuses a default machine: a service that never starts, a vendor library never
  loaded.
- **Seen in**: 2026-11-08, the first T4 session on Windows Server 2025: `C:\` grants Users "create folders" with the
  container-inherit flag (`(A;CI;LC;;;BU)`) where Windows 11 grants Authenticated Users the same right without flags;
  the volume-root exception of `perfy_win::secdesc` knew only the latter (DEC-187). Again 2026-11-09 in Windows
  Sandbox (#169): `C:\` gives Authenticated Users Modify (`(A;OICI;0x1301bf;;;AU)`); the service refused its image.
  An exact-entry exception fails on each new image.
- **Search**: every exception for a standard system-folder entry (`rg -n "FolderPlace::|AUTHENTICATED_USERS|USERS &&|PROGRAM_DATA_USERS" crates/perfy-win/src/secdesc.rs crates/perfy-collect/src/inventory.rs crates/perfy-collector/src/programdata.rs`) and the admin scripts' writer scans (`scripts/admin/PerfyAdmin.psm1`, `TrustedWriterSids`): is the entry known on each supported edition? Searched 2026-11-08: the volume root (fixed); the `%ProgramData%` entry for Users `(A;CI;DCLCRPCR;;;BU)` is the same on Windows Server *(likely; unverified until the next Server session)*; the service tree under `C:\ProgramData\Perfy` has Perfy's own descriptors, not a system default; the admin scripts' scan only reports writers (PATH repair on this machine) and starts nothing.
- **Prevention**: where the place allows it, the exception is stated by rights rather than by known entries:
  on a volume root only the rights that can replace an existing entry count (DEC-188); an exact-entry exception
  (`%ProgramData%`, DEC-107) has a test with each edition's complete default DACL, read from a real machine, and the
  Sandbox run (#169, `sandbox-cases-<UTC>.json` records `C:\`, `Program Files` and `ProgramData`) checks a clean
  Windows 11 image before any paid session.
- **Regression test**: `perfy-win` `secdesc::tests::rights_that_only_create_entries_are_ignored_on_a_volume_root_only`
  (Windows 11, Server and Sandbox entries; fails with the exact-entry rule),
  `secdesc::tests::each_right_that_can_replace_an_entry_refuses_on_a_volume_root`,
  `secdesc::tests::the_default_windows_server_root_passes`.
- **Instances**:
  - 2026-11-08: the volume-root exception (fixed, DEC-187).
  - 2026-11-09: the same exception on Windows Sandbox's root (fixed by the rights-based rule, DEC-188).

### BC-2913 A peak taken from readings of a source that was failing at the time

- **Class**: a rule takes the highest stored value of a vendor reading over a window, and a source that was failing
  (blocked, returning defaults) stored impossible values with a few spikes among them; the spike becomes the peak and
  the rule a confident Alert.
- **Seen in**: 2026-11-07, the D2 Alert "SoC voltage peaked at 2.34 V": the Ryzen Master SDK, blocked by AMD
  Software on 2026-11-06, stored 0 V most of the day with 2.344 V and 1.523 V spikes (#160, DEC-181).
- **Search**: the peaks of stored vendor series that advice or Compare reads (`rg -n "peak|max\(" crates/perfy-collector/src/advice_cmd.rs crates/perfy-collector/src/workload_cmd.rs`): is a peak taken from a window in which the same source also read impossible values? Searched 2026-11-07: the SoC voltage only; the VRAM peaks use usable samples of ADLX's per-process memory and the commit peak Windows counters.
- **Prevention**: a peak of a vendor reading comes from hours whose readings are all possible (`SocFold`); the metric's
  plausible range is narrow enough to flag a failing source's values when stored (`P_SOC_VOLT`).
- **Regression test**: `perfy-analyze` `advice::inputs::tests` (`an_hour_with_an_impossible_reading_is_left_out_with_its_peaks`,
  `a_spike_above_the_range_takes_its_whole_hour_with_it`, `a_sample_flagged_implausible_leaves_its_hour_out`,
  `the_soc_range_takes_healthy_readings_only`); `perfy-collector` `query_advice`
  `an_hour_of_impossible_soc_readings_raises_no_alert`.
- **Instances**:
  - 2026-11-07: the D2 SoC voltage summary (fixed: `SocFold`, `P_SOC_VOLT`).

### BC-2911 A staged check that fails the installation on a source that something else blocks

- **Class**: a staged install or re-enable step judges a reading state that depends on other software (another program
  holding the vendor SDK or a bus) as a property of the installation, so a correct install ends with exit code 1 and
  the real result is buried under a false failure.
- **Seen in**: the 0.1.878 `msi-upgrade-pawnio` run (2026-11-06): all install checks passed but `helper-running`
  failed on `rmsdk: Unavailable (Transient): GetCPUParameters: not readings (PPT limit 0.0 W)`, the #152 refusal, caused
  by AMD Software's `CPUMetricsServer.exe` (#148, #153).
- **Search**: step functions of `scripts/admin/PerfyAdmin.psm1` that read the broker's state events
  (`Get-PerfyHelperRunningProblem` and its callers `Invoke-PerfyMsiUpgradeStep`, `Invoke-PerfyHelperReenableStep`) and
  `Get-PerfyPawnioRunningProblem` (the SG5 PawnIO batch is a reading test: kept).
- **Prevention**: after a verified start (side-effect check passed, SeChangeNotifyPrivilege only), a newest state on an
  allow-list is recorded with a note (`Test-PerfyEvidenceOutside`, `Get-PerfyHelperRunningDetail`): `Unavailable
  (Contended)`, and for rmsdk the non-fatal `Unavailable (Transient): GetCPUParameters: Sdk(` and
  `...: GetCPUParameters: not readings (`; not the whole of `Transient` (review M1). `Disabled`, `CrashLoop`, `Hung`,
  `Panicked`, other details, and an outside failure without a verified start still fail (SG5-F10). The last prefix is
  the helper's `rmsdk_helper::NOT_READINGS`, which starts every refusal of its judge, and `Sdk(` is the helper's read
  error for an SDK status (`rmsdk_helper::read_error`); a test of the helper checks both against this list (item 292
  review I1). Each recorded state carries the note its cause supports: a state whose cause is not established is
  waited for, bounded, and then recorded as such, never as a failure outside the installation
  (`Test-PerfyEvidenceUnfilled`, `rmsdk_helper::ZEROS`, item 292 follow-up review L-2).
- **Regression test**: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (HELPER-OUTSIDE: the 0.1.878 refused read, an SDK
  error status, a persisting Contended state, reasons and Transient details that still fail, a Transient PawnIO state,
  no verified start, exact reason names; item 292: the state events of records of zeros, alone, with the event
  budget's count and at the end of a run, recorded as no reading proven, waited for and then recorded, or followed by
  a reading; texts that are not records of zeros); `perfy-broker` `broker::rmsdk_helper::tests`
  `every_refusal_detail_starts_with_the_prefix_the_staged_steps_allow`,
  `the_staged_steps_allow_the_refusals_by_their_prefix` (the module lists the prefix),
  `the_staged_steps_allow_an_sdk_status_and_not_an_exception`,
  `the_staged_steps_know_the_states_of_the_records_of_zeros`.
- **Instances**:
  - 2026-11-06: `helper-running`, `pawnio-helper-running` of the upgrade and the re-enable steps (one shared function,
    fixed).
  - 2026-11-16 (item 292 follow-up review L-2), the converse: a pass with a note its cause does not support. The
    allow-list prefix `...: GetCPUParameters: not readings (` also covered the state of a skipped record of zeros,
    and `Get-PerfyHelperRunningDetail` then said that the reads fail "for a reason outside the installation", a
    cause established for #152 and `Sdk(` (AMD Software's `CPUMetricsServer.exe` holding the SDK), not for the
    records of zeros; a staged step whose helper never produced a reading passed with that note. Fixed: such a
    state is `Test-PerfyEvidenceUnfilled`'s, not an outside failure; `Wait-PerfyBrokerEvidence` waits for it as for
    `Contended` (5 s more at most) and records `zerosSeen`; the note says that no reading is proven and that the
    cause is not established. Searched: the other notes of the staged steps on broker states (the Contended note of
    `Invoke-PerfyMsiUpgradeStep`, the "not proven" note of a stopped driver in `Invoke-PerfyHelperReenableStep`):
    each says what its state proves.

### BC-2910 A test that takes an asynchronous end for done

- **Class**: a test acts as if an operation it started had finished when the call returned or a short bound passed
  (a process terminated, a background scan done): alone it passes, under a full gate's load the operation is still
  under way and the next step sees its leftover (a job's one active process still counted, a scan cut short).
- **Seen in**: #147 (2026-11-05/06): `perfy-win` `a_pipe_end_the_parent_keeps_is_never_inheritable` started a second
  child in a one-process job right after `TerminateProcess` of the first (6 failures in 60 runs under load);
  `perfy-collector` `a_totals_scan_longer_than_the_query_time_out_still_gives_a_diagnostics_reply` expected a scan on a
  below-normal thread with a 200 ms bound to finish.
- **Search**: `rg -n "\.kill\(" crates --type rust` followed by another start in the same job, and tests that assert
  the first result of a bounded background step; reproduce with `cargo nextest run --stress-count 60` while
  `cargo nextest run -p perfy` loads the machine.
- **Prevention**: wait for the end itself (`HelperProcess::wait` after `kill`), or ask again as the production code
  would (the next retry), never a fixed sleep.
- **Regression test**: the two tests themselves, stressed 150 and 80 times under load without a failure.
- **Instances**:
  - 2026-11-06: the two above (fixed); the other `kill` sites of `perfy-win` already wait.
  - Not reproduced: `perfy-collect` `a_suspend_flushes_the_pending_frames_and_the_sink_and_no_tick_runs_until_resume`
    ("a frame: Timeout" once on 2026-11-05; 300 runs alone and 80 under load passed).

### BC-2908 A staged step that moves aside a folder an installed component owns

- **Class**: a step written before a component was installed treats the component's live folder as a leftover to
  quarantine (move aside, then restore); once installed, the step renames the component's live data while it runs, or
  fails half-way.
- **Seen in**: #149 (2026-11-06): `Initialize-PerfyProbeFolder`, used by the M0b rm-probe and wksta-system parts,
  moves `ProgramData\Perfy` aside, since M3b the installed collector's store and logs; found while writing
  `rmsdk-diag` (#148), never run against the installed collector.
- **Search**: `rg -n 'Move-PerfyQuarantine|Initialize-PerfyProbeFolder|ProgramData.*Perfy' scripts/admin`: for each
  move, removal or re-ACL under a fixed path, does an installed Perfy own that path? The probe-service part, the MSI
  steps and `rmsdk-diag` are fine.
- **Prevention**: the folder helper refuses while the collector service exists, before anything is moved; new
  diagnostic steps write under the staging folder.
- **Regression test**: `scripts/admin/tests/ProbeBatch.Tests.ps1`, "an installed Perfy keeps its ProgramData folder";
  `ElevatedSeams.Tests.ps1` (the `-InstalledService` seam).
- **Instances**:
  - 2026-11-06: `Initialize-PerfyProbeFolder` (fixed; covers the rm-probe and wksta-system parts).

### BC-2918 A final-path check that refuses another spelling of the same path

- **Class**: a check compares the requested path with the handle's final path (`GetFinalPathNameByHandleW`,
  normalized, DOS volume name) as text; a requested path that names the same file in another spelling (an 8.3 short
  name such as `ADMINI~1`, a non-ASCII letter in another case) differs and is refused as if it were redirected, so a
  legitimate path fails and the refusal names no cause the user can act on.
- **Seen in**: 2026-11-08, the T4 cloud desktop: `perfy-agent --probe-nvml V:\perfy\results\probe-nvml.json` exited 1
  and left an empty file (`V:` was a provider-mapped drive, a real redirect, but the message said only "redirected"
  and the removal through the handle did not take effect); and `[IO.Path]::GetTempPath()` returns
  `C:\Users\ADMINI~1\...` for that account, which `perfy_win::outfile` refused although nothing was redirected.
- **Search**: `rg -n "GetFinalPathNameByHandleW|final_path|same_path|PathMismatch" crates`: for each comparison with a
  final path, can its input carry a short name or another case? Searched 2026-11-08:
  - `perfy-win` `outfile` `create_new` and `open_append`: fixed (long form and ordinal case-insensitive comparison).
  - `perfy-win` `fsobj::check_final_path` (`fsobj.rs:95`, used by `open_dir`, `hold_plain_file` and the other
    plain-file helpers): real instance, fixed (the same `vendor::final_names`). `perfy-collector query --data-dir
    C:\Users\ADMINI~1\...\d` (and `doctor`, `diagnostics`, `migrate`, through `datadir::hold_store_files`,
    `datadir.rs:172`) refuses the store as "a file that resolves to ..."; shown by a temporary test on this machine:
    `hold_plain_file` and `open_dir` on a short-name path return `PathMismatch`. `std::path::absolute` does not
    expand short names. The `ProgramData` and broker setup trees (`programdata.rs:143`, `setup/tree.rs:135,202`) take
    their paths from the known folder and constants: not an instance.
  - `perfy-win` `vendor` (`check_object`, `HeldFile::open`, the module path checks, `vendor.rs:483,581,713,1034`):
    paths from System32 and Program Files constants, the driver store as Windows reports it, and the loader's own
    module list: long names; a short name would fail closed. Not an instance.
  - `perfy-collector` `startcheck::image` (`startcheck.rs:55`): the image path the SCM started (the MSI writes the
    long path), compared with a constant; not a final-path check. Not an instance.
- **Prevention**: a final-path check calls `perfy_win::vendor::final_names`: it accepts the requested path or its
  long form (`GetLongPathNameW`, which resolves no reparse point and no drive mapping) and compares as the file
  system does (`CompareStringOrdinal`, ignoring case); its refusal names the requested and the actual path and what to do, and says when a file it created may
  remain.
- **Regression test**: `perfy-win` `outfile::tests::a_short_name_on_the_way_is_accepted_or_its_absence_reported`,
  `a_folder_name_in_another_case_is_accepted` (both fail with the former comparison),
  `a_junction_reached_through_its_short_name_is_still_refused`,
  `a_junction_on_the_way_is_refused_and_the_redirected_file_removed` (both fail when the comparison accepts any
  path), `a_redirect_refusal_names_both_paths_and_any_file_left_behind`;
  `fsobj::tests::a_short_name_on_the_way_is_accepted_or_its_absence_reported` (`open_dir` and `hold_plain_file`;
  fails with the former comparison),
  `fsobj::tests::a_junction_reached_through_its_short_name_is_still_refused`.
- **Instances**:
  - 2026-11-08: `perfy_win::outfile` `create_new` and `open_append` (fixed).
  - 2026-11-08: `perfy_win::fsobj::check_final_path`, reached by the store checks of `perfy-collector` (fixed).

### BC-2917 A start sequence that returns an error and leaves what it had already started running

- **Class**: a function that starts several things in turn (threads, lanes, a child process, a session) returns an
  error when a later step fails, without stopping the earlier ones: their threads keep running and sampling (or a
  child keeps running with nobody reading it) and hold what they hold, while the caller believes nothing started. A
  handle that only a `stop()` ends has the same hole when it is dropped on an error path.
- **Seen in**: 2026-11-08, review after the first Windows Server session: `perfy_collect::runtime::start_with`
  started the fast lane, then one lane per slow provider with `?`; a failed spawn returned the error and left the
  fast lane sampling. The supervisor-spawn failure set the stop flag but did not join, and dropped the
  lanes' handles with the supervisor.
- **Search**: `rg -n "thread::Builder|thread::spawn|\.spawn\(|Command::new" crates/*/src -g '*.rs'` (excluding tests),
  then each function that returns `Result` after more than one of them, or after one and another resource: does
  every `?` or `return Err` after the first step stop what the earlier steps started? A resource with a `Drop` that
  stops it (a `Listener`, an `InventoryTask`, an `Online`, a job object, a `Pipe`) is released by the early return and
  is not an instance; a bare `JoinHandle`, a child process outside a job, or a handle whose only end is `stop()` is.
  Searched 2026-11-08, `perfy-collect` (all of it) and the host, agent, broker, ipc, store and win start paths.
- **Prevention**: a start that can fail after a first step goes through one stop path (`stop_started_lanes`: raise the
  stop flag, wake, join, abandon after the stop timeout, as `RuntimeHandle::stop`); a handle with threads stops them
  in `Drop`; a failure point of the sequence is injectable (`start_inner`'s `fail`, `Supervisor::spawn_reader`),
  because a thread spawn cannot be made to fail for real.
- **Regression test**: `perfy-collect` `runtime_fault_tests.rs` `a_start_whose_slow_lane_fails_stops_the_fast_lane_already_started`,
  `a_start_whose_last_slow_lane_fails_stops_every_lane_already_started`,
  `a_start_whose_supervisor_thread_fails_stops_and_joins_every_lane`,
  `a_dropped_handle_stops_and_joins_the_lanes_and_the_supervisor`; `frametiming::supervisor::adopt_tests`
  `a_child_whose_reader_cannot_start_is_stopped_and_not_adopted` (a real child in a real job).
- **Instances**:
  - 2026-11-08: `runtime::start_with` (a failed lane or supervisor spawn leaves the earlier lanes running) (fixed).
  - 2026-11-08: `RuntimeHandle` dropped without `stop()` left the lanes and the supervisor running; the host's
    replay start failing after the runtime started dropped it that way (fixed with a `Drop` that stops and joins).
  - 2026-11-08: `frametiming::supervisor::Supervisor::adopt` kept a PresentMon child whose reader thread could not
    be started (its output unread, its pipe filling); now the child is stopped with its job and the start fails as
    `Transient` (fixed).
  - Not instances: `QueryPool::start` (the threads end when the sender is dropped on the error return);
    `Listener::start`, `broker::server::Server::start` (the first pipe instance is released by its `Drop`; one thread
    follows); `FrameTiming::start`, `inventory::spawn_with`, `Runner::start`, `perfy_win::helper::spawn_with_output`
    (one thread, or handles with a `Drop`, and the job is in the process's creation attributes).
  - 2026-11-09 (#171): `perfy-broker` `broker::supervisor::Run::read_records` ignored a failed record-reader spawn
    (`let _ =`): the helper stayed supervised unread until the init timeout, then was reported `Hung`. Now the run
    fails at once with the reason, the helper is killed and its window compared like any other run (fixed; test
    `supervisor_tests` `a_helper_whose_record_reader_cannot_start_fails_at_once` and
    `..._is_checked_for_side_effects`, through `Supervisor::start_inner`'s `spawn_reader`).
  - 2026-11-09 (#171): `perfy-collector` `BrokerClient::start` dropped a failed connection-thread spawn (`.ok()`):
    nothing was logged and both sources read `BrokerNotRunning` "not connected yet" forever. Now
    `broker_client::providers` (console host and service) gives both sources an `Unstarted` provider with
    `Unavailable{Transient}` and the reason, and adds a line to the host's skipped list, which it logs (fixed; test
    `a_connection_thread_that_cannot_start_is_reported_for_both_sources`).
  - 2026-11-09 (#171): `perfy-collector` `host::run_with`: the `?` of `runtime::register` and of the writer-thread
    spawn returned after the pipe started without stopping it, while the start's other failures call
    `IpcServer::stop`. The drops of the server's parts released everything (the test below passes without the
    change), so this was no leak; both now go through `stop_pipe_on_error`, the orderly stop (`Stopping` for a
    connected client, one bounded wait, the Advice worker joined) (fixed for consistency; guard test
    `host_fault_tests` `os_a_writer_thread_that_cannot_start_leaves_no_thread_of_the_start_running`, through
    `Layout::store_spawn`).
  - Searched 2026-11-09 (#171), `rg -n "let _ = .*spawn|spawn\(.*\)\.ok\(\)|thread::Builder" crates`, not
    instances: `perfy_win::service` stop pulse (one thread; only the pulse is lost, STOP_PENDING was reported);
    `perfy_ipc::server` and `broker::server` connection threads (a failed spawn drops the connection and its
    count guard); `ipc::handlers` totals bound watchdog, `advice_bg` evaluation, `advice_refresh`, `watch_stdin`,
    `perfy_win::shellprop`, the UI's `ThreadFeed::spawn` and local check (the error is handled or reported);
    `writer_thread::spawn`, `relabel_worker::Worker::spawn`, `analytics::Online::start`, `ReplayHost::start`,
    the agent's worker and supervisor threads (one thread, the error returned or logged). Left as they are:
    `ipc::handlers::StoredTotals::start_scan` (`.ok()`: a failed scan spawn is retried at the next due request,
    but is not logged and the reply holds the last totals or zeros); `broker::host::watch_lines` (`let _ =`, console
    broker only: without the input thread `q` cannot end an unbounded run, Ctrl+C still does).

### BC-1880 A retention that deletes the record of a state still in force

- **Class**: a time-based retention deletes a record by its time although the state it records still holds after
  the cutoff (a stop not yet followed by a start, an episode that reaches past the cutoff), so what the kept history
  shows or what a restart reads from the store no longer knows that state.
- **Seen in**: 2026-11-09, documentation pass of #87/#88 (188 STOP-LABEL): the history pass deleted `RecordingChange`
  events like every other event; with a 1-day to 1-month history and a longer stop, the gaps of the ongoing stop read
  "no data" and a host restart recorded the stop again until the next daily run.
- **Search**: every retention statement and pass (`rg -n "DELETE FROM" crates/perfy-store/src`); for each row kind,
  whether a reader takes the latest row before a time as the state at that time (`last_recording_change`,
  `rg -n "ORDER BY ts DESC" crates/perfy-store/src`) or reads rows from before a range that reach into it
  (`load_range_capped`'s disk-full episodes).
- **Prevention**: a pass keeps the row in force at its cutoff (`retention::recording_in_force`) and deletes the rows
  it supersedes; a range row is deleted by its end, as episodes, workload sessions and boot sessions are.
- **Regression test**: `perfy-store` `retention::tests::the_recording_change_in_force_survives_the_history_pass`
  (default tier).
- **Instances**:
  - 2026-11-09 (#88, 188 STOP-LABEL): `retention/history` deleted the recording change in force at its cutoff (fixed:
    the latest one before the cutoff that decodes is kept; older ones still go).
  - Searched 2026-11-09, left as it is: a disk-full event (kind 2) is deleted by its start although
    `load_range_capped` reads episodes from before a range that reach into it; an episode that runs past the cutoff
    loses the "disk full" label of the gaps in its remaining part (first day of the history only, and only while the
    disk was full across the cutoff). Annotations are read by their start only, so retention changes nothing there.

### BC-1920 A state record stored with a time before the latest one, so it never becomes the latest

- **Class**: code that brings a stored "latest state" record in line with another source inserts the record at that
  source's own time without comparing it with the stored latest one; when the stored one is later, the new record
  never becomes the latest, the state stays wrong and every repetition inserts it again.
- **Seen in**: 2026-11-09, security review of 189 (L2): `host::recording_record` stored a stop at the settings file's
  `since`; after a start recorded at a later time (a rejected file), a valid file again added a stop row at each
  start, and the gaps read "no data".
- **Search**: every insertion of a record that a reader takes as the latest before a time (`last_recording_change`,
  `rg -n "ORDER BY ts DESC" crates`) and the code that inserts it with a time it did not take from the clock.
- **Prevention**: such a record is dated at least just after the stored latest one.
- **Regression test**: `perfy-collector` `host::recording_record_tests::a_stop_older_than_the_stored_start_is_stored_after_it_once`
  (default tier).
- **Instances**:
  - 2026-11-09 (#88, 192 COLLECTOR-RECORDS): `host::recording_record` (fixed: the stop is stored 1 µs after a later
    stored change). The start it records uses the clock's now; the reader changes of `settings_control` use the
    clock as well.
  - 2026-11-10 (208b, review of 208 Info-1): `host::retention_record` dated its history change now during a grace;
    with the clock more than a day behind, that is before the changes a rejection reads (two days before the
    grace's daily run), so every start recorded it again (fixed: dated at least at their start; test
    `host::retention_record_tests::a_clock_behind_the_grace_records_the_lost_change_once`).

### BC-2929 A wrapper data source that does not forward a method the trait answers by default

- **Class**: a `DataSource` that wraps another and forwards its methods by hand omits one that the trait implements
  by default (`unsupported`); the wrapper compiles, and the feature behind that method shows "not available" with a
  source that supports it.
- **Seen in**: 2026-11-10, README review: the gallery's `Served` did not forward `query_series_means`, so the README's
  Now image read "Today: not available" on the power tile, and History's and Sessions' energy were missing too.
- **Search**: each `impl DataSource for` that holds an inner source (`rg -n "impl DataSource for" crates`), compared
  with the methods its inner source implements.
- **Prevention**: a wrapper that stands for a full source forwards every method its inner source implements; test
  wrappers that answer a subset on purpose say so.
- **Regression test**: `perfy` example `gallery` `tests::the_readme_now_shows_todays_energy_and_its_cost` (default
  tier).
- **Instances**:
  - 2026-11-10 (203 README-POLISH): the gallery's `Served` (fixed). The test wrappers of `crates/perfy/tests` and
    `ui::source::session` answer a subset on purpose; the production `PipeSource` and `TraceSource` implement it.

### BC-2930 A window size command sent in points while another zoom is in force

- **Class**: egui-winit converts a viewport command given in points (`InnerSize`, `MinInnerSize`, `OuterPosition`)
  with the zoom in force in the frame that sends it, and a zoom change takes effect only at the next frame; a command
  sent in the frame that changes the zoom (or in which a new app sets its own) gives a window of the wrong size.
- **Seen in**: 2026-11-10, #205: the gallery sent the taller Advice window's size in the frame where it built the new
  app, whose first frame sets the text-size zoom; on a 150 % display the image came out 1920 x 1950 instead of
  1280 x 1300.
- **Search**: every `ViewportCommand::InnerSize`, `MinInnerSize` and `OuterPosition` (`rg -n "ViewportCommand::" crates`)
  and the frame's zoom when it is sent.
- **Prevention**: send such a command only once `pixels_per_point` (or the zoom) is the one the size was computed for.
- **Regression test**: the README run itself: `cargo xtask screenshots` fails with a note when an image's size differs
  from its window's.
- **Instances**:
  - 2026-11-10 (205 README-SCENES): the gallery's resize (fixed: sent without an app, once the gallery's zoom gives
    the size's scale). `App`'s placement and `MinInnerSize` already wait for the text-size zoom (PG-08);
    `window_place` converts with the zoom it is given.

### BC-2931 A process of the previous version left running by an upgrade, holding what the new one needs

- **Class**: an upgrade replaces a program's files but not the running process (a double-clicked full-UI run
  without a Restart Manager dialog closes nothing; Windows replaces a file in use by renaming it), so a process of the
  old version keeps a single-instance name, a pipe or a session slot, and the new version's start fails against it
  without saying why.
- **Seen in**: 2026-11-10, 0.1.958 (R13-F01): after a double-clicked upgrade the old agent supervisor kept
  `Local\Perfy.Agent` without serving the new service; the window's **Start Perfy agent** started a supervisor that
  exited with ALREADY_RUNNING, and the window said only "not listed by the service after 30 s".
- **Search**: every single-instance name and what its second instance does (`rg -n "SingleInstance::acquire"
  crates`); every per-user process the package replaces (the MSI log's "RESTART MANAGER: Detected that application"
  lines) and whether the full-UI run closes it (`MsiRMFilesInUse` in `installer/perfy.wxs`); every place that starts
  a process and reports its outcome only by a later observation.
- **Prevention**: the package carries an MsiRMFilesInUse dialog, so a full-UI upgrade closes the applications through
  Restart Manager as `/qn` runs do; a second instance that the user asks for when the first is known not to work
  (the agent's `--replace`) asks the first to close and takes its place; a starter keeps the started process's
  handle and reports its exit code.
- **Regression test**: `crates/perfy-agent/tests/agent.rs` `os_a_replacing_supervisor_takes_the_place_of_the_running_one`
  and `os_a_supervisor_that_does_not_close_is_not_replaced`; `crates/perfy/tests/ui_shell.rs`
  `an_agent_that_ends_at_start_says_why`, `an_agent_left_starting_is_waited_for`; the lint test
  `the_restart_manager_dialog_only_closes_the_listed_applications`; MSI-T17 in Windows Sandbox (pending).
- **Instances**:
  - 2026-11-10 (207 AGENT-UPGRADE): the agent supervisor (fixed: `--replace` for the window's starts, the
    MsiRMFilesInUse dialog, the exit code in the window's note). The UI's single instance opens its own window when
    no peer window answers (`ui::single`, `PEER_WAIT`), so an old window does not block a new one; the collector and
    the broker are services that the package stops (`ServiceControl Stop="both"`).

### BC-2932 A stored record of the state in force that differs from the state the collector applies

- **Class**: a fallback reads the store's record of a state (the newest change event) in place of its primary
  source, but that record can differ from what the collector applies: the event was queued and lost (a crash before
  the commit, a full queue, a writer error), or it was written from the value a reply showed rather than the one in
  force, or a change of the state was applied without an event; the fallback then acts on a state that was never in
  force.
- **Seen in**: 2026-11-10, security review of 206b (L-1, L-2): a rejected settings file falls back to the longest
  history choice the store recorded, but a lost `RetentionChange` left an older choice there; the first change after
  a rejection recorded the shown defaults as its old choice; and a recording change that opened the grace of the
  kept choice recorded no history change. A second rejection then pruned Keep everything data to the defaults.
- **Search**: every reader of a stored state record that something falls back on (`last_recording_change`,
  `retention_codes_to_keep`, `last_retention_change`; `rg -n "ORDER BY id DESC|ORDER BY ts DESC" crates/perfy-store/src`),
  and for each, every place that changes the state (`rg -n "Event::(RecordingChange|RetentionChange) \{" crates`):
  whether an event is recorded, from the value in force, and whether a start brings the record in line with the
  primary source.
- **Prevention**: each change of such a state records an event with the values in force; each start compares the
  newest record with the primary source and records the difference (`host::recording_record`,
  `host::retention_record`), dated as BC-1920 says.
- **Regression test**: `perfy-collector` `host::fault_tests::os_a_lost_keep_everything_change_is_recorded_at_start_and_a_later_rejection_deletes_nothing`,
  `host::retention_record_tests`, `settings_control::tests::after_a_rejected_file_the_first_history_change_records_the_kept_choice`
  and `after_a_rejected_file_a_recording_change_records_the_grace_it_opens` (default tier).
- **Instances**:
  - 2026-11-10 (208 RETENTION-RECORD): the history choice (fixed: `host::retention_record` at start, the kept
    choice as the old one of the first change after a rejection, a history change for the grace a recording change
    opens). The recording state was already reconciled at start (`host::recording_record`, #88).

### BC-2933 A user-account SID check that knows only local and domain accounts

- **Class**: a check of "a user account SID" accepts `S-1-5-21-...` only, so a Microsoft Entra ID account
  (`S-1-12-1-` and four sub-authorities, the signed-in user of an Entra-joined PC) is refused although every other
  part of Perfy accepts it.
- **Seen in**: 2026-11-10, installer audit D-08: the custom action's reader check (`setup::jobs::valid_reader_shape`)
  and the staged flow's (`Test-PerfySid`, `Test-PerfyReaderSidShape`, `Get-PerfyReaderSid`, `xtask stage`
  `valid_account_sid` and the bootstrap's own pattern) refused an Entra reader, while the collector's reader check
  (`perfy_ipc::sddl`) accepted it; with the double-clicked first install (item 211) such a user's install would fail
  late in PerfyConfigure.
- **Search**: `rg -n "S-1-5-21" crates xtask scripts --glob '!*tests*'` and every match that decides whether a SID is
  a user account; `rg -n "S-1-12-1" crates xtask scripts` for the checks that already accept both.
- **Prevention**: one prefix list per language (`setup::jobs::READER_PREFIXES`, `perfy_ipc::sddl`, the PowerShell
  pattern `S-1-(5-21|12-1)`); a check that must stay local-only (the built-in Administrator RID 500 of `ui::local`,
  the Sandbox's own test account) says so.
- **Regression test**: `perfy-broker` `jobs::tests::an_entra_account_can_be_the_reader` and the shape campaign (both
  prefixes against an independent reference); `xtask` `stage::tests::bootstrap_refuses_unsafe_inputs`;
  `perfy-collector` `service_tests::readers_must_be_user_account_sids`; `scripts/admin/tests/MsiStep.Tests.ps1`
  (default tier).
- **Instances**:
  - 2026-11-10 (211 INSTALLER-UX): the five checks above (fixed). Not instances: `perfy_ipc::sddl`, the collector's
    `service::readers`, `perfy_win::vendor::signer_path_allowed` and the agent's preflight accept both prefixes;
    `ui::local` (RID 500 of a local or domain account) and the test accounts of `sandbox-cases.ps1` and
    `PerfyAdmin.psm1` (local accounts the scripts create) are local by design.

### BC-2934 An elevation test read as "the user is an administrator"

- **Class**: a check that asks whether the run is elevated (`Privileged`, `MsiRunningElevated`, an elevated token) is
  used to decide whether the person may do something, while Windows elevates on its own for some users who are not
  administrators: Windows Installer runs a standard user's maintenance of a per-machine product elevated, without a
  prompt, and sets `Privileged` for it.
- **Seen in**: 2026-11-10, MSI-T25 in the Sandbox run of 0.1.981 (211, DEC-194): as a standard account,
  `msiexec /i {ProductCode} ADDLOCAL=Broker PERFY_RECONFIGURE=1 /qn` installed the LocalSystem broker and
  `REMOVE=FrameTiming PERFY_RECONFIGURE=1` removed Frame timing; the secure maintenance properties had been made
  Secure on the expectation that the engine would refuse or prompt.
- **Search**: `rg -n "Privileged|MsiRunningElevated|AdminUser" installer/perfy.wxs` and, for each, whether it decides
  what the person may do (then `AdminUser`) or whether the run will have an administrator's rights (then `Privileged`
  or `MsiRunningElevated`); every Secure property and what it unlocks in a maintenance run; the window's and the
  agent's token checks (`rg -n "elevated\(" crates`).
- **Prevention**: the error action `PerfyRefuseStandardUserChange` (`Installed AND NOT AdminUser AND ...`) and the
  maintenance page's `AdminUser` conditions; the lint keeps both exact (`control_conditions`, `condition_of`,
  `sequences`); ICE86 is accepted only with its reason (`xtask/src/msi.rs`).
- **Regression test**: lint `a_standard_users_maintenance_may_repair_but_never_change` (default tier);
  `scripts/dev/msi-sdk-dialog.ps1` (the engine's maintenance page with `AdminUser` unset); MSI-T25 in Windows Sandbox.
- **Instances**:
  - 2026-11-10 (211c INSTALLER-UX): `PERFY_RECONFIGURE` and `PERFY_PURGE` in maintenance and the maintenance page's
    choices (fixed). Not instances: the launch condition `Privileged` (it asks whether a first install runs elevated,
    which needs an administrator's approval), the `MsiRunningElevated` texts of the setup page (they describe the
    client's account), and the agent's refusal of an elevated token (it protects the process, not a permission).

### BC-2935 An engine-set property trusted as proof of the engine's own flow

- **Class**: a condition that relaxes a security check because a property the engine sets in one flow is present
  (`UPGRADINGPRODUCTCODE` in the old product's removal of a major upgrade), while a client's command line can pass
  the same property in any other run: the relaxation then applies to the attacker's run.
- **Seen in**: 2026-11-11, MSI-T25 in the Sandbox run of 0.1.993 (214): as the standard account,
  `msiexec /i {ProductCode} ADDLOCAL=Broker PERFY_RECONFIGURE=1 UPGRADINGPRODUCTCODE={any GUID} /qn` exited 0 and
  installed the LocalSystem broker: `PerfyRefuseStandardUserChange` skipped itself on `NOT UPGRADINGPRODUCTCODE`.
- **Search**: every `Condition` of `installer/perfy.wxs` that names `UPGRADINGPRODUCTCODE`, `WIX_UPGRADE_DETECTED`,
  `Installed`, `REINSTALL`, `MsiRunningElevated` or `Preselected`, asking for each whether a client-passed value
  could make a check more permissive. Kept: the uninstall actions and `PerfyPurge` (a passed value makes them skip,
  the safe direction for the purge; the skipped clean-up is the residual of architecture.md section 7.3), the
  first-install conditions on `WIX_UPGRADE_DETECTED` (a first install needs an administrator) and the dialogs'
  conditions (client-side texts; the refusals happen in the server).
- **Prevention**: a relaxation keys on the whole shape of the engine's flow (`UPGRADINGPRODUCTCODE AND
  REMOVE~="ALL"`), never on one property; MSI-T25 passes each such property from a standard user's command line.
- **Regression test**: `a_standard_users_guard_refuses_every_feature_state_change` (`msi_lint/rules.rs`, the spoofed
  upgrade) and MSI-T25's `upgradingproductcode` run (`scripts/dev/sandbox-cases.ps1`).
- **Instances**:
  - 2026-11-11 (214b): `PerfyRefuseStandardUserChange` (fixed).
  - 2026-11-11 (214c, the review of 214b, H1): the fix's own `REMOVE~="ALL"` read as "every feature is removed"
    while ADDSOURCE, ADDDEFAULT or FILEADDLOCAL, evaluated after REMOVE, can keep a feature; fixed with
    `PerfyRefuseStandardUserUpgradeChange`, which reads the features' action states, not the property.

### BC-2936 A fixed-size text control whose text needs more lines than it has

- **Class**: a text in a control of fixed size (Windows Installer dialogs are laid out in dialog units, and their
  controls never grow) sized by eye for one string and one display scale: a longer text, a wider font rendering or
  a check box label that wraps is cut with an ellipsis or clipped, and the page reads as broken. A screenshot the
  harness saved but nobody inspected let it ship.
- **Seen in**: 2026-11-11, MSI-T19 step 1 on 0.1.995 (216): at 150 % the setup page cut its intro ("It does ..."),
  the hardware sensors label (its second line hidden under the "Found" line) and the AMD SDK line; DrawText on the
  live dialog measured five texts of that page needing more lines than their controls. The Sandbox screenshot of
  0.1.994 (T18) already showed three of them.
- **Search**: every fixed-size dialog source in the repository (`git ls-files` for `.wxs`, `.wxi`, `.rc`, `.dlg`;
  only `installer/perfy.wxs`) and Win32 message boxes or task dialogs in Rust (none; they size themselves). The new
  rule found 13 controls in four dialogs: the setup page (8), the maintenance page (4) and Files in use (1); all
  fixed. perfy.exe (egui) lays text out at run time and wraps it, so it is outside the class.
- **Prevention**: the lint rule `text_fit` (`msi_lint/rules.rs`) wraps every control text, type-19 message and
  launch-condition message with Segoe UI's widths (for each character the largest at 96 to 288 dpi, plus 3 %) and
  requires 12 units per line, a `[Property]` measured as 20 capital W; every control lies inside its dialog. The
  Sandbox harness measures every visible text of each page it captures with DrawText (`Get-TextOverflow`,
  `scripts/dev/sandbox-cases.ps1`), so a clipped text is a finding in the result JSON, not only a picture.
- **Regression test**: `every_dialog_text_fits_its_control`, `a_text_that_does_not_fit_is_reported` (the texts
  0.1.995 clipped) and `the_measured_text_is_the_shown_text` (`msi_lint/rules.rs`).
- **Instances**:
  - 2026-11-11 (216): the setup, maintenance and Files in use dialogs of 0.1.995 (fixed).

### BC-2937 A non-service process in session 0 running from a file the installer replaces

- **Class**: a child process of a service (a helper, a tool it starts) runs from, or holds, a file of the package.
  Restart Manager cannot shut down a process in session 0 that is not a service (session mismatch, permission
  denied), so Windows Installer classes it as critical, shows "a reboot will be required" and skips the dialog that
  closes the user's programs, although StopServices would end the child with its service.
- **Seen in**: 2026-11-11, MSI-T19 on the development PC (217): the upgrade from 0.1.976 to 0.1.997 showed the
  message twice (the new package's check and the old one's removal) and left the old agent running; the uninstall
  showed it once. `RmGetList` on `perfy-broker.exe` listed the two helpers (`--helper rmsdk`, `--helper pawnio`) as
  type 1000 (RmCritical), reasons permission denied and session mismatch.
- **Search**: every process a service creates (`perfy_win::helper` spawns in the broker and the collector, the
  collector's PresentMon child): the broker's two helpers (fixed: they run from a copy, DEC-197); PresentMon runs
  only for a foreground game and its unversioned file is never replaced by an upgrade (same hash), so only a
  removal while a game runs meets it (accepted). The agent's worker runs in the user's session (Restart Manager ends
  it). The Sandbox has no broker (no SDK, no PawnIO), which is why MSI-T17 never showed it.
- **Prevention**: a service's long-lived child never runs from a file of the package; MSI-T26 upgrades and removes
  on a PC with the hardware sensors service and expects the Restart Manager dialog, not message 1610.
- **Regression test**: `helper_image_tests.rs` (`perfy-broker`), MSI-T26 (by hand).
- **Instances**:
  - 2026-11-11 (217): the broker's helpers (fixed).

### BC-2938 A source that gives up for good because a Windows service was not running yet at boot

- **Class**: a provider's constructor needs another Windows service (here WLAN AutoConfig) and maps its "service
  not active" error to Unavailable, which the runtime never retries (N4-COL-09); at boot the collector can start
  before that service, so the source stays off for the whole run.
- **Seen in**: 2026-11-11, a tester's Intel laptop (0.1.982 report): `wlan: unavailable ... WlanOpenHandle failed:
  win32 0x00000426` (1062, ERROR_SERVICE_NOT_ACTIVE) while Wi-Fi was in use.
- **Search**: every `ProviderError::Unavailable` built in a provider constructor (`crates/perfy-collect/src/providers`):
  only the WLAN client depends on another service; the others read devices, PDH, EMI, the process list or the OS
  topology, which do not wait for a service.
- **Prevention**: a dependency that can start later is opened on first use and retried at the provider's watch
  (`DeferredWlan`), reporting the source absent with the reason meanwhile.
- **Regression test**: `a_wlan_service_that_starts_later_is_picked_up` (`providers/net.rs`).
- **Instances**:
  - 2026-11-11 (221a): the WLAN provider (fixed).

### BC-2939 A device query that gives the driver a buffer larger than the structure it checks

- **Class**: `DeviceIoControl` with the output buffer's capacity, rounded up to whole 8-byte words for alignment,
  instead of the size of the structure asked for; a driver that checks the size exactly answers
  STATUS_INVALID_BUFFER_SIZE (win32 0x6F8, ERROR_INVALID_USER_BUFFER).
- **Seen in**: 2026-11-11, a tester's Intel laptop (0.1.982 report): `battery.error = DeviceIoControl failed: win32
  0x000006F8`, the design and full-charge capacity not read; `BatteryInformation` is 36 bytes and was asked with 40.
  Perfy had not run on a PC with a battery before (the development PC has none).
- **Search**: every `AlignedBuf::zeroed` passed to `device::ioctl` (`perfy-win`): the battery strings are 256 bytes
  (whole words); the storage queries (`storage.rs`) take a buffer of at least the size they need and work on two
  PCs; EMI uses whole-word sizes. Only `BatteryInformation` was affected. Item 225 searched again, for every
  reply whose structure is smaller than its buffer's capacity (not only the buffers of an odd size), and found five
  more: the battery tag (a 4-byte ULONG asked with 8), `EMI_VERSION` (2 bytes, asked with 8), `EMI_METADATA_SIZE`
  (4, asked with 8), `STORAGE_DEVICE_NUMBER` and `DEVICE_SEEK_PENALTY_DESCRIPTOR` (12, asked with 16),
  `STORAGE_PREDICT_FAILURE` (516, asked with 520), and the EMI metadata (its stated size, rounded up to 8).
  None had failed on a PC so far: the battery class accepted the tag query with 8 bytes on the tester's laptop.
- **Prevention**: `device::ioctl` takes the reply's size from its caller (`out_len`) and `ioctl_exact` is gone
  (item 225), so no call can give the driver the buffer's capacity by default; each fixed size is a named constant
  checked against the windows-sys declaration at compile time (`TAG_SIZE`, `VERSION_SIZE`, `METADATA_SIZE_SIZE`,
  `DEVICE_NUMBER_SIZE`, `SEEK_PENALTY_SIZE`, `PREDICT_FAILURE_SIZE`).
- **Regression test**: `each_level_asks_for_its_exact_reply_size` (`battery.rs`, the tag included since item 225);
  `device_io_control_is_reached_only_through_the_allow_list` (`device.rs`: one `DeviceIoControl` path, which passes
  the stated length); the tester's run of `perfy-laptop-check.ps1` on 2026-11-13 did not confirm the cause: from the
  interactive session, with the access, the 12-byte input and the 40-byte buffer of 0.1.982, the battery answered
  `BatteryInformation` as it did with 36 bytes. What differed from the 0.1.982 read is the account and session
  (`NT SERVICE\Perfy`, session 0) and possibly the time (the service starts at boot). The exact sizes stay (right for
  a driver that checks them), and BC-2940 limits a refusal to the capacities, read again every 10 min
  (`STATIC_TICKS`); 0.2.3's Sensors & coverage page shows whether the service reads them; the `hw` tests of `emi.rs` and `storage.rs` pass with the exact sizes on the development
  PC.
- **Instances**:
  - 2026-11-11 (221b): `Battery::information` (fixed).
  - 2026-11-12 (225): `Battery::open` (the tag), `Meter::open` (version, metadata size, metadata),
    `Disk::device_number`, `Disk::seek_penalty`, `Disk::predict_failure` (fixed; none seen failing).

### BC-2940 One refused optional query of a device turns the whole device into a read error

- **Class**: a device read made of several queries treats a query the driver refuses for good (invalid function,
  not supported, invalid parameter or buffer size) like a failed read: the device's other answers are dropped, an
  error is shown, and the read is tried again every minute for the same refusal.
- **Seen in**: 2026-11-11, the tester's Intel laptop (BC-2939): `BatteryInformation` refused made the battery an
  interface error, so `battery.count` was left out (N4-W2C-04 rule) and the window showed no Battery group on a
  laptop, though the tag and the names answered and the power manager reported the battery.
- **Search**: the battery reads (inventory and provider: fixed); the string queries were already per field
  (`.ok()`); the storage health reads already degrade per page (`ata_statistics_with`) and per property (each
  `Disk` query is its own `Result` in `providers/disk.rs` and `disk_health.rs`); EMI reads one meter whose
  version and metadata are all needed (an error there is the meter's).
- **Prevention**: `perfy_win::battery::refused` names the refusals; `inventory::battery::read_one` keeps a battery
  whose information is refused (`.kind` = `unreported`, `.refused`), `providers::battery::statics` counts it in
  `unreported` and not in `errors`; `battery.source` says when only the power manager answers.
- **Regression test**: `a_refused_information_query_costs_only_the_capacities` (each refusal code),
  `refused_names_cost_only_the_names`, `random_driver_replies_never_fail_the_source`
  (`providers/battery_behaviour_tests.rs`), `only_a_drivers_refusals_make_a_field_unavailable` and
  `os_the_refusal_statuses_map_to_the_refusal_codes` (`perfy-win` `battery.rs`).
- **Instances**:
  - 2026-11-12 (225): `inventory::battery::read_batteries`, `providers::battery::statics` (fixed).


### BC-2941 A gate scanner reads only the git index while the gate is run before staging

- **Class**: a repository scanner of the per-commit gate (leakcheck, licence) reads the files of the git index,
  what a commit of the index contains, but the gate is run on the working tree before `git add` (AGENTS.md
  section 2): a changed or new file that is not staged yet is never scanned, and the gate passes for a commit that
  then contains it.
- **Seen in**: 2026-11-12, item 223: the display fixtures held this machine's monitor EDID code; the gate run on the
  unstaged working tree passed and the commit 7d25a51a was made; the integration gate (the files committed, so in
  the index) caught it, and 3d3c689a replaced the code. The commit stays in the private history only (the public
  snapshot carries no history).
- **Search**: `index::files` callers in `xtask`: leakcheck and the licence scan (fixed); `snapshot` and `replay`
  scan committed trees on purpose (`tree_files`, `changed_files`); the commit-msg hook scans the message.
- **Prevention**: `index::worktree_changes` lists the changed and new (not ignored) files with their content on
  disk; leakcheck scans them next to the index (`<path> (working tree)`), and the licence scan also runs over the
  index with those changes laid over it (`index::files_with_worktree`).
- **Regression test**: `working_tree_changes_are_the_modified_and_new_files` (`xtask/src/index.rs`); a run of
  `cargo xtask leakcheck` with an untracked file holding the monitor code reported `leak-probe.txt (working tree)`.
- **Instances**:
  - 2026-11-12 (223, 228): `leak::leakcheck`, `licence::problems` (fixed).

### BC-2942 A staged check encodes a layout the product changed

- **Class**: the staged install and upgrade checks (`scripts/admin/PerfyAdmin.psm1`) name the product's processes
  and the install folder's contents; a product change of either (a new folder the service creates, a new image
  name) that the checks do not follow makes every staged run fail on a working install, or stop judging what it
  was meant to judge.
- **Seen in**: 2026-11-13, a staged upgrade to 0.2.4: msiexec returned 0 and both services
  ran, but `files` reported `unexpected helpers` and `helper-mitigations-Helper` and `-PawnioHelper` found no
  helper process. Since item 217 (DEC-197) the broker service starts its helpers from
  `helpers\perfy-broker-<16 hex>.exe`; the checks listed only `perfy-broker.exe` children and knew no `helpers`
  folder, so the helpers' mitigations went unjudged. An upgrade by double-click runs no staged
  check.
- **Search**: the product's file and image names in `scripts/admin` (`rg -n "perfy-broker|perfy-collector|perfy-agent|helpers" scripts/admin`):
  the helper listing and the `files` step (fixed); the Exploit-protection name list (`PerfyImageNames`: the copies
  are named by content, never configured, not affected); the console-mode batch payloads (they run
  `perfy-broker.exe` itself, which uses no copy); `Get-PerfyMachineState` (lists names only); the removal checks
  (the broker removes the folder at stop, so a folder left after an uninstall is a real defect and is reported).
- **Prevention**: `Test-PerfyBrokerImageName` lists the broker's children named `perfy-broker.exe` or a copy;
  `Get-PerfyInstallFolderProblem` accepts a `helpers` folder only with the Broker feature, and only files with a
  copy's name and the audited `perfy-broker.exe` SHA-256 (`Get-PerfyHelperCopyProblem`). The folder name and the
  name pattern are literals that a Rust test compares with `helper_image.rs`.
- **Regression test**: `the_staged_checks_know_the_folder_and_the_name_of_a_copy` (`helper_image_tests.rs`); the
  helper-folder cases of `MsiStep.Tests.ps1` and the image-name cases of `MsiUpgrade.Tests.ps1`.
- **Instances**:
  - 2026-11-13: the helper listing and the `files` step of the staged install and upgrade (fixed, item 242).

### BC-2943 Designed behaviour or a single burst advised as a fault

- **Class**: a rule advises a change from the presence of its condition (a ratio, a few seconds above a threshold)
  without reading the setting that makes the condition designed behaviour (a page file Windows manages and
  enlarges) and without a recurrence test, so one evening or one burst, or the system working as designed, reads
  as a fault with a step.
- **Seen in**: advice review of 0.2.4 (AR-04, AR-05, AR-06; 2026-11-14): D4 advised a fixed page file on the
  development PC, whose system-managed page file Windows had enlarged twice with nothing failing, and called the RAM
  short from 7 s below 10 % available; X.commit chained to it.
- **Search**: the rules of `crates/perfy-analyze/src/advice` that decide `State::Advised` or `Phase::Advised` from
  seconds or a ratio (`rg -n "State::Advised|Phase::Advised|COMMIT_HIGH_MIN_SECONDS|RECURRENCE_DAYS"`), and the items
  that name a purchase or a gain (`rg -n "Purchase \{|ceiling = Some"`). Fixed: D4, X.commit (245); GAME.gpu,
  GAME.gpupower, GAME.display, BUILD.cpu, RENDER.cpu's purchase, RENDER.gpu, AI.bandwidth, AI.cpusplit, X.cooling,
  X.power (247); the recurrence of every remaining workload rule, X.nvme, X.hdd, X.network, X.vrm, D6, D7 and GAME's
  evidence minimum (248). Open, recorded in the review for its own item: the single-sample trigger of D2 SoC voltage
  (DEC-209).
- **Prevention**: a rule reads the setting that explains its condition and reports designed behaviour as
  information (DEC-204); advice needs recurrence on 3 days or one sustained episode, with the thresholds named in
  the item (DEC-205).
- **Regression test**: `perfy-analyze` `advice::rules::tests::d4_with_a_system_managed_page_file_that_grew_is_information`,
  `d4_is_not_advised_for_a_minute_of_bursts_and_a_one_second_spike`,
  `d4_says_the_ram_ran_short_only_with_a_minute_on_two_days`,
  `advice::workload_rules::tests::x_commit_with_a_page_file_windows_manages_is_information_scoped_to_its_dates`;
  `advice::workload_rules::policy_tests::a_gpu_bound_game_at_the_refresh_is_information_without_a_purchase`,
  `a_144_hz_monitor_at_60_hz_gets_the_refresh_setting_not_a_display`,
  `an_all_core_build_with_sccache_running_is_information`, `bandwidth_bound_generation_is_information_without_a_purchase`,
  `boost_to_the_temperature_limit_within_15_percent_is_information`,
  `a_board_power_item_from_the_model_prior_is_medium_and_at_the_refresh_has_no_figure`;
  `advice::workload_rules::render::tests::a_gpu_render_is_information_without_a_purchase`.
- **Instances**:
  - 2026-11-15: D4 and X.commit (fixed, item 245).
  - 2026-11-15: GAME.gpu and GAME.display at the refresh rate, GAME.gpupower, BUILD.cpu, RENDER.gpu, AI.bandwidth,
    AI.cpusplit, X.cooling and X.power as advice or with unbounded purchases (fixed, item 247).
  - 2026-11-15: the workload rules, X.nvme, X.hdd, X.network, X.vrm (idle seconds, 1 s a day), D6 (one CRC
    increment), D7 (3 episodes in a window it did not name) and GAME's minimum (one evening) advised without
    recurrence (fixed, item 248); regression tests
    `advice::workload_rules::policy_tests::one_evening_of_gaming_does_not_meet_the_minimum`,
    `a_gpu_limit_on_two_days_is_not_advised_and_on_three_days_is`, `the_wsl_cap_once_is_not_advised`,
    `one_long_render_is_a_sustained_episode`, `idle_prochot_seconds_give_no_board_item`,
    `an_ai_tag_on_one_day_is_not_advised`, `episode_days_recur_on_three_days_or_one_sustained_episode`;
    `advice::rules::tests::d6_one_crc_increment_is_a_note_with_its_date_and_a_second_rise_is_advised`,
    `d7_names_its_window_and_advises_only_a_recurring_weak_link`.
  - 2026-11-15: D2 SoC voltage, the open instance above: one sample above 1.30 V gave a Warning; DEC-209 needs 10 s
    above the limit plus the 1 mV resolution in two separate minutes, a brief reading is information at medium
    confidence, AM5 only, the BIOS update first (fixed, item 250); tests
    `advice::rules::facts_tests::the_soc_voltage_warns_only_on_a_sustained_excess_on_am5`,
    `advice::inputs::tests::a_sustained_excess_needs_ten_seconds_in_two_minutes`.

### BC-2944 A queue between threads emptied only by a step that does not always run

- **Class**: one thread fills an unbounded queue at a steady rate and the consumer empties it only inside a step that
  the platform or another component can stop calling (a draw pass, a loop held in a blocking call): for as long as
  the step does not run the queue grows by everything the producer sends, and the first step afterwards handles all
  of it at once.
- **Seen in**: 2026-11-15, P-F02 and S-F02 of the
  [0.2.4 audit](../design/review-notes/performance-stability-audit-0.2.4-2026-11-15.md): the window took its feed's
  events in `App::ui`, and eframe runs no pass for a minimized window, so the `perfy-ui-source` thread went on
  queueing every live frame and every 5 s snapshot: 17 kB a second (1.4 GB a day), and one poll of 27.9 ms at the
  restore after 5 minutes.
- **Search**: the threads the window starts (`rg -n "thread::Builder|thread::spawn" crates/perfy/src`): the session's
  events (fixed); the setup start and the local checks send one message each. The unbounded channels of the other
  processes (`rg -n "mpsc::channel\(|mpsc::channel::<" crates`, test code left out), each producer's rate and each
  consumer's loop read: the answer channels of the store writer, the Advice evaluation and the totals watchdog
  carry one message; the service-control, console and inventory-trigger queues carry rare events; the agent's
  source-to-connection queue is filled only while connected and taken by a loop whose steps time out (BC-741). One
  further instance found by review: the lanes' queue to the collector's supervisor (`perfy-collect` `runtime.rs`,
  `mpsc::channel()` in `start_inner`), which the supervisor does not take while `deliver` waits on a full writer
  queue (a writer stalled for longer than its 1024 queued commands last). Second search, 2026-11-15, with its fix:
  every channel and queue filled by one thread and emptied by another in `perfy-collect` and `perfy-win`
  (`mpsc::channel`, `sync_channel`, `VecDeque`, buffers under a mutex), and every loop that takes from a channel
  until it is empty (`try_recv`, `try_iter`): one more instance, the inventory thread, which takes no trigger
  while it reads a snapshot (a read of a stuck device has no bound) while every device notification queued a
  message. Not instances: the inventory snapshot's reply (a `sync_channel` of 1), the frame-capture reader's rows
  (bounded per second, the rest counted), the replay feed and the relabel pace.
- **Prevention**: a consumer takes its queue in a step that runs whenever the producer does (for the window,
  eframe's `App::logic`, called for every repaint request with or without a pass), and a queue of periodic data has
  a limit beyond which what the next message replaces is dropped and counted (`session::MAX_QUEUED_SAMPLES`,
  `Event::Lagged`, shown as "live frames dropped").
- **Regression test**: `perfy` `ui::source::session::tests::live_frames_beyond_the_limit_are_not_queued`,
  `the_dropped_frames_are_reported_once_the_queue_was_taken`, `every_frame_of_a_session_is_handed_over_or_counted`;
  `ui_shell` `a_window_that_is_not_drawn_takes_the_live_data`; `perfy-collect` runtime fault battery
  `a_sink_that_takes_no_frame_stops_the_sampling_at_the_queue_bound` and
  `after_a_stalled_sink_the_sampling_goes_on_and_the_missed_ticks_are_counted`; inventory
  `triggers_that_arrive_during_a_snapshot_queue_one_message_per_cause`.
- **Instances**:
  - 2026-11-15: the window's event queue (fixed, item 256).
  - 2026-11-15: the lanes' queue to the collector's supervisor while the writer is stalled: bounded at 4 096
    messages, a lane waits for room outside any provider call and the missed ticks are counted. The first bound
    did not cover what the supervisor had already taken from the queue; it now takes a bounded number of reports
    between two visits to the sink (fixed, item 264).
  - 2026-11-15: the inventory thread's triggers during a snapshot: at most one queued trigger per cause (fixed,
    item 264).

### BC-2945 A child's redirected standard input that starts with a byte-order mark under Windows PowerShell 5.1

- **Class**: a script starts a process with `RedirectStandardInput` and expects the child to read nothing until the
  script writes. Windows PowerShell 5.1 (.NET Framework) gives the child's input the console's input encoding with
  its preamble and flushes it at the start: under a console whose input code page is UTF-8 (65001) the child
  receives EF BB BF at once. PowerShell 7, and a console of another code page (437, 850), send nothing, so the
  script or test fails in one shell and only where the console is UTF-8.
- **Seen in**: 2026-11-15, the full gate at the end of the item 256 and 258 commits, run from a session whose
  console input code page is 65001: `MsiStep.Tests.ps1` and `ProbeBatch.Tests.ps1` failed under `powershell.exe`
  only, and the same way at d13e33f1, before those commits. Their child `cmd /c set /p x=`, meant to wait on its
  input, exited with code 0 within 50 ms. Measured: a `findstr` child received EF BB BF with nothing written;
  nothing under PowerShell 7, nothing under Windows PowerShell 5.1 with a console of code page 437. The commit of
  item 242 (2026-11-14) changed both files and was gated; the console of that run is not recorded.
- **Search**: `rg -n "RedirectStandardInput|StandardInput" scripts xtask`: the two tests (fixed). No product script
  redirects a child's input, and Rust's `Command` does not go through this encoding.
- **Prevention**: before a `Process.Start` with `RedirectStandardInput`, when `[Console]::InputEncoding` has a
  preamble, set it to `New-Object System.Text.UTF8Encoding $false` (the same code page without the preamble), in a
  `try` that catches `IOException` (raised when the process has no console). A child is otherwise not assumed to
  find its input empty.
- **Regression test**: the two tests themselves under `powershell.exe` (gate step `powershell`) from a console of
  code page 65001: 1 to 3 and 8 assertions failed before the change, none after; both also pass under a console of
  code page 437.
- **Instances**:
  - 2026-11-15: `MsiStep.Tests.ps1` (N4-PS-07) and `ProbeBatch.Tests.ps1` (SG5-F02) (fixed, item 268). The exits
    "under load" recorded for `ProbeBatch.Tests.ps1` in BC-1170 may have had this cause (not verified).
### BC-2946 Weaker evidence makes an advice item more prominent

- **Class**: below its evidence minimum an item keeps or gains prominence: it is scored with the raw label
  confidence (so an early signal ranks above an advised item), an information item turns into an early signal (which
  counted in "To act on"), or data weeks old still gives advice.
- **Seen in**: advice review of 0.2.4 (AR-03; 2026-11-14): on the development PC early signals made 2 of 6 items to
  act on, one scored 0.622 above an advised item, from 48 min of local AI data 26 days old; X.power became an early
  signal exactly when its evidence was weaker, while GAME.gpupower gave nothing below its minimum.
- **Search**: the calls of `finish`, `finish_as` and `Phase::Ok` in `crates/perfy-analyze/src/advice/workload_*.rs`
  (`rg -n "finish\(|finish_as\(|Phase::Ok|Phase::EarlySignal"`): every item set to `ok` only when advised (GAME.display
  at the card's limit and at a VRR display's refresh, GAME.cpu1t placed, X.commit with a page file Windows manages),
  X.power, GAME.gpupower and VR.gpupower; the score of `finish_as`; the recency of a workload's data in `evaluate`.
- **Prevention**: `finish_as` scores an item below its minimum with at most `LOW_SCORE_CAP`; information items use
  `finish_info`, which keeps them information at any evidence; a workload whose last session is older than
  `STALE_DAYS` ages out to "last seen" information (DEC-203).
- **Regression test**: `perfy-analyze` `advice::workload_rules::policy_tests::an_early_signal_is_scored_as_a_low_item`,
  `an_early_signal_states_the_dates_of_its_data`, `a_workload_last_seen_over_two_weeks_ago_gives_information_only`,
  `an_information_item_never_becomes_an_early_signal`;
  `advice::workload_rules::gpu::tests::below_the_minimum_the_item_stays_information_with_confidence_low`.
- **Instances**:
  - 2026-11-15: early-signal score, X.power, GAME.gpupower, VR.gpupower, the information states of GAME.display,
    GAME.cpu1t and X.commit, stale workload data (fixed, item 246).

### BC-2947 A step given without reading the configuration that decides whether it applies

- **Class**: an advice step assumes the common configuration (a desktop, one memory kit, a UEFI installation, a
  native build, an idle integrated GPU) where Perfy has, or could say it lacks, the fact that decides it, so the step
  is wrong or unsafe on the other configurations. A narrower test (the CPU table's Intel laptop rows) standing in
  for the general fact (the chassis) is the same mistake. The reader-side relative of BC-2880.
- **Seen in**: advice review of 0.2.4 (AR-06, AR-07; 2026-11-14): an AMD laptop got D1's desktop flash steps (EXPO,
  Re-Size BAR, fan curves) and D12's "turn the integrated graphics off", which can leave its built-in screen black;
  D2 and D3 advised firmware settings a laptop rarely has.
- **Search**: the day-0 and workload rules' laptop tests and every step that names a BIOS setting or a hardware
  change (`rg -n "mobile\(\)|laptop|in the BIOS|turn .* off" crates/perfy-analyze/src/advice`).
- **Prevention**: one shared laptop test, `advice::rules::is_laptop` (`advice::chassis::is_laptop`, also the window's
  `ui::facts::laptop`); a step that depends on a setting reads it first, or says it was not read and is phrased as a
  check.
- **Regression test**: `perfy-analyze` `advice::rules::config_tests::d1_on_an_amd_laptop_gives_laptop_flash_steps`,
  `d2_on_a_laptop_says_the_firmware_may_not_offer_the_setting`,
  `d3_on_a_laptop_says_the_firmware_may_not_offer_the_setting`,
  `d12_on_an_amd_laptop_never_advises_turning_the_integrated_graphics_off`, `d14_does_not_apply_to_a_laptop_chassis`;
  `advice::chassis::tests::without_lid_and_battery_facts_a_portable_chassis_is_a_laptop`.
- **Instances**:
  - 2026-11-15: D1, D2, D3, D12 and D14 read laptops from the Intel laptop rows only (fixed, item 249).
  - 2026-11-15: the workload rules X.power, X.cooling, X.vrm and BUILD.cpu's purchase read the table's laptop rows
    only (`workload_cpu::laptop_row`), so a laptop with a desktop or unlisted processor got the BIOS limits, cooler
    mounting, socket heatsinks and a CPU purchase (fixed, item 269: `workload_cpu::laptop` uses the shared test and
    names the table's model when it lists it, else "the processor"; the X.cooling ceiling names the laptop's cooling;
    a non-Intel laptop's X.power note no longer names PL1 and PL2). Regression tests: `perfy-analyze`
    `workload_advice::a_laptop_by_its_lid_gets_the_laptop_texts_whatever_its_processor_row`,
    `a_laptop_with_an_unlisted_processor_gets_the_laptop_texts`.
  - 2026-11-15: BUILD.link gave one fixed step, "Review LTO and the number of codegen units for development
    builds", without knowing either setting; on the development PC's Rust workspace neither was the cause
    (PROGRESS row 270). Fixed, item 272: the steps follow the busiest program of the single-thread episodes (the
    timing report first, then line-table debug information with LTO off, then splitting the crate the others wait
    for); regression test `perfy-analyze`
    `advice::workload_rules::config_tests::build_link_steps_follow_the_busiest_program_and_name_defender`.
  - 2026-11-15: D2 advised one kit's profile for two different kits; D3 advised Re-Size BAR without the card's
    support or the boot mode, which Perfy does not read (fixed, item 249: hand-set speed; checks first, confidence
    medium); tests `advice::rules::config_tests::d2_with_two_different_kits_sets_the_speed_by_hand`,
    `d3_checks_the_card_and_the_boot_mode_before_re_size_bar`.
  - 2026-11-15: D12 read only the 3D engine, so integrated graphics busy encoding got "turn them off"; D13 advised a
    power mode without reading game use or AC power (fixed, item 249); tests
    `advice::cpu_rules::tests::d12_counts_video_and_compute_use_and_recurring_use`,
    `d13_advises_power_settings_only_when_games_ran`, `d13_on_a_laptop_on_battery_leaves_the_power_saver_plan_alone`;
    `perfy-collector` `advice_cpu::tests::an_integrated_gpu_busy_encoding_is_in_use`,
    `the_power_source_counts_seconds_on_ac_and_on_battery`.
  - 2026-11-15: GAME.vsync on a VRR display inside its range (a 144 Hz display at 72 fps), GAME.vram sized with the AI
    classes, GAME.disk from a hard disk the game did not read, GAME.ecores on GPU-bound games and with a foreground step
    the tag already covers (fixed, item 249); tests `advice::workload_rules::config_tests` (GAME cases).
  - 2026-11-15: BUILD.vmcap advised a higher WSL cap for native builds and counted every `vmmem` as WSL; BUILD.link
    called every single-thread second linking (fixed, item 249); tests
    `advice::workload_rules::config_tests::build_vmcap_follows_the_virtual_machine_and_the_build`,
    `build_link_names_the_single_thread_from_the_busiest_thread`.
  - 2026-11-15: AI.vramtaken claimed the model would fit in the VRAM others held without comparing it with the spill
    (a 27 GiB model on a 16 GiB card); AI.membw advised a smaller model without comparing it with the VRAM and missed
    a partial offload without MEM_BW; AI.kvgrowth claimed context growth; RENDER.cpu offered the card to integrated
    graphics and a hardware encoder to x264; RENDER.vram bought a card for CPU renders (fixed, item 249); tests
    `advice::workload_rules::config_tests` (AI and RENDER cases).

### BC-2948 A step without its risk, scope or undo, or naming a tool the user does not have

- **Class**: an advice step changes a setting or a permission without saying what can go wrong, how far it reaches
  and how to go back, or tells the user to run a tool the package does not ship; or a state with no risk is advised.
- **Seen in**: advice review of 0.2.4 (AR-09; 2026-11-14): D8 told the user to run `fix-path-acl.ps1`, a development
  script of the repository; D3's Re-Size BAR step had no CSM or boot-mode warning (a Legacy installation stops
  starting); D8 advised a missing PATH folder only administrators can create.
- **Search**: steps that name a script, a tool or a BIOS setting (`rg -n "\.ps1|staged|in the BIOS|exclusion"
  crates/perfy-analyze/src/advice`), and `State::Advised` set for a finding with no risk.
- **Prevention**: a step names a tool that ships with Windows or that the user has, with its backup and undo and its
  side effect; `every_script_a_shipped_text_names_exists` keeps script names honest.
- **Regression test**: `perfy-analyze` `advice::rules::config_tests::d8_gives_icacls_steps_with_a_backup_and_an_undo`,
  `d3_checks_the_card_and_the_boot_mode_before_re_size_bar`;
  `advice::rules::tests::d8_gives_information_for_a_missing_folder_only_administrators_can_create`.
- **Instances**:
  - 2026-11-15: D8 (the script, the title, the missing admin-only folder) and D3 (CSM, MBR2GPT, the way back)
    (fixed, item 249).
  - 2026-11-15: BUILD.defender's exclusions without scope, cost or undo (fixed, item 249); test
    `advice::workload_rules::config_tests::build_defender_puts_the_dev_drive_first_and_scopes_exclusions`.
  - 2026-11-15: D1's BitLocker step with BitLocker off and no warning that flashes are often one-way; D9 moved modules
    before the manual and without a static note; D10 advised a tool Perfy cannot see, an item that never cleared
    (fixed, item 250); tests `advice::rules::facts_tests::d1_names_bitlocker_only_when_a_volume_is_protected`,
    `d9_puts_the_manual_first_and_names_static`, `d10_gives_a_note_for_a_tool_perfy_cannot_see`.

### BC-2949 A reading compared with the figure of another quantity

- **Class**: a rule compares a measured setting with a reference that bounds a different setting (the larger of two
  limits, a turbo figure for a sustained limit), so a value above its own reference passes; or it names a profile
  below the figure it checks.
- **Seen in**: advice review of 0.2.4 (D14; 2026-11-14): PL1 was compared with the maximum turbo power (the larger
  of the two figures), so a 12th generation board running PL1 at 241 W, its turbo power, passed against a base power
  of 125 W; the step offered Intel's Baseline profile, below the figure checked.
- **Search**: comparisons with a `max` of several figures or a single bound for several readings
  (`rg -n "bound|\.max\(" crates/perfy-analyze/src/advice/cpu_rules.rs crates/perfy-analyze/src/advice/workload_cpu.rs`).
  X.power's "higher limit" uses `intel_limit_bound_w` to cap a ceiling, which is a bound for both limits: not a bug.
- **Prevention**: one figure per reading (`CpuSpec::intel_figures_w`); the step names the profile of that figure.
- **Regression test**: `perfy-analyze` `advice::cpu_rules::tests::d14_compares_pl1_with_the_base_power`.
- **Instances**:
  - 2026-11-15: D14 (fixed, item 249).

### BC-2950 A per-second tag read as a device's

- **Class**: a rule selects stored episodes by resource kind and a tag, but the tag set is the second's, shared by
  every device in it, so an episode of one device carries the tag another device set and is named as that device;
  or a tag's explanation names an input (a threshold) that is never read.
- **Seen in**: advice review of 0.2.4 (AR-08; 2026-11-14): X.hdd and X.nvme selected `kind == Disk` episodes, so an
  NVMe episode in seconds an SMR disk tagged `smr_cliff` was called "the hard disk"; `nvme_thermal`'s explanation
  named WCTEMP, which the mapper never reads.
- **Search**: episode filters of the cross rules (`rg -n "kind == ResourceKind::Disk && e.tags.contains"
  crates/perfy-analyze/src/advice`) and tag explanations naming an input (`rg -n "WCTEMP|CCTEMP"
  crates/perfy-analyze/src`).
- **Prevention**: a cross rule filters episodes by the device its tag belongs to (`hdd`, `is_nvme`, `Media::Nvme`);
  an explanation names a threshold only when it was read.
- **Regression test**: `perfy-analyze`
  `advice::workload_rules::config_tests::x_hdd_and_x_nvme_read_their_own_devices_episodes`.
- **Instances**:
  - 2026-11-15: X.hdd, X.nvme and the `nvme_thermal` explanation (fixed, item 249).

### BC-2951 A fact used against what the machine shows, or expired although it cannot change

- **Class**: a platform fact is judged by its age alone: a fixed specification (a processor's official memory speed,
  a disk model's recording technology, a board's slot preference) expires like a release fact, so its rule loses its
  note; or a release fact that the inventory contradicts (an installed BIOS newer than the newest release listed) is
  still used to say "current".
- **Seen in**: advice review of 0.2.4 (AR-10; 2026-11-14): D1 said "current" for BIOS 1.A93 while the newest in the
  facts was 1.A90; D2, D6 and D9 would lose their facts after 90 days.
- **Search**: `Fact::new` in `crates/perfy-analyze/src/advice/facts.rs` and `boards.rs` (which facts are specifications)
  and the comparisons of an installed version with a fact (`rg -n "confirms_current|listed_installed"
  crates/perfy-analyze/src/advice`).
- **Prevention**: `Fact::fixed` for specifications; D1 reports a fact the inventory contradicts as stale and gives the
  fact's age in the summary when it decides the verdict.
- **Regression test**: `perfy-analyze`
  `advice::rules::facts_tests::fixed_specifications_do_not_expire_and_release_facts_keep_their_age`,
  `d1_reports_a_stale_bios_fact_and_states_the_facts_age`.
- **Instances**:
  - 2026-11-15: the memory, SMR and slot facts, and D1's stale BIOS fact (fixed, item 250).

### BC-2952 A device seen in the window judged by the facts of the inventory taken now

- **Class**: a rule walks the devices its telemetry names over a window of days (drives that wrote, adapters that
  sent) and looks up each one's facts in the current inventory only. A device that is no longer connected, such as a
  USB stick plugged in last week, has no facts there, so a filter keyed on a fact (removable bus, device class)
  cannot exclude it and it falls into the "unknown" path, where it is named.
- **Seen in**: live check of 0.2.5 (2026-11-15): D11 listed USB sticks and a virtual disk
  as "Whether ... is an SSD or a hard disk is not known: it is not judged", although item 250 had left removable and
  virtual disks out: their `disk.<i>.bus` was not in the current inventory.
- **Search**: the telemetry-to-inventory lookups by model or entity (`rg -n "format!\(\"disk.\{i\}" crates/perfy-analyze/src
  crates/perfy-collector/src`) and every filter that keeps a device when its fact is missing.
- **Prevention**: a device absent from the current inventory is "not connected now", decided before any fact-keyed
  filter; an inventory without devices leaves every device in.
- **Regression test**: `perfy-analyze` `advice::rules::facts_tests::d11_leaves_out_a_drive_no_longer_connected`,
  `d11_without_inventory_disks_judges_every_drive`.
- **Instances**:
  - 2026-11-15: D11's removable and virtual disk filter (fixed, item 273). Checked, not affected: the collector's
    `advice_drive::hard_disk` (it only decides whether a drive's writes are read; D11 then leaves the drive out),
    D11's volume and NAND lookups (now reached for connected drives only), GAME.disk's NVMe presence test.

### BC-2953 A test's lower time bound started after the instant the product counts from

- **Class**: the product looks at a state every period and times its reaction from the last look that saw the state;
  a test changes the state, then starts its clock and asserts that the reaction came at least the product's delay
  later. The last look can precede the change by one period, more when the product's thread runs late under load,
  so the bound fails by up to that much while the product follows its rule. Narrower form of BC-87.
- **Seen in**: 2026-11-15, two per-commit gates: `perfy-broker`
  `broker::supervisor::tests::a_subscriber_keeps_the_helper_running` failed at `left.elapsed() >= idle_after`
  (the idle came 986-997 ms after the drop of the subscription, against 1 s). Under load (24 busy processes and two loops of the
  `perfy-broker` suite, 97 % CPU on 32 logical processors), 4 of 160 runs failed before the fix, 0 of 320 after.
- **Search**: `rg -n "elapsed\(\) >=" crates`, then for each test bound: from which instant does the product count
  its delay, and can that instant come before the test starts its clock? Checked 2026-11-15: every other test bound
  starts its clock before the product's (`server_tests.rs` hello time-out, `tests/console.rs` duration, and the
  bounds in `perfy-agent`, `perfy-collect`, `perfy-collector`, `perfy-win` and `perfy`).
- **Prevention**: start the test's clock before any instant the product may count from, or give the product a
  reference after the clock started (here a subscription made and dropped after `left` changes the hub's
  subscription count, which the next look counts as a subscriber seen); otherwise lower the bound by the sampling
  period, with the reason in a comment.
- **Regression test**: the fixed test itself (`supervisor_tests.rs`).
- **Instances**:
  - 2026-11-15 (item 271): `a_subscriber_keeps_the_helper_running` (fixed in the test; the supervisor follows its
    rule that a helper may run until `idle_after` after the last subscriber seen at a look).

### BC-2954 A program named by its CPU share standing for the workload's own program

- **Class**: a workload's own program (the game of a GAME session, the AI process of an AI session) is taken as the
  busiest program by CPU time of the session or episode; another program running beside it (a compiler, Python, a
  scanner) can lead the CPU time, so a text names it as the game, or a measurement (the program's reads, its GPU
  memory) is filed under it.
- **Seen in**: 2026-11-15, GAME.gpu on the development PC: "The GPU limited the game (…, python3.13.exe, rustc.exe)"
  while a build ran during gaming sessions (`advice::workload_rules::main_program`, from `SessionSummary::top`).
  LE-08 (BC-2683) was the AI form of the class.
- **Search**: `rg -n "main_(program|process|image)|busiest (program|process)|largest CPU share" crates docs`, and
  `rg -n "\.top\b" crates/perfy-analyze/src/advice crates/perfy-collector/src` with `max_by`, `first()` or `[0]` on
  a top list; for each hit: does the busiest program stand for the workload's program, or is it only listed (a top
  list, the cause of an episode) or filtered by a seed list first (compilers among the builds' busiest programs)?
- **Prevention**: the classifier names the workload's process (`WorkloadTagger::game_target`); the session summary
  stores it (version 3, `game`), and the advisor and the collector name a game only through
  `SessionSummary::game_image` (the stored game; for older sessions the busiest program that the classifier's seed
  lists do not give to another workload, `workload::seeds_another_workload`).
- **Regression test**: `perfy-analyze`
  `session::game_tests::the_game_is_the_target_named_most_often_not_the_busiest_program`,
  `workload::tests::the_game_target_of_a_user_mapping_is_the_mapped_foreground`,
  `game_mode_alone_names_no_game_target`,
  `advice::workload_rules::policy_tests::game_gpu_names_the_stored_game_not_the_busiest_program`,
  `game_gpu_without_a_stored_game_skips_compilers_and_runtimes`,
  `advice::workload_rules::config_tests::game_disk_counts_the_reads_of_the_game_not_of_the_busiest_program`;
  `perfy-store` `labels::tests::summary_layout_is_stable`, `a_malformed_game_is_refused`; `perfy-collector`
  `analytics::tests::series_registered_after_the_start_reach_the_online_classifier` (the stored game end to end).
- **Instances**:
  - 2026-11-15 (item 274): fixed, all through `SessionSummary::game_image`: GAME.gpu, GAME.ecores and GAME.disk's
    games (`main_program`, `session_programs`, and an inline copy in GAME.disk), GAME.disk's own-reads test
    (`game_images`), the GAME VRAM peaks (`advice_cmd::main_process`, the "by their game" history line), X3D-PLACEMENT's
    Game Bar check (`advice_cmd::game_listed`) and the game VRAM sizing (`workload_cmd::main_image`). Checked, not
    affected: the AI items (the AI process since LE-08), `ai.rs` (the busiest among the AI members), the AI rule of
    the tagger (its candidate must be an AI process), BUILD.link, BUILD.cpu's compiler cache, BUILD.vmcap and
    RENDER (seed lists filter the busiest programs), the Defender share (by name), episode top lists and causes
    (attribution of a resource, not a workload's program), the Sessions page's top programs (a list of shares), the
    mapper's busiest-thread owner.

### BC-2955 Widget state kept under a list position outlives the content at that position

- **Class**: egui keeps a widget's state (a plot's bounds and auto-bounds, a scroll area's offset, a fold's open
  state, a measured form) in memory under its id; an id made from a position in a list (chart `index`) keeps that
  state when other content takes the position (a view chosen, an item removed or moved, a new answer), and the new
  content inherits a state made for the old one. A setting applied only in some frames (`set_plot_bounds_y` only
  when bounds are fixed) leaves the state of the frames before in force in the others.
- **Seen in**: 2026-11-15, the Measurements view "Do my games run smoothly?" chosen after Overview: its second
  chart "Frame build time" (7-12 ms) took the place of "CPU temperatures" and drew a 45-100 ms axis with its lines
  off the plot; `set_plot_bounds_y` had turned egui_plot's value auto-bounds off in the plot's memory
  (`plot_id(index)`), and a chart without fixed bounds never turned them on again.
- **Search**: `rg -n "plot_id\(|Plot::new|id_salt\(|Id::new\(\(|WideForm::new" crates/perfy/src`, then for each id
  made from a position: what state does egui keep under it, and does a frame of other content set all of it or
  inherit part of it?
- **Prevention**: set every part of the state at every frame (both branches: fixed bounds, or auto-bounds on), or
  make the id from the content (the series ids) as well as the position, so that other content starts from a fresh
  state.
- **Regression test**: `history::tests::a_chart_that_takes_other_series_fits_their_values` (failed before the fix:
  bounds 55-75 °C kept against -5-112 W on a page opened on the new series),
  `history::tests::a_legend_table_that_takes_other_series_opens_at_its_first_row` (failed before the fix: the first
  row of the new series was scrolled above the table's top).
- **Instances**:
  - 2026-11-15 (item 276): the History plot's value auto-bounds (fixed: turned on at every frame without fixed
    bounds, `chart::plot`); the legend table's scroll area and grid (fixed: ids salted with the series ids,
    `legend::table`).
  - Checked, not affected: the per-core CPU plots (bounds fixed at every frame), the power plot (one plot, value
    bounds never set), the lines kept per chart (`kept_lines`, recomputed for another answer's request id), the
    emphasis (filtered by the drawn series), the CPU chart's choices (keyed by the series ids), Now's card grids
    (keyed by entity name).
  - Listed, not fixed (low impact): the legend's wide or compact form (`legend::form(index)`, measured again after
    `REMEASURE_AFTER_S`, BC-2900), a drag selection's start (`plot_id(index).with("selection")`, only during a
    drag), the rename field (`compose::rename_key(index)`, follows the place while a chart is moved during a
    rename), Advice's evidence folds (`("advice-list", section, index, title)`, the place in the answer: a fold left
    open may open on another item after a new answer).

### BC-2956 A finding, its recurrence and its cause counted over different seconds

- **Class**: one advice item reads its parts from different sets of seconds: the finding is the share of one workload
  (picked as the one with the highest share) while its cause and when lines (DEC-206) take the episodes of every
  workload, or the reverse (a workload rule whose cause takes every workload's episodes); or the share counts some
  workloads while the recurrence days or the cause count others (all rows, unlabelled episodes, a workload below the
  share's minimum); or a whole-PC rule tests each workload's row of a day against the day minimum instead of the PC's
  day. The item then states a headline that its own evidence does not support.
- **Seen in**: 2026-11-15, the development PC: X.commit headed "nearly reached in 12 % of 48 min of local AI use over
  1 day" from a stale session while its cause and when lines showed 19 episodes over 10 days, mostly compiling and
  gaming (DEC-213).
- **Search**: every `with_cause`, `with_cause_if_any` and `cause::of_episodes` call in `crates/perfy-analyze/src/advice`
  (`rg -n "with_cause|of_episodes" crates/perfy-analyze/src/advice --glob '!*tests*'`): does its `keep` select the
  workloads the item's share counts? Every rule that picks one workload by its share (`rg -n "reduce\(\|a, b\| if
  b|max_by" crates/perfy-analyze/src/advice`), and every recurrence of a cross item (`recurrence`, `days_reaching`,
  `power_days`): does it count the same workloads as the share, and sum a day's rows?
- **Prevention**: X.memory and X.commit are whole-PC rules (`WholeUse`: share, sentence, data period, recurrence and
  cause over every workload's seconds without the stress-tool seconds); a cross item's day sums its rows
  (`days_reaching`); a cross item's cause keeps the episodes of the workloads its share counts (`of_workloads`); a
  workload rule's cause keeps `e.workload == Some(w)`.
- **Regression test**: `perfy-analyze` `advice::workload_rules::tests::`
  `x_commit_spread_over_three_workloads_names_them_and_the_whole_use`,
  `a_single_commit_burst_stays_an_early_signal_of_the_whole_use`,
  `x_commit_cause_covers_the_workloads_its_finding_counts`,
  `x_commit_leaves_the_stress_tool_seconds_out_of_the_whole_use`, `a_power_limit_day_sums_the_workloads_of_the_day`,
  `whole_pc_memory_and_commit_items_survive_garbage`; `tests/workload_advice.rs`
  `ai_vramtaken_takes_the_episodes_of_the_ai_workload_only`. The first four, the X.power day test and the AI test
  failed before the fix.
- **Instances**:
  - 2026-11-15 (278, DEC-213): X.commit and X.memory (fixed: whole-PC; X.commit's recurrence had counted the picked
    workload's days only); the recurrence of X.memory, X.commit, X.cooling and X.power tested each workload's row of
    a day alone (fixed: `days_reaching`); X.cooling and X.power counted days and cause episodes of workloads their
    share leaves out (under 10 min, unlabelled; fixed: `in_clean`, `of_workloads`); AI.vramtaken's cause and its
    holders note under AI.vram took `vram_taken` episodes of every workload (fixed: the AI workload's). Checked, fine:
    the workload rules' causes (`e.workload == Some(w)`), X.nvme, X.hdd and X.network (count, share and cause from the
    same episodes), X.vrm (share, days and cause over every workload's `prochot` seconds), D4 (whole-PC, its own
    attribution of the same high seconds). Not changed: the cause lines of X.memory and X.commit include an episode
    in which a stress tool ran, as episodes carry no stress-tool mark; the tool is then named in the cause.

### BC-2958 A lookup by time takes the latest match instead of the entity it is asked for

- **Class**: a lookup of "the X at this second" over rows that can overlap (episodes are per resource, so the GPU's
  and the VRAM's run side by side) takes the latest-starting or the first row that covers the second, not the row of
  the entity the caller shows (the run's limiter, the selected device): the text then names one entity and gives
  another's span, programs or confidence.
- **Seen in**: 2026-11-15, the Bottlenecks Explain panel: `timeline::episode_at` took the latest-starting episode of
  any resource, so a GPU-limited second was explained with the VRAM episode that started inside the GPU's.
- **Search**: `rg -n "fn [a-z_]+_at\(" crates/perfy/src`, and `rg -n "max_by_key\(\|[a-z]+\| [a-z]+\.(start|from)"
  crates` with a `filter(` on a time; for each hit: can two rows cover the same second, and if so, does the caller
  need one entity's row?
- **Prevention**: a lookup over overlapping rows takes the entity as an argument or from the covering run
  (`timeline::limiter_episode_at`); a fallback to "any row" is a documented choice for the case without an entity.
- **Regression test**: `perfy` `ui::pages::timeline::tests::a_limited_second_takes_the_episode_of_its_limiter`
  (failed before the fix: "VRAM" for a GPU-limited second), `a_second_without_a_limiter_takes_the_latest_episode`.
- **Instances**:
  - 2026-11-15 (item 279): `timeline::episode_at` (fixed: the limiter's episode for a limited second, none without
    one; the latest to start otherwise).
  - Checked, not affected: `timeline::session_at` (sessions never overlap, analytics.md §11.2), `run_at` and
    `gap_at` (runs do not overlap), `strip_at` (bins do not overlap), the episode steps of Shift+Left and
    Shift+Right (any episode's start, by design), the Sessions page's episode list (a list, no lookup).

### BC-2959 A setting of the service written into the window as a constant

- **Class**: the window, the CLI or a text copies a value the service takes from its settings (a retention, a
  limit the user chooses) as a constant: it is right only for the default, and the window refuses, asks or words
  things against a value the service no longer uses.
- **Seen in**: 2026-11-15, Bottlenecks' Explain: `RAW_KEPT_US` and the `RAW_EXPIRED` sentence held the raw
  retention as 30 days, while the history size (item 87) keeps raw samples 1, 7 or 30 days, or forever: with
  "1 day" a second two days old was asked and the sentence said 30 days.
- **Search**: `rg -n "30 \* 86_400|30 \* DAY|kept 30|30 days|365 \* 86_400" crates/perfy xtask docs/design`, and
  the values of `perfy_model::retention::Choice::tiers` and of the collector's settings file; for each hit: is it
  the service's setting (read it from the `Settings` answer) or a fixed rule of the protocol or of the analysis?
- **Prevention**: the window derives retention from the `Settings` answer (`timeline::raw_days`, `raw_cutoff`;
  `recording.rs` from `Choice::tiers`); texts name the setting instead of its default value.
- **Regression test**: `perfy` `ui::pages::timeline::tests::the_raw_retention_follows_the_services_choice`,
  `the_raw_cutoff_counts_whole_utc_days_before_today`, `the_expired_sentence_names_the_days_kept`; `ui_timeline`
  `the_raw_retention_is_the_one_of_the_history_size_in_both_themes` (failed with a fixed 30 days: a second two days
  old was asked under "1 day").
- **Instances**:
  - 2026-11-15 (item 281): fixed: Explain's cutoff and sentence (`timeline.rs`); the CLI's `export` refusal
    message, module documentation and help line (`cli/export.rs`, `cli/mod.rs`); the lesson "What runs when"
    (`l9_3.md`, "with the default history size").
  - Checked, not affected: `recording.rs` (from `Choice::tiers`), Compare's 30-day anchor window and its
    "last 30 days" texts (the Advice reply's window, a fixed rule of the collector), the relabel coverage texts of
    the glossary (the collector's 30-day relabel window), the lessons on the 30-day throughput percentile and
    cool-start clock (analysis windows), the 31-day Timeline limit `MAX_RANGE_S` (a protocol limit), History's
    30-day range preset.

### BC-2960 A filled shape joined across a span without data

- **Class**: a band, area or mesh drawn from columns or samples is built as one shape over all of them while its line
  breaks at the gaps, so it is filled across the time without data as if values were recorded there.
- **Seen in**: 2026-11-16, Measurements review D2
  ([measurements-bottlenecks-options-2026-11-16.md](../design/review-notes/measurements-bottlenecks-options-2026-11-16.md)):
  the Frame rate chart at 7 days drew its min-max band across 6 d 11 h without data; `chart::envelope_lines` built
  one band over all columns, drawn as one `FilledArea`.
- **Search**: `rg -n "FilledArea|Shape::mesh|Mesh::default|convex_polygon|rect_filled" crates/perfy/src`; for each
  shape drawn from columns or samples: does it end where its line or its data breaks (a gap of the series, a missing
  column, a hole of several sample periods)?
- **Prevention**: a band is built in parts with its line (`chart::envelope_lines` gives one part per line segment,
  `cpu::spread_band` one part per gap) and `chart::add_series` draws one filled area per part.
- **Regression test**: `perfy` `ui::pages::history::chart::tests::a_band_splits_at_the_gaps_of_its_line`,
  `band_parts_follow_the_line_segments_for_any_gaps`, `no_band_is_drawn_across_a_gap_in_both_themes` (the three
  failed before the fix: one part across the gap).
- **Instances**:
  - 2026-11-16 (item 290): the min-max band of every ordinary Measurements chart and the CPU package's own band
    (`envelope_lines`; fixed).
  - Checked, not affected: the CPU band across logical processors (`cpu::spread_band`, already in parts), the
    per-core charts (lines only), the CPU heat strip (a cell per column; a column without a sample is filled only
    within its sample period and never where a gap touches it), the navigator (a bar per column with data), the
    Power (estimated) plot (a line broken at a missing column), the live tail (lines broken after 2.5 periods),
    Now's tile charts (`tile::chart_runs`: a fill per run, a run ends at a hole of 2.5 usual sample gaps), the
    Bottlenecks lanes (a segment per run, joined only when runs touch; the score lanes skip a column without a
    value), Compare and Sessions (no plots).

### BC-2961 A quantity shown on different scales on two pages

- **Class**: one quantity is written on one page in its own scale and on another through a generic rule of its
  stored unit (a 0-1 score through the percent rule of every ratio), so the two pages give the same value in two
  forms and one of them reads as another quantity (a score as a utilisation).
- **Seen in**: 2026-11-16, Measurements review D3
  ([measurements-bottlenecks-options-2026-11-16.md](../design/review-notes/measurements-bottlenecks-options-2026-11-16.md)):
  Measurements drew the saturation scores (`label.score.*`, stored as ratios) on a 0-100 % axis with "62,0 %"
  values, while its own note, Bottlenecks' Explain panel (item 282) and the score lanes (item 283) give a score from
  0 to 1.
- **Search**: the metrics of a stored unit whose generic display rule does not fit them (`rg -n "Unit::Ratio"
  crates/perfy-model/src/metrics.rs`: the ratios that are not utilisations), and for each: how every page writes it
  (`rg -n "<metric>|quantity\(|display_scale\(" crates/perfy/src/ui`), with the lessons and the glossary.
- **Prevention**: a quantity with a scale of its own has its rule in `format::display_scale` (`format::is_score`), so
  that every page that writes it through `FormatProfile::quantity` agrees; its chart axis is a unit of its own
  (`chart::Reading::Score`) with bounds from its full scale (`chart::y_bounds`, `axis::shared_axis`).
- **Regression test**: `perfy` `ui::format::tests::saturation_scores_read_from_0_to_1_and_other_ratios_in_percent`,
  `ui::pages::history::chart::tests::saturation_scores_are_bounded_from_0_to_1_on_an_axis_of_their_own`,
  `ui::pages::history::compose::tests::a_refused_score_is_named_a_score`; `ui_history_views`
  `the_saturation_scores_read_from_0_to_1_without_a_percent_sign_in_both_themes` (failed before the fix: "62,0 %").
- **Instances**:
  - 2026-11-16 (item 291): the saturation scores on Measurements: legend values, "At cursor", the collapsed cursor
    row, the value axis and its bounds, a two-unit chart's axis key, the picker's unit and a refusal's unit (fixed).
  - Checked, the same scale on every page: `label.confidence` (percent on Bottlenecks and Measurements),
    `label.headroom` (percent in Explain and Measurements), `frame.capture.cpu` (percent on Now and Measurements),
    the disk wear and spare, `cpu.performance`, the duties, the battery charge, the disk fill and the page file
    usage (all through `display_scale`); the lessons and analytics.md give the scores from 0 to 1.

### BC-2962 Plot bounds of no height at their magnitude reach egui_plot

- **Class**: the value bounds given to egui_plot, the ones it derives, or an axis computed from them, have no height
  once rounded at their magnitude: with every value at an absurd 1e30, egui_plot's widening of a flat line by the
  time span (half of it either side) is lost, so its transform is invalid; its debug build asserts ("Bad final plot
  bounds") and a release build divides by a height of 0. An axis that widens a flat range by a constant loses the
  constant the same way, and an exponent taken of the range's height (`log10(0) as i32 - 1`) overflows.
- **Seen in**: 2026-11-16, item 293's test with every sample times 1e30: Measurements failed in a debug build at
  the fixed bounds 1e30 to 1e30 of a temperature chart, and the page's guard (BC-760) showed "could not be drawn".
- **Search**: every `set_plot_bounds_y`, `include_y` and automatic value bounds of an egui_plot plot (`rg -n
  "set_plot_bounds|include_y|set_auto_bounds|Plot::new" crates/perfy/src`): can they have no height at the magnitude
  of an absurd value? Every widening of a flat range by a constant and every exponent taken of a span (`rg -n
  "log10\(\)|\+ 1\.0" crates/perfy/src/ui`): is the constant lost at the magnitude of an absurd value, can the span be
  0, does the integer exponent overflow?
- **Prevention**: `chart::value_bounds` checks the bounds egui_plot will show (`chart::shown_bounds`) and fixes
  bounds of no height a millionth of their magnitude either side; `axis::shared_axis` (the axes of a chart with two
  units) widens a flat range by a millionth of its magnitude where one unit is lost, takes bounds beyond
  `axis::AXIS_LIMIT` (1e300) at it and saturates its exponent, so that its start, step and top are finite, the step
  positive, for any bounds.
- **Regression test**: `perfy` `ui::pages::history::chart::tests::bounds_of_no_height_at_their_magnitude_get_one`;
  `ui_history_column` `absurd_values_keep_a_finite_bounded_column_in_both_themes` (both failed without the rule);
  `ui::pages::history::axis::tests::a_flat_absurd_range_gets_an_axis_of_some_height`,
  `shared_axes_of_any_bounds_are_finite_with_a_positive_step`, `value_steps_of_any_span_do_not_overflow`;
  `ui_history_column` `two_unit_charts_of_a_flat_absurd_value_keep_a_finite_bounded_column_in_both_themes` (the
  first two and the last failed before the fix: "attempt to subtract with overflow", "could not be drawn").
- **Instances**:
  - 2026-11-16 (item 293): the Measurements charts' value bounds (fixed temperature bounds and automatic bounds of
    flat absurd values; fixed).
  - 2026-11-16 (item 293, review of the track): `axis::shared_axis`, the axes of a chart with two units (PPT with
    Tctl, coolant °C with rpm): a unit that does not start at zero (°C, V, Hz, dBm) reading the same absurd value in
    every column (`f32::MAX`, or 1e16 or more) kept a flat range, since the one unit added above it was lost in the
    rounding, and the step's exponent overflowed: a panic in release builds too, caught by the page's guard, so that
    Measurements "could not be drawn" while that answer was shown, from the time column (`column::of`) on (fixed).
    The same exponent in `axis::value_steps` cannot overflow for the spans `value_grid` asks (never 0) and saturates
    as well now.
  - Checked, not affected: the per-core charts (fixed at 0-100), the Power (estimated) plot (from 0 to its values,
    `include_y(0.0)`; nothing drawn is widened by the time span around 0), Now's tile charts
    (`tile::sparkline_range` takes the smallest range that exists beyond the precision of a float), the Timeline
    lanes and score lanes (no value axis). Exponents of a span: `tile::nice_step_ceil` (positive finite values only,
    saturating), `format::resolution_decimals` (a positive finite step, a float exponent), `learn::slots_more`
    `two_digits` (positive values, clamped), `recording::history_size` (sizes of 1 MB or more, a float exponent);
    widenings by a constant in screen points (`gaps::paint`, `b.max(a + 1.0)`, cut to the plot's rectangle: a gap
    far off the plot, where the point is lost, draws nothing).

### BC-2963 A coalesced or dropped request leaves its owner pending

- **Class**: a request queue that sends only the newest request of a kind drops the older ones without an answer;
  when two owners send that kind, the owner whose request was dropped waits for an answer that never comes, and an
  owner that asks only while nothing is pending never asks again.
- **Numbering**: recorded as BC-2960 by item 289's first commit (5b6e1643), the number that the parallel track of
  items 290, 291 and 293 gives to "A filled shape joined across a span without data"; renumbered by 45aeab05
  (BC-2961 and BC-2962 are that track's too).
- **Seen in**: 2026-11-16, review of the Measurements and Bottlenecks revamp (D1, item 289): `Session::superseded`
  skipped a queued Timeline request when a newer one waited and sent no event. Measurements' limiter shares
  (`pages/history/limiters.rs`) and Bottlenecks (`pages/timeline.rs`) both send Timeline requests: a limiter request
  replaced by Bottlenecks' left the shares of the new range unasked until the window restarted, and a Bottlenecks
  request replaced by the limiter's left the page "Updating".
- **Search**: every place a request is dropped, replaced or merged before it is answered (`rg -n
  "superseded|retain\(|pop_front|dedup" crates/perfy/src/ui/source`); every request kind with more than one owner
  (`rg -n "Command::[A-Za-z]+ \{" crates/perfy/src/ui/pages crates/perfy/src/ui/app.rs`); for each owner, whether every
  answer path (an answer, an error, a time-out given up, a lost connection, a request replaced) clears its pending
  state.
- **Prevention**: the session answers every request it does not send with `Event::Superseded { request }`, neither
  an answer nor an error and never shown; its owner clears its pending state and asks again while it still needs the
  answer (`HistoryState::limiters_superseded`, `TimelineState::superseded` with `explain_again`,
  `SessionsState::superseded`). `Settings` and `HistorySpan` name no request: the newest answer answers them all.
- **Regression test**: `perfy` `ui::source::session::tests::`
  `a_timeline_replaced_by_another_pages_newer_one_is_answered_as_superseded`,
  `every_request_replaced_in_the_queue_is_answered`;
  `ui::pages::sessions::tests::a_request_replaced_unsent_is_asked_again`;
  `ui_timeline` `superseded::the_limiter_shares_ask_again_after_bottlenecks_replaced_their_request_in_both_themes`,
  `superseded::bottlenecks_asks_again_after_the_limiter_shares_replaced_its_request_in_both_themes`,
  `superseded::an_explain_replaced_by_another_callers_is_asked_again_in_both_themes` (the three failed before the
  fix: the range or the second was never asked again).
- **Instances**:
  - 2026-11-16 (item 289): fixed: the Timeline requests of Measurements' limiter shares and of Bottlenecks.
  - Checked, not affected: Explain, Sessions and episodes (`SessionDetail`) have one owner each, which keeps only its
    newest request (now answered too, and asked again if ever pending); `Query` (History charts, navigator, picker
    presence, the explained second's record, the score lanes), `QueryMeans` and the coverage answer (Measurements'
    and Now's power, a session's energy, the minute record), `Compare` and `Advice` are never replaced in the queue,
    and every answer path clears their owner's pending state; `Settings`, `HistorySpan`, `Health` and
    `AdviceStatus` name no request and are asked again on a timer.

### BC-2964 A page-wide pass over the charts that reads only their series answers

- **Class**: a pass of Measurements over its charts (the narrowing of "All", "Refresh", the time column, the page's
  gaps, the updating state) reads only the series queries and their answers (`HistoryState::answer`, `answers`,
  `pending`), so a chart kind with its own query path and no series, the estimated wall power chart
  (`power::PowerView`, DEC-214), is left out: the page acts as if it had no chart, or that chart misses what the
  others get.
- **Seen in**: 2026-11-16, review of item 294: "All" on a page whose only chart is the power chart kept the 366 days
  it first looks back over (`narrow_to_data` reads the series answers only), so the chart asked, drew and derived
  8 784 hourly columns with the data in a sliver at the right; "Refresh" sent no query for the power chart on an
  unchanged range (its query is keyed by its columns, BC-221); item 293's time column (`column::of`, not yet
  integrated) measures the value marks of the charts with series only.
- **Search**: `rg -n "answer\(&|answers\.|pending\.|infos\.is_empty|series\.is_empty"` in
  `crates/perfy/src/ui/pages/history` and, for each pass over `charts`, whether a power chart (`Chart::is_power`)
  takes part through `app.history.power`.
- **Prevention**: a page-wide pass says what it does with a power chart: a page of power charts only narrows on
  the chart's estimate (`HistoryState::narrow_to_power`, as `narrow_to_data` on the series answers); the chart's
  query follows the page's refresh count (`PowerView::refreshed`); a pass over the plots reads the power chart's
  plot from `power::plot_view`, from which the chart draws.
- **Regression test**: `ui_power` `all_narrows_a_page_of_the_power_chart_alone_to_its_estimate_in_both_themes`
  (failed: "(366 d 00 h), UTC+02:00, 1-hour rollups"),
  `refresh_asks_the_power_chart_again_on_an_unchanged_range_in_both_themes` (failed: no query after "Refresh" on
  "7 days"); unit test `ui::pages::history::power::tests::all_narrows_to_the_columns_with_an_estimate`;
  `ui_history_column` `the_power_chart_stands_in_the_time_column_in_both_themes` (failed: "10 000 W" of the power
  chart started 4 points before the page, the column being the least one).
- **Instances**:
  - 2026-11-16 (item 294): fixed: the narrowing of "All" and "Refresh" (also BC-221) for the power chart.
  - 2026-11-16 (items 293 and 294 integrated): fixed: the time column's pre-pass (`column::of`) skipped the power
    chart (no series), so the chart's value marks did not widen the page's gutter and were cut at its edge; it now
    measures the chart's plot from `power::plot_view`, and the chart's plot takes the page's column
    (`power::PageView::column`).
  - Checked, not affected: the range line of a page of power charts only (`power::page_data`, the round), the views
    (a layout with the power chart is "Custom charts"), the stored layout (`App::save_view` stores a page of power
    charts only), the rebuild of the default charts (LE-11, compares the charts' series), `prune_answers`;
    `App::history_answered` stays false on a page of power charts only and is read only by tests of the default
    charts.
  - Checked, not changed: the page's gaps are the collector's own since item 296 (`navigator::page_gaps`, over the
    charts' round), whatever the charts shown; their fallback (PA-10, `gaps::page_lacking`) reads the series
    answers only; the range line's ", updating" counts the series queries only, so on a page of power charts only
    it is not shown while the chart's answer is on its way (one round trip to the local service), and counting the
    chart's request would show it every 10 s on a range that follows live data, whose columns move with the clock.

### BC-2965 A click target named after an element its destination no longer has

- **Class**: a button, link or tile names where its click leads ("Open <page>, <element>") with the element's name
  written as a literal; once that element is renamed or replaced, the name points to an element that no longer
  exists, so a screen reader user, and a test that finds the target by its name, is told of a destination that is
  not there.
- **Seen in**: 2026-11-16, review of item 294: Now's Power (estimated) tile, once a power supply is set, kept the
  target "Open Measurements, Power (estimated)", the Measurements section the chart "Estimated wall power (whole
  PC)" replaced.
- **Search**: `rg -noE '"Open [A-Z][A-Za-z &]+, [^"]+"' crates/perfy/src` and, for each target, whether its page has
  an element of that name.
- **Prevention**: a target names its destination by the destination's title constant, and a unit test ties the two
  when the target is a constant.
- **Regression test**: `perfy` unit test `ui::pages::now::power_tile::tests::the_click_target_names_the_chart_it_opens`
  (failed with the former name).
- **Instances**:
  - 2026-11-16 (item 294): fixed: the Power (estimated) tile's target once a power supply is set.
  - Checked, not affected: "Open About, Sources" (About's Sources card), "Open Settings, Power supply" (the card
    "Power supply (estimated power)"), "Open Bottlenecks on this second, with its explanation" (Explain).

### BC-2966 A chart's summary counts the reference lines drawn with its values

- **Class**: a summary of a chart (its gap line, its shaded gaps, its rule for a chart without data) runs over every
  series of the chart, the limits drawn with the values for context (UIR-22: the PPT, TDC and EDC limits, the HTC
  limit with Tctl, TjMax) included, so that a gap or a sample of a reference line changes what the chart says about
  its values.
- **Numbering**: recorded as BC-2960 on item 296's track, the number that the parallel track of items 290, 291 and
  293 gives to "A filled shape joined across a span without data"; renumbered at the integration of the tracks
  (BC-2961 to BC-2965 are taken by the tracks of items 289 to 294).
- **Seen in**: 2026-11-16, CH14 of the Measurements and Bottlenecks review note (item 296): a gap of the HTC limit
  was counted in the CPU temperatures chart's gap line, and the limit's samples kept a gap of Tctl from being shaded.
- **Search**: `rg -n "chart_gaps|chart_lacking|is_limit|with_limits" crates/perfy/src/ui/pages/history`, and every
  loop over a chart's `infos`; for each summary over a chart's series: are the limits values of the chart or
  context?
- **Prevention**: `gaps::value_series` (a chart's value series; its limits only when it holds nothing else) for the
  chart's gap line, its shading and its rule for a chart without data.
- **Regression test**: `perfy` `gaps::tests::a_chart_counts_the_gaps_of_its_values_not_of_its_limits` (failed with
  every series counted); `ui_history_chart`
  `a_chart_gap_line_counts_its_values_and_shows_only_where_it_differs_in_both_themes`.
- **Instances**:
  - 2026-11-16 (item 296): fixed: the gap line and the rule for a chart without data (`gaps::chart_lacking`), the
    shaded gaps (`gaps::chart_gaps`). Checked, not affected: the value axis (UIR-22, BC-261: it keeps the limit under
    its upper bound on purpose), the legend rows (a limit has its own row), the note of a chart of more than 64
    series (`query::shown_note`: the query holds the limits too), the recognition of a view (`views::charts` adds
    the limits as the default charts do).
  - Checked at the integration of items 294 and 296, not affected: the estimated wall power chart's gap line and
    shading count its one series, the estimate, a value series (`power::draw` through `gaps::chart_lacking`, the
    plot through `chart::draw_chart`); its gap line now stands only where it differs from the page's, as the
    other charts' (`ui_power` `the_power_chart_gap_line_shows_only_where_it_differs_from_the_page_in_both_themes`,
    which failed with the power chart's "1 no data (6 d 23 h)" beside the page's same line).

### BC-2967 Axis labels drawn at every mark without a check against their neighbours

- **Class**: a painter writes the label of every mark of an axis, or moves a label in from an end so that it is not
  cut (BC-260), without checking that it clears the label before it: marks closer than their labels, and a label
  moved in from an end, put text over text.
- **Seen in**: 2026-11-16, a review of item 295: the overview of Measurements wrote the label of every mark of
  `axis::time_ticks`, whose longest step is a week; a year of history on the 1 078-point track of a 1 090-point page
  put a label ("Mon 05", about 45 points wide) every 20.6 points, and the labels moved in from the ends were not
  checked against their neighbours. No label named a month.
- **Search**: every painter of axis text in `crates/perfy/src/ui`
  (`rg -n "time_ticks|ticks\(|layout_no_wrap|painter\.text\(" crates/perfy/src/ui`), and for each label written at a
  mark: can two marks come closer than their labels are wide, and is a label moved in from an end checked against
  its neighbour? The charts' axes are egui_plot's, which leaves out a label whose marks are 60 points apart or less,
  or which is wider than its spacing (egui_plot 0.37.0 `axis.rs`, `add_tick_labels`).
- **Prevention**: `widgets::spaced_labels` keeps each label within its axis and leaves out a label that would come
  within `widgets::LABEL_SPACE` (6 points) of the label kept before it, its mark kept; the overview's steps go on
  past a week to months and years (`navigator::overview_marks`).
- **Regression test**: `perfy`
  `ui::pages::history::navigator::tests::a_year_of_history_is_labelled_by_months_at_least_90_points_apart` (failed
  with the earlier marks: 20.6 points apart), `weeks_of_history_are_labelled_by_days_with_their_month` (failed:
  "Mon 12" without its month), `absurd_spans_and_widths_give_bounded_marks`,
  `ui::widgets::tests::labels_that_would_touch_the_one_before_are_left_out`,
  `ui::lanes::tests::axis_labels_never_overlap` (failed with the earlier rule: the last label over the one before
  it); `ui_history_chart` `the_overview_of_more_than_a_year_renders_at_any_width_in_both_themes`.
- **Instances**:
  - 2026-11-16 (item 295): fixed: the overview's labels (`navigator::paint_marks`); the time axis of Bottlenecks'
    lanes (`lanes::plot`: a label within 60 points of the plot's end was drawn before its mark and covered the label
    before it when the labels were wider than half their spacing, as `HH:mm:ss` labels at 12 points on marks 90
    points apart). Checked, not affected: the axes of the charts and of the per-core charts (egui_plot), the heat
    strip (row labels, one per row), the row texts of `kit`, Advice, Components and Sensors (no marks).

### BC-2975 A thread that wakes on a fixed time-out to read a flag or a state whose writer could wake it

- **Class**: a loop sleeps or waits a fixed short time (20 to 250 ms) and then reads a stop flag, a queue or a
  state that another thread of the same process sets. Nothing is due at most wake-ups, so the thread runs 4 to 50
  times a second for nothing, and its reaction to the event is late by up to the time-out.
- **Seen in**: 2026-11-15, P-F03 of the
  [0.2.4 audit](../design/review-notes/performance-stability-audit-0.2.4-2026-11-15.md): about 500 timer wake-ups
  per second over Perfy's processes; in the collector's console host the threads that only wait cost 2.9 ms/s of
  11.95.
- **Search**: the list of P-F03 (the audit's review of every crate for waits with a fixed time-out), and in
  `perfy-collector` every wait outside the tests, read for what ends it and who could signal it. The instances
  not fixed yet are listed below.
- **Prevention**: the writer wakes the waiter (a channel message, an unpark, an event) and the waiter sleeps until
  its next deadline; the stop flag is stored before the wake-up, so a wait that starts after the stop sees it; a
  wait on a pipe ends on a stop event (`perfy_win::pipe::StopEvent`, `Pipe::connect_until`, `Pipe::read_until`).
- **Regression test**: `perfy-collect` `runtime_wait_tests` (a lifecycle event and the stop wake the supervisor,
  the wake-up counts of a quiet runtime) and the schedule tests (one sleep per wait, the clock re-check);
  `perfy-win` the pipe tests of the stop event; `perfy-collector` the tests of the host loop, the relabel worker
  and the broker client (the loop turns in a fixed time, a stop before the wait, a spurious unpark).
- **Instances**:
  - 2026-11-15: the lanes and the supervisor of the sampling runtime (fixed, item 255).
  - 2026-11-15: the collector's host loop, the two waits of the relabel worker and the two of the broker client
    (fixed, item 255).
  - 2026-11-17: the accept thread of `perfy-ipc` (fixed, item 255; test
    `os_a_stop_ends_an_accept_thread_that_waits_for_a_client`).
  - 2026-11-17: the agent's source threads, the worker's and the supervisor's windows, the link's retry wait,
    the supervisor's wait for its worker; the connection threads of the collector (window and agent pipes),
    the broker client's connected read, the agent's link, the window's single-instance stand-in (fixed,
    item 255; tests of the loop turns of an idle connection and of the wake-ups of a source).
  - open (item 255): the accept loop of `perfy-broker` (50 ms) and the broker's helpers (100 ms); the
    console host's stop flag (250 ms); the agent's cooler drain (100 ms while a Kraken is open).
  - left as they are, since they exist only while something runs: the 50 ms slices of a running Advice
    evaluation, `read_turns::take_relabel`, the 2 to 10 ms polls of the stop paths.

### BC-2976 A kept value shown after its input changed

- **Class**: a value computed once and kept between passes, requests or ticks is still shown after something it
  was computed from changed, because the condition that drops it names fewer inputs than the computation reads.
- **Seen in**: 2026-11-15, item 256 (the risk of keeping the window's facts between passes, P-F06); no shipped
  instance.
- **Search**: the values the window's model and widgets keep between passes (`ui::kept`): the CPU facts, the
  device names, the hardware support assessment and two text sizes.
- **Prevention**: a kept value has a key that names every input its computation reads; the inputs carry revisions
  that change at every mutable access; debug builds compute a fresh value at each use and panic when it differs.
- **Regression test**: `perfy` `ui::kept` tests (a key that misses an input is found by the first use), the model
  tests of the kept facts, and every UI test in a debug build through the comparison.
- **Instances**:
  - 2026-11-17: none open.

### BC-2977 A kept answer refused while the back-off of its refresh runs

- **Class**: a reply that exists is withheld until it is refreshed, and the refresh is held back by a back-off
  after failures, so the caller is refused for the length of the back-off.
- **Seen in**: 2026-11-17, security review of item 254: after failed evaluations, an `Advice` request that followed
  a pause was refused as "being prepared" until the retry, up to 60 minutes later.
- **Search**: the other "being prepared" refusals of `perfy-collector` `ipc/advice_bg.rs` (a first request
  without a result, an evaluation with a time that is queued or runs): none lasts for a back-off.
- **Prevention**: a refusal that waits for a refresh checks that the refresh can start now; otherwise the kept
  answer is given.
- **Regression test**: `perfy-collector`
  `ipc::advice_schedule::tests::a_request_during_a_back_off_after_a_pause_gets_the_kept_result`.
- **Instances**:
  - 2026-11-17: `Kept::request` (fixed).

### BC-2978 A retry that waits until several independent back-off timers are idle at the same time

- **Class**: a recovery step runs only when none of several items is inside its own back-off; items whose
  back-offs started at different moments may never all be idle at once, so the step never runs.
- **Seen in**: 2026-11-17, security review of item 261: `GpuTemperature::refresh` enumerated the adapters only
  while no GPU settled; two GPUs whose reads failed one tick apart after a driver reset kept each other's stale
  handle for good.
- **Search**: the other users of the settle gate (`GpuPdh`, the process provider's adapter filter): they wait for
  the global settle time only, which ends.
- **Prevention**: the step waits for a shared timer that ends, or runs as soon as one item that needs it is
  outside its own back-off.
- **Regression test**: `perfy-collect` `gpus_whose_settle_times_are_offset_get_new_handles_and_are_read_again`,
  `a_device_change_during_offset_settle_times_leaves_the_settling_gpu_unread`.
- **Instances**:
  - 2026-11-17: `GpuTemperature::refresh` (fixed).

### BC-2979 A shared resource whose lock a call that can hang holds, with no way to replace it

- **Class**: several components share one resource behind a lock, and a call into the OS or a driver that can hang
  runs under that lock; after a hang the other components find the resource busy for good.
- **Seen in**: 2026-11-17, security review of item 259: the shared `GPU Engine` PDH query (`EngineShare`).
- **Search**: the other static locks of `perfy-collect`: they hold in-memory work only.
- **Prevention**: a reader that sees the same call in progress for a bounded number of reads leaves the resource
  to the hung thread and opens a new one, without blocking and without freeing what the hung call uses.
- **Regression test**: `perfy-collect` `a_reader_leaves_a_share_whose_collection_hangs_and_reads_again`.
- **Instances**:
  - 2026-11-17: `EngineShare` (fixed).

### BC-2980 A COMMIT whose failure is returned without a ROLLBACK

- **Class**: a hand-written `COMMIT` fails and the error is returned while the connection stays inside the
  transaction; every later `BEGIN` on that connection then fails.
- **Seen in**: 2026-11-17, security review of item 264: the position commit and the batch commit of the blob
  rewrite, both on the writer's connection.
- **Search**: every statement `COMMIT` or `END` of `perfy-store`; `rusqlite::Transaction` uses roll back when
  dropped.
- **Prevention**: `db::commit_or_roll_back` for every hand-written commit; the writer rolls back a transaction
  found open before its next `BEGIN` and counts it.
- **Regression test**: `perfy-store` `a_failed_commit_leaves_the_transaction_open_in_sqlite`,
  `a_rewrite_pass_whose_position_commit_fails_leaves_no_transaction_open`,
  `a_rewrite_batch_whose_commit_fails_leaves_no_transaction_open`,
  `a_transaction_left_open_is_rolled_back_before_the_next_commit`.
- **Instances**:
  - 2026-11-17: `migrate::save_position` and the batch of `rewrite_pass` (fixed); `migrate_schema` and
    `db::create` use a connection closed on error and were changed for uniformity.

### BC-2981 A loop that empties a queue before periodic work, which a fast producer never lets end

- **Class**: a thread takes commands until its queue is empty and only then runs its periodic work; a producer at
  least as fast as the thread keeps the queue non-empty, so the periodic work never runs.
- **Seen in**: 2026-11-17, security review of item 260: the writer thread's drain before a timed maintenance pass
  (seals, the daily job, retention).
- **Search**: the drain loops of `perfy-agent`, `perfy-collector`, `perfy-broker` and the window's session thread:
  bounded or fed at a low rate.
- **Prevention**: a drain takes at most what was queued when it started (the queue's capacity where the channel
  has no length).
- **Regression test**: `perfy-store` `the_drain_before_a_timed_pass_is_bounded_by_the_queue_capacity`.
- **Instances**:
  - 2026-11-17: the writer thread (fixed).

### BC-2982 Steps of one watched call with a time budget each, whose sum exceeds the watchdog's limit

- **Class**: a call that a watchdog judges as hung after a limit runs several steps, each bounded by its own
  budget; when several steps use their budget in the same call, the call exceeds the limit and is abandoned.
- **Seen in**: 2026-11-17, security review of item 265: the disk-health reads (40 s) and the rebuild for a newly
  found disk (40 s) in one `sample()`, against the slow lane's hang limit of 60 s.
- **Search**: the providers of `perfy-collect` that wait with a deadline inside a lane call (disk health only).
- **Prevention**: one budget starts at the top of the call and every step waits for at most what is left of it;
  the budget is below the watchdog's limit with a margin for what is not timed.
- **Regression test**: `perfy-collect` `the_reads_of_a_tick_and_the_rebuild_share_one_budget`.
- **Instances**:
  - 2026-11-17: `DiskHealth::sample` and `on_event` (fixed). Open: the enumeration and the seek-penalty query of
    an arriving ATA disk are not timed.

### BC-2983 A check that a missing input switches off

- **Class**: a check compares a value with a reference and treats "no reference now" as "nothing to compare", so
  whatever makes the reference unavailable for a while also ends the check's verdict.
- **Seen in**: 2026-11-17, item 261: the cross-check of the agent's GPU values (SG3a-03) dropped its count and its
  exclusion at the first tick without a D3DKMT reference; once the reference was read through the settle gate,
  every settle time ended an exclusion.
- **Search**: the judgements of `perfy-collector` that depend on a gated or failing read (the cross-check, the
  declaration check of `agent_hub`).
- **Prevention**: a verdict reached with the input is kept for a bounded time without it; only a subject that
  never had the input is treated as not checkable.
- **Regression test**: `perfy-collector`
  `agent_gpu::tests::an_excluded_gpu_stays_excluded_while_its_reference_cannot_be_read`,
  `ticks_without_a_reference_do_not_reset_the_disagreement_count`.
- **Instances**:
  - 2026-11-17: `GpuProvider::judge` (fixed).

### BC-2984 A field moved out for the length of a call that can panic, left empty when it does

- **Class**: a method takes a field out of `self` (`std::mem::take`, `Option::take`) to work on it and puts it
  back at its end; a panic in between is caught at the component's boundary, the object is kept and used again,
  and the field stays empty for good.
- **Seen in**: 2026-11-17, security review of item 259: the disk provider's kept PDH arrays (every disk series a
  source error until a restart), and the candidates of the GPU temperature provider (the GPUs not yet described
  dropped until the next device change).
- **Search**: `mem::take`, `mem::replace` and `.take()` in `crates/perfy-collect/src`. Harmless: the CPU
  provider's raw arrays (refilled by the next read), the spare and scratch buffers, the consumed queues.
- **Prevention**: borrow the fields separately instead of moving one out; where a move is needed, make the empty
  state valid and refilled by the next call.
- **Regression test**: `perfy-collect` `os_a_sample_that_panics_leaves_the_next_one_reading_the_disks`,
  `a_candidate_whose_read_panics_stays_a_candidate`.
- **Instances**:
  - 2026-11-17: `Disk::sample`, `GpuTemperature::try_candidates` (fixed).
  - open: `DiskHealth::rebuild` takes its slots and its departed reads across the seek-penalty query of an
    arriving ATA disk; after a panic there the count of reads still out is lost, so more than `MAX_OUTSTANDING`
    read threads can exist.

### BC-2995 A vendor state that ends on its own counted toward the limit that restarts the vendor code

- **Class**: a helper counts a vendor result that the vendor corrects by itself (a record it has not filled yet)
  as a failed read toward the limit that ends the helper; a long run of such results ends it again and again, and
  each restart by the supervisor runs the vendor's initialisation and shutdown once more (for the Ryzen Master SDK
  outside the bus mutex, TM-57), once per run.
- **Numbering**: recorded as BC-2977 on item 292's track, the number that main gave meanwhile to "A kept answer
  refused while the back-off of its refresh runs" (item 254, a38610ee); renumbered when the track was replayed onto
  main.
- **Seen in**: item 292, security review L1 (2026-11-16): the Ryzen Master helper counted each record of zeros,
  refused by the judge of item 292, toward `MAX_READ_FAILURES`; one run of such records lasted 1 239 s on
  2026-11-10.
- **Search**: the give-up counters of the helpers and what each one counts
  (`rg -n "MAX_READ_FAILURES|MAX_FAILED_CYCLES|FAIL_LIMIT|failures >=" crates/perfy-broker/src`), and the vendor
  library loops of the agent (`rg -n "in a row|consecutive" crates/perfy-agent/src`). Checked, not instances: the
  PawnIO helper counts call errors and an all-0xFF Super I/O image (SG5-F05) toward `MAX_FAILED_CYCLES`, after which
  it detects the chips again; the Intel MSR reads are held back with a growing wait (`FAIL_LIMIT`), not restarted;
  the agent reopens the GPU libraries on a GPU-list mismatch on purpose (SG3AR-F03).
- **Prevention**: a result the vendor ends by itself is skipped with a status, as a sample on a held bus mutex is,
  and neither counts toward the limit nor resets it (`rmsdk_helper::Refusal::Unfilled`); only failed reads count.
  The skip is bounded in time, beyond the longest run seen (`rmsdk_helper::UNFILLED_LIMIT`): at the bound the
  helper ends with a status that says so, so that a state the vendor does not end by itself still gets a new
  initialisation, at most one per bound.
- **Regression test**: `perfy-broker`
  `broker::rmsdk_helper::tests::a_run_of_records_of_zeros_is_skipped_and_the_helper_keeps_running` (failed before
  the fix: the helper exited after the fifth record of zeros),
  `records_of_zeros_between_failed_reads_neither_count_nor_reset_them` (failed: 5 reads instead of 8);
  `a_run_of_records_of_zeros_ends_the_helper_at_its_limit` (follow-up review L-3, failed before the fix: the helper
  sampled on until the stop) and `runs_of_records_of_zeros_below_the_limit_keep_the_helper_running`.
- **Instances**:
  - 2026-11-16 (item 292, review L1): the Ryzen Master helper's records of zeros (fixed).
  - 2026-11-16 (item 292 follow-up review L-3): the converse, the same skip without a bound. A run of records of
    zeros was skipped for as long as it lasted, and the SDK was initialised again only when something else ended
    the helper (a resume, a broker restart, an idle stop, five failed reads); a state that only a new `Init` clears
    would have left the CPU series without readings indefinitely. Fixed: a run that lasts 30 minutes, its last
    record read that long after its first without a sample between them, ends the helper with "every reading 0 for
    1800 s"; failed reads and samples skipped on a held PCI mutex do not end the run. Searched: the other skips of
    the helpers (a sample on a held PCI or SMBus mutex, the contended PawnIO cycles): each ends when the other tool
    releases the bus, and a hold the helper cannot end is the other tool's, shown as `Contended`.

### BC-2996 A child's end explained by a report it sent before the end

- **Class**: a supervisor takes the last status a child process sent as the cause of whatever end follows, without
  its exit code: a crash after a status (an exception in vendor code, a fail-fast, a kill) is counted as the failure
  the status explained, the exit code is lost, and a configuration reason before the crash resets the failure count
  and waits the long configuration retry instead of the backoff that leads to `CrashLoop`.
- **Numbering**: recorded as BC-2978 on item 292's track, the number that main gave meanwhile to "A retry that waits
  until several independent back-off timers are idle at the same time" (item 261, a38610ee); renumbered when the
  track was replayed onto main.
- **Seen in**: item 292, security review L2 (2026-11-16): the broker supervisor set `explained = last.is_some()` at
  the helper's end; after item 292 the Ryzen Master helper sends a status for each record of zeros, so a crash
  during such a run was reported as "every reading 0".
- **Search**: every place that classifies the end of a supervised process and what it reads besides the exit code
  (`rg -n "Msg::End|try_wait\(|\.wait\(|fn after\(" crates/perfy-broker/src crates/perfy-agent/src
  crates/perfy-collect/src crates/perfy/src`). Checked: the broker supervisor serves both helpers (fixed once); the
  agent supervisor decides by the worker's exit code alone (`supervisor::after`), and the window's agent start and
  the staged probes only report a code. Exit codes a crash can also give: 3 is the code of the CRT's `_exit(3)`
  after an `abort` without fault reporting; the broker no longer reads it as the helper's own, and the agent's
  `REFUSED` was 3 too (fixed with follow-up review I-8, below).
- **Prevention**: a status explains an end only with an exit code the child gives itself after that status
  (`supervisor::ends_itself`: `OK`, `FAILED`); any other code is a crash reported with that code. The log of the
  end is judged by the end's own text, not deduplicated against the child's statuses by their state and reason
  (`supervisor::Note::NewText`). A code that stops a supervisor's restarts is one no runtime gives (not 3, the CRT's
  `abort`; not 101, a Rust panic; not an NTSTATUS).
- **Regression test**: `perfy-broker` `broker::supervisor::tests::a_crash_after_a_status_is_a_crash_with_its_exit_code`
  (failed before the fix: the status stayed "NotSupported: fake" for 30 s, no restart),
  `the_helpers_own_exit_after_a_status_keeps_that_status`,
  `only_the_helpers_own_exit_codes_let_its_status_explain_the_end`;
  `a_crash_after_a_record_of_zeros_writes_its_exit_code` and
  `an_end_the_helper_explains_after_a_status_left_out_is_written` (follow-up review L-1, both failed before the fix:
  no event after "every reading 0"), `an_end_that_repeats_the_last_state_event_is_not_written_again`.
- **Instances**:
  - 2026-11-16 (item 292, review L2): the broker supervisor's `Msg::End` (fixed).
  - 2026-11-16 (item 292 follow-up review L-1): the state event of the same end. The supervisor wrote a state event
    only when the state or reason changed, and a crash is `Unavailable{Transient}` as the helper's own "every reading
    0" status is, so a crash during a run of records of zeros left no event with its exit code (only a fifth crash
    in a row, `CrashLoop`, did); the helper's own end after a failed read whose status was left out the same way
    left none either. Fixed: the end of a run is written when its text differs from the last state event. Searched:
    the other logs of a supervised end. The agent supervisor logs every end of its worker with its code; the
    collector's provider notes (`perfy-collect` `assembler::set_status`) are judged by kind and interval, each
    provider's end noted at once (BC-782).
  - 2026-11-16 (item 292 follow-up review I-1): the same end's detail. A crash after a configuration reason
    (`NotSupported` from an `Init` that returned false, then a fault as the vendor DLL unloads) was published as
    "the helper exited with code 0x..." with `Transient` and then `CrashLoop`, so Sensors & coverage no longer said
    why the source cannot run (AGENTS.md §15). Searched: the other ends the supervisor builds after a status. A hang
    after a configuration reason (the same DLL hanging as it unloads, so the helper never exits) gave `Hung` with
    "sent nothing in time" alone; a malformed record, a flood or a record out of order is the helper's own breach,
    reported as such. Fixed both: the detail keeps the reason, "NotSupported, then exited with code 0x..." and
    "NotSupported, then did not exit and was stopped" (`supervisor::unexplained_detail`, within the wire's 64
    characters); still counted as a crash or a hang. Tests: `a_crash_after_a_status_is_a_crash_with_its_exit_code`
    and `a_helper_silent_after_a_configuration_reason_is_hung_with_that_reason` (each failed before the fix: the end
    alone), `an_unexplained_end_keeps_the_configuration_reason_before_it`.
  - 2026-11-16 (item 292 follow-up review I-8): the agent supervisor ended, without restarting it, a worker that
    exited with `REFUSED`, which was 3, also the code of the CRT's `abort` without fault reporting: such an abort in
    a vendor library of the worker (ADLX, ADL, NVML) ended the agent's restarts until the next sign-in. Fixed:
    `REFUSED` is 5, and the window's `AGENT_EXIT_REFUSED` follows it. Tests: `perfy-agent`
    `supervisor::tests::a_runtime_abort_code_restarts_the_worker` (failed with 3: the supervisor ended), `perfy`
    `ui_shell` `an_agent_that_ends_at_start_says_why` (3 is reported as a code). Searched: the codes the supervisors
    read as the child's own: the broker supervisor's `OK` 0 and `FAILED` 6; the agent supervisor's `OK` 0 and
    `REFUSED`; the window's codes only choose its note.
