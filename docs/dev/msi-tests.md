# MSI-T1 to MSI-T16: test plan for the staged installer runs (M3b.7)

How each installer test of [architecture.md §7.8](../design/architecture.md#78-table-lint-and-installer-tests) and
the SG2 checklist (SG2-42 to SG2-56) is run, what is scripted already and what each case still needs. All elevated
cases use the staged admin flow (AGENTS.md section 6); non-elevated cases run in the user's own session.

Status: plan, 2026-10-04 (track F3; M4b.9 added the upgrade with the Broker feature; M3b.20 added MSI-T16,
DEC-115). Scripted: MSI-T1, MSI-T4 (with the Broker feature), MSI-T12, MSI-T13 (staged steps), the MSI-T3 package
variant; the other cases are plan lines.

## 1. Tools that exist

| Tool | Use |
|---|---|
| `scripts/admin/steps/msi-install.ps1` | staged install: SG2-39 policy re-read, msiexec `/i` with `READER_SID` and `ADDLOCAL=Core,FrameTiming`, pre/post machine state, post-install checks (§7.10 "Staged install steps") |
| `scripts/admin/steps/msi-upgrade.ps1` (M4b.9) | staged major upgrade of the one installed product with `ADDLOCAL=Core,FrameTiming,Broker` and `RMSDK_DIR="C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"` (the one folder `PerfyBrokerOn` accepts); preconditions: one installed product, the SDK's `Device.dll` and `Platform.dll` in that folder, a lint record with `broker_features: rmsdk`; post-upgrade checks of both services and the MSI-T4 checks (below) |
| `scripts/admin/steps/msi-upgrade-pawnio.ps1` (M9.14, after SG5) | `msi-upgrade` with `PAWNIO_DIR="C:\Program Files\PawnIO"` (the one folder `PerfyBrokerOn` accepts for it); extra precondition `PawnIOLib.dll` in that folder; `PawnioDir` checked after the upgrade. A `PawnioDisabled` (or `RmsdkDisabled`) set before the step is a prior state with its own passed step `prior-<mark>`: while it stays set, its helper check records the state instead of judging it (and fails if a helper of that source is reported Running or listed, after the evidence wait or again at the end of the checks, ADM-SR-02, ADM-SR-08), `machine-state` does not count it and no PawnIO helper process is expected; `pawnio-reenable` clears it (UPGRADE-PRIOR-OFF). Both upgrade steps refuse to start (precondition, exit code 2) while the running broker's error events show a safety stop it could not write (a `could not be persisted` event since its start while its mark is not in `HKLM\SOFTWARE\Perfy`, or a read that reaches the cap of 200 events; ADM-SR-01, ADM-SR-07: events never clear a hold): the broker restart would end it. `pawnio-reenable` clears nothing in that state (step `unwritten-hold`). Both upgrade steps check the PawnIO modules in `C:\Program Files\Perfy\pawnio\` against the pins |
| `scripts/admin/steps/msi-uninstall.ps1`, `msi-uninstall-purge.ps1` | staged uninstall of the one installed product, without and with `PERFY_PURGE=1`, removal checks |
| `scripts/admin/reader-sid.ps1` | the reader SID from the user's non-elevated session |
| `Get-PerfyMachineState` (PerfyAdmin) | filtered pre/post snapshot: Perfy* services, service SID in 544/558/559, `HKLM\SOFTWARE\Perfy`, Run value, both event sources, install folder, `C:\ProgramData\Perfy*`, products of the UpgradeCode; since SG6D-F06 also the staging folders, the IFEO (Exploit protection) keys of Perfy's images, the `Perfy.` pipes, `Perfy_PM`, the ARP entries, the products' cached packages and which cached packages read before are still on disk |
| `cargo xtask msi --test-variant` | the test-only injected-failure package `target\msi\test\perfy-<v>-x64-test-injected-failure.msi`; the lint refuses it by its markers (SG2-42), no lint record is written |

## 2. Cases

| Case | Run as | How | Scripted | Still needed |
|---|---|---|---|---|
| MSI-T1 install | staged | `msi-install` step; checks SG2-43, SG2-49 to SG2-51 in the result JSON; the verbose log shows the DLL under `C:\Windows\Installer\MSI*.tmp` (Binary table) | yes | read the log line for the DLL location by hand (SG2-43) |
| MSI-T2 installs that must fail closed | staged and user session | (a) staged install without `READER_SID`: a variant of the install step with the property left out; (b) `msiexec /i` started from the user's non-elevated window (UAC prompt declined, then accepted: the package's `Privileged` launch condition); (c) a standard account with `ALLUSERS=""` and `MSIINSTALLPERUSER=1` | no | (a) a step parameter set; (b) manual, one line per run; (c) a standard account on this machine (user decision) |
| MSI-T3 injected failure | staged | the test-only variant over a clean machine, then over an installed product: exit 1603, pre-state equals post-state (`Get-PerfyMachineState`) | variant only | a staged step that accepts the variant explicitly (stage refuses it today, by design: no lint record); C2-F01 is fixed (rollback leaves no `Setup` key) |
| MSI-T4 major upgrade | staged | `msi-upgrade` with a newer build over the installed one (M4b.9, with the Broker feature): one product before and one after with the package's ProductCode; ReaderSid, the 558 and 559 memberships and every name in `C:\ProgramData\Perfy\data` kept, except the FZ-6 rename (`perfy.v0.db` and its `-wal`, `-shm` and `-journal` may become `perfy.db` when `perfy.db` did not exist before); the verbose log shows `PerfyConfigure`, `PerfyFrameTimingOn`, `PerfyBrokerOn` and `PerfyCommit` run and `PerfyUnconfigure`, `PerfyUnconfigureRollback` and `PerfyPurge` skipped by their conditions; both services as designed (registry configuration, raw `sc.exe` queries, service DACLs), `PerfyBroker` running as LocalSystem and accepting exactly stop, shutdown, preshutdown and power events, its mitigations (and the rmsdk helper's if it runs) per the matrix, the collector connected to `Perfy.Broker.v1` (2 or more pipe instances within 90 s), no `RmsdkDisabled`, `RmsdkDir` the pinned folder, the `PerfyBroker` event source; the broker's events since the start are recorded, with a verified helper start holding SeChangeNotifyPrivilege only while the AMD driver runs (step `helper-running`) and an admitted collector (step `collector-admitted`, SG3B-F05) | yes (`msi-upgrade`) | the run itself after SG3b; an upgrade without Broker keeps using `msi-install` |
| MSI-T5 downgrade refused | staged | `msi-install` with an older build: exit 1603 with the downgrade message, state unchanged | partly | as T4 |
| MSI-T6 standard-user repair | standard user | `msiexec /fa {ProductCode} /qn` with the source present, deleted (1612) and modified; verbose log has no Perfy custom action; MsiInstaller event 11728; state unchanged | no | a standard account; a non-elevated script that runs the three variants and diffs `Get-PerfyMachineState` (read-only parts readable without elevation) |
| MSI-T7 property injection | standard user | maintenance with `READER_SID`, `PERFY_*`, `INSTALLFOLDER`, `TARGETDIR`: "Ignoring disallowed property" for each | no | as T6 |
| MSI-T8 standard-user uninstall | standard user | `msiexec /x {ProductCode} /qn` and `REMOVE=Core` refused; nothing removed. Admin (staged) `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker`: ended by `PerfyRefuseCoreRemoval` with its message, nothing changed (C1-F03) | no | as T6; a staged maintenance step for the admin cases |
| MSI-T9 feature, patch, transform (M4b.10: any maintenance run adding or removing FrameTiming or Broker without `PERFY_RECONFIGURE=1` is ended by `PerfyRefuseUnreconfiguredChange`, engine-evaluated) | standard user | `ADDLOCAL=ALL`, `ADDLOCAL=Broker`, `FILEADDLOCAL`, `REMOVE=Core`, `REMOVE=Core,FrameTiming,Broker`, `TRANSFORMS`, `PATCH`: nothing added or removed; admin `REMOVE=Core` and `REMOVE=FrameTiming PERFY_RECONFIGURE=1` (staged) for the engine states of C1-F03 and C1-F04 (FrameTiming now has the `FrameTimingMarker` component: after its removal the value is gone and 559 is removed) | no | as T6; a staged feature-change step |
| MSI-T10/T11 ProgramData planting | user session + staged | a non-elevated helper plants each fixture (pre-created folder with a held handle with and without `FILE_SHARE_DELETE`, a file held open inside, junction, hard link, planted `config.toml`, re-creation loop), then the staged install runs; expectations depend on the A-F01 / C2-F03 decision | no | the decision (accept under AR7 or change the design); the planting helper |
| MSI-T12 uninstall keeping data | staged | `msi-uninstall` step: removal checks of SG2-53 and SG6-06 (SG6D-F06: Exploit-protection entries, pipes, `Perfy_PM`, ARP entry, cached package, staging folders), data root kept | yes | the run on the release package (DEC-148) |
| MSI-T13 uninstall with purge | staged | `msi-uninstall-purge` step; before it, a junction planted in `data\` (target intact) and, in a second run, a tampered root (purge keeps it) | yes (step) | the planting of the two fixtures (helper of T10) |
| MSI-T14 upgrade with agent and UI running | staged + user session | T4 while `perfy-agent` and `perfy` run in the user session: both closed, nothing restarted elevated; the `msi-upgrade` step reads the agent once and never waits for it (DEC-121): it records whether Restart Manager restarted it (`agent.byRestartManager`, not judged), prints one line (restarted, or Now shows "Start Perfy agent"), and fails `agent-account` only on an installed agent of another account (BC-185, DEC-111); the frame-timing step checks `agent-connected` before its capture; the UI is not registered for a restart (DEC-111): the user reopens it | partly (the agent part; Restart Manager can restart only an old agent that carries BC-185, so an upgrade from 0.1.123 or earlier always asks the user) | the UI's clean close in the staged run |
| MSI-T15 process and window audit | staged | an ETW Microsoft-Windows-Kernel-Process trace around T1, T4, T6 and T12 | no | a trace step (logman or a staged tracer) |
| MSI-T16 repair without the double-clicked source (DEC-115, TM-84, AR12) | the user (double-click) + an elevated prompt or Apps & features | after a double-clicked upgrade from a scratch folder, delete the package from that folder, run a repair (`msiexec /fa {ProductCode}` from an elevated prompt, or Repair in Apps & features) and confirm it succeeds without prompting for the source: the evidence that the source folder is never needed (section 6, step 5) | no | the user's run, by hand (pending) |
| VC runtime refusal (SG2-F43) | none here | a machine without `vcruntime140.dll` 14.51.36247.0 or newer: the install stops at the launch condition | engine evaluation only (§7.10) | a machine or VM without the runtime; the runtime is not removed from this machine |

## 3. Order and duration of the first staged batch (M3b.7)

1. MSI-T1 (`msi-install`): about 2 minutes (msiexec about 30 s, the service settle wait 20 s, the checks).
2. Review of the result JSON and the verbose log (Claude), then V6 starts on the installed product.
3. MSI-T12 or MSI-T13 only when the install is to be removed again.

One staged bootstrap per step; each prints its own SHA-256 and expected duration.

## 4. The staged upgrade with the Broker feature (M4b.9, after SG3b)

1. `cargo xtask msi` at a clean commit with `PERFY_RMSDK_DIR` set (the broker is built with feature `rmsdk`), then
   `cargo xtask stage msi-upgrade --payload perfy-<version>-x64.msi=<sha256>` (the lint record travels with it).
2. The user pastes the bootstrap into an elevated `pwsh -NoProfile` window. Expected duration: about 15 s (DEC-121;
   msiexec about 5 s, the checks and `sc.exe` queries; the waits for the collector's `host: service started` record,
   up to 20 s, and for its connection to the broker, up to 90 s, end as soon as they hold).
3. Claude reads `results\msi-upgrade-<UTC>.json` and the verbose log `results\msi-upgrade.log`; a failed upgrade rolls
   back to the installed version (MajorUpgrade `afterInstallInitialize`), and so does a broker that fails to start
   (ServiceControl start with Wait).

## 5. Engine truth table (SG2-23; M4b.11)

`scripts/dev/msi-truth-table.ps1` evaluates the InstallExecuteSequence condition of every Perfy custom action with
the real engine: one non-installing `WindowsInstaller.Installer` `OpenPackage` session per process on a scratch copy,
the scenario's properties set, only `CostInitialize`, `FileCost` and `CostFinalize` run (and `FindRelatedProducts`
for the upgrade rows), then `Session.EvaluateCondition`. First installs use the new package with the machine state
ignored; the upgrade's new-product rows use it with the machine state (with an older Perfy present, `WIX_UPGRADE_DETECTED` is set); the maintenance and removal rows use a scratch copy of the installed product's cached
package with the machine state, so `Installed` and the installed feature states are this machine's, and evaluate the new package's conditions in that session. Rows marked
simulated replace `!Broker` and `&Broker` with properties holding the given states, so the result does not depend on
whether this machine has the Broker feature installed (BC-97). Each row states the actions that must run; any other value fails the run. The rollback
twins and setters carry their action's condition (lint), so they are not listed apart.

Covered since M3b.19 (CR-R11-F05, 2026-10-06): a major upgrade without `ADDLOCAL`, where Windows Installer migrates
the feature states of the installed product (`MigrateFeatureStates`; the DEC-114 double-click upgrade). The
interactive-upgrade rows run MigrateFeatureStates after the costing actions; for this machine's installed features it
runs for real, and the other FrameTiming and Broker combinations set the request states it would set (simulated
column). Until M3b.18 the script ran the costing actions and FindRelatedProducts only.

Run on 2026-10-06 for SG4-F08 and SG5-F14 (based on `6ed18dc`), package `perfy-0.1.129-x64.msi` SHA-256
`C11B39B72E420A7D0049960FC0A19258C8A63849387B6AACBFBBBA4937C7034D` (lint ok, `broker_features: rmsdk`) over
0.1.123: 27 scenarios as expected (1 = runs, 0 = does not, - = no such action in that package; feature
states installed->action: 2 absent, 3 local, 5 reinstall, -1 no action). The rows marked SG4-F08 and SG5-F14 are
major upgrades whose ADDLOCAL omits FrameTiming or Broker: PerfyFrameTimingOff and PerfyBrokerOff run for the new
product (before these fixes they required `PERFY_RECONFIGURE="1"` and an action state of 2, and the engine reports
-1 there, so they did not run). PerfyBrokerOff now runs on every new product without Broker, first installs
included, where it finds nothing to remove.

| Scenario | PerfyRefuseCoreRemoval | PerfyRefuseUnreconfiguredChange | SetPerfyConfigure | PerfyConfigure | PerfyFrameTimingOn | PerfyFrameTimingOff | SetPerfyBrokerOn | PerfyBrokerOn | PerfyBrokerOff | PerfyUnconfigure | PerfyPurge | PerfyCommit | Features (installed->action) | Simulated |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| first install, no ADDLOCAL | 0 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->-1 |  |
| first install, ADDLOCAL=Core,FrameTiming | 0 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->-1 |  |
| first install, ADDLOCAL=Core | 0 | 0 | 1 | 1 | 0 | 1 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->-1, Broker 2->-1 |  |
| first install, ADDLOCAL=Core,FrameTiming,Broker | 0 | 0 | 1 | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->3 |  |
| upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming,Broker | 0 | 0 | 1 | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->3 |  |
| upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming,Broker, PAWNIO_DIR | 0 | 0 | 1 | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->3 |  |
| upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming (SG5-F14) | 0 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->-1 |  |
| upgrade from the installed version: new product, ADDLOCAL=Core (SG4-F08, SG5-F14) | 0 | 0 | 1 | 1 | 0 | 1 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->-1, Broker 2->-1 |  |
| upgrade from the installed version: new product, ADDLOCAL=Core,Broker (SG4-F08) | 0 | 0 | 1 | 1 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->-1, Broker 2->3 |  |
| upgrade: removal of the installed version (its own conditions) | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->2, FrameTiming 3->2, Broker 3->2 |  |
| upgrade: removal of an installed version (these conditions) | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->2, FrameTiming 3->2, Broker 3->2 |  |
| upgrade: removal of an installed version with Broker (these conditions) | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->2, FrameTiming 3->2, Broker 3->2 | !Broker=3, &Broker=2 |
| repair, REINSTALL=ALL | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->5, FrameTiming 3->5, Broker 3->5 |  |
| repair, REINSTALL=ALL with PERFY_RECONFIGURE=1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->5, FrameTiming 3->5, Broker 3->5 |  |
| repair, REINSTALL=ALL with PERFY_RECONFIGURE=1, Broker installed | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->5, FrameTiming 3->5, Broker 3->5 | !Broker=3, &Broker=3 |
| maintenance without properties | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->-1, FrameTiming 3->-1, Broker 3->-1 |  |
| feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, Broker absent | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, PAWNIO_DIR, Broker absent | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| ADDLOCAL=Broker without PERFY_RECONFIGURE, Broker absent | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->-1, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |
| feature change: REMOVE=Broker, PERFY_RECONFIGURE=1, Broker installed | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 3->-1, FrameTiming 3->-1, Broker 3->2 | !Broker=3, &Broker=2 |
| REMOVE=Broker without PERFY_RECONFIGURE, Broker installed | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->-1, FrameTiming 3->-1, Broker 3->2 | !Broker=3, &Broker=2 |
| feature change: REMOVE=FrameTiming, PERFY_RECONFIGURE=1 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 1 | Core 3->-1, FrameTiming 3->2, Broker 3->-1 |  |
| REMOVE=FrameTiming without PERFY_RECONFIGURE | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->-1, FrameTiming 3->2, Broker 3->-1 |  |
| REMOVE=Core | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->2, FrameTiming 3->-1, Broker 3->-1 |  |
| REMOVE=Core,FrameTiming,Broker | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->2, FrameTiming 3->2, Broker 3->2 |  |
| real uninstall, REMOVE=ALL | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 1 | Core 3->2, FrameTiming 3->2, Broker 3->2 |  |
| real uninstall, REMOVE=ALL PERFY_PURGE=1, Broker installed | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 1 | 1 | Core 3->2, FrameTiming 3->2, Broker 3->2 | !Broker=3, &Broker=2 |

Run on 2026-10-06 for M3b.17 (BC-270, DEC-114) and M3b.19 on `perfy-0.1.137-x64.msi` over 0.1.123:
29, then 34 scenarios as expected, with a column for the guard `PerfyRefuseUserWritableSource` (it ended a
double-clicked upgrade opened outside `C:\Program Files\Perfy Setup\`). M3b.20 (DEC-115) removed that guard; the
rows below replace those runs.

Run on 2026-10-06 for M3b.20 (DEC-115: a double-clicked upgrade runs from any folder), package
`perfy-0.1.140-x64.msi` built from the worktree of track msiany before its commit (lint ok), over 0.1.134
(with Core, FrameTiming and Broker), non-elevated, in Windows PowerShell 5.1 and PowerShell 7 (identical output):
33 scenarios as expected. The 27 rows of the table above are unchanged; no custom action runs on the repair rows. The
script now fails when the package holds a guard (`PerfyRefuse*`) that it does not list, so a restored guard cannot
pass unseen.

Run on 2026-10-16 for SG4-F09 (SG6 preparation), non-elevated in PowerShell 7, on `perfy-0.1.361-x64.msi` over the
cached package of 0.1.361 (with Core, FrameTiming and Broker), with two new maintenance rows: a
feature change combined with `REINSTALL`. As built, both rows ran no Perfy action while the engine removed FrameTiming
(3->2) or added Broker (->3): the change would have happened without `PerfyFrameTimingOff` (559 kept) or
`PerfyBrokerOn` (no `RmsdkDir`, no read-back). With the refusal's condition changed to `Installed AND NOT
REMOVE~="ALL" AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND (...)` in a scratch copy of the package (the change
SG4-F09 makes in `installer/perfy.wxs`), both rows run `PerfyRefuseUnreconfiguredChange`, and every other maintenance
row of the table above is unchanged (no repair is refused). The upgrade rows were not judged in that run: its "new"
package was the installed version.

| Scenario | PerfyRefuseCoreRemoval | PerfyRefuseUnreconfiguredChange | SetPerfyConfigure | PerfyConfigure | PerfyFrameTimingOn | PerfyFrameTimingOff | SetPerfyBrokerOn | PerfyBrokerOn | PerfyBrokerOff | PerfyUnconfigure | PerfyPurge | PerfyCommit | Features (installed->action) | Simulated |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| REMOVE=FrameTiming REINSTALL=Core PERFY_RECONFIGURE=1 (SG4-F09) | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->5, FrameTiming 3->2, Broker 3->-1 |  |
| ADDLOCAL=Broker REINSTALL=Core PERFY_RECONFIGURE=1, Broker absent (SG4-F09) | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | Core 3->5, FrameTiming 3->-1, Broker 3->3 | !Broker=2, &Broker=3 |

The rows below run the order of a double-clicked package's InstallUISequence with no command-line property:
FindRelatedProducts, AppSearch, LaunchConditions, the costing actions and MigrateFeatureStates; every action returned 1
(success). The session opens the scratch copy in the script's work folder, a user-writable folder, and no guard ends
the upgrade. With no `ADDLOCAL`, MigrateFeatureStates (DEC-106 D3, M3b.19) gave the new product this machine's
installed Core, FrameTiming and Broker: Broker went from -1 (Level 1000, not selected; the row "first install, no
ADDLOCAL" above) to 3. The new product then runs FrameTimingOn or FrameTimingOff and BrokerOn or BrokerOff exactly as
the installed features say, which is the rule of the staged steps (FrameTiming kept as installed, DEC-106 D3; Broker
kept, SG3B-F15): an upgrade with Broker runs `SetPerfyBrokerOn` with empty `RMSDK_DIR` and `PAWNIO_DIR`, so
`PerfyBrokerOn` keeps the stored `RmsdkDir` and `PawnioDir` (architecture.md §7.3); an upgrade without FrameTiming
runs `PerfyFrameTimingOff` (no 559 membership). The combination rows set the request states MigrateFeatureStates
would set for another installed combination (simulated column). The contrast row sets `Preselected` as an `ADDLOCAL`
on a command line does (a property set in the session does not set it): the engine skipped MigrateFeatureStates (it
returned 0) and the installed Broker was not carried over, the reason the staged steps name every installed feature.

| Scenario | PerfyRefuseCoreRemoval | PerfyRefuseUnreconfiguredChange | SetPerfyConfigure | PerfyConfigure | PerfyFrameTimingOn | PerfyFrameTimingOff | SetPerfyBrokerOn | PerfyBrokerOn | PerfyBrokerOff | PerfyUnconfigure | PerfyPurge | PerfyCommit | Features (installed->action) | Simulated |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| interactive upgrade (double-click, no property) from a user-writable folder, 0.1.134: Core 3, FrameTiming 3, Broker 3 | 0 | 0 | 1 | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->3 |  |
| interactive upgrade from a user-writable folder, installed Core, FrameTiming installed, Broker absent | 0 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->2 | migrated FrameTiming=3, Broker=2 |
| interactive upgrade from a user-writable folder, installed Core, FrameTiming absent, Broker installed | 0 | 0 | 1 | 1 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->2, Broker 2->3 | migrated FrameTiming=2, Broker=3 |
| interactive upgrade from a user-writable folder, installed Core, FrameTiming absent, Broker absent | 0 | 0 | 1 | 1 | 0 | 1 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->2, Broker 2->2 | migrated FrameTiming=2, Broker=2 |
| interactive upgrade from a user-writable folder, installed Core, FrameTiming installed, Broker installed | 0 | 0 | 1 | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->3 | migrated FrameTiming=3, Broker=3 |
| staged-style upgrade, ADDLOCAL=Core,FrameTiming (Preselected), then MigrateFeatureStates, 0.1.134: Core 3, FrameTiming 3, Broker 3: Broker not migrated | 0 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | Core 2->3, FrameTiming 2->3, Broker 2->-1 | Preselected set |

Not covered without installing: in a full-UI run the client runs MigrateFeatureStates and passes the resulting feature
selection to the elevated execute sequence, which does not run it again (Microsoft,
[MigrateFeatureStates Action](https://learn.microsoft.com/en-us/windows/win32/msi/migratefeaturestates-action)). The
manual double-click upgrade of section 6 (step 4) checks the installed features afterwards.

## 6. Setup dialog (DEC-79, DEC-114; M3b.16)

The dialogs of [architecture.md §7.1](../design/architecture.md#71-package) "User interface" are checked without
installing anything:

- The lint rule `ui` and its mutation test `the_setup_dialogs_open_only_the_fixed_page_and_change_nothing`
  (`crates/perfy-broker/src/msi_lint/rules.rs`).
- `scripts/dev/msi-sdk-dialog.ps1 -Package <msi> -Work <scratch> -Out <json>`: one non-installing `OpenPackage`
  session per scenario at UI level none; AppSearch, FindRelatedProducts and the costing actions run; then
  `Session.EvaluateCondition` on the SDK dialog's InstallUISequence condition and on every ControlCondition row of the
  dialog, read from the package. The machine row keeps this machine's search results and compares them with
  `Test-Path` on `Platform.dll` and `Device.dll`; the other rows override the properties. Every dialog action must also
  return NoAction (0) at UI level none, the level of `/qn`.

Run on 2026-10-06 on `perfy-0.1.136-x64.msi` (lint ok, built from the worktree of track msiui before its commit), in
Windows PowerShell 5.1 and PowerShell 7: 7 scenarios as expected; AppSearch found both SDK files on this machine;
`MsiRunningElevated` is empty in the non-elevated session; every dialog returned NoAction at UI level none. The
engine truth table of section 5 on the same package over 0.1.123: 27 scenarios as expected (the
execute sequence is unchanged).

Run on 2026-10-06 for M3b.18 (DEC-114) on `perfy-0.1.137-x64.msi`: 11 scenarios as expected, with Install enabled
for an upgrade only when `OriginalDatabase` lay in `C:\Program Files\Perfy Setup\` and a third text, UpgradeMove,
saying where to copy the package. M3b.20 (DEC-115) removed both; the rows below replace that run.

Run on 2026-10-06 for M3b.20 (DEC-115: Install enabled for a double-clicked upgrade from any folder), on
`perfy-0.1.140-x64.msi` built from the worktree of track msiany before its commit (lint ok), non-elevated, in Windows
PowerShell 5.1 and PowerShell 7 (identical output): 11 scenarios as expected; every dialog returned NoAction at UI
level none. The second row is this machine with no property (FindRelatedProducts sets
`WIX_UPGRADE_DETECTED`): "Install upgrades the installed Perfy ..." with Install enabled. The row with
"C:\ProgramData\Perfy Setup\" sets `OriginalDatabase` to a package path in that user-writable folder: it changes
nothing. The engine truth table of section 5 on the same package: 33 scenarios as expected.

| Scenario | dialog | SdkFound | SdkMissing | Download | DownloadAddress | NoReader | UpgradeHere | Install |
|---|---|---|---|---|---|---|---|---|
| this machine, READER_SID given (SDK files present: True) | shown | shown | hidden | hidden | hidden | hidden | hidden | enabled |
| this machine, double-clicked from a scratch folder (Perfy installed: True) | shown | shown | hidden | hidden | hidden | hidden | shown | enabled |
| first install, SDK missing, no READER_SID | shown | hidden | shown | shown | shown | shown | hidden | disabled |
| first install, SDK missing, READER_SID given | shown | hidden | shown | shown | shown | hidden | hidden | enabled |
| first install, SDK missing, elevated user interface | shown | hidden | shown | hidden | shown | hidden | hidden | enabled |
| first install, SDK present, no READER_SID | shown | shown | hidden | hidden | hidden | shown | hidden | disabled |
| major upgrade without READER_SID (double-click) from a user folder, only Platform.dll found | shown | hidden | shown | shown | shown | hidden | shown | enabled |
| major upgrade without READER_SID (double-click) from a user folder, SDK present | shown | shown | hidden | hidden | hidden | hidden | shown | enabled |
| major upgrade without READER_SID (double-click), OriginalDatabase in C:\ProgramData\Perfy Setup\ (user-writable) | shown | hidden | shown | shown | shown | hidden | shown | enabled |
| major upgrade with READER_SID (a full-UI command line) from a user folder | shown | hidden | shown | shown | shown | hidden | hidden | enabled |
| maintenance run (Installed set): no SDK dialog | hidden | hidden | shown | shown | shown | hidden | hidden | enabled |

The M3b.16 run (7 scenarios, `perfy-0.1.136-x64.msi`) had Install enabled only with `READER_SID`.

Not covered by the engine check, so checked by hand once (pending): the dialog as drawn, the link opening the browser
as the user, and Cancel. Steps, in a normal (non-elevated) session, about 3 minutes:

1. Copy `target\msi\perfy-<version>-x64.msi` to a scratch folder and double-click the copy. Expected: no UAC prompt;
   the "Perfy setup" window with the title "AMD CPU sensors (optional)", "Ryzen Master Monitoring SDK: found in the
   one folder Perfy accepts:" and `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` (with the SDK present), no
   link, the line "Install upgrades the installed Perfy ..." with Install enabled (with Perfy present; "This dialog only shows the SDK state ..." with Install greyed out on a machine without Perfy).
2. Click Cancel. Expected: "Perfy setup was cancelled" and "Nothing was changed on this computer"; click Finish. No
   UAC prompt appeared, and Apps and features still lists the installed Perfy version only.
3. The "not found" state with the link, without removing the SDK: in a non-elevated `pwsh -NoProfile` window, open
   the copy in a non-installing session with the detection cleared, then click the link:

   ```
   $i = New-Object -ComObject WindowsInstaller.Installer; $i.UILevel = 5
   $s = $i.OpenPackage('<scratch folder>\perfy-<version>-x64.msi', 1)
   'AppSearch','FindRelatedProducts','CostInitialize','FileCost','CostFinalize' | ForEach-Object { [void]$s.DoAction($_) }
   $s.Property('PERFY_RMSDK_PLATFORM') = ''; $s.DoAction('PerfySdkDlg')
   ```

   Expected: "not found in the one folder Perfy accepts, so the AMD CPU sensors will be unavailable:", the link
   "Download page: open AMD's Ryzen Master Monitoring SDK page in your browser" and the address below it. Clicking the
   link opens `https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html` in the default browser, as your own
   account. Click Cancel; nothing is installed in this session.

4. The double-click upgrade (DEC-114, DEC-115, pending; it installs, so the user runs it, about 5 minutes): follow
   [../install.md](../install.md) §5.2 with a newer package in a scratch folder. Expected: the dialog shows "Install
   upgrades the installed Perfy ...", Install is enabled, the Windows prompt asks for approval, and Perfy setup
   completed. Then, in a non-elevated window: one product of the UpgradeCode with the new version, its features as
   before (`(New-Object -ComObject WindowsInstaller.Installer).FeatureState('<ProductCode>', 'Broker')` and the same
   for Core and FrameTiming: 3), `ProductInfo('<ProductCode>', 'LastUsedSource')` naming the scratch folder, and
   `HKLM\SOFTWARE\Perfy` values `ReaderSid`, `RmsdkDir` and `PawnioDir` as before.
   R13-F01 and R13-F02 (pending, same run): start the upgrade with the agent and the Perfy window running, from a
   normal (non-elevated) window with `msiexec /i "<scratch folder>\perfy-<version>-x64.msi" /l*vx "<scratch
   folder>\upgrade.log"` (the same full user interface as a double-click, with a verbose log). Record:
   - what the FilesInUse dialog lists (expected: the Perfy window; the agent, which has only a hidden window,
     probably not), and what Ignore or Retry does;
   - from `upgrade.log`: whether a reboot is requested (`ReplacedInUseFiles`, `MsiSystemRebootPending`, a
     `ScheduleReboot` line or "files in use" messages naming `perfy-agent.exe`), and the "Switching to server" line
     with the feature states it passes (R13-F02);
   - the version of the agent that runs afterwards, in a normal window:
     `Get-Process perfy-agent | ForEach-Object { $_.MainModule.FileVersion }` (expected: the old version until a
     sign-out and sign-in or a restart, R13-F01 *(unverified)*);
   - after a sign-out and sign-in: the new version, and Perfy > Sensors shows an agent serving the session (or
     "No agent in this session" with **Start Perfy agent**, which starts it).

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

## 7. Standard-user and Windows Sandbox cases (SG6D-F07, DEC-148 items 2 and 4)

Written for SG6 on 2026-10-16; nothing has run yet. Each staged step uses the staged admin flow (AGENTS.md section
6) and has `-WhatIf` behaviour tests in both shells; the case scripts run non-elevated or inside the Sandbox.

| Case | How | Script |
|---|---|---|
| MSI-T2c, T6 to T9 | the temporary standard account `perfytest<8 hex>` (Users only) runs the cases against the installed product: per-user install (T2c), repair by ProductCode and from the package (T6), repair with the source re-created and modified when the registered source folder is gone (T6, architecture.md 689-690; skipped when the admin-only source still exists), repair with `READER_SID`, `PERFY_RECONFIGURE`, `PERFY_PURGE`, `INSTALLFOLDER` and `TARGETDIR` (T7), `/x` and `REMOVE=Core` (T8), `ADDLOCAL=ALL`, `ADDLOCAL=Broker`, `FILEADDLOCAL`, `REMOVE=Core,FrameTiming,Broker` (T9); each with a verbose log, the feature states, Perfy* services and install folder read before and after. The run stops at the first case that changes the installed product and names the recovery (reinstall the release package through the staged flow) | staged `std-account-create` (payload `scripts/dev/msi-standard-user.ps1` and the release package), then the printed `runas` command in the user's window, then staged `std-account-remove` |
| MSI-T10, T11 | in Windows Sandbox, a standard account of the Sandbox plants each fixture (C:\ProgramData\Perfy pre-created; a file in it held open without and with `FILE_SHARE_DELETE`; a junction; a hard link in `data\`; a planted `config.toml`; a re-creation loop), then the package is installed and uninstalled | staged `sandbox-feature-enable` once (a restart follows), then `scripts/dev/sandbox-msi-tests.ps1` writes the `.wsb` and the user opens it; `scripts/dev/sandbox-cases.ps1` runs inside |
| MSI-T13 | in the same Sandbox: after an install, a junction planted in `data\` to a canary folder, and in a second case the root re-owned by a standard account; each uninstalled with `PERFY_PURGE=1`, the canary checked | as above |

Order for the DEC-148 batch: (1) MSI-T12 uninstall and the reinstall of the release package (data kept); (2)
`std-account-create`, the user's `runas` (about 5 minutes), `std-account-remove`; (3) `sandbox-feature-enable`, a
restart when it asks for one, `sandbox-msi-tests.ps1` with the release package and `vc_redist.x64.exe` (the
package's launch condition needs the runtime; a Sandbox has none), the user opens the `.wsb` (about 15 minutes).
The temporary account's password is shown once in the elevated window, after the transcript stopped; no file,
transcript or result JSON holds it (it is written straight to the console, never passed to a function), and it is
shown only when the membership, expiry and package-hash checks passed; a check that fails deletes the case folder and
the account again before the step stops (`std-rollback`), and the result names `std-account-remove` only when that
did not complete. Type it at the `runas` prompt rather than pasting it (clipboard history), and close the elevated
window after use. The account expires one day ahead.
`std-account-remove` deletes the account, ends its processes and removes its profile first; only once the account, its
processes, its profile and its Users membership all read back gone does it copy `results\` (plain files owned by the
account only, at most 64 MiB per case folder; a file past that is named in the result and not copied) and delete the
case folder. A case folder whose account, processes or profile are still there is kept and reported
(`std-folder-kept`): close every window of the account (the `runas` window), then run `std-account-remove` again.
A test account that no case folder names loses its processes and profile first and is deleted last, so it stays the
record of its SID until they are gone. `std-account-remove` processes only the case folders this tool created (owned
by Administrators with the protected DACL, with or without their `results\`); any other `PerfyStd-*` folder is
reported and left untouched.

`sandbox-feature-enable` records the state of the Windows Sandbox optional feature before it changes anything
(`sandbox.before` in its result) and the command that restores that state (`sandbox.undo`, BC-2620), and leaves the
feature enabled. When the step enabled the feature, it prints that command: after the tests, run it in an elevated
window (`dism /Online /Disable-Feature /FeatureName:Containers-DisposableClientVM /Quiet /NoRestart`), then restart.
When the feature was enabled before the step, the step changes nothing, records no command and says that the feature
stays enabled. The step runs `dism` with `/LimitAccess`, so it makes no Windows Update request; if the feature payload
is not present locally, the step reports a non-zero `dism` exit and the feature can be added from local media.

Not covered: MSI-T6 with the source deleted is covered by `T6-repair-by-product-code` (1612 without a source), and
with the source re-created and modified by `T6-recreated-source` above; the latter is skipped (not run) when the
registered source still exists, because that folder is the admin-only staging folder of the install, which a
standard user cannot change until the 7-day cleanup removes it. MSI-T9 `TRANSFORMS` and `PATCH` (Perfy ships
neither); MSI-T2a and T2b; MSI-T15 (a staged Kernel-Process trace around msiexec, not written); MSI-T16 (the user's
manual check).
