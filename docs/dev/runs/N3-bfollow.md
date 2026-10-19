# N3 track B follow-ups (N3B-F01, F05, F06, F09, F11, F12; CPU-TELEMETRY)

Resume notes of the fixes of the track B review
([N3-review-2026-10-15-intel-msr.md](../../security/audits/N3-review-2026-10-15-intel-msr.md)) and of next step 60
(CPU-TELEMETRY), worked in the worktree `..\Perfy-wt-n14-bfollow` on branch `wt/n14-bfollow`. Nothing runs elevated
or as a service; PawnIO and the installed Perfy are not touched.

Status: done, 2026-10-15 (five commits on `wt/n14-bfollow`; not integrated; nothing run elevated).

## Plan (one commit each, after `cargo xtask check` exits 0)

| # | Item | Status |
|---|---|---|
| 1 | `N3B-F01` staged runner skips `pawnio_*` tests unless `-IncludePawnio` | done, 1b566ea7 |
| 2 | `N3B-F12` core entities to the PawnIO provider at both call sites | done, dd6046cd |
| 3 | `N3B-F05`, `N3B-F06`, `N3B-F09` Session/Budget constructors, failed-MSR report, transient retry, throttle mask | done, af649cf7 |
| 4 | `CPU-TELEMETRY` advice_cmd.rs passes `CpuTelemetry` (D12, D14) | done, 597e3dab |
| 5 | `N3B-F11` security docs and `NEVER_COMMITTED` | done (this commit) |

Left for CP.2: N3B-F02, F03, F04, F07, F10 (open, before CP.2). N3B-F08 (ipc.md sentence) is not in this brief.

## Environment

`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=8`, `NEXTEST_TEST_THREADS=8`, target in the worktree's own `target\`.

## Notes

- The review report is copied to `docs/security/audits/N3-review-2026-10-15-intel-msr.md` on this branch (the
  original is untracked in the main tree); each commit updates the status line of the findings it closes.
- Bug class of N3B-F01: BC-1190 (new).
- The gate's `powershell` step takes about 5 minutes; do not edit the worktree while the gate runs.
- Item 3 design: an MSR (per core for 0x19C and 0x198) is held back for 60 s after 3 failed reads in a row, read
  once again after that, and cleared by a read that succeeds (`intel_msr::FAIL_LIMIT`, `FAIL_RETRY`). The helper's
  start runs one IntelMSR cycle after the bus detections (values not sent), and a `Starting` status
  `msr failed=<count>:<addresses>` follows the devices line when an MSR failed: a status detail holds 64
  characters and the Intel devices line nearly fills it, so the failures cannot go on that line itself.
- N3B-F09: `perfy_model::board::intel_msr::throttle::from_value` (exact integer from 0 to 2^24 - 1) is applied in
  the collector's pawnio provider (`broker_client::stored`); the advice reader of item 4 uses it too.
- Item 4: `crates/perfy-collector/src/advice_cpu.rs` reads D12 and D14 over 7 days, one UTC day per read; "in use"
  is a `label.state` other than IDLE. Every advice golden (collector, analyze, perfy report) passed unchanged: no
  fixture store holds an integrated GPU with its use or the broker's Intel series, and the Inputs paragraph names
  these inputs only when present or when their read failed. Next step 60's other parts (D1 on Intel naming XMP
  while D2 says EXPO; D5 on Intel saying "no 3D V-Cache") belong to CS-C6 and are not done here.

## Open questions

1. N3B-F06 asks for the failed MSRs "in `doctor`": `perfy-collector doctor` runs only the native factories, the
   store, the inventory and the exposure check; it has no channel to the broker's helper state, and the
   supervisor drops a helper's status detail once Running. Options: (a) the collector keeps the last PawnIO
   `Starting` details it received and the window's Sensors & coverage page shows them (UI wire change);
   (b) the broker logs the failed-MSR line as an Information event and `doctor` reads it from the event log (a
   new read for `doctor`); (c) leave it to the staged PawnIO batch, which reads the console host's
   `pawnio: Starting ...` lines. Recommendation: (c) until CP.2, then (a) with the CP.2 UI work.
