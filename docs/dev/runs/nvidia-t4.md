# Run nvidia-t4: NVIDIA check on a rented Tesla T4

Runbook of PROGRESS item 12 (CLOUD, DEC-122, compatibility.md §4 M4): one rented AWS g4dn.xlarge (a whole Tesla T4)
under Windows Server 2025 runs the released package, the read-only NVML probe and 10 minutes of recording, so the
NVIDIA path (CP.1) and its display on Now and Sensors meet real hardware once. Costs are approved by the user per
session; the budget is held by the agent within the limits below.

Status: 2026-11-08: account setup done, but AWS denied the GPU quota request (L-DB2E81BA), so no instance was
launched and nothing was spent on AWS. Plan B: the user runs `nvidia-session.ps1 -Phase Test` on a rented cloud
desktop with a T4 (section 8). Such sessions ran on 2026-11-08 and 2026-11-09 (items 162, 166 and 170 of
PROGRESS.md); the last one installed and started the package on Windows Server 2025 and read every NVML field.

## 1. Cost and budget

| Item | Value |
|---|---|
| Instance | g4dn.xlarge, on-demand, us-east-1, Windows: about USD 0.71 an hour *(likely)*, per-second billing |
| Disk, address | 50 GB gp3 and one public IPv4 address while the instance exists: about USD 0.01 an hour |
| Expected session | about 1.5 h: about USD 1.1 to 1.3 |
| Self-termination | the instance shuts down after 150 min and is launched with the shutdown behaviour "terminate": one forgotten session costs at most about USD 1.8 |
| Budget rule (`Get-NvBudgetDecision`) | a launch is allowed while the estimated spend plus one full session stays under USD 3; from USD 3 the user answers again; no launch may cross USD 5 |
| Spend record | `%LOCALAPPDATA%\PerfyCloud\sessions.csv` (launch and stop UTC per instance); AWS's own figures lag by hours |
| Budget alert | optional `-Action Budget -BudgetEmail <address>`: e-mails above USD 3 and USD 5 of actual monthly cost; the address is the user's to give |

The Windows Server 2022 image cannot be used: the package's launch condition needs build 22000 or later (Server 2022 is
build 20348); Server 2025 is build 26100.

## 2. Files

| File | Where it runs | Role |
|---|---|---|
| `scripts/dev/cloud-nvidia.ps1` | this PC, non-elevated, AWS CLI | Check, Setup, Budget, Bundle, Launch (`-ConfirmCost`), Password, Status, Stop, Shortcut |
| `scripts/dev/nvidia-session.ps1` | the instance only, elevated | `-Phase Driver` (driver from AWS's bucket, run only with a Valid Authenticode signature by NVIDIA Corporation, silent install), then `-Phase Test` (nvidia-smi, package, probe, 10 min, reports, zip) |
| `scripts/dev/NvidiaSession.psm1` | both | the decisions, tested by `scripts/dev/tests/NvidiaSession.Tests.ps1` in the gate |

## 3. Steps

1. Free, once: `cloud-nvidia.ps1 -Action Check`, then `-Action Setup -RequestQuota` (role and instance profile that
   read only the two NVIDIA driver buckets, key pair, security group without rules, GPU quota of 4 vCPUs if lower).
   A quota request can take from minutes to a few days. `-Action Shortcut` puts the stop button on the desktop.
2. Free: `-Action Bundle -Msi target\msi\perfy-<version>-x64.msi` writes the bundle and its SHA-256 manifest.
3. The user's approval of the session, then `-Action Launch -ConfirmCost`: the rule allowing Remote Desktop from
   this PC's address only, the instance, `session.rdp`. After 4 to 8 min, `-Action Password`.
4. The user opens `session.rdp`, signs in as Administrator, copies the bundle folder to the instance (copy and
   paste over Remote Desktop), and in an elevated PowerShell in that folder runs
   `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\nvidia-session.ps1 -Phase Driver`, restarts the
   instance from Start, reconnects, and runs the same with `-Phase Test` (about 15 min). Optional: screenshots of
   Now and Sensors while it records.
5. The user copies `perfy-nvidia-results.zip` from the instance's desktop to this PC.
6. Stop: the desktop shortcut "Stop Perfy NVIDIA session" (`-Action Stop`): terminates every instance with the
   session tag, waits until they are terminated, removes the Remote Desktop rule, deletes leftover tagged volumes
   and exits 0 only when nothing that can cost is left. Fallback: EC2 console, region us-east-1, Instances,
   Terminate.

## 4. Contingencies

| Event | Response |
|---|---|
| GPU quota 0 or request pending | wait; nothing is spent |
| `InsufficientInstanceCapacity` at launch | launch again (another zone is picked); nothing was spent |
| No driver names Server 2025 in the GRID bucket | `Get-NvDriverChoice` falls back to a Server 2022 build with a note; if it fails, `-DriverKind Gaming` (registry value and certificate per AWS's page) |
| Silent install flags not accepted | run the downloaded installer from `%TEMP%` interactively |
| Package refuses to install | the script extracts it without installing (`msiexec /a`), runs the probe from the extracted `perfy-agent.exe` and zips the results with `msi-install.log`; then Stop |
| Remote Desktop does not connect | Stop (about USD 0.1 spent), launch once more; then stop and analyse |
| The session runs past 1.5 h | Status shows the cost; the 150 min timer ends it in any case |

## 5. Results

To fill after the session: launch and stop UTC, spend, driver version and driver model (WDDM or TCC), the probe's
values, the hardware report's NVIDIA rows, the export's GPU series, and what Now and Sensors showed.

## 8. User-run sessions (plan B)

The user copies the bundle (`%LOCALAPPDATA%\PerfyCloud\bundle`) to a rented desktop that already has the NVIDIA driver
and runs `nvidia-session.ps1 -Phase Test` in an elevated PowerShell (`-ProbeOnly` installs nothing and needs no admin
rights). The results go to `%LOCALAPPDATA%\PerfyNvidiaSession\results-<UTC>` and to a zip on the desktop.

After a failed install the script also writes `diagnostics.txt`: the Service Control Manager's and Windows Installer's
events that name Perfy, Perfy's own events with their raw text (readable after a rollback removed the event source),
and the descriptors of `C:\`, `Program Files`, `ProgramData` and System32. Packages since DEC-186 carry the VC runtime;
the script reads the package's launch conditions and checks the installed runtime only for older packages.

Both test modes also save a hardware profile for hardware support work (2026-11-09) in `profile\`: `system.txt`
(CPU family, model and stepping; system, firmware and Windows versions), `devices.csv` (the devices of the classes
that matter for sensors, with their first hardware id and driver), `thermal.txt` (ACPI thermal zones, elevated
only) and, with an NVIDIA driver, `gpu-fields.txt` (each nvidia-smi field, so `[Not Supported]` shows what the
board does not report) and `nvidia-smi-q.txt`. Serial numbers, UUIDs and MAC addresses are removed
(`Get-NvRedactedText`); device instance paths are not recorded.

The NVML probe must run as a standard user: an elevated process accepts NVIDIA's library by hash pin only, and on a
rented desktop used as the built-in Administrator every process is elevated (even under `runas /trustlevel`). In an
administrator PowerShell on the rented machine (a temporary account with a random password, removed afterwards):

```powershell
$b = New-Object byte[] 18; [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
$pw = [Convert]::ToBase64String($b) + 'a1!'; net user perfyprobe $pw /add; $pw
Copy-Item -Recurse <bundle folder> C:\perfy -Force
runas /user:perfyprobe "powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\perfy\nvidia-session.ps1 -Phase Test -ProbeOnly"
# after the probe window closes:
Copy-Item C:\Users\perfyprobe\Desktop\perfy-nvidia-results.zip $env:USERPROFILE\Desktop\perfy-nvidia-results-std.zip
net user perfyprobe /delete
```

| Date | Machine | Result |
|---|---|---|
| 2026-11-08 | Tesla T4, driver 616.92 (WDDM), Windows Server build 26100 | The install stopped at the VC runtime launch condition (the image's `vcruntime140.dll` is older than 14.51.36247.0). The probe of the extracted package exited 1 with an empty report and no captured error, most likely because the bundle ran from drive V:, where Perfy refuses to write because the final path of the file differs from the requested one (`perfy_win::outfile`). The script now writes its results to a local folder, keeps the probe's stderr and checks the runtime before installing |
| 2026-11-08 (second run) | same | With the runtime installed the package installed, but the service refused its own image 21 times (exit code 3; `C:\` writable by Users under the admin-only rule) and the install rolled back (1920). The probe refused `nvml.dll`: elevated (built-in Administrator), then, as a standard user, `C:\: S-1-5-32-545 has write rights 0x4`. Fixed by DEC-187 (162); the package needs no runtime since DEC-186 (161) |
