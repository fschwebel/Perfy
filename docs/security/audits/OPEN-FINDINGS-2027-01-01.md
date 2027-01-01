# Open audit findings, status and priorities

The findings of the gate audits of October 2026 that were neither fixed nor accepted (item 711), each checked against
today's code, ranked by what it means for a user of the published package, with the order of work. No finding is
urgent: 13 of 51 are closed, 38 are open (4 before SG6, 14 when that code is next touched, 20 proposed for acceptance).

Status: 2027-01-01, read at commit f9ddf2c20 (0.3.485); the work is tracked as items 726 to 731 of
[../../dev/PROGRESS.md](../../dev/PROGRESS.md)

Priorities: P1 before the next published package, P2 before SG6, P3 when that code is next touched, P4 accept with the
reason recorded. Severities: [../../dev/report-style.md](../../dev/report-style.md).

## 1. Method and limits

- Each finding was compared with today's code, scripts and documents. The installed services, the event log, the group membership and the stored Sandbox results were read without elevation.
- No build, no repository test and no gate was run. Nothing in the repository was changed.
- One measurement was made outside the repository, for SG2-F11 (section 2.2), on a private test pipe, and repeated once with
  the same result. Item 726 turns it into tests.
- Effort is given in commits. "Sandbox" means Windows Sandbox on the development PC, without elevation on that PC.
- "Blocks SG6" below means that an SG6 item other than SG6-01 depends on the finding.

## 2. Open findings by priority

### 2.1 P1 and P2

P1: none.

| ID (severity) | Problem | Consequence | Effort and who | Priority |
|---|---|---|---|---|
| SG2-F05 (Major), with the rest of SG2R-F28 | The installer was never tested for an upgrade that fails over an installed Perfy (MSI-T3), a refused older package (T5), an install without a reader account (T2a, T2b), or the windows and processes that the installer opens (T15). | For anyone who upgrades: a failed upgrade could leave the PC without a working Perfy, so nothing is recorded. It needs a failure during the upgrade. Likelihood: low, not measured. | 2-3 commits in `scripts/dev/sandbox-cases.ps1`, one Sandbox run. No manual step, no elevation on the PC. Blocks SG6-07. | P2 |
| SG2-F11 (Minor), B1-F07 | The threat model and SG2-04 say that low-integrity programs cannot open Perfy's pipes. A read-only open is allowed (measured on a test pipe). The test covers only the read-and-write open. | An attacker needs low-integrity code running as the reader, for example in a compromised sandboxed program. It gets no data, but could hold the 8 connections allowed per Windows session and keep the window from connecting. Likelihood: low. | 1 commit (label, tests, documents) with a security review, then a Sandbox install. No manual step. The threat model must be correct for SG6-01. | P2 |
| SG4-F11 (Minor) | The staged step that takes the reader account out of Performance Log Users checks direct membership only, and nothing checks a later session. | A program of an account that is still a member can stop Perfy's frame-time recording. The step is not in the published package. Likelihood of misuse: low. | 1 commit (a stronger check in the step). | P2 |
| SG3B-F04 (Minor) | No record shows that the hardware-sensors helper opens no network connection when it starts. | No harm known: no networking crate or network DLL import is present. Only the evidence is missing. Likelihood of a real connection: very low. | 0-1 commit. By hand: enable the DNS log (elevated), restart the service during the 24 h watch, disable the log (elevated). Blocks SG6-09. | P2 |

### 2.2 Evidence for the P2 findings

**SG2-F05.**
- `docs/install.md:162-163` contains both promises. `docs/dev/msi-tests.md` lines 51, 53 and 62 list T3, T5 and T15 without a run; lines 380-381 list T2a, T2b and T15 as not written.
- The package that fails on purpose exists (`cargo xtask msi --test-variant`, `installer/perfy.wxs:332-340`), but no script runs it.
- Partial evidence from the Sandbox run of 0.3.485 (2026-12-29): first installs that failed returned 1603, the rollback action ran and no service was left. A removal that failed left the product installed.
- T6 to T9 as a standard user have not run either (batch of DEC-148). They belong in the same script.
- Recommendation: use the Sandbox instead of the staged step that the finding asks for. It needs no elevation on the PC and can be repeated.

**SG2-F11.** Measured today on a private pipe with the same form of permissions (protected list, client mask `0x0012008B`, no integrity label):

| Pipe | Open | Normal integrity | Low integrity |
|---|---|---|---|
| No label (as Perfy today) | read and write | opened | denied (error 5) |
| No label (as Perfy today) | read only | opened | **opened** |
| Label `S:(ML;;NRNW;;;ME)` | read and write | opened | denied (error 5) |
| Label `S:(ML;;NRNW;;;ME)` | read only | opened | denied (error 5) |

- The installed pipe itself was not opened. Its descriptor comes from `crates/perfy-ipc/src/sddl.rs:75-91`, which adds no label.
- The same function builds the agent's pipe, so that pipe is concerned too. The broker's pipe is not: only the service account may open it.
- The existing test, `os_t3_low_integrity_is_denied` (`crates/perfy-ipc/tests/dacl.rs:101-113`), opens with the full client mask only. `perfy-collector/tests/ipc_security.rs:327-339` does the same.
- No data is exposed: a connection receives nothing before its first message, and a read-only open cannot send one. The service closes such a connection after 2 s (`ipc/mod.rs:227`) and accepts 8 per Windows session (`:232`). That reopening keeps the window out is inferred from these limits, not tested.

**SG4-F11.**
- The documents say what the step does, not who is a member (item 737). Perfy's installer adds only the service account (`setup/jobs.rs:617`).
- The step checks direct membership only and never checks a later session (`PerfyAdmin.psm1:9151-9279`), which is what the finding describes.

**SG3B-F04.** The watch exists (`scripts/dev/network-watch.ps1`, 8203e527) and has not run. It covers a helper start only if the service starts while it runs. SG3b-08 does not say so.

### 2.3 Challenge of each P2

| ID | Strongest argument for a lower rank | Result |
|---|---|---|
| SG2-F05 | Windows Installer performs the rollback itself, first-install rollback was observed, and unit tests cover the undo actions. | Kept. An upgrade also has to restore the previous version's services and permissions, which no run has shown, and the guide promises it. |
| SG2-F11 | Any normal program of the same account can already hold the same connections, so the label removes little. | Kept. A security document states something measured as false, and the correction is one commit. |
| SG4-F11 | No user of the published package is affected. | Kept. The step can report a success that a later session does not show. |
| SG3B-F04 | No sign of any network use exists, and SG6-09 already requires the watch. | Kept, at no extra cost: the service start must be planned before the watch, or the 24 h must be repeated. |

Moved down by this check: SG2R-F04, from P2 to P3. Its attacker must already be able to write to a folder of the machine PATH, and can plant a DLL there.

### 2.4 P3: do when the code or document is next touched

None needs manual steps or an elevated step. Only SG2-F08 and SG2R-F08 have cases for the Sandbox. None blocks SG6 beyond SG6-01, if its deferral is written down.

| ID (severity) | Problem | Consequence and likelihood | Effort | Priority |
|---|---|---|---|---|
| SG2R-F04 (Minor) | The service refuses a link only at the last folder of a PATH entry, not at a folder above it (`vendor.rs:569-582`, `inventory.rs:1364`; known in BC-74). | The service could contact a host chosen by the attacker with the PC's own account. This matters mainly on a company domain. It needs a writable PATH folder and the right to create symbolic links. Very low. | 1-2 commits, security review | P3 |
| SG2R-F06 (Minor) | At service start, the lookup of the reader account has no time limit and its errors are ignored (`service.rs:160`, `account.rs:46-85`). | Company PC with no reachable domain controller: slow start, possible "service hung" event. Low. | 1 commit | P3 |
| SG2R-F05 (Minor) | The package check does not examine delay-loaded functions, imports by number and ntdll functions; the comment at `xtask/src/pe.rs:232-234` says otherwise. | None today. A future unwanted import could pass the check. Low. | 1 commit | P3 |
| SG2-F08 (Minor), B1-F04 | No test in which another real account, or a service account allowed to impersonate, takes Perfy's pipe name first. | The protection exists and is tested with restricted tokens. Only the evidence is missing. Very low. | Cases in the SG2-F05 Sandbox script; otherwise accept | P3 |
| SG2R-F08 (Info), rest | Two installed-service checks were not collected: starting a copied program (SG2-11) and reading the service's token. | Evidence only. | 2 Sandbox cases, 1 documentation edit | P3 |
| SG2-F33 (Info) | No rule requires the "no unsafe code" line in test and example programs (126 files without it, including crates where unsafe code is allowed). | None for users. | 1 commit | P3 |
| SG2R-F09 (Info) | The installer sets the permissions of an existing `HKLM\SOFTWARE\Perfy` key but not its owner (`regsetup.rs:99-107`). | The service refuses to start if an administrator created the key by hand first. Very low; it fails safely. | 1 commit, security review | P3 |
| SG2R-F15 (Info), rest | The service's identifier is written in three places, and no test compares them (`plan.rs:17`, `PerfyAdmin.psm1:1442`, `perfy-model/src/accounts.rs:11`). | None today. | 1 commit | P3 |
| SG2R-F19 (Info), rest | The package record depends on a Git setting for new files, and the elevated step does not compare the record's commit with STAGE.txt. | Development procedure only. The main part was fixed by R475-F1 (`msi.rs:896`, `:1113`). | 1 commit | P3 |
| SG2R-F20 (Info) | The code that recognises an installer file in `stage.rs:242-256` has no test. | Development procedure only. | 1 commit | P3 |
| SG2R-F14 (Info), rest | Two sentences are out of date: `architecture.md:318` (staging permissions) and SG2-34 ("no environment reads", while 13 are allowed with a reason). | Misleading text for a reviewer. | Shared documentation commit | P3 |
| SG2R-F16 (Info) | The architecture document does not describe what remains when an undo fails. | Misleading text for a reviewer. | Shared documentation commit | P3 |
| SG2-F40 (Info) | `dependencies.md:318, 692, 708, 727` credit `windows-link` to a trusted publisher; the lock file certifies it through the Mozilla and Zcash audits. | Misleading text; the crate is certified. | Shared documentation commit | P3 |
| SG2-F42 (Info), rest | The publish date of `windows-link` 0.2.1 is "not recorded" (`dependencies.md:692`). The other crates are dated. | None. | Shared documentation commit | P3 |

### 2.5 P4: accept, with the reason to record

For all of them: likelihood of harm very low, no code change, one shared documentation commit, no manual step. None blocks SG6 once the reason is recorded.

| ID (severity) | Problem | Reason to record |
|---|---|---|
| SG2-F14 (Minor), B2-F05 | `doctor` does not print the service's rights. | The service refuses to start with any right other than the expected one, and `sc.exe qprivs` shows it for both services; SG2-48 and SG3b-03 will name that command instead. |
| SG4-F12 (Minor) | The group step does not check its precondition. | The step is not in the published package; the check is added with SG4-F11. |
| M0b5C-F03 (Info) | The diagnostic tool reads a helper's record without checking how the helper ended. | The tool is not in the package, its runs are finished and its folders are writable only by administrators. |
| M0b5C-F05 (Info) | The time budget of the same tool counts from the start of the run. | Same tool; the comment at its constant now states it. |
| SG2-F30 (Info) | The service can change the permissions of the files it creates. | The service already holds that data, and `threat-model.md:138` documents it. |
| SG2-F34 (Info) | Accepted installer warnings are matched by code only. | A change in the installer tables appears in the reviewed reference file. |
| SG2-F35 (Info), rest | Two installer checks rely on the reference file alone. | The reference file is compared at each package build and reviewed when it changes. |
| SG2R-F10 (Info) | The order of the service's start states is tested with a stand-in. | Every install and every Sandbox run shows the real service reaching RUNNING. |
| SG2R-F11 (Info) | One integration test no longer reaches the failure it was written for. | A unit test covers that failure, and the original report recommends acceptance. |
| SG2R-F13 (Info) | A first install without the main feature is not refused by its own message (`perfy.wxs:756`). | The install then fails without leaving a service (inferred); a Sandbox case can confirm it. |
| SG2R-F17 (Info) | The undo action accepts any built-in group except Administrators. | The journal it reads is writable only by administrators. |
| SG2R-F18 (Info) | A failed start is waited for during 60 s, and a previous key permission is not restored. | The only effects are a delay and a stricter permission on Perfy's own key. |
| SG2R-F21 (Info) | The check of installer texts uses a list of refused names, not of allowed ones. | The reviewed reference file shows every text of the package. |
| SG2R-F22 (Info) | No rule checks the order of two installer actions. | The reference file fixes the order. |
| SG2R-F24 (Info) | The text check accepts an isolated carriage return. | It affects only the display of repository files. |
| SG2R-F25 (Info), rest | Drive types "unknown" and "no root" are accepted. | Such a path cannot be opened; the part about spaces was fixed (cad929c9). |
| SG2R-F26 (Info) | The inventory stops at 4096 facts without saying so and has no limit on memory slots. | The total limit holds, and a normal PC stays far below it. |
| SG2R-F27 (Info) | The bug classes are not in numerical order. | Renumbering would break the references in commits. |
| N3A-F11 (Info) | A measured power limit is worded as an inferred one in one case. | The wording understates certainty, and the choice was made on 2026-10-15. |
| N3S-F09 (Info) | A 60 fps cap on a 120 or 240 Hz display stays "CPU-limited". | It needs recorded examples and is kept for the calibration work. |

## 3. Closed findings and their proof

| ID (severity) | Status | Proof |
|---|---|---|
| M0b5C-F02 (Minor) | fixed | bf3e2ce49: `cargo xtask hardening --rmsdk-probe` (`xtask/src/hardening.rs:449-520`); `stage.rs:258-266` checks every program it packs |
| SG1S-F09 (Info) | fixed | bd1740c0e: both tests run in a process of their own (`vendor.rs:2428-2432`, `pdh.rs:1240-1244`) |
| SG2-F31 (Info) | fixed | 6da3ed35d: `setup/jobs.rs:54-55, 408-409` refuses any other folder |
| SG2-F32 (Info) | fixed | 39e6949ca: `outfile.rs:20-24, 279-285`; the error names the file that is left |
| SG2-F41 (Info) | fixed | Item 351: SQLite 3.54.1 with the publisher's hashes; `deny.toml:14` limits the advisory database to 30 days |
| SG2R-F28 (Info) | fixed | `scripts/dev/msi-truth-table.ps1` is in the repository (its update is item 493); the MSI-T3 part is counted in SG2-F05 |
| SG3B-F14 (Info) | fixed | bf3e2ce49: header hashes are fixed and checked (`xtask/src/msi.rs:72, 123-134`) |
| N3A-F10 (Info) | fixed | 00c70c662: `cpu-support.md` section 7.3 |
| N3A-F12 (Info) | fixed | ddf373854: `cpu-support.md` section 7.3 |
| SG2R-F07 (Info) | fixed by decision | SG2-2026-10-04.md section 5, option (a); enforced in `xtask/src/msirecord.rs` |
| SG2R-F12 (Info) | fixed by decision | DEC-98 (3): `crates/perfy/app.manifest:16`. Windows 11 versions before 24H2 may still show a console window *(unverified)* |
| N3S-F10 (Info) | fixed by decision | DEC-150 describes this behaviour as intended |
| SG2R-F23 (Info) | overtaken | `xtask/src/vcredist.rs` no longer exists (DEC-186, static C runtime) |

## 4. Original severities that were wrong

- **SG2-F14** and **SG4-F12** (Minor) should have been Info. For the first, the service itself enforces the property. The second is a functional gap in a development-only step.
- **SG3B-F04** (Minor) is missing evidence, not a defect: Info.
- **SG2-F05** (Major) was right at SG2. Today only the MSI-T3 case over an installed product justifies Major; T2a, T2b, T5 and T15 alone would be Minor.
- **SG2-F11** and **SG4-F11** (Minor) are right, and today's checks confirm both.

## 5. Order of work

1. **Installer cases in the Sandbox (SG2-F05; also SG2-F08, SG2R-F08, SG2R-F13; 2-3 commits).** Add to `sandbox-cases.ps1`: T2a, T2b, T3 on a clean PC and over an installed product, T5, T6 to T9 as the standard user, T15 as a process trace, the copied-program start, the token read and the pipe-name squatters. Tests: the behaviour tests of the script in both PowerShell versions, then one Sandbox run with the release package, comparing the PC's state before and after each case.
2. **Low-integrity access (SG2-F11; 1 commit).** Add a read-only low-integrity open to both existing tests (it must fail first), add the label in `sddl.rs`, and correct the threat model and SG2-04. Tests: both tests, the descriptor tests, a security review, then a Sandbox install where the window and the agent connect.
3. **Group membership (SG4-F11, SG4-F12; 1 commit).** List the group's members in the step, and add the precondition and the later session check. Tests: `Dd2Membership.Tests.ps1` in both PowerShell versions.
4. **Written acceptances and text corrections (20 P4, then SG2R-F14, SG2R-F16, SG2-F40, SG2-F42; 1 commit).** Record each status in its audit report, and a deferral for each remaining P3. Tests: the documents check and leakcheck of the gate.
5. **Network watch (SG3B-F04; 0-1 commit, by hand).** State in SG3b-08 that the SG6-09 record is its evidence, then run the 24 h watch with one service start inside it. Tests: the watch summary shows a helper start, no network endpoint and no DNS lookup.
6. **P3 code, when next touched (1-2 commits for SG2R-F04, one for each other).** SG2R-F06, SG2R-F04, SG2R-F05, SG2R-F09, SG2R-F15, SG2R-F19, SG2R-F20, SG2-F33. Tests: a lookup that hangs or fails; a link above the last folder; synthetic program files with delayed and numbered imports; a key with another owner; equality of the three identifiers; an installer file under another name.

Batches 1 and 2 can share one Sandbox run if batch 2 is committed first.

Two related points are outside item 711. MSI-T17 tested nothing in the Sandbox run of 0.3.485, because the older package's agent did not start. Item 493 (the truth-table script) is still open.
