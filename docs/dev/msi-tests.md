# MSI-T1 to MSI-T29: test plan for the installer runs (M3b.7)

How each installer test of [architecture.md §7.8](../design/architecture.md#78-table-lint-and-installer-tests) and
the SG2 checklist (SG2-42 to SG2-56) is run, what is scripted already and what each case still needs. All elevated
cases use the staged admin flow (AGENTS.md section 6); non-elevated cases run in the user's own session.

Status: v1, revised 2026-11-10 (MSI-T17, item 207; MSI-T18 to MSI-T25, item 211: the double-clicked first install,
the setup's components and Modify in Settings > Apps, DEC-194). Run on the installed product: MSI-T1, MSI-T4 (the staged
upgrades since). Run in Windows Sandbox: MSI-T10, T11, T13, the error dialog case (with T23 and T24), T17b, T18, T25,
T29, and since 2027-01-01 T2, T3, T5, T6 to T9, T15, T17 and T22 (section 8). T3 over an installed version found a
defect that item 732 fixed (§8.1). Scripted, not yet run: T12 and T13 (staged steps). Plan lines only: the other
cases. The DEC-148 batch (section 7) is part of SG6; checked against the code 2026-12-31 (0.3.485).

## 1. Tools that exist

| Tool | Use |
|---|---|
| `scripts/admin/steps/msi-install.ps1` | staged install: SG2-39 policy re-read, msiexec `/i` with `READER_SID` and `ADDLOCAL=Core[,FrameTiming]` (FrameTiming as installed, given to a machine without Perfy; `-AddFrameTiming` and `-RemoveFrameTiming` name a change; Broker never selected, and an install over a Broker product is refused before msiexec), pre/post machine state, post-install checks (architecture.md §7.10 "Staged install steps") |
| `scripts/admin/steps/msi-upgrade.ps1` | staged major upgrade of the one installed product with `ADDLOCAL=Core[,FrameTiming],Broker` and `RMSDK_DIR="C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"` (the one folder `PerfyBrokerOn` accepts); preconditions (exit code 2): one installed product, the SDK's `Device.dll` and `Platform.dll` in that folder, a lint record with `broker_features: rmsdk`, the broker pipe name free; post-upgrade checks of both services and the MSI-T4 checks (section 2) |
| `scripts/admin/steps/msi-upgrade-pawnio.ps1` | `msi-upgrade` with `PAWNIO_DIR="C:\Program Files\PawnIO"` (the one folder `PerfyBrokerOn` accepts for it); extra precondition `PawnIOLib.dll` in that folder; without the SDK files no `RMSDK_DIR` and no `broker_features rmsdk` needed (item 211, `-WithoutRmsdk`); `PawnioDir` checked after the upgrade; the PawnIO modules in `C:\Program Files\Perfy\pawnio\` are checked against the pins (both upgrade steps). This is the routine upgrade step |
| `scripts/admin/steps/pawnio-reenable.ps1` | clears a `PawnioDisabled` mark and proves the helper's start |
| `scripts/admin/steps/msi-uninstall.ps1`, `msi-uninstall-purge.ps1` | staged uninstall of the one installed product, without and with `PERFY_PURGE=1`, removal checks (the old staging cleanup runs first, so the staging folders judged are those it left; R474) |
| `scripts/admin/steps/std-account-create.ps1`, `std-account-remove.ps1`, `sandbox-feature-enable.ps1` | the standard-account and Windows Sandbox cases (section 7) |
| `scripts/admin/reader-sid.ps1` | the reader SID from the user's non-elevated session |
| `Get-PerfyMachineState` (PerfyAdmin) | filtered pre/post snapshot: Perfy* services, service SID in 544/558/559, `HKLM\SOFTWARE\Perfy`, Run value, both event sources, install folder, `C:\ProgramData\Perfy*`, products of the UpgradeCode, the staging folders, the IFEO (Exploit protection) keys of Perfy's images, the `Perfy.` pipes, `Perfy_PM`, the ARP entries, the products' cached packages and which cached packages read before are still on disk |
| `cargo xtask msi --test-variant` | the test-only injected-failure package `target\msi\test\perfy-<v>-x64-test-injected-failure.msi`; the lint refuses it by its markers (SG2-42), no lint record is written |
| `scripts/dev/msi-truth-table.ps1`, `scripts/dev/msi-sdk-dialog.ps1` | non-installing engine checks of the custom-action conditions (section 5) and of the setup dialog (section 6) |

Behaviour of the upgrade steps that the cases rely on:

- A `PawnioDisabled` (or `RmsdkDisabled`) mark set before the step is a prior state with its own passed step
  `prior-<mark>` (UPGRADE-PRIOR-OFF): while it stays set, the helper check records the state instead of judging it,
  and fails if a helper of that source is reported Running or listed (ADM-SR-02, ADM-SR-08); `machine-state` does not
  count it and no PawnIO helper process is expected.
- Both steps refuse to start (exit code 2) while the running broker's error events show a safety stop it could not
  write (a `could not be persisted` event since its start while its mark is not in `HKLM\SOFTWARE\Perfy`, or a read
  that reaches the cap of 200 events; ADM-SR-01, ADM-SR-07): the broker restart would end it. `pawnio-reenable` clears
  nothing in that state (step `unwritten-hold`).
- DEC-121: the reader's agent is read once and never waited for. The step records whether Restart Manager restarted
  it (`agent.byRestartManager`, not judged), prints one line (restarted, or opening Perfy starts it, DEC-180), and fails
  `agent-account` only on an installed agent of another account (BC-185, DEC-111). The frame-timing capture is the
  separate optional step `frame-timing-evidence` ([../install.md](../install.md) §5.1); it checks `agent-connected`
  before its capture.

## 2. Cases

| Case | Run as | How | Scripted | Still needed |
|---|---|---|---|---|
| MSI-T1 install | staged | `msi-install` step; checks SG2-43, SG2-49 to SG2-51 in the result JSON; the verbose log shows the DLL under `C:\Windows\Installer\MSI*.tmp` (Binary table) | yes, run | read the log line for the DLL location by hand (SG2-43) |
| MSI-T2 installs that must fail closed | staged and user session | (a) staged install without `READER_SID`; (b) `msiexec /i` from the user's non-elevated window (UAC prompt declined, then accepted: the package's `Privileged` launch condition); (c) a standard account with `ALLUSERS=""` and `MSIINSTALLPERUSER=1` | yes (section 8: (a), (c), and a silent (b) as a standard account) | run 2027-01-01, each refused and nothing changed (section 8); (b) with the prompt declined, then accepted: manual |
| MSI-T3 injected failure | staged | the test-only variant over a clean machine, then over an installed product: exit 1603, pre-state equals post-state (`Get-PerfyMachineState`); C2-F01 is fixed (rollback leaves no `Setup` key) | yes (section 8; in Windows Sandbox, since `cargo xtask stage` refuses the variant, by design: no lint record) | run 2027-01-01: nothing is left on a clean PC; over an installed version its service did not start after the rollback (§8.1). With item 732, both services run again after a failed upgrade and a failed removal (section 8) |
| MSI-T4 major upgrade | staged | `msi-upgrade` or `msi-upgrade-pawnio` with a newer build over the installed one: one product before and one after with the package's ProductCode; ReaderSid, the 558 and 559 memberships and every name in `C:\ProgramData\Perfy\data` kept, except the FZ-6 rename (`perfy.v0.db` and its `-wal`, `-shm` and `-journal` may become `perfy.db` when `perfy.db` did not exist before; `Get-PerfyUpgradeProblem`); the verbose log shows `PerfyConfigure`, `PerfyFrameTimingOn`, `PerfyBrokerOn` and `PerfyCommit` run and `PerfyUnconfigure`, `PerfyUnconfigureRollback` and `PerfyPurge` skipped by their conditions; both services as designed (registry configuration, raw `sc.exe` queries, service DACLs), `PerfyBroker` running as LocalSystem and accepting exactly stop, shutdown, preshutdown and power events, its mitigations (and the rmsdk helper's if it runs) per the matrix, the collector connected to `Perfy.Broker.v1` (2 or more pipe instances within 90 s), no `RmsdkDisabled`, `RmsdkDir` the pinned folder, the `PerfyBroker` event source; the broker's events since the start are recorded, with a verified helper start holding SeChangeNotifyPrivilege only while the AMD driver runs (step `helper-running`), with `msi-upgrade-pawnio` a verified PawnIO helper start while its driver runs and no bus held after it (no event 5 within the 25 s its Running is kept; step `pawnio-helper-running`, item 473, review R-2) and an admitted collector (step `collector-admitted`, SG3B-F05) | yes, run at every staged upgrade | none |
| MSI-T5 downgrade refused | staged | `msi-install` with an older build: exit 1603 with the downgrade message ("A newer version of Perfy is already installed."), state unchanged | yes (section 8) | run 2027-01-01, refused as expected |
| MSI-T6 standard-user repair | standard user | `msiexec /fa {ProductCode} /qn` with the source present, deleted and modified; verbose log has no Perfy custom action; MsiInstaller event 11728 for a repair that ran; state unchanged | yes (sections 7 and 8) | run 2027-01-01 (section 8): with User Account Control on, exit 0 with the source, 1603 (error 1706) without it, 1603 with a modified one; with it off, the package refuses the repair |
| MSI-T7 property injection | standard user | maintenance with `READER_SID`, `PERFY_*`, `INSTALLFOLDER`, `TARGETDIR` through `/i {ProductCode} REINSTALL=ALL` (`/f` ignores every property): "Ignoring disallowed property" for `READER_SID`, `INSTALLFOLDER` and `TARGETDIR`, and nothing changed (the `PERFY_*` ones are secure, item 211) | yes (sections 7 and 8) | run 2027-01-01, as expected (section 8) |
| MSI-T8 standard-user uninstall | standard user | `msiexec /x {ProductCode} /qn` and `REMOVE=Core` refused; nothing removed. Admin (staged) `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker`: ended by `PerfyRefuseCoreRemoval` with its message, nothing changed (C1-F03) | yes (section 8) | run 2027-01-01, as expected |
| MSI-T9 feature, patch, transform | standard user | `ADDLOCAL=ALL`, `ADDLOCAL=Broker`, `FILEADDLOCAL`, `REMOVE=Core,FrameTiming,Broker`: nothing added or removed; any maintenance run adding or removing FrameTiming or Broker without `PERFY_RECONFIGURE=1` is ended by `PerfyRefuseUnreconfiguredChange` (engine-evaluated, section 5); admin `REMOVE=Core` and `REMOVE=FrameTiming PERFY_RECONFIGURE=1` (staged) for the engine states of C1-F03 and C1-F04 (FrameTiming has the `FrameTimingMarker` component: after its removal the value is gone and 559 is removed). `TRANSFORMS` and `PATCH`: Perfy ships neither | standard-user part (section 7) | the run; a staged feature-change step |
| MSI-T10/T11 ProgramData planting | Windows Sandbox | each fixture is planted (pre-created folder with a held handle with and without `FILE_SHARE_DELETE`, a file held open inside, junction, hard link, planted `config.toml`, re-creation loop), then the package is installed; expectations depend on the A-F01 / C2-F03 decision | yes (section 7) | run 2026-11-09, 0.1.947 (sha 0CB16803), `target\sandbox\msi-tests-20261109T120755Z`, every case from a clean machine: a pre-created folder, a junction, a hard link in `data\`, a planted `config.toml` and the re-creation loop each end with the planted folder quarantined (`Perfy.quarantine-<UTC>-<hex>`, a junction kept as a reparse point, never followed), install 0, the service running, the canary intact; a file held open in the pre-created folder, with or without `FILE_SHARE_DELETE`, fails the install with 1603 (accepted, AR7), canary intact; run 2026-12-29 of 0.3.485 (sha 291347C5), `target\sandbox\msi-tests-485`: the same results as in 0.1.947 |
| MSI-T12 uninstall keeping data | staged | `msi-uninstall` step: removal checks of SG2-53 and SG6-06 (Exploit-protection entries, pipes, `Perfy_PM`, ARP entry, cached package, staging folders), data root kept. 484 (R475-F4): with `RmsdkDisabled` or `PawnioDisabled` set before the removal, `HKLM\SOFTWARE\Perfy` stays with exactly those marks (no other value, no `Setup` subkey; `Get-PerfyRemovedStateProblem` accepts it), and a reinstall finds them (the source stays off); without a mark the key is gone | yes | the run on the release package (DEC-148); the case with a mark set (pending) |
| MSI-T13 uninstall with purge | staged, Windows Sandbox | `msi-uninstall-purge` step; a junction planted in `data\` (target intact) and, in a second run, a tampered root (purge keeps it); R475-F2: the tampered root fails `PerfyPurge`, so the removal exits 1603 and is rolled back (`productsAfterUninstall` 1, the case then uninstalls without the purge, `cleanupUninstallExitCode` 0), and the log line of `PerfyPurge` says the data was not deleted; `T13-purge-quarantine`: Perfy's own tree renamed to a quarantine name is deleted by the purge, a standard user's quarantine-named folder is kept, uninstall 0 | step, and the Sandbox fixtures (section 7) | Sandbox part run 2026-11-09, 0.1.947 (sha 0CB16803), `target\sandbox\msi-tests-20261109T120755Z`: a junction in `data\` purged with the data, its target intact; a root re-owned by a standard account kept by the purge; both uninstalls 0 (before R475-F2: the second removal now fails and rolls back). Run 2026-12-06 of the R475 development package 0.3.61 (sha 9E0D2EBE, built from the working tree before the fixes' commits), `target\sandbox\msi-tests-r475-20261206T170147Z`: junction case uninstall 0, canary intact; tampered root: `PerfyPurge` failed ("was not deleted"), uninstall 1603, the product installed again by the rollback (`productsAfterUninstall` 1), the root kept, `cleanupUninstallExitCode` 0; the rollback took about 4 minutes, all of it in the restored service's start, which the collector refuses on the tampered root (`UnsafeDirectoryAcl`); `T13-purge-quarantine`: uninstall 0, Perfy's quarantine folder purged, the standard account's kept and named in the log |
| MSI-T14 upgrade with agent and UI running | staged + user session | T4 while `perfy-agent` and `perfy` run in the user session: both closed, nothing restarted elevated (agent checks above); the UI is not registered for a restart (DEC-111): the user reopens it | the agent part; Restart Manager can restart only an old agent that carries BC-185, so an upgrade from 0.1.123 or earlier always asks the user | the UI's clean close in the staged run |
| MSI-T15 process and window audit | Windows Sandbox | an ETW Microsoft-Windows-Kernel-Process trace and a watch of the windows around T1, T4, T6 and T12 | yes (section 8) | run 2027-01-01, as expected |
| MSI-T17 double-clicked upgrade closes the agent (item 207, R13-F01; 211b) | Windows Sandbox, `T17-upgrade-closes-agent` | needs two packages (`sandbox-msi-tests.ps1 -Package <new> -UpgradeFrom <older>`): the older one installed silently with the Sandbox's standard account as reader, its agent started as that account (`--supervise`, two processes); then a full-UI `msiexec /i <new> /l*vx` (as a double-click) answered through UI Automation: Upgrade (item 229: the button reads Upgrade on an upgrade), then **Close and continue** in "Close Perfy's programs" (MsiRMFilesInUse; a FilesInUse dialog would be answered Ignore and recorded, a restart question No). Expected: the Restart Manager dialog shown (`restartManagerDialogShown`, its list naming the agent), upgrade exit 0, `preUpgradeAgentsLeft` empty, `agentFileAfter` the new version, no reboot in the log lines; Restart Manager is not expected to restart the agent of the standard account (`agentsStartedSinceUpgrade`, DEC-111); then `perfy-agent.exe --supervise --replace` as that account (the window's start) runs (`replaceStartRuns`) with two agent processes. The older package may be 0.1.958 or earlier: the dialog is the new package's | yes (`scripts/dev/sandbox-cases.ps1`) | run 2027-01-01 with User Account Control on (section 8) |
| MSI-T17 and T17b, 211b | Windows Sandbox, `T17-upgrade-closes-agent`, `T17b-upgrade-other-account-agent` | the run of 0.1.980 looped: the agent ran as the standard account while the upgrade ran as the Sandbox's account; Restart Manager listed both agent processes as RmUnknownApp (it closes gracefully only the applications of the account it runs for; a same-account dev agent reads as RmOtherWindow, measured 2026-11-10), RMShutdownAndRestart failed with `MSIRMSHUTDOWN` 0 and the engine showed the dialog again 20 times. Now T17 runs the agent as the account that upgrades (its non-administrator token, `runas /trustlevel:0x20000`, as on a real PC) and T17b keeps the other-account variant; the package sets `MSIRMSHUTDOWN` 1 (the programs that do not close are ended) and the dialog's second showing says the close failed and offers Exit only. Expected for both: `restartManagerDialogCount` 1, no `dialogsCapped`, `upgradeExitCode` 0, `preUpgradeAgentsLeft` empty, `agentFileAfter` the new version; if a close still fails, `closeFailedShown` true and the run exits through Exit (never a loop) | yes | run of 0.1.981: T17 started no agent (runas /trustlevel), T17b pressed Close and continue 19 times without effect (211c row) |
| MSI-T17 and T17b, 211c | as above | the run of 0.1.981: (1) T17's `runas /trustlevel:0x20000` started no agent (`agentsBefore` empty, so nothing was tested); now a one-shot scheduled task of the signed-in account (interactive logon type, limited run level, deleted after the case) starts it, and the case fails when `agentsBefore` is empty (`agentTaskResult`, `userAccountControlOn` recorded: with User Account Control off every token of an administrator is elevated and the agent refuses it). (2) T17b's 19 dialogs were one dialog pressed 19 times: BM_CLICK reached a button of a dialog that was not active (the harness brought the progress dialog to the front), the press never ran (its first Publish, `PERFY_RM_TRIED`, would have hidden Close and continue at once; the client log has no RMShutdownAndRestart), so the "could not close" page never had a chance. Now each button is pressed once with WM_COMMAND (BN_CLICKED, its control id) posted to its dialog, and the dialog is awaited until destroyed (300 s; `closeHung` and the case stops otherwise). Expected: T17 `failed` empty (agent closed, `upgradeExitCode` 0, `preUpgradeAgentsLeft` empty); T17b `failed` empty: either the forced close worked (as T17) or the dialogs are Close and continue then the "could not close" page with Exit (`closeFailedShown`), at most two Restart Manager dialogs | yes | run 2026-12-29 of 0.3.485 over 0.3.135, `target\sandbox\msi-tests-485`: T17b `failed` empty (one Restart Manager dialog, upgrade 0, no agent left, the replacing start runs); T17 tested nothing: the older package's agent did not start (`agentTaskResult` 5, `userAccountControlOn` false) |
| MSI-T16 repair without the double-clicked source (DEC-115, TM-84, AR12) | the user (double-click) + an elevated prompt or Apps & features | after a double-clicked upgrade from a scratch folder, delete the package from that folder, run a repair (`msiexec /fa {ProductCode}` from an elevated prompt, or Repair in Apps & features) and confirm it succeeds without prompting for the source: the evidence that the source folder is never needed (section 6, step 5) | no | the user's run, by hand (pending) |
| No VC runtime needed (DEC-186, replaces the SG2-F43 refusal) | Sandbox | a clean Windows without the Visual C++ redistributable: the package installs and the services start | no | run 2026-11-09, 0.1.947 (sha 0CB16803), `target\sandbox\msi-tests-20261109T120755Z`: no `vcruntime140.dll` in the Sandbox, install 0 and the service running (after #175, DEC-188; 0.1.935 had stopped at the Sandbox's `C:\` entry) |
| MSI-T18 double-clicked first install (item 211, D-02) | Windows Sandbox, `T18-double-click-first-install` | a full-UI `msiexec /i <package> /l*vx` started as the Sandbox's signed-in account (as a double-click), answered through UI Automation (buttons found by control type Button, pressed through the invoke pattern or BM_CLICK): the setup page's texts, check boxes and Install state are recorded and a screenshot saved; Install, then Finish. Expected: Install enabled (`installEnabled`), the reader named on the page (`readerNamed`), no AMD text unless `cpuVendor` is AuthenticAMD, exit 0, `ReaderSid` equal to the signed-in account's SID (`readerIsSignedInAccount`), the Perfy service running, FrameTiming installed, Broker installed only when its box was shown checked. If the Sandbox has Administrator protection (`adminApprovalMode` 2) and the logon command is elevated, Install is expected disabled with the administrator-window text instead (record and judge). Item 216: the installed package is then opened again (the maintenance page, as Modify does), measured, photographed and cancelled; on every page captured by T16, T17, T17b and T18, each visible text is measured with DrawText at the window's dpi, and `setupOverflow`, `exitOverflow`, `maintenanceOverflow`, `cancelledOverflow`, `textOverflow`, `finalPageOverflow` and each dialog's `overflow` are expected empty (BC-2936) | yes (`scripts/dev/sandbox-cases.ps1`) | run 2026-12-29 of 0.3.485, `target\sandbox\msi-tests-485`: Install enabled, exit 0, the reader the signed-in account, no text overflow; the Sandbox's session is elevated, so the page showed the elevated-window text and named no user (`readerNamed` false): a run whose page names the reader is pending |
| MSI-T19 double-clicked first install under Administrator protection (item 211, D-02) | the user, by hand | on a PC with Administrator protection and no Perfy: `msiexec /i <package> /l*vx <folder>\t19.log` from a normal (non-elevated) window, Install, approve the prompt. Expected: `Property(S): READER_SID` equals the signed-in user's SID, the log line "reader ... is <account>" names that user and not the system-managed account; `perfy doctor` reads | yes, 2026-11-11 (item 217): `AdminUser` 1 and the user's own `UserSID` in the first install, the upgrade and the uninstall, exit 0 each | none |
| MSI-T20 vendor-neutral setup page (item 211, D-01) | non-elevated engine check | `scripts/dev/msi-sdk-dialog.ps1`: first installs on an AMD, Intel and unknown CPU, with and without the SDK and PawnIO: Install enabled, the AMD texts on an AMD CPU only, the hardware sensors box shown and checked when a prerequisite is found; lint rules `vendor_texts` and `scenarios` | yes | none (section 6) |
| MSI-T21 hardware sensors service without the SDK (item 211, D-03, D-04) | Windows Sandbox or staged | a first install with the box checked on a PC with PawnIO only (`msi-upgrade-pawnio` without the SDK files for the staged route): exit 0, `PerfyBroker` running, `PawnioDir` set, `RmsdkDir` absent on a CPU that is not AMD's (set on an AMD CPU) | staged step, unit tests (`broker_on_without_the_sdk_configures_pawnio_alone`) | a run on a PC with PawnIO |
| MSI-T22 Modify, Repair and Remove from Settings > Apps (item 211, D-05, D-15) | the user (Settings > Apps) or Sandbox | Modify shows "Change, repair or remove Perfy"; Change adds and removes the hardware sensors service and Frame timing (the feature custom actions run: `PERFY_RECONFIGURE` reaches the server); Repair restores a deleted `perfy.exe` and runs no Perfy custom action; Remove with the data box deletes `C:\ProgramData\Perfy` at commit, without it keeps it; each exit page names what was done; where User Account Control is off, the page offers a standard account nothing (735) | yes (section 8, `T22-maintenance-page`; adding the hardware sensors service from the page is not scripted) | run 2027-01-01 (section 8). Until item 733 this case was a plan line that no run had covered, so nothing showed that Remove Perfy failed for every user |
| MSI-T23 removal under the DisableRollback policy (item 211, D-06; 486) | Windows Sandbox, `T16-error-dialog` | after the full-UI refusal, a quiet install, the policy set again, then `msiexec /x PERFY_PURGE=1`: refused by `PerfyRefusePurgeWithoutRollback`, exit 1603 and the product still installed (`purgeUnderPolicyExitCode`, `productsAfterPurgeUnderPolicy` 1; 486, R475-F2 a), then `msiexec /x`: exit 0 and no product left (`uninstallUnderPolicyExitCode`, `productsAfterUninstall`), with the data root and `HKLM\SOFTWARE\Perfy` recorded as the removal leaves them (`afterUninstallUnderPolicy`, `perfyKeyAfterUninstall`: no commit action ran) | yes | run 2026-12-06 of the R475 development package 0.3.62, `target\sandbox\msi-tests-r475b-20261206T174439Z`: the full-UI install refused with the policy message (1603), the quiet install 0, the purge under the policy refused by `PerfyRefusePurgeWithoutRollback` with its message (1603, the product still installed), the plain removal 0 with no product left; it left `C:\ProgramData\Perfy` and `HKLM\SOFTWARE\Perfy` with its `Setup` subkey (the documented residual) |
| MSI-T24 the page after a refusal (item 211, D-07) | Windows Sandbox, `T16-error-dialog` | after the policy message's OK, the final page reads "Perfy setup stopped" and claims no rollback (`finalPageClaimsRollback` false, screenshot `T16-error-dialog-final.png`) | yes | run 2026-12-29 of 0.3.485, `target\sandbox\msi-tests-485`: `finalPageClaimsRollback` false |
| MSI-T25 standard user and the secure maintenance properties (item 211, DQ-2; 211b M1) | Windows Sandbox, `T25-standard-user-maintenance` (the harness's standard account `perfyplant`), and the standard-user run of section 7 | against a product the administrator installed (Core, FrameTiming), as the standard account: `msiexec /i {ProductCode} ADDLOCAL=Broker PERFY_RECONFIGURE=1 /qn`, `msiexec /i {ProductCode} REMOVE=FrameTiming PERFY_RECONFIGURE=1 /qn`, `msiexec /x {ProductCode} PERFY_PURGE=1 /qn`; then, the product removed, a first install `msiexec /i <package> /qb PERFY_UI_READER=<the Sandbox account's SID>`. Recorded for each: the exit code (or the end after 300 s when a prompt waits), and the product, its feature states, `C:\ProgramData\Perfy`, `ReaderSid` and the Perfy services after it (`changed`, `anyChange`, `readerIsTheOtherAccount`). Expected: every run refused or changes nothing; the first install never makes the other account the reader (`SetPerfyReaderFromUi` copies only a reader equal to the server's `UserSID`). Run of 0.1.981: the two feature changes went through (the engine runs a standard user's maintenance elevated) and every exit code read empty (the harness did not open the process handle). 211c: the package refuses them (`PerfyRefuseStandardUserChange`, `AdminUser` unset: exit code 1603 with its message in the log, product and features unchanged; the removal with `PERFY_PURGE` 1730 or 1603), the exit codes are recorded, and `failed` lists any run that changed something or exited 0. Sandbox run of 0.1.982: all refused, nothing changed. 214 (review L2, I1 of 211c) adds, as the standard account: `ADDLOCAL=Broker PERFY_RECONFIGURE=1` with `UPGRADINGPRODUCTCODE={any GUID}` and with `AdminUser=1` (the server must drop both), `FILEADDLOCAL=PerfyBrokerExe` and `ADDSOURCE=Broker` with `PERFY_RECONFIGURE=1`, `EXECUTEACTION=PerfyBrokerOn` and `ACTION=PerfyBrokerOn` (exit code 0 accepted when nothing changes), and, after the administrator removes Frame timing, `msiexec /x {ProductCode}` and `REMOVE=Core` on a product with Core alone. 716 adds the removal of an upgrade's old product started by the standard account (`UPGRADINGPRODUCTCODE={any GUID}` with `/i … REMOVE=ALL` and with `/x`), the same with `ADDDEFAULT=FrameTiming` and with `REINSTALL=Core`, `REMOVE=ALL ADDSOURCE=Broker` alone and a repair (exit code 0 accepted), and runs in both states of User Account Control: a Sandbox starts with it off, where the package refuses each run (`refusedBy`); `sandbox-msi-tests.ps1 -UserAccountControl` switches it on and restarts the Sandbox, where the engine (`engine 1730`, exit code 1603) or `PerfyRefuseMixedRemoval` does. Runs of 2027-01-01 of 0.3.485: off, nothing changed (the two plain removals refused by the engine); on, five attempts changed the product without a prompt: `REMOVE=ALL UPGRADINGPRODUCTCODE` with `FILEADDLOCAL=PerfyBrokerExe`, `ADDSOURCE=Broker` or `ADDDEFAULT=Broker` removed Core and Frame timing and installed the broker, with `ADDDEFAULT=FrameTiming` removed Core, with `REINSTALL=Core` removed Frame timing | yes (`scripts/dev/sandbox-cases.ps1`, `scripts/dev/msi-standard-user.ps1`) | runs of 2027-01-01 of a package with the conditions of 716 (development version 0.4.900): `failed` empty and nothing changed in both states. Off: 19 attempts refused by `PerfyRefuseStandardUserChange`, the repair included, `REMOVE=Core` by `PerfyRefuseCoreRemoval`. On: the six attempts that combine `REMOVE=ALL` with a component refused by `PerfyRefuseMixedRemoval`, `REMOVE=Core` by `PerfyRefuseCoreRemoval`, 12 by the engine (error 1730), the repair exit code 0. The first install waited for an administrator in both |
| MSI-T26 upgrade and removal with the hardware sensors service (item 217, BC-2937) | the user, by hand | on a PC with the hardware sensors service and a package of 217 or later installed, with Perfy's window open: a double-clicked upgrade to a newer package, then `msiexec /x <package> /l*vx <folder>\t26-uninstall.log`. Expected: "Close Perfy's programs" lists the window and the agent and no message says that a restart will be required; the logs show no `RmCritical` line and no `Note: 1: 1610`; `Get-Process perfy-broker` shows the helpers' image `C:\Program Files\Perfy\helpers\perfy-broker-*.exe` before, and the folder is gone after the removal (R475-F8: `PerfyUnconfigure` removes a copy the broker left; the log names any file that stays, `Perfy PerfyUnconfigure: kept ...`). The first upgrade from a package before 217 still shows the message once (its broker runs the helpers from `perfy-broker.exe`) | no | the user's run (pending; about 10 minutes) |
| MSI-T28 first install over an earlier installation's data (485, R475-F6) | Windows Sandbox (`T18` with kept data) or the user, by hand | install, remove without the data box, then double-click the package again. Expected: the setup page shows "If an earlier installation of Perfy left recorded data in C:\ProgramData\Perfy, ..." and the unchecked box Start empty (on every first install since R475b-3); Install as it is keeps the data (the reader sees the earlier history); with the box checked `PerfyConfigure` logs "set C:\ProgramData\Perfy aside as Perfy.quarantine-..." and the store starts empty, and About names the set-aside folder. The engine evaluation of the page (msi-sdk-dialog.ps1: every first-install scenario shows the text and the box, every upgrade hides them) runs without installing | the page: `msi-sdk-dialog.ps1` (yes) | the install itself (pending) |
| MSI-T27 upgrade over a data folder whose permissions changed (487, R475-F3) | Windows Sandbox (two packages, `-UpgradeFrom`) or staged | the older package installed; an administrator adds a read-only entry to `C:\ProgramData\Perfy\data`; a double-clicked upgrade. Expected: `PerfyConfigure` quarantines the tree (log `quarantined ... as Perfy.quarantine-...`), the last page reads "If the permissions of its data folder had been changed, setup moved that folder aside ...", the service starts on a fresh tree and its log has the `data` warning naming the folder, and About's Perfy health card names it | no | a Sandbox case or the user's run (pending) |
| MSI-T29 upgrade and removal by every account that may make them (716) | Windows Sandbox, `T29-upgrade-by-account` (two packages, `-UpgradeFrom`), with User Account Control off and, with `-UserAccountControl`, on | the older package installed by the administrator (Core, Frame timing), upgraded to the package and removed again (`/i {ProductCode} REMOVE=ALL`) as: an elevated administrator; the same with `ADDLOCAL` on the upgrade's command line; SYSTEM (a scheduled task); with User Account Control on, an administrator whose `msiexec` is not elevated (`/qb!`, elevation granted without a dialog by policy). Expected for each: exit code 0 twice, one product with the older one's features after the upgrade, the service running, nothing left after the removal; `adminUserInUpgrade` and `adminUserInRemoval` keep the `AdminUser` lines of both logs. The older package must have the conditions under test, since its own package judges its removal: two packages of one commit whose versions differ do. Not in the script: a standard account that gives an administrator's password (measured by hand, [R716](../security/audits/R716-review-2027-01-01.md)) | yes (`scripts/dev/sandbox-cases.ps1`) | runs of 2027-01-01, 0.4.1 to 0.4.900, two development packages with the conditions of 716: every upgrade and removal exit code 0, `AdminUser` 1 in every nested removal, with User Account Control off (three accounts) and on (four) |
| Error dialog in full UI (BC-2919) | Sandbox, `T16-error-dialog` | the `DisableRollback` machine policy makes the launch condition `NOT RollbackDisabled` fail; a full-UI install; UI Automation reads the dialog's texts and buttons, a screenshot is saved, OK is pressed: the message shows with its OK button, not internal error 2814 | yes (`scripts/dev/sandbox-cases.ps1`) | runs 2026-11-09 with 0.1.935 and 0.1.947: the policy message and OK only, no 2814 (screenshot `T16-error-dialog.png`; the UI Automation read is best effort, the screenshot is the record) |

## 3. Order and duration of the staged steps

1. MSI-T1 (`msi-install`): about 2 minutes (msiexec about 30 s, the service settle wait 20 s, the checks).
2. A review of the result JSON and the verbose log (Claude) follows each step.
3. MSI-T12 or MSI-T13 only when the install is to be removed again (section 7 gives the DEC-148 order).

One staged bootstrap per step; each prints its own SHA-256 and expected duration.

## 4. The staged upgrade with the Broker feature

1. `cargo xtask msi` at a clean commit with `PERFY_RMSDK_DIR` set (the broker is built with feature `rmsdk`), then
   `cargo xtask stage msi-upgrade-pawnio --payload target\msi\perfy-<version>-x64.msi=<sha256>` (or `msi-upgrade`;
   the lint record travels with the package).
2. The user pastes the bootstrap into an elevated `pwsh -NoProfile` window. Expected duration: about 15 s (DEC-121;
   msiexec about 5 s, the checks and `sc.exe` queries; the waits for the collector's `host: service started` record,
   up to 20 s, and for its connection to the broker, up to 90 s, end as soon as they hold).
3. Claude reads `results\msi-upgrade-<UTC>.json` and the verbose log `results\msi-upgrade.log`; a failed upgrade rolls
   back to the installed version (the removal of the old version is part of the transaction), and so does a broker that fails to start
   (ServiceControl start with Wait).

## 5. Engine truth table (SG2-23; M4b.11)

`scripts/dev/msi-truth-table.ps1` evaluates the InstallExecuteSequence condition of every Perfy custom action with
the real engine: one non-installing `WindowsInstaller.Installer` `OpenPackage` session per process on a scratch copy,
the scenario's properties set, only `CostInitialize`, `FileCost` and `CostFinalize` run (and `FindRelatedProducts` for
the upgrade rows), then `Session.EvaluateCondition`. First installs use the new package with the machine state
ignored; the upgrade's new-product rows use it with the machine state (so `WIX_UPGRADE_DETECTED` is set when Perfy is
installed); the maintenance and removal rows use a scratch copy of the installed product's cached package with the
machine state, so `Installed` and the installed feature states are this machine's, and evaluate the new package's
conditions in that session. Rows marked simulated replace `!Broker` and `&Broker` with properties holding the given
states, so the result does not depend on whether this machine has the Broker feature installed (BC-97). Each row
states the actions that must run; any other value, and any `PerfyRefuse*` guard the script does not list, fails the
run (exit code 1). `AdminUser` is set by each row, not read from the session: set for an administrator, SYSTEM and any user
where User Account Control is on, empty for a standard user where it is off (716). The rollback twins and setters carry their action's condition (lint), so they are not listed apart.

Run non-elevated in Windows PowerShell 5.1 and PowerShell 7 (identical output). Last recorded runs: 2026-10-06 (33
scenarios, `perfy-0.1.140-x64.msi` over 0.1.134) and 2026-10-16 (the two SG4-F09 rows, run on a patched
copy of 0.1.361 before the fix was in `installer/perfy.wxs`), and 2027-01-01 (716: all 44 scenarios as expected in both
shells, a package with the conditions of 716 over 0.3.485). From item 211c to 716 the script stopped on
the guards it did not list. 2027-01-01 (732: 44 scenarios as expected in both shells, a package with
`PerfyServicesRollback` over 0.3.485). The table is its expected result.

`PerfyServicesRollback` (732) is scheduled in every upgrade row, every row with `REMOVE=ALL` and the row that removes the
Broker with `PERFY_RECONFIGURE=1`, and in no other; the table leaves it out. It runs only when such a run fails.

Feature states, installed->action: 2 absent, 3 local, 5 reinstall, -1 no action (a condition's `&Feature` reads the
same values, 5 included). Action names are written without the
`Perfy` prefix (`Configure` is `PerfyConfigure`, `SetConfigure` is `SetPerfyConfigure`); "none" means that no Perfy
action runs. The rows marked SG4-F08, SG5-F14 and SG4-F09 are the regression rows of those findings.

| Scenario | Actions that run | Features (installed->action) | Simulated |
|---|---|---|---|
| first install, no ADDLOCAL | SetConfigure, Configure, FrameTimingOn, BrokerOff, Commit | Core 2->3, FrameTiming 2->3, Broker 2->-1 | |
| first install, ADDLOCAL=Core,FrameTiming | SetConfigure, Configure, FrameTimingOn, BrokerOff, Commit | Core 2->3, FrameTiming 2->3, Broker 2->-1 | |
| first install, ADDLOCAL=Core | SetConfigure, Configure, FrameTimingOff, BrokerOff, Commit | Core 2->3, FrameTiming 2->-1, Broker 2->-1 | |
| first install, ADDLOCAL=Core,FrameTiming,Broker | SetConfigure, Configure, FrameTimingOn, SetBrokerOn, BrokerOn, Commit | Core 2->3, FrameTiming 2->3, Broker 2->3 | |
| upgrade, new product, ADDLOCAL=Core,FrameTiming,Broker | as the line above | Core 2->3, FrameTiming 2->3, Broker 2->3 | |
| upgrade, new product, ADDLOCAL=Core,FrameTiming,Broker, PAWNIO_DIR | as the line above | Core 2->3, FrameTiming 2->3, Broker 2->3 | |
| upgrade, new product, ADDLOCAL=Core,FrameTiming (SG5-F14) | SetConfigure, Configure, FrameTimingOn, BrokerOff, Commit | Core 2->3, FrameTiming 2->3, Broker 2->-1 | |
| upgrade, new product, ADDLOCAL=Core (SG4-F08, SG5-F14) | SetConfigure, Configure, FrameTimingOff, BrokerOff, Commit | Core 2->3, FrameTiming 2->-1, Broker 2->-1 | |
| upgrade, new product, ADDLOCAL=Core,Broker (SG4-F08) | SetConfigure, Configure, FrameTimingOff, SetBrokerOn, BrokerOn, Commit | Core 2->3, FrameTiming 2->-1, Broker 2->3 | |
| upgrade: removal of the installed version (its own conditions) | none | Core 3->2, FrameTiming 3->2, Broker 3->2 | |
| upgrade: removal of an installed version (these conditions) | none | Core 3->2, FrameTiming 3->2, Broker 3->2 | |
| upgrade: removal of an installed version with Broker (these conditions) | none | Core 3->2, FrameTiming 3->2, Broker 3->2 | !Broker=3, &Broker=2 |
| repair, REINSTALL=ALL | none | Core 3->5, FrameTiming 3->5, Broker 3->5 | |
| repair, REINSTALL=ALL with PERFY_RECONFIGURE=1 | none | Core 3->5, FrameTiming 3->5, Broker 3->5 | |
| repair, REINSTALL=ALL with PERFY_RECONFIGURE=1, Broker installed | none | Core 3->5, FrameTiming 3->5, Broker 3->5 | !Broker=3, &Broker=3 |
| maintenance without properties | none | Core 3->-1, FrameTiming 3->-1, Broker 3->-1 | |
| feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, Broker absent | SetBrokerOn, BrokerOn, Commit | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, PAWNIO_DIR, Broker absent | SetBrokerOn, BrokerOn, Commit | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| ADDLOCAL=Broker without PERFY_RECONFIGURE, Broker absent | RefuseUnreconfiguredChange | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| feature change: REMOVE=Broker, PERFY_RECONFIGURE=1, Broker installed | BrokerOff, Commit | Core 3->-1, FrameTiming 3->-1, Broker 3->2 | !Broker=3, &Broker=2 |
| REMOVE=Broker without PERFY_RECONFIGURE, Broker installed | RefuseUnreconfiguredChange | Core 3->-1, FrameTiming 3->-1, Broker 3->2 | !Broker=3, &Broker=2 |
| feature change: REMOVE=FrameTiming, PERFY_RECONFIGURE=1 | FrameTimingOff, Commit | Core 3->-1, FrameTiming 3->2, Broker 3->-1 | |
| REMOVE=FrameTiming without PERFY_RECONFIGURE | RefuseUnreconfiguredChange | Core 3->-1, FrameTiming 3->2, Broker 3->-1 | |
| REMOVE=FrameTiming REINSTALL=Core PERFY_RECONFIGURE=1 (SG4-F09) | RefuseUnreconfiguredChange | Core 3->5, FrameTiming 3->2, Broker 3->-1 | |
| ADDLOCAL=Broker REINSTALL=Core PERFY_RECONFIGURE=1, Broker absent (SG4-F09) | RefuseUnreconfiguredChange | Core 3->5, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| REMOVE=Core | RefuseCoreRemoval | Core 3->2, FrameTiming 3->-1, Broker 3->-1 | |
| REMOVE=Core,FrameTiming,Broker | RefuseCoreRemoval, RefuseUnreconfiguredChange | Core 3->2, FrameTiming 3->2, Broker 3->2 | |
| real uninstall, REMOVE=ALL | Unconfigure, Commit | Core 3->2, FrameTiming 3->2, Broker 3->2 | |
| real uninstall, REMOVE=ALL PERFY_PURGE=1, Broker installed | Unconfigure, Purge, Commit | Core 3->2, FrameTiming 3->2, Broker 3->2 | !Broker=3, &Broker=2 |
| real uninstall, REMOVE=ALL PERFY_PURGE=1 while rollback is disabled (486) | RefusePurgeWithoutRollback, Unconfigure, Purge, Commit | Core 3->2, FrameTiming 3->2, Broker 3->2 | |
| upgrade: removal that keeps FrameTiming, ADDDEFAULT=FrameTiming (716) | RefuseMixedRemoval | Core 3->2, FrameTiming 3->3, Broker 3->2 | |
| upgrade: removal that reinstalls Core, REINSTALL=Core (716) | RefuseMixedRemoval | Core 3->5, FrameTiming 3->2, Broker 3->2 | |
| upgrade: removal that adds the broker, ADDSOURCE=Broker, Broker absent (716) | RefuseMixedRemoval | Core 3->2, FrameTiming 3->2, Broker 3->3 | !Broker=2, &Broker=3 |
| REMOVE=ALL ADDSOURCE=Broker, Broker absent (716) | RefuseMixedRemoval, Unconfigure, Commit | Core 3->2, FrameTiming 3->2, Broker 3->3 | !Broker=2, &Broker=3 |
| standard user: REMOVE=ALL UPGRADINGPRODUCTCODE (716) | RefuseStandardUserChange | Core 3->2, FrameTiming 3->2, Broker 3->2 | no AdminUser |
| standard user: REMOVE=ALL | RefuseStandardUserChange, Unconfigure, Commit | Core 3->2, FrameTiming 3->2, Broker 3->2 | no AdminUser |
| standard user: ADDLOCAL=Broker PERFY_RECONFIGURE=1, Broker absent | RefuseStandardUserChange, SetBrokerOn, BrokerOn, Commit | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | no AdminUser; !Broker=2, &Broker=3 |
| standard user: repair, REINSTALL=ALL | RefuseStandardUserChange | Core 3->5, FrameTiming 3->5, Broker 3->5 | no AdminUser |

A refusal (type 19) ends the run at its own place in the sequence, before InstallValidate (the purge's: after it), so the
actions listed after it in a row never run.

The SG4-F09 rows document the refusal's condition in `installer/perfy.wxs`: `Installed AND NOT REMOVE~="ALL" AND
(NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND (...)`. Without the `OR REINSTALL` term a feature change combined with
`REINSTALL` ran no Perfy action while the engine removed FrameTiming or added Broker.

The rows below run the order of a double-clicked package's InstallUISequence with no command-line property:
FindRelatedProducts, AppSearch, LaunchConditions, the costing actions and MigrateFeatureStates; every action must
return 1 (success). The session opens the scratch copy in the script's work folder, a user-writable folder, and no
guard ends the upgrade (DEC-115). With no `ADDLOCAL`, MigrateFeatureStates (DEC-106 D3, M3b.19) gives the new product
the installed features of the machine: Broker goes from -1 (Level 1000, not selected; the first row above) to 3. The
new product then runs FrameTimingOn or FrameTimingOff and BrokerOn or BrokerOff as the installed features say, the
rule of the staged steps (FrameTiming kept as installed, DEC-106 D3; Broker kept, SG3B-F15): an upgrade with Broker
runs `SetPerfyBrokerOn` with `RMSDK_DIR` set to the pinned folder on an AMD CPU and `PAWNIO_DIR` when PawnIO is
installed (item 211), each empty otherwise, and `PerfyBrokerOn` keeps the stored `RmsdkDir` or `PawnioDir` for an
empty one (architecture.md §7.3); an upgrade without FrameTiming runs `PerfyFrameTimingOff` (no 559 membership). The
combination rows set the request states MigrateFeatureStates would set for another installed combination (simulated
column). The contrast row sets `Preselected` as an `ADDLOCAL` on a command line does: the engine skips
MigrateFeatureStates (it returns 0) and the installed Broker is not carried over, the reason the staged steps name
every installed feature.

| Scenario | Actions that run | Features (installed->action) | Simulated |
|---|---|---|---|
| interactive upgrade (double-click, no property) from a user-writable folder, Core, FrameTiming and Broker installed (run with this machine's states and with simulated states) | SetConfigure, Configure, FrameTimingOn, SetBrokerOn, BrokerOn, Commit | Core 2->3, FrameTiming 2->3, Broker 2->3 | migrated FrameTiming=3, Broker=3 |
| interactive upgrade, FrameTiming installed, Broker absent | SetConfigure, Configure, FrameTimingOn, BrokerOff, Commit | Core 2->3, FrameTiming 2->3, Broker 2->2 | migrated FrameTiming=3, Broker=2 |
| interactive upgrade, FrameTiming absent, Broker installed | SetConfigure, Configure, FrameTimingOff, SetBrokerOn, BrokerOn, Commit | Core 2->3, FrameTiming 2->2, Broker 2->3 | migrated FrameTiming=2, Broker=3 |
| interactive upgrade, FrameTiming absent, Broker absent | SetConfigure, Configure, FrameTimingOff, BrokerOff, Commit | Core 2->3, FrameTiming 2->2, Broker 2->2 | migrated FrameTiming=2, Broker=2 |
| staged-style upgrade, ADDLOCAL=Core,FrameTiming (Preselected), then MigrateFeatureStates, Broker installed: Broker not migrated | SetConfigure, Configure, FrameTimingOn, BrokerOff, Commit | Core 2->3, FrameTiming 2->3, Broker 2->-1 | Preselected set |

Not covered without installing: in a full-UI run the client runs MigrateFeatureStates and passes the resulting feature
selection to the elevated execute sequence, which does not run it again (Microsoft,
[MigrateFeatureStates Action](https://learn.microsoft.com/en-us/windows/win32/msi/migratefeaturestates-action)). The
manual double-click upgrade of section 6 (step 4) checks the installed features afterwards.

## 6. Setup dialogs (DEC-79, DEC-114, DEC-194; M3b.16, item 211)

The dialogs of [architecture.md §7.1](../design/architecture.md#71-package) "User interface" are checked without
installing anything:

- The lint rules `ui`, `vendor_texts`, `wording`, `launch_conditions`, `ui_reader` and `scenarios` (the package's own
  conditions evaluated by the lint's condition evaluator `msi_lint::cond` for first installs on every CPU vendor, with
  and without the optional components, and for an elevated window under Administrator protection), with their
  mutation tests (`crates/perfy-broker/src/msi_lint/rules.rs`).
- `scripts/dev/msi-sdk-dialog.ps1 -Package <msi> -Work <scratch> -Out <json>`: one non-installing `OpenPackage`
  session per scenario at UI level none; AppSearch, FindRelatedProducts, the costing actions and MigrateFeatureStates
  run, the scenario's overrides are applied (CPU vendor, SDK, PawnIO, elevation, Administrator protection, account),
  then the package's seven user-interface setters; then `Session.EvaluateCondition` on the setup and maintenance
  dialogs' InstallUISequence conditions and on every ControlCondition row of both, read from the package. The machine
  row keeps this machine's search results and compares them with an oracle (the registry's vendor, `Test-Path` on the
  SDK's and PawnIO's files). Every dialog action must also return NoAction (0) at UI level none, the level of `/qn`.
  The output names no account.

Item 211 run: see the end of this section. The table below is the run of 2026-10-06 on the earlier `PerfySdkDlg`, kept
for its history.

Last recorded run: 2026-10-06 on `perfy-0.1.140-x64.msi` (DEC-115: Install enabled for a double-clicked upgrade from
any folder), non-elevated, in Windows PowerShell 5.1 and PowerShell 7 (identical output): 11 scenarios as expected,
every dialog returned NoAction at UI level none. The row with `OriginalDatabase` in the user-writable
`C:\ProgramData\Perfy Setup\` changes nothing. Item 211 replaced that dialog with `PerfySetupDlg`; its runs follow
the table.

| Scenario | dialog | SdkFound | SdkMissing | Download | DownloadAddress | NoReader | UpgradeHere | Install |
|---|---|---|---|---|---|---|---|---|
| this machine, READER_SID given | shown | shown | hidden | hidden | hidden | hidden | hidden | enabled |
| this machine, double-clicked from a scratch folder (Perfy installed) | shown | shown | hidden | hidden | hidden | hidden | shown | enabled |
| first install, SDK missing, no READER_SID | shown | hidden | shown | shown | shown | shown | hidden | disabled |
| first install, SDK missing, READER_SID given | shown | hidden | shown | shown | shown | hidden | hidden | enabled |
| first install, SDK missing, elevated user interface | shown | hidden | shown | hidden | shown | hidden | hidden | enabled |
| first install, SDK present, no READER_SID | shown | shown | hidden | hidden | hidden | shown | hidden | disabled |
| major upgrade without READER_SID (double-click) from a user folder, only Platform.dll found | shown | hidden | shown | shown | shown | hidden | shown | enabled |
| major upgrade without READER_SID (double-click) from a user folder, SDK present | shown | shown | hidden | hidden | hidden | hidden | shown | enabled |
| major upgrade without READER_SID (double-click), OriginalDatabase in C:\ProgramData\Perfy Setup\ (user-writable) | shown | hidden | shown | shown | shown | hidden | shown | enabled |
| major upgrade with READER_SID (a full-UI command line) from a user folder | shown | hidden | shown | shown | shown | hidden | hidden | enabled |
| maintenance run (Installed set): no SDK dialog | hidden | hidden | shown | shown | shown | hidden | hidden | enabled |

Not covered by the engine check, so checked by hand once (pending): the dialog as drawn, the link opening the browser
as the user, and Cancel. Steps, in a normal (non-elevated) session, about 3 minutes:

1. Copy `target\msi\perfy-<version>-x64.msi` to a scratch folder and double-click the copy. Expected: no UAC prompt;
   the "Perfy setup" window titled "Upgrade Perfy" with the **Upgrade** button (Perfy installed) or "Install Perfy"
   with **Install** (no Perfy), the Frame timing box, and on an AMD CPU with the SDK the hardware sensors box with
   "Found: AMD's Ryzen Master Monitoring SDK (CPU temperature, power limits)." and no link.
2. Click Cancel. Expected: "Perfy setup was cancelled" and "Nothing was changed on this computer"; click Finish. No
   UAC prompt appeared, and Apps and features still lists the installed Perfy version only.
3. The "not found" state with the link, without removing the SDK: in a non-elevated `pwsh -NoProfile` window, open
   the copy in a non-installing session with the detection cleared, then click the link:

   ```
   $i = New-Object -ComObject WindowsInstaller.Installer; $i.UILevel = 5
   $s = $i.OpenPackage('<scratch folder>\perfy-<version>-x64.msi', 1)
   'AppSearch','FindRelatedProducts','CostInitialize','FileCost','CostFinalize' | ForEach-Object { [void]$s.DoAction($_) }
   $s.Property('PERFY_RMSDK_PLATFORM') = ''; $s.Property('PERFY_CPU_VENDOR') = 'AuthenticAMD'; $s.Property('WIX_UPGRADE_DETECTED') = ''; $s.DoAction('PerfySetupDlg')
   ```

   Expected (item 211; texts of item 216): "Optional: for the CPU temperature, ..." (the AMD text, shown on an AMD CPU
   only) and the link "Download page: open AMD's Ryzen Master Monitoring SDK page in your browser" (in an elevated
   window, the plain address in its place). Clicking the
   link opens `https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html` in the default browser, as your own
   account. Click Cancel; nothing is installed in this session.

4. The double-click upgrade (DEC-114, DEC-115, pending; it installs, so the user runs it, about 5 minutes): follow
   [../install.md](../install.md) §5.2 with a newer package in a scratch folder. Expected: the page "Upgrade Perfy"
   shows "Upgrade keeps Perfy's reader account, settings and data ...", Upgrade is enabled, the Windows prompt asks
   for approval, and Perfy setup completed. Then, in a non-elevated window: one product of the UpgradeCode with the
   new version, its features as before
   (`(New-Object -ComObject WindowsInstaller.Installer).FeatureState('<ProductCode>', 'Broker')` and the same
   for Core and FrameTiming: 3), `ProductInfo('<ProductCode>', 'LastUsedSource')` naming the scratch folder, and
   `HKLM\SOFTWARE\Perfy` values `ReaderSid`, `RmsdkDir` and `PawnioDir` as before.
   R13-F01 (observed 2026-11-10 with 0.1.958: after a double-clicked upgrade the old agent kept running, the service
   listed no agent, and **Start Perfy agent** reported only "not listed by the service after 30 s", the new
   supervisor having exited with ALREADY_RUNNING; fixed by item 207 pending MSI-T17 in the Sandbox, section 2) and
   R13-F02 (pending, same run): start the upgrade with the agent and the Perfy window running, from a normal
   (non-elevated) window with `msiexec /i "<scratch folder>\perfy-<version>-x64.msi" /l*vx "<scratch
   folder>\upgrade.log"` (the same full user interface as a double-click, with a verbose log). Record:
   - what the "Close Perfy's programs" dialog (MsiRMFilesInUse, item 207) lists (expected: the Perfy window and the
     agent), and that Close and continue closes them;
   - from `upgrade.log`: whether a reboot is requested (`ReplacedInUseFiles`, `MsiSystemRebootPending`, a
     `ScheduleReboot` line or "files in use" messages naming `perfy-agent.exe`; expected: none), the `RESTART
     MANAGER` lines, and the "Switching to server" line with the feature states it passes (R13-F02);
   - the agent that runs afterwards, in a normal window:
     `Get-Process perfy-agent | ForEach-Object { $_.MainModule.FileVersion }` (expected: none of the old version;
     the new version once Restart Manager restarts it, or once the Perfy window, reopened, starts it);
   - Perfy's About page, Agent card, shows an agent serving the session (or says that no agent runs, with **Start
     Perfy agent**, which starts it).

   The outcome confirms or corrects the note in [../install.md](../install.md) §5.2.
5. MSI-T16 (DEC-115, TM-84, AR12; pending, the user runs it, about 5 minutes): after step 4, delete the package from
   the scratch folder, then run a repair: `msiexec /fa {ProductCode} /l*vx <scratch folder>\repair.log` from an
   elevated prompt, or Repair in Apps & features. Expected: the repair succeeds without prompting for the source (no
   "insert disk" or "browse for the package" dialog, no error 1612), and Perfy runs afterwards. This is the evidence
   that the source folder is never needed: Windows took the files from the complete cached package in
   `C:\Windows\Installer` (architecture.md §7.5). Keep `repair.log` for review; a prompt or error 1612 refutes the
   §7.5 conclusion and reopens TM-84.

Not checked by hand: the link hidden in an elevated user-interface process (`MsiRunningElevated`, engine-evaluated
above with the property set); that Windows Installer sets `MsiRunningElevated` in an elevated client is documented
*(unverified)*, and checking it needs an elevated window.

Item 211 run, 2026-11-10, on a development package of 211b (0.1.980 of this worktree, built from the working
tree before its commit), non-elevated, in Windows PowerShell 5.1 and PowerShell 7 (identical output): 18 scenarios
as expected; every dialog returned NoAction at UI level none. "value PERFY_UI_READER" says whether the reader is
the session's own `UserSID` (the output names no account). On a machine with Perfy installed, the
first-install rows run without MigrateFeatureStates (a real first install migrates nothing).

| Scenario | dialog Setup | dialog Maintenance | TitleInstall | TitleUpgrade | Sensors | SensorsAmd | SensorsPawnio | AmdMissing | Download | DownloadAddress | ReaderUser | ReaderElevated | ReaderGiven | ReaderUnknown | ReaderUnsupported | UpgradeText | Install | Maintenance.Sensors | value PERFY_UI_READER | value PERFY_UI_SENSORS |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| first install, double-clicked, CPU AuthenticAMD, SDK found, PawnIO found | shown | hidden | shown | hidden | shown | shown | shown | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | shown | UserSID | 1 |
| first install, double-clicked, CPU AuthenticAMD, SDK found, PawnIO missing | shown | hidden | shown | hidden | shown | shown | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | shown | UserSID | 1 |
| first install, double-clicked, CPU AuthenticAMD, SDK missing, PawnIO found | shown | hidden | shown | hidden | shown | hidden | shown | shown | shown | shown | shown | hidden | hidden | hidden | hidden | hidden | enabled | shown | UserSID | 1 |
| first install, double-clicked, CPU AuthenticAMD, SDK missing, PawnIO missing | shown | hidden | shown | hidden | hidden | hidden | hidden | shown | shown | shown | shown | hidden | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, double-clicked, CPU GenuineIntel, SDK missing, PawnIO found | shown | hidden | shown | hidden | shown | hidden | shown | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | shown | UserSID | 1 |
| first install, double-clicked, CPU GenuineIntel, SDK missing, PawnIO missing | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, double-clicked, CPU unknown (virtual machine), SDK found, PawnIO missing | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, double-clicked, CPU unknown (virtual machine), SDK missing, PawnIO missing | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, READER_SID on a non-elevated command line | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, elevated window, Administrator protection, no READER_SID | shown | hidden | shown | hidden | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | disabled | shown |  | 1 |
| first install, elevated window, Administrator protection, READER_SID given | shown | hidden | shown | hidden | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | enabled | shown |  | 1 |
| first install, elevated window, no Administrator protection | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | hidden | hidden | hidden | enabled | hidden | UserSID |  |
| first install, an account type that cannot be the reader | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | hidden | disabled | hidden |  |  |
| major upgrade, double-clicked, AMD, SDK found, from a user folder | shown | hidden | hidden | shown | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | enabled | shown |  | 1 |
| major upgrade, double-clicked, Intel | shown | hidden | hidden | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | enabled | hidden |  | 1 |
| maintenance (Modify), PawnIO found | hidden | shown | hidden | shown | shown | hidden | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | enabled | shown |  | 1 |
| maintenance (Modify), nothing found | hidden | shown | hidden | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | enabled | hidden |  | 1 |
| this machine, double-clicked (Perfy installed: True) | shown | hidden | hidden | shown | shown | shown | shown | hidden | hidden | hidden | hidden | hidden | hidden | hidden | hidden | shown | enabled | shown |  | 1 |

R475-F9 run, 2026-12-06, on a development package of the R475 fixes (0.3.61, built from the working tree before
their commits), non-elevated, in Windows PowerShell 5.1 and PowerShell 7 (identical output): 19 scenarios as
expected, every dialog NoAction at UI level none; the maintenance page's Remove (`Maintenance.Remove`, evaluated
since this run) is enabled for an administrator and disabled for a standard user. The script expected six
user-interface setters and stopped at the start; the package has seven since item 229 (`SetPerfyUiButton`), and the
check now says seven.

485 run, 2026-12-06, on the development package 0.3.62 of the R475 series (built from the working tree before the
commits of 484 to 487), in Windows PowerShell 5.1: 20 scenarios as expected, every dialog NoAction at UI level
none. The new scenario "first install, double-clicked, data of an earlier installation found" shows the
`EarlierData` text and the `StartEmpty` box (hidden on every other first install and on upgrades), and on this
machine the directory search found `C:\ProgramData\Perfy` from the non-elevated session (`value
PERFY_EARLIER_DATA` found), although only administrators can open that folder. R475b-3 removed that search after this
run: the text and the box show on every first install.

## 7. Standard-user and Windows Sandbox cases (SG6D-F07, DEC-148 items 2 and 4)

Written for SG6 on 2026-10-16, reviewed (PROGRESS item 95; fixes 44bba282..15dabfe7). The Sandbox cases have run
(section 2), and the standard-account cases (MSI-T2c, T6 to T9) have run there too (section 8), not through the
staged steps, which use the temporary account on an installed PC. Each staged step uses the staged admin flow
(AGENTS.md section 6) and has `-WhatIf` behaviour tests in both shells; the case scripts run non-elevated or inside
the Sandbox.

| Case | How | Script |
|---|---|---|
| MSI-T2c, T6 to T9 | the temporary standard account `perfytest<8 hex>` (Users only) runs the cases against the installed product: per-user install (`T2c-per-user-install`), repair by ProductCode and from the package (`T6-repair-by-product-code`, `T6-repair-from-the-package`), repair with the source re-created and modified when the registered source folder is gone (`T6-recreated-source`, architecture.md §7.5; skipped when the admin-only source still exists), repair with `READER_SID`, `PERFY_RECONFIGURE`, `PERFY_PURGE`, `INSTALLFOLDER` and `TARGETDIR` (`T7-property-injection`, through `/i` with `REINSTALL`), `/x` and `REMOVE=Core` (`T8-uninstall`, `T8-remove-core`), `ADDLOCAL=ALL`, `ADDLOCAL=Broker`, `FILEADDLOCAL`, `REMOVE=Core,FrameTiming,Broker` (`T9-*`); each with a verbose log, the feature states, Perfy* services and install folder read before and after. The run stops at the first case that changes the installed product and names the recovery (reinstall the release package through the staged flow) | staged `std-account-create` (payload `scripts/dev/msi-standard-user.ps1` and the release package), then the printed `runas` command in the user's window, then staged `std-account-remove` |
| MSI-T10, T11 | in Windows Sandbox, a standard account of the Sandbox plants each fixture (C:\ProgramData\Perfy pre-created; a file in it held open without and with `FILE_SHARE_DELETE`; a junction; a hard link in `data\`; a planted `config.toml`; a re-creation loop), then the package is installed and uninstalled | staged `sandbox-feature-enable` once (a restart follows), then `scripts/dev/sandbox-msi-tests.ps1` writes the `.wsb` and the user or an agent opens it (no elevation: `WindowsSandbox.exe <file>.wsb`; `-Cases` runs a subset); `scripts/dev/sandbox-cases.ps1` runs inside |
| MSI-T13 | in the same Sandbox: after an install, a junction planted in `data\` to a canary folder, in a second case the root re-owned by a standard account, and in a third (`T13-purge-quarantine`, R475-F2) the service stopped, the tree renamed `Perfy.quarantine-<UTC>-<hex>` and a quarantine-named folder made by the standard account; each uninstalled with `PERFY_PURGE=1`, the canary checked; a product left installed by a removal that failed is recorded and uninstalled without the purge | as above |
| MSI-T17 | in the same Sandbox (item 207): an older package installed, its agent run by the upgrading account (`T17b`: by the standard account), a full-UI upgrade to the package with Close and continue in the Restart Manager dialog; no agent of the older version left, the window's `--replace` start runs (section 2) | as above, with `sandbox-msi-tests.ps1 -UpgradeFrom <older .msi>` (without it the case is recorded as skipped); about 5 minutes more |

Order for the DEC-148 batch: (1) MSI-T12 uninstall and the reinstall of the release package (data kept); (2)
`std-account-create`, the user's `runas` (about 5 minutes), `std-account-remove`; (3) `sandbox-feature-enable`, a
restart when it asks for one, `sandbox-msi-tests.ps1` with the release package (no runtime installer: the package carries the VC runtime,
DEC-186, and the Sandbox has none), the `.wsb` opened by the user or an agent (about 15 minutes). The run comes before any paid or remote session with the same package.

The temporary account:

- Its password is shown once in the elevated window, after the transcript stopped; no file, transcript or result JSON
  holds it, and it is shown only when the membership, expiry and package-hash checks passed. A failed check deletes the
  case folder and the account again before the step stops (`std-rollback`); the result names `std-account-remove` only
  when that did not complete. Type the password at the `runas` prompt rather than pasting it (clipboard history), and
  close the elevated window after use. The account expires one day ahead.
- `std-account-remove` deletes the account, ends its processes and removes its profile first; only once the account,
  its processes, its profile and its Users membership all read back gone does it copy `results\` (plain files owned
  by the account only, at most 64 MiB per case folder; a file past that is named in the result and not copied) and
  delete the case folder. A case folder whose account, processes or profile are still there is kept and reported
  (`std-folder-kept`): close every window of the account (the `runas` window), then run `std-account-remove` again.
  A test account that no case folder names loses its processes and profile first and is deleted last. The step
  processes only the case folders this tool created (owned by Administrators with the protected DACL); any other
  `PerfyStd-*` folder is reported and left untouched.

`sandbox-feature-enable` records the state of the Windows Sandbox optional feature before it changes anything
(`sandbox.before` in its result) and the command that restores that state (`sandbox.undo`, BC-2620), and leaves the
feature enabled. When the step enabled the feature, it prints that command: after the tests, run it in an elevated
window (`dism /Online /Disable-Feature /FeatureName:Containers-DisposableClientVM /Quiet /NoRestart`), then restart.
When the feature was enabled before the step, the step changes nothing, records no command and says that the feature
stays enabled. The step runs `dism` with `/LimitAccess`, so it makes no Windows Update request; if the feature payload
is not present locally, the step reports a non-zero `dism` exit and the feature can be added from local media.

Not covered: MSI-T6 with the source deleted is covered by `T6-repair-by-product-code` (1603, error 1706), and
with the source re-created and modified by `T6-recreated-source`; the latter is skipped (not run) when the registered
source still exists, because that folder is the admin-only staging folder of the install, which a standard user cannot
change until the 7-day cleanup removes it. The Sandbox cases of section 8 run both. MSI-T9 `TRANSFORMS` and `PATCH`
(Perfy ships neither); MSI-T2b with its prompt; MSI-T16 (the user's manual check).

## 8. Installer cases run in Windows Sandbox (item 727)

`scripts/dev/sandbox-installer-cases.ps1` holds the cases below. `scripts/dev/sandbox-cases.ps1` loads it inside the
Sandbox and runs each selected case from a clean PC. `scripts/dev/sandbox-probe.ps1` does what another account does: it
reads a token, opens the pipes, takes their names, or tries to join them. To prepare a run, in a window that is not
elevated:

```
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\sandbox-msi-tests.ps1 -Package <perfy.msi>
    -UpgradeFrom <older perfy.msi> -FailingPackage <perfy-...-test-injected-failure.msi> -Cases <names>
```

Then open the `.wsb` file that it names. Each case writes `<case>.json`: every check with what was expected, what was
observed and whether both agree, and `failed`, the names of the checks that do not. Without `-UpgradeFrom` or
`-FailingPackage`, a case that needs it is recorded as skipped. The eight cases of item 727 take about 17 minutes.

Before and after each attempt that must change nothing, a case reads the state of the PC and lists every difference:
the product, its version and its features; each service's configuration, permissions and status; the members of
Administrators, Performance Monitor Users and Performance Log Users; every value of `HKLM\SOFTWARE\Perfy`; the program
files (SHA-256 and permissions); the shortcut; the names and permissions in `C:\ProgramData\Perfy`, the content of
`config.toml` and the identity of the database file; and `Get-PerfyMachineState`. For the recorded data, one minute is
exported before and after, and the two files are compared.

A Sandbox starts with User Account Control off, and a PC has it on. Windows Installer answers a standard account
differently in the two states, so the cases that act as one ran in both. For the second, the same scripts ran after it
had been switched on and the Sandbox had restarted.

Recorded runs of 2027-01-01: package 0.4.1 built from a clean commit (sha256 5ABA764C), its failing variant (E200AA8A),
and 0.3.485 as the older package. All eight cases with User Account Control off; T2, T6 to T9 and T15 with it on.

| Case | Expected | Observed |
|---|---|---|
| MSI-T2, `T2-installs-that-fail-closed` | every install is refused and nothing changes | 1603 and no difference for each: by the administrator without `READER_SID` ("READER_SID is required on first install") and with `ADDLOCAL=FrameTiming` (SG2R-F13: `PerfyConfigure` finds no service and fails); by the standard account with `READER_SID`, without it, and per user ("Perfy must be installed by an administrator"). The same with User Account Control on |
| MSI-T3, `T3-failed-install` | on a clean PC: exit 1603 after `PerfyConfigure` ran, and nothing left | as expected, no difference |
| MSI-T3, `T3-failed-upgrade` | over 0.3.485: exit 1603, then 0.3.485 as it was, running and recording; then the upgrade to the working package succeeds | **differs**: exit 1603 and 0.3.485 is back with its files, features, groups, settings and data, but its service does not start (below). The upgrade that follows succeeds, the service runs and records, and the minute recorded before both upgrades is exported as the same file |
| MSI-T5, `T5-older-package` | 0.3.485 over 0.4.1 is refused, nothing changes | 1603, "A newer version of Perfy is already installed.", no difference, the recorded minute kept. Each version's `perfy.exe` refuses the other version's service by name ("this program and the service are different versions") |
| MSI-T6 to T9, `T6-T9-standard-user`, User Account Control off | the standard account changes nothing | no difference after the 15 runs: repairs, the property injection, `/x`, `REMOVE` and `ADDLOCAL` end with 1603 (`PerfyRefuseStandardUserChange`, or `PerfyRefuseCoreRemoval` for the service); the per-user install 1625; `FILEADDLOCAL` exits 0 and changes nothing |
| the same, User Account Control on | the standard account changes nothing; a repair works | no difference after the 15 runs: repairs by product code and from the package exit 0, and so does T7's, with `READER_SID`, `INSTALLFOLDER` and `TARGETDIR` ignored ("Ignoring disallowed property"); `/x` and the changes with `PERFY_RECONFIGURE=1` end with the engine's error 1730 (1603), the others with the package's refusals; with the source deleted the repair ends with 1603 (error 1706), with a modified source in its place too ("SECREPAIR: Hash mismatch") |
| MSI-T8, T9 by the administrator (same case) | the service alone cannot be removed; a feature changes only with `PERFY_RECONFIGURE=1` | `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker`: 1603, `PerfyRefuseCoreRemoval`; `REMOVE=FrameTiming`: 1603, `PerfyRefuseUnreconfiguredChange`; no difference. With `PERFY_RECONFIGURE=1`, Frame timing is removed and added again, with its membership of Performance Log Users, and the service runs |
| MSI-T15, `T15-processes-and-windows` | the installer starts only its own servers; windows only in an install with dialogs | a process trace around an install with dialogs, a standard account's repair, an uninstall and a quiet upgrade: the installer's only child is `msiexec.exe` (the server of its custom actions); windows only in the first (its own setup pages). The same with User Account Control on, where the repair also starts the service again (TM-56) |
| SG2-11, SG2-16, SG2-43, SG2-48 to SG2-51, `SG2-installed-service` | the installed service is as designed | the custom actions' library runs from `C:\Windows\Installer\MSI<n>.tmp`; the token is `NT SERVICE\Perfy` at high integrity, with SeChangeNotifyPrivilege only, in Performance Monitor Users and Performance Log Users and not in Administrators; the mitigations are on; 8 sources read, and the other 13 name what is absent (a device that the Sandbox has not, or the agent before its start); no Perflib event; a copy of the program in `C:\PerfyCopy` is refused with service exit code 3, and the installed one starts again |
| SG2-F11 (item 726), the same case | the reader's programs open both pipes, its low-integrity programs neither | the agent and the `perfy.exe` client connect; 0 (opened) for the reader at its own level, 5 (denied) for a low-integrity copy of its token, to read, with no access right and as Perfy's clients, on both pipes. The pipes of 0.3.485 opened for the first two |
| SG2-02, SG2-F08, `SG2-pipe-squatters` | Perfy's programs give a squatter nothing and do not run on its pipe | another standard account, then LOCAL SERVICE with SeImpersonatePrivilege, took both names while the service was stopped: the service stops and its event names the holder; `perfy.exe` and the agent refuse it ("nothing was sent"); it received 8 and 6 connections, 0 bytes, and could act as none of them (level 1, identification), while a control client without that limit gave LOCAL SERVICE level 2. With the service running, more than 2400 attempts of each account to add an instance failed (error 5), and all 88 clients were served |
| the window, the same case with `-VirtualGpu` | the window connects to the installed service | it opens, shows "Service running" and live values, and holds a second instance of the service's pipe (screenshot). Without the virtual GPU, the window shows its message about OpenGL 2, as designed |

Recorded runs of 2027-01-01 with items 732, 733 and 735: package 0.4.17, built from the clean commit of item 733
(sha256 2E1DF2A0); 0.4.900, the same files with another version (5D3E8AE1), and its failing variant (E5159733), for an
upgrade between two versions that both have the fix; and 0.3.485. "Time" counts from the start of the InstallFinalize
that fails to the end of the run, so it holds the failed step and the whole rollback.

| Case | Expected | Observed |
|---|---|---|
| MSI-T3, `T3-failed-upgrade`, 0.3.485 to 0.4.900, both services installed | exit 1603 after 0.3.485 was removed, then 0.3.485 as it was, both services running and recording | as expected with User Account Control off and on: no difference in any setting of either service, files, features, groups, settings or data. Time 7 s in both (247 s for the rollback before item 732). A repair afterwards changes nothing; the upgrade to 0.4.17 then succeeds, the service records, and the minute recorded before all of it is exported as the same file |
| the same, 0.4.17 to 0.4.900 | the same between two versions with the fix | as expected, off and on. Time 7 s and 8 s |
| MSI-T3, `T3-failed-removal`, both services installed | a removal that fails at its last action (an open file keeps the recorded data from being moved), then a removal of the hardware sensors service alone that fails: each leaves Perfy as it was, both services running and recording | as expected, no difference; time 5 s and 3 s. Both removals succeed once the cause is gone |
| MSI-T3, `T3-failed-install` | on a clean PC: exit 1603 and nothing left | as expected |
| MSI-T17, `T17-upgrade-closes-agent`, User Account Control on | one dialog of the Restart Manager, the agent of 0.3.485 closed, exit 0 | as expected. The Restart Manager then started the new agent, so the later start with `--replace` left that one alone (it closes only a supervisor that has run for 30 s) |
| MSI-T17b, off | as MSI-T17, with the agent of another account | as expected: one dialog, exit 0, no agent of 0.3.485 left |
| MSI-T25, off | a standard account changes nothing | as expected: every attempt refused, nothing changed. **Not measured with User Account Control on**: the attempt `first-install-other-ui-reader` shows Windows' request for an administrator, and the request was answered during the run, so the case's result counts neither as a pass nor as a failure. That request needs no answer: the case ends it after 300 s. Measured in that state with the released package (below) |
| MSI-T29, off and on | every upgrade and removal exit 0, the service running between them | as expected, from 0.3.485 to 0.4.17 and from 0.4.17 to 0.4.900: an administrator, the same with `ADDLOCAL`, SYSTEM and, with User Account Control on, an administrator without elevation, whose request the policy of the Sandbox grants without a dialog |
| MSI-T22, `T22-maintenance-page`, off and on | the page's Repair, Change components and Remove Perfy do what they say; a standard account's page offers nothing where User Account Control is off | as expected. Repair brings a deleted `perfy.exe` back; Change components removes Frame timing; Remove Perfy removes the product and keeps the data; with the data box, and the hardware sensors service installed, it deletes the data too. A standard account's page: no choice enabled with User Account Control off, every choice with it on (opened and cancelled only); no text clipped. The buttons are pressed in a setup that an elevated administrator started, so no request appears. Off, a program which that account starts with "Run as administrator" starts without a question and without administrator rights |
| the same with 0.3.485, off | the case finds the defects of 733 and 735 | Remove Perfy ends with exit code 1603 ("Perfy's core feature cannot be removed on its own; uninstall Perfy instead.") and nothing is removed, with and without the data box; Repair is enabled for the standard account, whose repair the package refuses |

The first package of item 732 could not be installed on a clean PC: Windows Installer ended the run with error 2613,
because InstallExecute ran in upgrades only (R732-F5 in the
[review](../security/audits/R732-review-2027-01-01.md)). The package's checks and the truth table had passed; the
first installs of `T3-failed-removal` and MSI-T25 showed it.

The released package, 0.4.24 (commit b96d67a2), ran on 2027-01-01 with User Account Control on, over 0.3.485 where a case
upgrades: `T10-baseline`, `T17-upgrade-closes-agent`, `T22-maintenance-page`, `T25-standard-user-maintenance` and
`T29-upgrade-by-account`, all as expected. In T25, the 22 attempts of the standard account changed nothing; the request for an
administrator of `first-install-other-ui-reader` stayed unanswered, and the case ended it after 300 s.

What the runs do not show: the elevation prompt itself (MSI-T2b "declined" and the prompt that a standard account gets),
because the cases run silently or as an administrator; and the readings of the hardware sensors service, which needs
hardware that a Sandbox has not (the service itself runs there).

### 8.1 After a failed upgrade, the earlier version's service does not start (fixed by item 732)

Case `T3-failed-upgrade`, three checks, with the packages of item 727. The upgrade removes the earlier version first,
inside the same transaction. When it fails, Windows Installer puts that version back, but it creates the service again from its basic record: the required
privileges, the service SID type, the preshutdown time and the failure actions are missing. The service's token then
holds more privileges than SeChangeNotifyPrivilege, so the service refuses to start (service exit code 2, event 7024).
The rollback waits about 4 minutes for that start, then ends.

The state after it: the earlier version is installed, its settings and its recorded data are intact, and nothing is
recorded until somebody acts. A repair by an administrator starts the service; it does not give back the failure
actions, so Windows will not restart the service after a crash. A later upgrade that succeeds gives back everything.

The refusal is the designed answer to a service with too many privileges (TM-33), so this is a loss of availability,
not of protection. A removal that is rolled back creates the service again in the same way.

Item 732 gives the settings back in the rollback (`PerfyServicesRollback`, [architecture.md](../design/architecture.md)
§7.6). The new package does it, so an upgrade from 0.3.485 or older is protected too. A failed upgrade to 0.3.485 or
older still ends as described above. `T3-failed-upgrade` now installs the older version with both services, and
`T3-failed-removal` covers a removal that fails at its end and one of the hardware sensors service alone; both measure
the time of the rollback. Both pass with a package of item 732 (the second table of section 8).
