# N2 security review: SSD-FILL (disk.fill provider and D11 drive reads), 2026-10-14

Read-only review of commits 389aa056, ca4bb145 and b9c4d489 on `main`: the `disk.fill` provider, the new
`perfy-win` volume functions, the catalogue row and the D11 drive-history reads in the collector. No Critical, High
or Medium finding; one Low (defence in depth in `letter_space`) and four Info notes.

Status: reviewed 2026-10-14, read only (no build, no test run, no Perfy process started). Verdict: may run as a
service; the Low finding is a hardening step, not a blocker (done in 11b36641).

## Scope

| Commit | Content reviewed |
|---|---|
| 389aa056 | `crates/perfy-win/src/volume.rs` (`space`, `letter_space`, `fixed_drive_letters`, `drive_letters`), `crates/perfy-collect/src/providers/disk_fill.rs`, `disk.rs` `keyed_disks`, `inventory.rs` (shared `letters_on`), `perfy-collector/src/runtime.rs` (registration), `perfy-model/src/metrics.rs` (catalogue and plausible rows), UI names |
| ca4bb145 | `crates/perfy-collector/src/advice_drive.rs`, `advice_cmd.rs` (`optional`, `checkpoint`, Inputs line), `perfy-analyze/src/advice/inputs.rs` |
| b9c4d489 | `perfy-analyze/src/advice/ssd.rs` (text only), CHANGELOG, golden |

## Checks

| Check | Result |
|---|---|
| FFI signatures and buffers | `GetDiskFreeSpaceExW` (volume.rs:57-64): NUL-terminated `wide_z` string outliving the call, three aligned `u64` out locals; SAFETY comment updated for the third pointer that was null before. `GetLogicalDrives`, `GetDriveTypeW`, `GetVolumeNameForVolumeMountPointW` (volume.rs:103-123): unchanged pattern, 4-unit NUL-terminated root, 64-unit name buffer with its length passed; `1 << i` with `i < 26` on `u32`. Correct. |
| Input source | Letters come only from `GetLogicalDrives`; no path from a pipe request, file or user input. `letter_space` refuses anything but `A`-`Z` (volume.rs:78) and builds `X:\` itself. |
| Drives left out | `fixed_drive_letters` keeps only `DRIVE_FIXED` letters that are a volume mount point: network (`DRIVE_REMOTE`), removable, optical (`DRIVE_CDROM`), RAM disk and `subst` letters (no volume mount point) are dropped before any space query; `survey` further keeps only letters whose `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` succeeds (disk_fill.rs:114-117). `space` refuses a `DRIVE_REMOTE` letter again (BC-74). No network access is initiated. See L1 for the remaining window. |
| Hung volume | Each slow-lane provider gets its own lane thread (runtime.rs:1528-1535); the watchdog marks a `sample()` longer than twice the period, capped at 60 s, `Unavailable{Hung}` and abandons the thread; the provider is restarted only after the hung call returns, so a permanently hung volume leaks one thread, and the host exits above 4 abandoned threads. Other sources are not blocked. `on_event(DeviceChange)` makes no space query (event limit 10 s). |
| Identifiers | No serial, volume label or volume GUID leaves `perfy-win`: GUID names are dropped at once, labels are never read. The entity key `disk/<model>/<serial>` is the existing PDH and health key, kept in series keys (as before). D11 passes the model only (`disk_model`), error strings carry store errors (no entity), and the Inputs line has counts only. `NoFill` reasons (letter and OS error) stay in the provider. |
| Advice bounds | Fill: one 90-column query per drive with a `disk.fill` series. Writes: at most 180 day queries of 1 440 columns over all drives, newest first, HDDs skipped; `checkpoint()` before every query (advice_drive.rs:198, 232); an interrupted read ends the evaluation (`optional`, advice_cmd.rs:521). Day L2-only answers give no minutes. |
| Arithmetic and panics | `disk_fill.rs` denies `indexing_slicing`, `arithmetic_side_effects`, `unwrap_used`; sizes are checked (`total == 0`, `> 2^60`, `free > total`), sums are checked `u128`, division only by a non-zero total. `advice_drive.rs` uses saturating arithmetic, `get`/`get_mut`, `try_from` with fallbacks, and filters non-finite and out-of-range fills (0 to 1.05). No `unwrap` or `expect` on OS or stored data in shipped code. |
| Catalogue freeze | `disk.fill` is appended at the end of `METRICS` and of `PLAUSIBLE` (metrics.rs:683, 932), range 0 to 1; no existing row changed. The UI source list gains `volume` (UI only). |
| Description consistency | A new disk with a volume sets `changed` after the tick is written; `DeviceChange` rebuilds the set and the runtime describes again before the next tick (runtime.rs:42), as in the PDH provider. |

## Findings

### L1 (Low): `letter_space` relies on its caller for the fixed and non-subst checks

- Location: `crates/perfy-win/src/volume.rs:77-85`, used at `crates/perfy-collect/src/providers/disk_fill.rs:233`.
- Scenario: `letter_space` is public and itself refuses only non-letters and `DRIVE_REMOTE` (through `space`). The
  guarantee that a `subst`, removable or optical letter is never queried holds because `disk_fill` passes only
  letters from `fixed_drive_letters`, checked earlier in the same tick. A letter remapped between `survey()` and the
  query (requires an administrator or a global DOS device definition), or a future caller passing another letter,
  would reach `GetDiskFreeSpaceExW` for a `subst` target or media that can stall. Impact is limited to one hung
  provider lane (watchdog).
- Fix: in `letter_space`, require `DRIVE_FIXED` and a successful `GetVolumeNameForVolumeMountPointW` for the root
  (the `drive_letters` filter for one letter) before the space query, and add a test that a `subst` letter of a
  local folder is refused (os tier, created and removed by the test in the user's own session).

### I1 (Info): fixed volumes backed by slow or remote storage

A USB disk reporting `DRIVE_FIXED`, or a VHDX or iSCSI disk whose backing store is on the network, passes every
filter: it is a local volume on a physical disk number. Perfy initiates no network connection (the OS already
mounted it), and a stall is contained by the lane watchdog (see Checks). No change needed; the sensors.md 6.3 text
could name it.

### I2 (Info): the D11 fill reads are not bounded by drive count

`read_drives` reads one fill envelope per catalogued disk entity with a `disk.write.bytes` series, removed disks
included (advice_drive.rs:186-202). Each read is 90 columns and preceded by an interrupt check, and the entity count
is bounded by the catalogue, so the cost stays small. A cap (for example 64 drives, as `MAX_DISK_NUMBER`) would make
the bound explicit.

### I3 (Info): one failed drive read drops every drive's history

A store error on one drive's fill or write query returns early (`?`, advice_drive.rs:199, 236), and `optional`
passes all drives without days. Not a security issue; robustness only (AGENTS.md section 15 favours per-source
failure). Skipping the failing drive and naming it in the Inputs line would keep the others.

### I4 (Info): per-tick disk survey

`sample()` opens up to 64 disk numbers and every fixed volume with zero-access handles each 60 s (disk_fill.rs:113,
232). No privilege, measured at 0.33 ms per sample (overhead.md); noted only because it repeats the inventory's
enumeration in the service.
