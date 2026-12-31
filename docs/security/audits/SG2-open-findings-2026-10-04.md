# SG2 earlier open findings

The twelve findings of earlier reviews that the SG2 report lists as open under G-10 were checked against the code at
`main`. Proposed dispositions: 3 closed with evidence, 6 to accept in writing by the user, 3 still open with an owner
item. None of them blocks the first install (M3b.7): the open ones concern `rm_probe`, the Ryzen Master shim and the
future broker helper (M4b).

As of: 2026-10-04 (code at `main` `4aa0516`; M0b.5 result files of batch 1, 09:30 UTC, and batch 2, 11:08 UTC).
Status: decided 2026-10-04 (DEC-88): the six "accept" items are accepted, and M0b5B-F06, M0b5B-F08 and SG1S-F04
went to M4b, where they are closed (SG3b §5, DEC-91).

## 1. Scope and method

- **Scope**: the findings named in [SG2-2026-10-04.md](SG2-2026-10-04.md) §3 row G-10: M0b5B-F03 (Minor) and
  M0b5B-F05 to F08 ([M0b5b-review-2026-10-04.md](M0b5b-review-2026-10-04.md)); SG1S-F04 to F07
  ([SG1-signoff-2026-10-04.md](SG1-signoff-2026-10-04.md)); SG1A-F15, F16 and F19
  ([SG1-addendum-2026-10-04.md](SG1-addendum-2026-10-04.md)). The other findings of these reports are recorded as
  fixed in them (M0b.5b fix commit `f302ae6`; sign-off §3 and §11) and are not re-verified here.
- **Method** (read-only, non-elevated):
  - the cited code read at `4aa0516` and `git log` of the files since each report;
  - the result JSON files of the two M0b.5 staged batches, read with filtered `grep` (field names `killed`,
    `deleted`, `side_effects`, `exit_code` and the count of non-empty `text` fields only):
    `C:\ProgramData\PerfyAdmin-20261004T093058Z-0127b927\results\` (batch 1) and
    `C:\ProgramData\PerfyAdmin-20261004T110842Z-de62e743\results\` (batch 2);
  - `git ls-files` for result files in the repository.
- **Not done**: no build, no test run, nothing elevated, no network.

## 2. Findings and dispositions

| Finding | Severity | Finding (short) | State at `4aa0516` (evidence) | Proposed disposition |
|---|---|---|---|---|
| M0b5B-F03 | Minor | `cargo xtask hardening` builds `rm_probe` without `rmsdk`; the staged `rmsdk` build was checked by hand | The per-commit check still builds without features (`xtask/src/hardening.rs:235-244`). The staged file itself is checked by the tool: `cargo xtask stage` runs `hardening::payload_problems` on every PE payload (`xtask/src/stage.rs:222-227`), which applies the image flags, the per-binary DLL list (`rm_probe` with `vcruntime140_1.dll`, `hardening.rs:77-86`), the manifest check and the test-double markers (`hardening.rs:203-219`), and refuses to stage on any problem. This check predates the review (`294a279`, SG1-F03) | **Close** with this evidence. Residual: when `perfy-broker` with `rmsdk` becomes an MSI payload, `cargo xtask msi` step 3 must build and check that variant; owner M4b |
| M0b5B-F05 | Info | Vectored-handler robustness: `copy_text` dereferences the pointer of any `DBG_PRINTEXCEPTION_C`; an in-flight call can write after `diag_end` | Unchanged: no `__try` around `copy_text` (`crates/perfy-broker/shim/rm_shim.cpp:116-135`, called at `:158`). Since the M0b5B-F04 fix the handler is registered only when `perfy_rm_init_diag` gets a non-null record (`rm_shim.cpp:360`); `perfy_rm_init`, the production entry, passes null (`:370-371`) and registers no handler | **Accept** in writing: the code runs only in `rm_probe` diagnostic runs, both of which are done; vendor code in the same process can do more than a forged exception |
| M0b5B-F06 | Info | The coordinator keeps SeIncreaseBasePriorityPrivilege for the `base-priority` and `relaxed` variants; `rm_probe.rs:6` and threat-model §9.5/§9.6 do not state it | Threat model: closed by `b7fc3d1` (§9.5 lists the M0b.5 diagnostic exceptions and points to security-architecture.md §8.1). Code: `crates/perfy-broker/src/rm_probe.rs:6` still says that every privilege but SeChangeNotifyPrivilege is removed, while `coordinator_privileges` (`rm_probe.rs:270`) keeps the extra one for those variants | **Still open** (code comment only); owner: the next change of `rm_probe.rs`, at the latest M4b |
| M0b5B-F07 | Info | SDK debug strings are recorded unredacted; the `relaxed` environment values are not recorded | Raw result files: none tracked (`git ls-files` finds no `rm-probe-*`, `probe-vaccount-*` or batch result file). Batch 2: 0 non-empty `text` fields in the five `rm-probe-helper-*.json` files. The helper JSON still records `system_environment` as a boolean only (`rm_probe.rs:952-962`) | **Accept** in writing: batch 2 has run and recorded no debug string; the `relaxed` variant is diagnostic only. If another `rm_probe` batch is planned, record the passed variables first |
| M0b5B-F08 | Info | `the_shim_records_a_fault_inside_init` poisons the process-global shim; under `cargo test` the `rmsdk` tests depend on order | Unchanged: the tests share process state (`crates/perfy-broker/src/rmsdk.rs:549`, `:712`) and are not run in a process of their own, unlike the `perfy-win` tests fixed for SG1S-F09 (`bd1740c`). The gate uses nextest (one process per test) | **Still open**; owner M4b, when the `rmsdk` tests become the production helper's tests: apply the SG1S-F09 isolation |
| SG1S-F04 | Info | A driver state change from a device arrival, or a transient driver service, is a side effect and stops the batch (false positive) | No false positive occurred: `side_effects` is empty in `rm-probe-rm-probe.json` of batch 1 and of batch 2. The rule is unchanged (`rm_probe.rs:900-930`; `perfy_win::scm::diff`) | **Still open** for the production helper: at M4b a side effect persists `rmsdk = Disabled{UnexpectedSideEffect}` (TM-20), so a PnP state change would disable the source. Owner M4b/SG3b: decide which driver state changes count |
| SG1S-F05 | Info | `Stop-PerfyStagedProcess` ends SYSTEM processes with `Process.Kill` from the admin session; access may be refused *(unverified)* | Unchanged (`scripts/admin/PerfyAdmin.psm1:2022-2047`). Never exercised: `killed` is empty and `deleted` true for every task in both batch results. A refused kill is recorded in `killed` and fails the step | **Accept** in writing: it fails closed and is visible in the result JSON; re-read `killed` after every staged task run |
| SG1S-F06 | Info | Elevated runner: a child left running by a test that exited normally is reported only if it holds the output pipes, and is never ended | Unchanged: the process tree is walked only at a timeout (`PerfyAdmin.psm1:2703`) | **Accept** in writing: the V9 tests are first-party and reviewed; revisit if third-party code ever runs in the elevated tier |
| SG1S-F07 | Info | The module audit is a snapshot after load, init and last call; a module loaded and freed in between is not seen | Unchanged (`crates/perfy-win/src/vendor.rs:669`); complete coverage needs `LdrRegisterDllNotification`, which is not public API. The limit is now stated in threat-model §9.4 step 7 (`b7fc3d1`), as the sign-off asked | **Accept** in writing (documented limit) |
| SG1A-F15 | Info | `outfile`: a redirected create briefly creates an empty file at the junction target | `create_new` opens with `DELETE`, compares the final path and deletes the redirected file before returning `Redirected` (`crates/perfy-win/src/outfile.rs:160-185`, delete at `:181`). Output folders are admin-only. The same pattern without the delete remains in `open_append` (SG2-F32) | **Close** with this evidence; the remaining instance is tracked as SG2-F32 |
| SG1A-F16 | Info | V9 tests exercise the mechanisms in synthetic folders, not a swap of the real bundle between audit and paste | Unchanged (`crates/perfy-elevated-tests/src/lib.rs:185`, `v9_swapped_payload_is_refused`, synthetic folder). The bootstrap compares the bundle SHA-256 and removes the folder on a mismatch before anything runs (`xtask/src/stage.rs:105`) | **Accept** in writing: the real path is covered by the bootstrap hash check; an automated test needs an Administrators-owned folder, which needs elevation |
| SG1A-F19 | Info | Transient driver services from other software can produce exit 5; record the names so that the cause is visible | Names are recorded: each side effect names its service (`crates/perfy-win/src/scm.rs:327-368`), and `rm_probe` writes `side_effects` and `service_state_changes` to its JSON (`rm_probe.rs:925-930`). No false positive in batches 1 and 2 (empty `side_effects`) | **Close** with this evidence; the production-helper side of the rule is SG1S-F04 |

Counts: close 3 (M0b5B-F03, SG1A-F15, SG1A-F19); accept in writing 6 (M0b5B-F05, M0b5B-F07, SG1S-F05, SG1S-F06,
SG1S-F07, SG1A-F16); still open with an owner 3 (M0b5B-F06 code comment, M0b5B-F08, SG1S-F04; all M4b).

## 3. Observation

The M0b.5 batch 2 ran on 2026-10-04 from 11:08 UTC (result files in the batch-2 staging folder: `rm_probe` exit 6,
`side_effects` empty, 5 helper result files), while `docs/dev/PROGRESS.md` row M0b.5b still says "ready to stage".
The row is outside this track; the orchestrator updates it.

## 4. Actions

1. Record the decision on the six "accept" items (question 1).
2. Add M0b5B-F06 (comment at `rm_probe.rs:6`), M0b5B-F08 (process isolation of the `rmsdk` tests) and SG1S-F04
   (which driver state changes count as side effects in the production helper) to the M4b item.
3. Add to M4b: `cargo xtask msi` builds and checks the `rmsdk` broker when it becomes a payload (M0b5B-F03 residual).
4. Update `docs/dev/PROGRESS.md` for M0b.5 batch 2 (section 3).

## 5. Open questions

1. **Six Info findings to accept in writing** (M0b5B-F05, M0b5B-F07, SG1S-F05, SG1S-F06, SG1S-F07, SG1A-F16).
   - Options: (a) accept all six with the reasons in section 2; (b) fix them before M3b.7.
   - Recommendation: (a). Each is Info, concerns code that has finished its runs or a documented platform limit, and
     fails closed or is visible in the result files; none is on the M3b.7 path.
