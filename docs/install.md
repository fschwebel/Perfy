# Installing Perfy

This guide builds Perfy's MSI package, installs it by double-clicking it (or through the staged administrator flow
for scripted runs), adds the optional hardware sensors service (AMD's Ryzen Master SDK, PawnIO), upgrades, changes,
repairs and uninstalls it. A staged step is one bootstrap that you paste into an elevated PowerShell window, and
elevated code runs only from the staging folder, outside the repository. A package downloaded from the
[Releases page](https://github.com/fschwebel/Perfy/releases) needs no build: check its SHA-256 against the one that
GitHub shows beside it and go on with section 3. It is not code-signed: SmartScreen may show "Windows protected your PC" (More info,
then Run anyway), and a PC with Smart App Control on blocks it.

Status: guide for the development builds and the packages published as GitHub releases (since 0.2.1070); double-click
upgrade added at M3b.18 (DEC-114), from any folder since M3b.20 (DEC-115); double-click first install, the component
check boxes and Modify in Settings > Apps since item 211 (DEC-194, 2026-11-10); checked against the code 2026-12-31
(0.3.485)

## 1. Before you start

- Windows 11 x64. No Visual C++ redistributable: the executables carry the VC runtime (DEC-186).
- To build: a git clone with the full history (`cargo xtask msi` takes the package's version and commit from git).
- The build tools of the [developer guide](dev/README.md#41-requirements) and [security/tools.md](security/tools.md):
  the pinned Rust toolchain, Visual Studio Build Tools (MSVC, Windows SDK), WiX 7 (`cargo xtask tools wix-fetch`,
  then `cargo xtask tools wix-verify`), and the pinned PresentMon and PawnIO modules (`cargo xtask tools
  presentmon-fetch`, `cargo xtask tools pawnio-modules-fetch`).
- Optional: the AMD Ryzen Master Monitoring SDK installed, with `PERFY_RMSDK_DIR` set to its folder that contains
  `include\IPlatform.h`. With it the broker is built against these headers and reads the AMD CPU sensors through the
  SDK. Without it (an Intel PC, or an AMD PC without the SDK) `cargo xtask msi` builds the broker without them: the
  package then has no AMD CPU sensors through the SDK, and its lint record says `broker_features: none`. The package
  does not depend on the PC it is built on: one built on a PC with the headers installs on any PC.
- PowerShell 7 (`pwsh`) for the staged steps' elevated window.
- The account that will read the data (the reader): the account you are signed in with. A double-clicked install
  takes it from the session that starts setup; `cargo xtask stage` reads its SID from your non-elevated session and
  refuses to run elevated. `scripts\admin\reader-sid.ps1` prints the SID. Local, domain, Microsoft and Microsoft
  Entra (work or school) accounts can be the reader.
- Optional, for the hardware sensors service (section 4): the Ryzen Master SDK in
  `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` (AMD CPUs) and PawnIO in `C:\Program Files\PawnIO`, installed
  without the "expose to non-administrators" option. The installer accepts these two folders only.

## 2. Build the package

Run this from the repository root, in a normal (non-elevated) terminal:

```
cargo xtask msi
```

The command runs seven steps: the build-environment and tool checks, a `--locked --offline` release build in a fresh
folder, the hardening check of every shipped executable, `wix build`, ICE validation, the table lint against
`installer/expected/tables.txt`, and the hashes. It writes `target\msi\perfy-<version>-x64.msi` and its lint record
`target\msi\perfy-<version>-x64.msi.lint.json`, and prints `msi: <package> sha256 <hash>`. The version is `0.<m>.<n>`:
`<m>` counts the months since September 2026 and `<n>` the commits of that month up to the packaged commit, so a
package built from a newer commit upgrades an older one. Two builds of one commit share a version and replace each
other.

## 3. Install

### 3.1 By double-click

DEC-194. Check the package first in a normal PowerShell window: `(Get-FileHash '<folder>\perfy-<version>-x64.msi').Hash`
must equal the SHA-256 that `cargo xtask msi` printed. Then double-click the package in File Explorer, from your own
session (not from an administrator window). The page "Install Perfy" says what Perfy adds and shows:

- **Frame timing** (checked): frames per second of games, measured with the bundled PresentMon.
- **Hardware sensors service** (checked; shown only when one of its prerequisites is found: AMD's Ryzen Master
  Monitoring SDK on an AMD CPU, or PawnIO): a service that runs as SYSTEM and only reads sensors. Section 4.
- On an AMD CPU without the SDK: what the SDK adds and a link to AMD's download page. Perfy works without it. Other
  CPUs see nothing about it.
- The account whose data Perfy records: "Perfy's recorded data will be readable by this Windows account: <you>, and
  by administrators."
- On a first install, about the recorded data an earlier installation may have left in `C:\ProgramData\Perfy` (a
  removal keeps it unless its data box is checked): "If an earlier installation of Perfy left recorded data in
  C:\ProgramData\Perfy, Install keeps it, so the account above can read that history." and the box **Start empty**
  (unchecked; 485). Setup does not look into that folder to decide whether to show them (R475b-3), so they appear on
  every first install; without earlier data the box changes nothing. Checked, setup sets the earlier data aside, untouched, as `C:\ProgramData\Perfy.quarantine-<date>-<code>` (About names it afterwards; an
  administrator can delete it) and Perfy starts with an empty history. A command line passes `PERFY_START_EMPTY=1`
  for the same, also on an upgrade.

Click Install and approve the Windows prompt. Expected duration: about 1 minute. The last page says that Perfy is
installed. Install stays disabled in two cases, each with its reason on the page: setup was started from an
administrator window under Administrator protection (that window belongs to a separate system account, so setup
cannot tell who uses Perfy: close it and double-click the package instead), or the account type cannot be a reader.

### 3.2 Staged (scripted runs)

1. Stage the install, still in the non-elevated terminal, with the hash printed by `cargo xtask msi`:

   ```
   cargo xtask stage msi-install --payload target\msi\perfy-<version>-x64.msi=<sha256>
   ```

   The command builds a bundle and prints a bootstrap of at most 12 lines with the bundle's SHA-256. The bundle holds
   the step script, `PerfyAdmin.psm1`, the package and its lint record, and `STAGE.txt` with the SHA-256 of each
   member.
2. Open PowerShell 7 as administrator with `pwsh -NoProfile` and paste the bootstrap. It creates
   `C:\ProgramData\PerfyAdmin-<UTC>-<8 hex>`, which SYSTEM and Administrators can write and the reader can read. It
   copies the bundle into it, checks its SHA-256, extracts it with System32 `tar.exe` and runs the step. The step
   checks every extracted file against `STAGE.txt` before it writes anything. Expected duration: about 2 minutes.
3. Read the outcome. The bootstrap ends with `exit code: <n>; results: <folder>\results`. The `results\` folder holds
   `msi-install-<UTC>.json` (the checks and their results), the transcript and the verbose msiexec log
   `msi-install.log`.

   | Exit code | Meaning |
   |---|---|
   | 0 | installed and checked |
   | 3010 | installed; Windows asks for a restart |
   | 1 | msiexec or a post-install check failed (a failed install rolls back) |
   | 2 | a precondition failed; nothing was changed |

The staged install selects Core, with FrameTiming on a PC without Perfy (over an installed Perfy, FrameTiming stays
as installed). Either way, the install creates the following items:

| Item | Detail |
|---|---|
| `C:\Program Files\Perfy\` | the executables, and `THIRD-PARTY-NOTICES.txt` (the copyright notices and licences of the works Perfy contains) |
| Service `Perfy` | `perfy-collector.exe --service` as `NT SERVICE\Perfy`, automatic start, restarted after 5, 30 and 60 s |
| Group memberships of `NT SERVICE\Perfy` | Performance Monitor Users; Performance Log Users with FrameTiming |
| `C:\ProgramData\Perfy\` | `data\`, `logs\` and `config.toml`, closed to users |
| `HKLM\SOFTWARE\Perfy` | the reader SID; the component folders are added with the hardware sensors service |
| Run value `Perfy` (HKLM) | starts `perfy-agent.exe --supervise` at each sign-in |
| Start-menu shortcut "Perfy" | for all users |
| Event source `Perfy` | Application log |

Then open Perfy from the Start menu. The window starts the agent by itself (unless it is turned off in Windows'
Startup apps); else the agent starts at the next sign-in, or when you click the **Start Perfy agent** button on Now or
About.

## 4. The hardware sensors service (Ryzen Master SDK, PawnIO)

The hardware sensors service (the Broker feature: service `PerfyBroker`, LocalSystem) reads the two sources that need
administrator rights: AMD's Ryzen Master Monitoring SDK (AMD CPUs only: temperature, power limits, per-core voltages)
and PawnIO (sensors of supported motherboards; on AMD CPUs also the CCD and memory temperatures). It comes with the
pinned PawnIO modules in `C:\Program Files\Perfy\pawnio\` and the event source `PerfyBroker`. It needs at least one
of the two components; it installs without the SDK (PawnIO alone, an Intel PC among others).

- By double-click (DEC-194): install the component first, then run setup. A first install or an upgrade shows the
  **Hardware sensors service** box checked when the SDK (on an AMD CPU) or PawnIO is found; on an installed Perfy,
  open Perfy's window, About, Installation, **Change components** (Windows asks for an administrator's approval),
  check the box and click **Change components** (section 6; Settings > Apps, Perfy, Modify opens the same page with
  that button disabled for a standard account). On an AMD CPU the
  service is configured for the SDK's folder even before the SDK is installed: installing the SDK later is enough.
  PawnIO installed later needs Modify (uncheck, Change, check, Change) or the next upgrade.
- Staged (scripted runs; a newer package is a major upgrade that adds the service):

1. Install the components (section 1), then build a new package with `cargo xtask msi`.
2. Stage the upgrade:
   - Ryzen Master SDK: `cargo xtask stage msi-upgrade --payload target\msi\perfy-<version>-x64.msi=<sha256>`
   - PawnIO, with the Ryzen Master SDK when its files are in its folder: `cargo xtask stage msi-upgrade-pawnio --payload target\msi\perfy-<version>-x64.msi=<sha256>`.
     Without the SDK (item 211, D-03) the step passes no `RMSDK_DIR`, accepts a package built without it, and
     expects `RmsdkDir` only on an AMD CPU (the package's own default).
   The package passes `PAWNIO_DIR` by itself when PawnIO is installed, so `msi-upgrade` configures PawnIO too on a PC
   that has it.
3. Paste the bootstrap into an elevated `pwsh -NoProfile` window. Expected duration: about 15 s. Msiexec takes about
   5 s, then the checks run. The step waits up to 20 s for the collector's start record and up to 90 s for its
   connection to the hardware sensors service; each wait ends as soon as its condition holds, normally at once. The step does not wait
   for the agent (DEC-121, section 5.1).

The step checks both services, the component folders and the collector's connection to the hardware sensors service.
About's Sources table then shows the `rmsdk` and `pawnio` sources as Ok, and the PawnIO device line on Components
reads "closed to this account (only administrators can open it)".

## 5. Upgrade

There are two ways to upgrade. Both keep the data, the reader, the group memberships and the installed features
(Core, FrameTiming, Broker) with their component folders. A failed upgrade rolls back to the installed version,
which then runs again (§7), and the installer refuses an older package. Perfy is updated only by installing a newer
package; it has no automatic updater.

### 5.1 Staged upgrade

Build a newer package and stage `msi-upgrade` (or `msi-upgrade-pawnio`) when the hardware sensors service is installed, and
`msi-install` otherwise. Expected duration: about 15 s (DEC-121; msiexec about 5 s, then the checks). The upgrade
closes the agent and the window. Windows restarts the agent when it can. The step does not wait for it and prints
one line: either the agent was restarted, or opening Perfy starts it (in a window left open, **Start Perfy agent**
on Now; the agent also starts at the next sign-in). Reopen the window from the Start menu.

The frame-timing evidence of the security gate (SG4 C4) is a separate, optional staged step,
`frame-timing-evidence` (`cargo xtask stage frame-timing-evidence`), which takes no payload and runs no msiexec. Run
it only when the capture or PresentMon code changes; the current evidence dates from 2026-10-10. Before you paste its
bootstrap, install Perfy with FrameTiming, make sure the agent runs, and have a 3D app (a game) ready to bring to the
front when the step asks. Keep the app in front, without switching to another window, until the step prints that
the capture is done: a switch of a few seconds makes the collector stop PresentMon, and PresentMon must run for at
least 60 s of the 75 s capture, otherwise the step reports the evidence as incomplete and names the switches as
the reason. Expected duration: about 3 minutes (a capture of 75 s, up to 60 s for the frame-rate summary, then a
stop and restart of the Perfy service).

### 5.2 Double-click upgrade

DEC-114, DEC-115. This way upgrades an installed Perfy; a first install by double-click is section 3.1.
Like any MSI, the package can be opened from any folder: `target\msi\`, Downloads or a folder of your choice.

1. Build a newer package with `cargo xtask msi` and note the SHA-256 it prints.
2. Check the package before opening it, in a normal PowerShell window:
   `(Get-FileHash '<folder>\perfy-<version>-x64.msi').Hash` must equal the SHA-256 of step 1. This is the only check
   of the package between the build (or a copy) and the double-click.
3. Close the Perfy window, then double-click the package. The page "Upgrade Perfy" shows the components with their
   installed states (a hardware sensors box only when its prerequisite is found or the service is installed) and
   "Upgrade keeps Perfy's reader account, settings and data, and the components checked above." Click Upgrade and
   approve the Windows prompt. Expected duration: about 1 minute.
4. If the setup shows "Close Perfy's programs" with a list of programs (the Perfy agent among them), click **Close and
   continue**: Windows Installer closes them through Restart Manager, replaces the files and continues. Exit cancels
   the upgrade and leaves Perfy unchanged.
   Programs that do not close when asked are ended (211b). If the dialog comes back saying that setup could not close
   these programs, click Exit (Perfy stays unchanged), end `perfy-agent.exe` and `perfy.exe` in Task Manager (Details)
   and start the setup again.

5. Open Perfy from the Start menu. The window starts the agent by itself, unless the agent is turned off in Windows'
   Startup apps; otherwise use **Start Perfy agent** on Now.

R13-F01 (observed 2026-11-10 with 0.1.958; fixed by item 207, pending the Windows Sandbox run of MSI-T17): up to
0.1.958 the package had no Restart Manager dialog (MsiRMFilesInUse), so a double-clicked upgrade left the running
agent in place; it kept running the old version, the service listed no agent, and **Start Perfy agent** only reported
"not listed by the service after 30 s" because the new agent found the old one holding the session. From item 207 on,
the setup closes the agent through Restart Manager (step 4), and the window's start (**Start Perfy agent** and its own
start when it opens) asks an agent that still runs while the service lists none, and has run for 30 s or more, to
close, and takes its place; a younger agent is starting and the window waits for the service to list it. An
upgrade from 0.1.958 or earlier still shows the new package's dialog, so step 4 applies to it as well. If the window
then says "The agent could not start: another Perfy agent runs in this session", end `perfy-agent.exe` in Task Manager
(Details), or sign out and in. Microsoft documents that Restart Manager does not close programs in another user's
session: the agent of another signed-in user (fast user switching) stays until that user's Perfy window starts the
agent, or until that user signs out and in.
The staged upgrade (section 5.1) closes the agent through Restart Manager as well.

Windows Installer registers the folder the package was opened from as the product's source. Perfy embeds its files
in the package, Windows keeps the complete package in `C:\Windows\Installer`, and repair runs no Perfy action, so a
repair is expected to work without the opened package. The check MSI-T16 ([dev/msi-tests.md](dev/msi-tests.md) §6)
is to confirm this (pending). Until then, keep the package: a repair that needs a missing source fails with error
1612. [design/architecture.md](design/architecture.md) §7.5 describes the residual risk of a user-writable source
folder (accepted, DEC-115).

A feature change from a command line needs `PERFY_RECONFIGURE=1` (Modify's Change sets it), and a repair runs no
Perfy custom action. A repair of a product installed by a staged step after the staging folder was removed (7 days)
fails with error 1612. Use a staged upgrade instead.

## 6. Change, repair or remove (Settings > Apps)

DEC-194. Settings > Apps > Perfy offers Modify and Uninstall (Control Panel's Programs and Features also Repair).
Modify opens "Change, repair or remove Perfy"; each choice asks Windows for administrator approval:

| Choice | Does | Keeps |
|---|---|---|
| **Change components** | adds or removes Frame timing and the hardware sensors service as checked (the hardware sensors box shows when its prerequisite is found or the service is installed) | everything else |
| **Repair** | restores Perfy's files, registry values, shortcut and services; no Perfy setup action runs (architecture.md §7.5), so group memberships, the data folder's permissions and the reader are not re-checked | the components, the reader, the settings and the data |
| **Remove Perfy** | removes Perfy as `msi-uninstall` below; with **Also delete Perfy's recorded data and settings** checked, also `C:\ProgramData\Perfy` and the `C:\ProgramData\Perfy.quarantine-*` folders that hold Perfy's own data (as `msi-uninstall-purge`) | the per-user files below |

On an account that is not an administrator, Windows asks for an administrator's name and password before this page
changes components and before Uninstall in Settings removes Perfy. A silent command line of such an account cannot
ask, so Windows Installer refuses it (error 1730). Repair runs without a question.

On a PC where User Account Control is turned off, Windows asks nobody. Perfy's package then refuses a change, a removal
and a repair by such an account (MSI-T25). The page disables every choice but Cancel and says what to do: sign in to
Windows with an administrator account, open Settings > Apps > Installed apps, find Perfy and choose Modify.

In the packages up to 0.3.485, **Remove Perfy** on this page ends with "Perfy setup stopped" and removes nothing (733):
use Uninstall in Settings > Apps there.

Uninstall in Settings removes Perfy and keeps `C:\ProgramData\Perfy`; the last page of Remove says so. To delete the
data afterwards, delete that folder from an administrator window, or use Modify, Remove with the box checked instead.

The staged steps do the same for scripted runs. Stage one of the two uninstall steps (no payload) and paste the
bootstrap into an elevated `pwsh -NoProfile` window:

| Step | Removes | Keeps |
|---|---|---|
| `cargo xtask stage msi-uninstall` | the services, group memberships, `HKLM\SOFTWARE\Perfy` (but see below), the Run value, the event sources, `C:\Program Files\Perfy` | `C:\ProgramData\Perfy` (data, logs, configuration) |
| `cargo xtask stage msi-uninstall-purge` | the same and `C:\ProgramData\Perfy` | nothing of the machine-wide install |

Every removal (Settings, Modify's Remove, both steps) keeps the hardware sensors service's safety stops (484):
when the service stopped the SDK or PawnIO source after a side effect (`RmsdkDisabled`, `PawnioDisabled` in
`HKLM\SOFTWARE\Perfy`), the key stays with those values only, so a reinstall does not run that source again until an
administrator deletes the value (§4). Without a stop the key is removed.

Both steps keep the per-user files: the window's preferences `%APPDATA%\Perfy\ui.toml` and the agent's logs in
`%LOCALAPPDATA%\Perfy\logs`. Delete them by hand if needed. The Ryzen Master SDK and PawnIO are separate products;
uninstall them from Windows Settings.

An older version installed after `msi-uninstall` keeps the data, but a version without the Keep everything history
choice (DEC-193) rejects its settings file and prunes the data kept under Keep everything to its own default at the
first nightly maintenance: raw samples older than 30 days and 1-minute rollups older than a year are deleted.

## 7. When something fails

- A double-clicked setup that stops shows the reason in a message, then "Perfy setup stopped": if setup had started
  changing the PC, Windows Installer undid those changes. To keep a log, start it from a normal window with
  `msiexec /i <package> /l*vx <folder>\setup.log`.
- Exit code 2: the result JSON `results\msi-<step>-<UTC>.json` names the failed precondition, and nothing was
  changed.
- Exit code 1: the result JSON names the failed check, and `results\msi-<step>.log` is the verbose msiexec log.
- A source shown as unavailable: About's Sources table and the component's row on Components give the reason, such as a missing component, a stopped hardware sensors service
  or no agent in the session.
- The next staged run removes staging folders older than 7 days.
- A Windows Installer rollback policy (`DisableRollback`) refuses an install, an upgrade or a change ("Perfy is not
  installed or changed while it is off"); uninstalling still works, but not with the deletion of the recorded data
  (486): Windows Installer runs no commit action while rollback is off, so setup refuses that removal ("Perfy's
  recorded data cannot be deleted while Windows Installer rollback is turned off ..."). Remove Perfy without deleting
  its data, then delete `C:\ProgramData\Perfy` from an administrator window, or clear the policy first. A removal
  under the policy also leaves `HKLM\SOFTWARE\Perfy` (its settings and the `Setup` journal, which names the reader
  account), which an administrator can delete.
- A removal with the data box checked (or `PERFY_PURGE=1`) ends with "Perfy setup stopped" (exit code 1603) and Perfy
  stays installed: `C:\ProgramData\Perfy` is not Perfy's as installed (another owner, other permissions or a link),
  so Perfy did not delete it, and Windows Installer rolled the removal back (R475-F2; the rollback starts the
  service again, which refuses that folder, and can take about 4 minutes). The verbose log's
  `Perfy PerfyPurge: failed:` line names the reason. Remove Perfy without the data box, then have an administrator
  check that folder. A `C:\ProgramData\Perfy.quarantine-*` folder that is not Perfy's is kept by a removal that
  succeeds, and named in the log (`kept ...`).
- About (Perfy health) says "Recorded data set aside by setup: C:\ProgramData\Perfy.quarantine-..." (487): an
  install or upgrade found `C:\ProgramData\Perfy` not exactly as Perfy creates it (for example an account added to
  the permissions of `data`), moved it aside untouched and started with an empty history, as the upgrade's last page
  warns; the service log names it at each start. The history stays in that folder, which only administrators can
  open; delete it from an administrator window when it is no longer needed (a removal with the data box deletes it
  too when it is exactly Perfy's).
- An uninstall ends with "Perfy setup stopped" (exit code 1603) and Perfy stays installed when the service account
  `NT SERVICE\Perfy` (`S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743`) is a member of the
  Administrators group (R475-F12). Perfy never adds it there (only to Performance Monitor Users and, with Frame
  timing, Performance Log Users); an administrator or another program did. The uninstall checks that no membership of
  that account remains in these three groups and refuses to finish otherwise; the verbose log's
  `Perfy PerfyUnconfigure: failed:` line names the group (`... is still a member of S-1-5-32-544`). Remove the
  membership from an elevated PowerShell window, then remove Perfy again:
  `Remove-LocalGroupMember -SID 'S-1-5-32-544' -Member 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743'`.
- After an upgrade that failed, Windows Installer puts the earlier version back with its settings and recorded data,
  and its services run again when the setup ends. Install the new version again once the reason is gone. If Perfy's
  window then says "The Perfy service is not running" and starting the service fails (code 2 below), the service came
  back without a part of its configuration; a failed upgrade to version 0.3.485 or older leaves it that way
  ([dev/msi-tests.md](dev/msi-tests.md) §8.1). As an administrator, open Settings > Apps > Installed apps, open the
  menu beside Perfy, choose Modify, then Repair: the service will run again when the repair ends. Then install the new
  version again: an upgrade that succeeds also gives back the automatic restart of the service after a crash, which the
  repair does not.
- The install ends with error 1920 ("Service 'Perfy' failed to start") and is rolled back: the collector service
  refused to start, and the rollback removes `C:\ProgramData\Perfy`, its log included. The reason stays in the
  Windows event logs. The System log's event 7024 gives the service's own exit code, but Windows prints it with the
  unrelated system message of the same number (code 3 reads "The system cannot find the path specified"); use the
  table below. Perfy's own Application event holds the exact reason as text, readable even after the rollback:
  `Get-WinEvent -LogName Application -MaxEvents 5000 | Where-Object ProviderName -eq 'Perfy' | Select-Object -First 1 | ForEach-Object { $_.Properties.Value }`.

  | Code | Shown by Windows as | Meaning (`perfy-collector`, `service::exit`) |
  |---|---|---|
  | 1 | Incorrect function | The service host failed or stopped with an error (logged) |
  | 2 | The system cannot find the file specified | The service token holds a privilege other than SeChangeNotifyPrivilege |
  | 3 | The system cannot find the path specified | Image check: not `C:\Program Files\Perfy\perfy-collector.exe`, or the file or a folder above it is writable by non-administrators |
  | 4 | The system cannot open the file | `C:\ProgramData\Perfy`, `data` or `logs` differs from the installed permissions or is a link |
  | 5 | Access is denied | No valid reader account in `HKLM\SOFTWARE\Perfy` (`ReaderSid`) |
  | 6 | The handle is invalid | A process mitigation could not be set |
  | 7 | The storage control blocks were destroyed | `HKLM\SOFTWARE\Perfy` is writable by non-administrators or has an untrusted owner |

Design references: [architecture.md §7](design/architecture.md) (installer),
[security-architecture.md](design/security-architecture.md) (accounts, pipes, checks of the vendor components),
[dev/msi-tests.md](dev/msi-tests.md) (installer test cases).
