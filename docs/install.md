# Installing Perfy

This guide builds Perfy's MSI package on the PC where it will be installed, installs it through the staged
administrator flow, adds the optional Broker feature (Ryzen Master SDK, PawnIO), upgrades it and uninstalls it. Each
staged step is one bootstrap that you paste into an elevated PowerShell window, and elevated code runs only from the
staging folder, outside the repository. An upgrade can also run by double-clicking the package, from any folder
(section 5.2).

Status: guide for the development builds, 2026-10-06 (package versions 0.1.x; no published release); double-click
upgrade added at M3b.18 (DEC-114), from any folder since M3b.20 (DEC-115); wording revised 2026-11-02

## 1. Before you start

- Windows 11 x64 and the Microsoft Visual C++ 2015-2022 x64 runtime 14.51.36247.0 or newer.
- The build tools of the [developer guide](dev/README.md#41-requirements) and [security/tools.md](security/tools.md):
  the pinned Rust toolchain, Visual Studio Build Tools (MSVC, Windows SDK), WiX 7 (`cargo xtask tools wix-fetch`,
  then `cargo xtask tools wix-verify`), and the pinned PresentMon and PawnIO modules (`cargo xtask tools
  presentmon-fetch`, `cargo xtask tools pawnio-modules-fetch`).
- The AMD Ryzen Master Monitoring SDK installed, with `PERFY_RMSDK_DIR` set to its folder that contains
  `include\IPlatform.h`. The broker is always built against these headers.
- PowerShell 7 (`pwsh`) for the elevated window.
- The account that will read the data (the reader), which is the account you are signed in with.
  `cargo xtask stage` reads its SID from your non-elevated session and refuses to run elevated.
  `scripts\admin\reader-sid.ps1` prints the SID.
- Optional, before the Broker step (section 4): the Ryzen Master SDK in
  `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` and PawnIO in `C:\Program Files\PawnIO`, installed without the
  "expose to non-administrators" option. The installer accepts these two folders only.

## 2. Build the package

Run this from the repository root, in a normal (non-elevated) terminal:

```
cargo xtask msi
```

The command runs seven steps: the build-environment and tool checks, a `--locked --offline` release build in a fresh
folder, the hardening check of every shipped executable, `wix build`, ICE validation, the table lint against
`installer/expected/tables.txt`, and the hashes. It writes `target\msi\perfy-<version>-x64.msi` and its lint record
`target\msi\perfy-<version>-x64.msi.lint.json`, and prints `msi: <package> sha256 <hash>`. Each build gets a higher
version (`0.<minor>.<build>`), so a newer package upgrades an older one.

## 3. Install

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

The install selects the features Core and FrameTiming. It creates the following items:

| Item | Detail |
|---|---|
| `C:\Program Files\Perfy\` | the executables |
| Service `Perfy` | `perfy-collector.exe --service` as `NT SERVICE\Perfy`, automatic start, restarted after 5, 30 and 60 s |
| Group memberships of `NT SERVICE\Perfy` | Performance Monitor Users; Performance Log Users with FrameTiming |
| `C:\ProgramData\Perfy\` | `data\`, `logs\` and `config.toml`, closed to users |
| `HKLM\SOFTWARE\Perfy` | the reader SID; the component folders are added with the Broker feature |
| Run value `Perfy` (HKLM) | starts `perfy-agent.exe --supervise` at each sign-in |
| Start-menu shortcut "Perfy" | for all users |
| Event source `Perfy` | Application log |

Then open Perfy from the Start menu. The agent starts at the next sign-in, or when you click the
**Start Perfy agent** button on Now or Sensors & coverage.

## 4. Add the Broker feature (Ryzen Master SDK, PawnIO)

The broker (service `PerfyBroker`, LocalSystem) reads the two sources that need administrator rights. A major
upgrade with a newer package adds it, together with the pinned PawnIO modules in `C:\Program Files\Perfy\pawnio\`
and the event source `PerfyBroker`:

1. Install the components (section 1), then build a new package with `cargo xtask msi`. To check the Ryzen Master
   SDK first, double-click `target\msi\perfy-<version>-x64.msi` (non-elevated). The setup dialog "AMD CPU sensors
   (optional)" says whether `Platform.dll` and `Device.dll` were found in
   `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`. When they are missing, its link "Download page" opens AMD's
   SDK page (https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html) in your browser. Then click Cancel.
   The dialog's Install button upgrades with the installed features only (section 5.2), so the Broker feature comes
   from the staged step below.
2. Stage the upgrade:
   - Ryzen Master SDK only: `cargo xtask stage msi-upgrade --payload target\msi\perfy-<version>-x64.msi=<sha256>`
   - Ryzen Master SDK and PawnIO: `cargo xtask stage msi-upgrade-pawnio --payload target\msi\perfy-<version>-x64.msi=<sha256>`
3. Paste the bootstrap into an elevated `pwsh -NoProfile` window. Expected duration: about 15 s. Msiexec takes about
   5 s, then the checks run. The step waits up to 20 s for the collector's start record and up to 90 s for its
   connection to the broker; each wait ends as soon as its condition holds, normally at once. The step does not wait
   for the agent (DEC-121, section 5.1).

The step checks both services, the component folders and the collector's connection to the broker. Sensors &
coverage then shows the `rmsdk` and `pawnio` sources as Ok, and the PawnIO device row reads "closed to this account".

## 5. Upgrade

There are two ways to upgrade. Both keep the data, the reader, the group memberships and the installed features
(Core, FrameTiming, Broker) with their component folders. A failed upgrade rolls back to the installed version, and
the installer refuses an older package. Perfy is updated only by installing a newer package; it has no automatic
updater.

### 5.1 Staged upgrade

Build a newer package and stage `msi-upgrade` (or `msi-upgrade-pawnio`) when the broker is installed, and
`msi-install` otherwise. Expected duration: about 15 s (DEC-121; msiexec about 5 s, then the checks). The upgrade
closes the agent and the window. Windows restarts the agent when it can. The step does not wait for it and prints
one line: either the agent was restarted, or Perfy Now shows **Start Perfy agent** (the agent also starts at the next
sign-in). Reopen the window from the Start menu.

The frame-timing evidence of the security gate (SG4 C4) is a separate, optional staged step,
`frame-timing-evidence` (`cargo xtask stage frame-timing-evidence`), which takes no payload and runs no msiexec. Run
it only when the capture or PresentMon code changes; the current evidence dates from 2026-10-10. Before you paste its
bootstrap, install Perfy with FrameTiming, make sure the agent runs, and have a 3D app (a game) ready to bring to the
front when the step asks. Expected duration: about 3 minutes (a capture of about 75 s, the frame-rate summary, then a
stop and restart of the Perfy service).

### 5.2 Double-click upgrade

DEC-114, DEC-115. This way upgrades an installed Perfy; the first install always uses the staged step (section 3).
Like any MSI, the package can be opened from any folder: `target\msi\`, Downloads or a folder of your choice.

1. Build a newer package with `cargo xtask msi` and note the SHA-256 it prints.
2. Check the package before opening it, in a normal PowerShell window:
   `(Get-FileHash '<folder>\perfy-<version>-x64.msi').Hash` must equal the SHA-256 of step 1. This is the only check
   of the package between the build (or a copy) and the double-click.
3. Close the Perfy window, then double-click the package. The setup dialog shows the SDK state and "Install upgrades
   the installed Perfy and keeps its features, reader account, settings and data." Click Install and approve the
   Windows prompt. Expected duration: about 1 minute.
4. If the setup lists applications that use Perfy's files, close them and click Retry. With Ignore, the setup
   continues and Windows replaces the files in use at the next restart *(unverified)*.
5. Open Perfy from the Start menu. The agent starts again at the next sign-in, or from **Start Perfy agent** on Now.

The running agent may stay in place *(unverified, R13-F01)*. A double-clicked upgrade has no Restart Manager dialog
(MsiRMFilesInUse), so Windows Installer leaves running applications open. The agent has only a hidden window, so the
setup probably does not list it either. In that case Windows replaces `perfy-agent.exe` at the next restart, the old
agent keeps running with the new collector until the next sign-out and sign-in or restart, and the setup completes
without reporting it. To avoid this, end `perfy-agent.exe` in Task Manager before step 3. Otherwise, sign out and in
(or restart) after the upgrade; if Perfy > Sensors shows "No agent in this session", **Start Perfy agent** starts the
new agent. The staged upgrade (section 5.1) closes the agent through Restart Manager and is not affected.

Windows Installer registers the folder the package was opened from as the product's source. Perfy embeds its files
in the package, Windows keeps the complete package in `C:\Windows\Installer`, and repair runs no Perfy action, so a
repair is expected to work without the opened package. The check MSI-T16 ([dev/msi-tests.md](dev/msi-tests.md) §6)
is to confirm this (pending). Until then, keep the package: a repair that needs a missing source fails with error
1612. [design/architecture.md](design/architecture.md) §7.5 describes the residual risk of a user-writable source
folder (accepted, DEC-115).

A feature change outside these steps needs `PERFY_RECONFIGURE=1`, and a repair runs no Perfy custom action. A repair
after the staging folder was removed (7 days) fails with error 1612. Use a staged upgrade instead.

## 6. Uninstall

Stage one of the two uninstall steps (no payload) and paste the bootstrap into an elevated `pwsh -NoProfile` window:

| Step | Removes | Keeps |
|---|---|---|
| `cargo xtask stage msi-uninstall` | the services, group memberships, `HKLM\SOFTWARE\Perfy`, the Run value, the event sources, `C:\Program Files\Perfy` | `C:\ProgramData\Perfy` (data, logs, configuration) |
| `cargo xtask stage msi-uninstall-purge` | the same and `C:\ProgramData\Perfy` | nothing of the machine-wide install |

Both steps keep the per-user files: the window's preferences `%APPDATA%\Perfy\ui.toml` and the agent's logs in
`%LOCALAPPDATA%\Perfy\logs`. Delete them by hand if needed. The Ryzen Master SDK and PawnIO are separate products;
uninstall them from Windows Settings.

## 7. When something fails

- Exit code 2: the result JSON `results\msi-<step>-<UTC>.json` names the failed precondition, and nothing was
  changed.
- Exit code 1: the result JSON names the failed check, and `results\msi-<step>.log` is the verbose msiexec log.
- A source shown as unavailable: Sensors & coverage gives the reason, such as a missing component, a stopped broker
  or no agent in the session.
- The next staged run removes staging folders older than 7 days.

Design references: [architecture.md §7](design/architecture.md) (installer),
[security-architecture.md](design/security-architecture.md) (accounts, pipes, checks of the vendor components),
[dev/msi-tests.md](dev/msi-tests.md) (installer test cases).
