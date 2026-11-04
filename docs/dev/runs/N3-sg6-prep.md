# N3 SG6 preparation (SG6D-F01 to F10, open review items, earlier-gate findings)

Resume notes of the SG6 preparation: closing what the SG6 draft
([SG6-2026-10-14-draft.md](../../security/audits/SG6-2026-10-14-draft.md)) lists that code, tests or documents can
close, so that the real SG6 run (after the soak's passive checks) can pass. Worktree `..\Perfy-wt-n28-sg6`, branch
`wt/n28-sg6`, from main fd5b76cc. Nothing runs elevated or as a service; staged items stay for the orchestrator.

Status: done 2026-10-19. The branch's commits were rebuilt on main; the items prepared in the scratchpad were
applied on their base, reviewed ([N3-review-2026-10-19-sg6.md](../../security/audits/N3-review-2026-10-19-sg6.md)),
fixed and committed on main one by one, each after its gate (rows below). The resume steps below are history. Open:
the staged steps of items 8 and 9 run elevated only after a review of their fixed diffs, in the DEC-148 batch.

## Plan (one commit each, after `cargo xtask check` exits 0)

| # | Item | Status |
|---|---|---|
| 1 | SG6D-F01 keep the review texts of 2026-10-10 to 2026-10-14 in `audits/` (N2-review-texts-2026-10-10-to-14.md) | done, 554079c9 |
| 2 | SG6D-F03 a `slow_` campaign of 10^6 cases for the GPU process-memory instance parser (`mutated_process_memory_names_never_panic`, 50 000 cases, and `slow_process_memory_names_never_panic_in_a_million_cases`, 3.3 s) | done, 4575369c |
| 3 | SG6D-F04 SG6-04 dropped for V1 (DEC-148 item 1) in the checklist; D1's action named the dropped `prepare-bios-update.ps1` (BC-2400, regression test; 7 advice goldens re-blessed) | done, 5001d6a0 |
| 4 | SG6D-F05 `Collector`, `Agent` and `Window` roles in `Get-PerfyMitigationProblem`; step `collector-mitigations` in the staged install and upgrade; `scripts/dev/process-mitigations.ps1` reads the agent and the window non-elevated | done, 0b2fe157 |
| 5 | SG6D-F06 the removal checks of SG6-06 in `Get-PerfyMachineState` and `Get-PerfyRemovedStateProblem` | done, e9f3044c |
| 6 | SG6D-F09 `cargo xtask leakcheck --artefacts <file or folder>...` (compound-file reader `xtask/src/cfb.rs`, cabinets expanded) | done, 6cff4e1d |
| 7 | SG6D-F11 (D1) remapped release builds (`xtask/src/remap.rs`), the leak check in step 7 of `cargo xtask msi` | done, 8725ad93; verified with cargo xtask hardening and a development package (step 7: 12 files, 43 streams, 1 cabinet of 10 files, 0 findings) |
| 8 | SG6D-F08 SG6-09 amended to DEC-141 and DEC-148 item 3; `scripts/dev/network-watch.ps1`; staged steps `dns-log-enable`, `dns-log-disable` | done, 8203e527; fixed after the review N3-F07R-03, -05, -07, -08; the staged steps run elevated only after a review of this diff |
| 9 | SG6D-F07 (D4, D5) staged `std-account-create`, `std-account-remove`, `sandbox-feature-enable`; `scripts/dev/msi-standard-user.ps1`, `sandbox-msi-tests.ps1`, `sandbox-cases.ps1`; msi-tests.md section 7 | done, 610f50ea; fixed after the review N3-F07R-01 to -16; the staged steps run elevated only after a review of this diff |
| 10 | SG5-F08 doctor leaves a privileged account's PawnIO line unchecked (BC-2401) | done, cf1fd370 |
| 11 | SG4-F15 process-creation scanner `crates/perfy-collector/tests/process_creation.rs` | done, 03707fae |
| 12 | SG4-F09 refuse a feature change combined with REINSTALL (wxs, lint rule and test, golden, truth-table rows, msi-tests.md, architecture.md, BC-75) | done, 1d1634cb; engine-checked on a patched copy of 0.1.361 |
| 13 | Docs: ipc.md N1r3-I01 sentence; SG6 draft section 9 (state, D2 to D5) | done (this commit), with the review record N3-review-2026-10-19-sg6.md |
| 14 | Checklist runs (hardening, dependency count, licence, leakcheck, deny, vet) | the hardening release build and leakcheck --artefacts ran in item 7's verification; deny, vet, licence, leakcheck and the dependency count in every gate |

## Environment

`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=10`, `NEXTEST_TEST_THREADS=10`, target in the worktree's own `target\`.
Run the gate from Bash (see Notes). Do not edit the worktree while the gate runs. A gate takes 18 to 25 minutes
under the other tracks' load.

Resume: for each next item in plan order, run its apply script from this session's scratchpad (`apply-f09.ps1`,
`apply-f11.ps1`, `apply-f08.ps1`, `apply-f07.ps1`, `apply-sg5f08.ps1`, `apply-sg4.ps1 -Item F15`,
`apply-sg4.ps1 -Item F09`, `apply-s4.ps1`), run `cargo fmt --all` and the item's focused tests, set its row here to
"done (this commit)" and the previous one to its hash, stage explicit paths, run the gate, and commit with its
`msg-*.txt` (`msg-sg6-f09.txt`, `msg-sg6-f11.txt` with the evidence filled in, `msg-sg6-f08.txt`, `msg-sg6-f07.txt`,
`msg-sg5-f08.txt`, `msg-sg4-f15.txt`, `msg-sg4-f09.txt`). Remove `target\sg6-hardening` (a failed partial build, see
Notes) before item 7's verification. Run every helper with absolute paths: .NET file calls resolve relative paths
against the process folder, not the PowerShell location (a stray empty file was once written into the main checkout
this way and removed).

Scratch copies (session scratchpad, not in the repository): `psrepo\scripts` (the PowerShell of items 4, 5, 8, 9 and
the SG4-F09 truth-table rows), `snap-f05`, `snap-f06`, `snap-f08`, `snap-d5` (the cumulative versions per item),
`xtask-ws\xtask\src` (`cfb.rs`, `leak.rs`, `main.rs`, `remap.rs`, `msi.rs`, `hardening.rs`), `sg5f08`, `sg4f09`,
`process_creation.rs`. If they are lost, the items are rebuilt from this note and the commit messages' texts.
## Measurements (2026-10-16)

- Item 4: the 0.1.361 agent (supervisor and worker) and window read non-elevated with
  `Get-ProcessMitigation`: agent = the seven runtime mitigations (MicrosoftSignedOnly, BlockDynamicCode,
  DisableExtensionPoints, the three image-load settings, StrictHandle, DisableNonSystemFonts; redirection trust is
  not reported) plus CFG, DEP, high-entropy ASLR and CET user shadow stacks; window = the image's CFG, DEP,
  high-entropy ASLR and shadow stacks (and DisableNonSystemFonts). `process-mitigations.ps1`: all three match.
- Item 5: a program without elevation can read the product's cached package under C:\Windows\Installer, its ARP
  entry (64-bit view), the IFEO keys, the names of Perfy's pipes and the ETW session list (no Perfy_PM without a game).
- Item 6 on a copy of `target\msi\perfy-0.1.361-x64.msi` (main build): 43 streams, 1 cabinet of 10 files, 1 min
  20 s. Found the user name and profile folder name in the package, in `Binary.PerfySetup` (the custom-action DLL)
  and in the cabinet files PerfyAgentExe, PerfyBrokerExe, PerfyCollectorExe and PerfyExe; PresentMon and the PawnIO
  modules are clean. In `perfy-collector.exe` 271 profile paths: 234 under `.rustup\toolchains` (panic locations of
  std code monomorphised in Perfy's crates, which rustc maps to the local rust-src) and 37 under `.cargo\registry`;
  plus the PDB path. New finding SG6D-F11 (decision D1).
- Item 7: the DNS Client operational log is disabled by default; its channel lets interactive users read
  (`(A;;0x3;;;IU)`), so only enabling needs the staged step.
- Item 9: `scripts/dev/msi-truth-table.ps1` with two new rows on the 0.1.361 package over its own cached package:
  `REMOVE=FrameTiming REINSTALL=Core PERFY_RECONFIGURE=1` and `ADDLOCAL=Broker REINSTALL=Core PERFY_RECONFIGURE=1`
  run no Perfy action while the engine removes FrameTiming (3->2) or adds Broker (->3): SG4-F09 confirmed. With the
  refusal's condition patched to `... AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND ...` in a scratch copy, both
  rows run `PerfyRefuseUnreconfiguredChange` and every other maintenance row is unchanged (repairs not refused). The
  upgrade rows mismatch in this run only because both packages are the same version.
- Path trimming on Rust 1.99.0: `trim-paths` in a profile still needs the unstable Cargo feature (tried in a
  scratch crate), so it is no option for D1.

## Decisions (options, one recommendation each; decided 2026-10-16)

Decided by the user on 2026-10-16 (through the coordinator):

| Decision | Choice | Where it is done |
|---|---|---|
| D1 (SG6D-F11) | A: `--remap-path-prefix` computed at build time through `--config`, plus `/PDBALTPATH`; `leakcheck --artefacts` must find nothing in every artefact of a rebuilt package; hardening and reproducibility checks keep passing | this branch (build-configuration change: review list in its commit) |
| D2 (TIMED-SLOT) | B: up to 4 timed slots | the debts track (PROGRESS next step 56), not here |
| D3 (SG3A-F20) | B: accepted for V1 as an Info finding; A (the worker created with child processes restricted) with the next agent change | recorded in the SG6 draft section 9 |
| D4 (MSI-T10/T11) | A: Windows Sandbox: the .wsb, the case script and a staged step that enables the feature (a restart follows) | this branch; nothing runs until the user pastes the step |
| D5 (MSI-T2c, T6 to T9) | A: the temporary account as described below | this branch; nothing runs elevated now |

The options as they were put:

D1 (SG6D-F11, SG6-10): the release binaries and the custom-action DLL carry the build account's profile path.
- A: `cargo xtask msi` (and `hardening`) pass, at build time, `--remap-path-prefix=<profile>=%USERPROFILE%` through
  `--config` (computed, never stored), `.cargo/config.toml` adds `-C link-arg=/PDBALTPATH:%_PDB%`, and step 7 of
  `cargo xtask msi` runs `leakcheck --artefacts` on the package. To verify: that Cargo joins the `--config` array
  with the `[build] rustflags` of config.toml, then a hardening run and a diff review of the build change.
- B: build releases with `CARGO_HOME` and `RUSTUP_HOME` outside the profile (a second toolchain and registry copy);
  no compiler flag, but the PDB path of a worktree under the profile still needs `/PDBALTPATH`.
- C: accept for V1 personal use (the package never leaves this machine and names its own account) and fix before
  any publication (SG6-11, SG6-12).
- Recommendation: A, because it makes SG6-10 pass on the release package and readies publication at little cost.

D2 (TIMED-SLOT, next step 56; late review L1, part SG6D-F02): requests for two different past times still displace
each other in the one timed slot (the advice as of now got its own slot in N3L-F03, BC-2204).
- A: keep it as the TM-90 residual BC-2204 records (only local UI or CLI clients; one evaluation at a time,
  below-normal priority, 60 s deadline).
- B: up to 4 timed slots with their results, a due kept evaluation before a second consecutive timed one, and an
  interrupt of a replaced evaluation; a test with two alternating times.
- Recommendation: B is small (advice_bg.rs, collector code needing a diff review); A is acceptable for V1.

D3 (SG3A-F20, Info): the agent's worker could also run with child-process creation disabled.
- A: set `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` when the supervisor creates the worker (perfy-win and
  perfy-agent change), then measure ADLX, ADL and the shell property read under it on this machine.
- B: accept for V1 (the worker starts no process; vendor DLLs are allow-listed and verified, AR5).
- Recommendation: B for V1, A with the next agent change.

D4 (MSI-T10/T11, SG6D-F07): the planting cases need C:\ProgramData\Perfy absent, so on this machine only between
MSI-T12 (uninstall) and the reinstall of the DEC-148 batch; a planted held handle then makes the reinstall fail
with 1603 by design (AR7, SG2-F06 accepted as a denial of service).
- A: run them in Windows Sandbox with the release package (no effect on this machine).
- B: plant between MSI-T12 and the reinstall on this machine, then remove the fixture and reinstall.
- Recommendation: A.

D5 (MSI-T2c, T6 to T9, DEC-148 item 4): how the temporary standard account runs its cases. It cannot read the
repository (under the user's profile) or the staging folder (SYSTEM, Administrators and the reader only).
- A: a staged step creates `perfytest-<8 hex>` (Users only) with a random password printed once in the elevated
  window (never in the result JSON) and copies a case script and the release package into
  `C:\ProgramData\PerfyStd-<UTC>` (SYSTEM, Administrators and that account); the user starts
  `runas /user:<name> powershell.exe -File <that folder>\msi-standard-user.ps1`, which runs the T6 to T9 msiexec
  cases with verbose logs and a result JSON in that folder; a second staged step copies the results to its
  `results\`, then deletes the account, its profile and the folder.
- B: the same cases from a standard account the user signs in to interactively (no `runas`), with the script
  and package on a USB stick or a public folder; more manual steps, the same evidence.
- Recommendation: A. Neither is written yet; T15 (a staged Kernel-Process ETW trace around msiexec) is not
  written either.

## Draft section 4 items checked

- Item 11 (workload codes formatted into SQL): fixed, placeholders only (`labels.rs` `longest_sql`, 62e865b5).
- Item 12 (event-cap note high past 50 000 rows): fixed, the count reads range rows only (`event.rs`
  `RANGE_CAPPED_SQL`, 62e865b5).
- Items 18 and 19 (ADVICE-BG Low 1 and 2): fixed by 919058c6 (the gap is applied again after a run, BC-1112; a
  timed evaluation keeps its own record, `Evaluations::finished_timed`).
- Item 13 (`pins::digit` const only): open, broker code.

## Checklist runs (automated, cheap)

From the gates of 429ed94d and e2ecf7ad: env pins, fmt, clippy, tests, doctests, graph, manifests, PowerShell (from
Bash), `cargo deny --frozen check` (advisories, bans, licenses, sources ok), `cargo vet --locked --frozen` (99
fully audited, 1 partially audited, 48 exempted), dependency count, leakcheck (tracked and staged files) and
licence all ok. Not run: the release build of `cargo xtask hardening` (paused), `cargo deny fetch` and vet without
`--frozen` (network, not in this brief).

## Notes

- Review texts for SG6D-F01 were recovered from the review agents' final reports in the orchestrator sessions'
  transcripts (scratch copies, not in the repository); all nine were found. The dispositions in the record's table
  were checked against `git log` and agree with threat-model.md §12.7.
- `scripts/admin/tests/ProbeBatch.Tests.ps1` fails in Windows PowerShell 5.1 when the gate is started from a
  process without a console (the agent's PowerShell tool): the process-tree fixture's `set /p` gets end of input at
  once, the tree exits with 0 and the listing at line 527 is empty (IndexOutOfRangeException at line 528). The same
  script started from Bash passes in both shells. For the flaky-test track (next step 78): the fixture depends on
  the parent's console.
- `perfy-collector` `ipc` `os_subscribe_continues_without_hole_or_duplicate` failed once under load (gate of
  e2ecf7ad, first run) and passed alone in 12 s; for next step 78.
- PROGRESS.md still names `prepare-bios-update.ps1` (orchestrator's file, not edited here).
- SG5-F08's bug class also reaches the window: `crates/perfy/src/ui/local.rs` checks PawnIO exposure as the window's
  account, so an elevated window reads "exposed" (left to the UI track).
- A first check of item 7 ran the scratch xtask binary from the worktree (`hardening` into `target\sg6-hardening`):
  the joined rustflags held both the hardening flags and the remaps (the merge works), but the build failed because
  that binary's cargo resolved `rustc` to the default `stable` toolchain, and rustup tried to add components to it
  and rolled back (1.99.0 unchanged, checked with `rustup component list`). Verify item 7 only with `cargo xtask`
  in the worktree.
