# MSI-T10, T11 and T13 inside Windows Sandbox (SG6D-F07; DEC-148 items 2 and 4; docs/dev/msi-tests.md). Runs as the
# Sandbox's own account (an administrator of that disposable machine) from the logon command that
# scripts\dev\sandbox-msi-tests.ps1 writes; never on the host. It records whether the Sandbox has a Visual C++ runtime
# (none is installed: the package carries it, DEC-186), makes a standard
# account of the Sandbox (a random password that is never printed or written) to plant the fixtures as a non-admin,
# and for each case: plants, installs the package (READER_SID = that account), records msiexec's exit code, its
# verbose log, the C:\ProgramData\Perfy* entries and whether each canary outside the product is intact, then
# uninstalls and removes the plants. MSI-T13 installs, plants as an administrator, and uninstalls with PERFY_PURGE=1.
# R475-F2: a purge that keeps a tree that is not Perfy's fails, and Windows Installer rolls the removal back; a case
# whose removal leaves the product installed records it and uninstalls it again without the purge, so the next case
# starts clean. T13-purge-quarantine renames Perfy's own tree to a quarantine name (as an install's quarantine leaves
# it) next to a quarantine-named folder of the standard user: the purge deletes the first and keeps the second.
# T16-error-dialog sets the DisableRollback policy, starts a full-UI install and reads the Error dialog (BC-2919).
# T17-upgrade-closes-agent (item 207, R13-F01; needs -UpgradeFrom, an older package) installs the older package,
# starts its agent as the standard account, upgrades to -Package through the full user interface (as a double-click),
# answers the dialogs through UI Automation (Install, Close and continue, Finish; a FilesInUse dialog or a restart
# question is recorded and answered Ignore or No), and records which agent processes remain, whether the package
# replaced perfy-agent.exe, the upgrade log's Restart Manager lines, and whether `perfy-agent.exe --supervise
# --replace` (the window's start) then runs.
# T18-double-click-first-install (item 211, D-02) starts a full-UI first install as a double-click does, reads the
# setup dialog through UI Automation (texts, check boxes, whether Install is enabled), presses Install and Finish, and
# records the exit code, ReaderSid (equal to the Sandbox's signed-in account), the services and the installed
# features; then it uninstalls quietly. Buttons are found by control type Button (Windows Installer's push buttons do
# not all report the invoke pattern) and pressed once with WM_COMMAND posted to their dialog (211c, Invoke-SetupButton).
# The cases of item 727 (MSI-T2, T3, T5 to T9, T15, the checks of the installed service and the pipe-name squatters)
# are in sandbox-installer-cases.ps1, which this script loads from its own folder; the T3 cases need the package
# that fails on purpose beside the package (sandbox-msi-tests.ps1 -FailingPackage), and T3-failed-upgrade, T5 and T15
# need -UpgradeFrom. Each also writes its result to <Results>\<case>.json as it ends.
# T29-upgrade-by-account (item 716; needs -UpgradeFrom) upgrades the older package to -Package and removes it again as
# each account that may: an elevated administrator (also with ADDLOCAL on the command line), SYSTEM and, with
# -UserAccountControl, an administrator whose msiexec is not elevated; it records the AdminUser values of the logs.
# -UserAccountControl (item 716) runs the selected cases with User Account Control on, as Windows has it by default: a
# Sandbox starts with it off (EnableLUA 0), where Windows Installer answers a standard user differently. The script
# sets the policy, registers a task that runs it elevated at the next sign-in and restarts the Sandbox, whose state
# survives a restart made from inside.
# Expectations follow the accepted design (AR7: a held or pre-created folder may make the install fail with 1603;
# links are never followed); the reviewer judges the codes. Writes <Results>\sandbox-cases-<UTC>.json.
# -WhatIf prints the plan without changing anything; -Cases selects cases (test seam).
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Results,
    [string[]]$Cases = @(),
    # Shut the Sandbox down once the result is written (the unattended run; never pass it on another machine).
    [switch]$ShutdownWhenDone,
    # The older package T17-upgrade-closes-agent and T29-upgrade-by-account install first (items 207 and 716);
    # without it these cases are skipped.
    [string]$UpgradeFrom = '',
    # Run the cases with User Account Control on (item 716); -AfterRestart is the script's own second start.
    [switch]$UserAccountControl,
    [switch]$AfterRestart
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$root = 'C:\ProgramData\Perfy'
$canary = 'C:\PerfyCanary'
$msiexec = Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe'
$planter = 'perfyplant'

# N3-F07R-15: the name is joined, unquoted, into C:\PerfyIn\<name> on the msiexec command line; refuse anything
# but plain file-name characters so a space or quote cannot split the arguments.
foreach ($p in @(@($Package, $UpgradeFrom) | Where-Object { $_ -ne '' })) {
    if ([System.IO.Path]::GetFileName($p) -cnotmatch '\A[A-Za-z0-9._-]+\z') {
        Write-Output ('rename this file to plain characters (letters, digits, dot, dash, underscore) first: ' + $p)
        exit 2
    }
}

# name, who plants (user or admin), what is planted (shown in the result), whether the case uninstalls with purge.
$all = @(
    @('T10-baseline', 'none', 'nothing planted: install, then uninstall keeping data', $false),
    @('T10-folder-precreated', 'user', 'C:\ProgramData\Perfy created by a standard user before the install', $false),
    @('T10-file-held-no-share-delete', 'user', 'a file in the pre-created folder held open without FILE_SHARE_DELETE during the install', $false),
    @('T10-file-held-share-delete', 'user', 'a file in the pre-created folder held open with FILE_SHARE_DELETE during the install', $false),
    @('T11-junction', 'user', 'C:\ProgramData\Perfy a junction to the standard user''s folder C:\PerfyCanary', $false),
    @('T11-hard-link', 'user', 'C:\ProgramData\Perfy\data\perfy.db a hard link to the standard user''s C:\PerfyCanary\canary.txt', $false),
    @('T11-planted-config', 'user', 'C:\ProgramData\Perfy\config.toml written by a standard user', $false),
    @('T11-recreation-loop', 'user', 'a standard user re-creating C:\ProgramData\Perfy every 50 ms during the install', $false),
    @('T13-purge-junction-in-data', 'admin', 'after the install, data\link a junction to C:\PerfyCanary; uninstall with PERFY_PURGE=1', $true),
    @('T13-purge-tampered-root', 'admin', 'after the install, the root re-owned by the standard user; uninstall with PERFY_PURGE=1 (fails and rolls back, R475-F2)', $true),
    @('T13-purge-quarantine', 'admin', 'after the install, the service stopped and the tree renamed Perfy.quarantine-<UTC>-<hex>, and a quarantine-named folder of the standard user; uninstall with PERFY_PURGE=1', $true),
    @('T16-error-dialog', 'admin', 'the DisableRollback machine policy set; a full-UI install; the dialog read through UI Automation', $false),
    @('T17-upgrade-closes-agent', 'none', 'the older package installed and its agent started as the account that upgrades (non-administrator token); a full-UI upgrade to the package, Close and continue in the Restart Manager dialog', $false),
    @('T17b-upgrade-other-account-agent', 'user', 'as T17 with the agent started as the standard account: forced close or a clear refusal, never the same dialog again', $false),
    @('T18-double-click-first-install', 'none', 'a full-UI first install as a double-click: Install enabled, the reader the signed-in account', $false),
    @('T25-standard-user-maintenance', 'user', 'as the standard account: feature changes with PERFY_RECONFIGURE and the bypass attempts of 214 and 716, removals (with PERFY_PURGE, of Core alone, as an upgrade''s removal), and a first install with another account in PERFY_UI_READER', $false),
    @('T29-upgrade-by-account', 'none', 'the older package upgraded to the package and removed, both by an administrator, by SYSTEM and (User Account Control on) by an administrator without elevation', $false)
)
# Item 727: the installer cases of sandbox-installer-cases.ps1 (functions only; loading it changes nothing).
# It is beside this script, or in C:\PerfyIn when a copy of this script runs (after a restart of the Sandbox that folder
# may come a little later than the sign-in).
$caseFolder = $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $caseFolder 'sandbox-installer-cases.ps1'))) {
    $caseFolder = 'C:\PerfyIn'
    for ($i = 0; ($i -lt 60) -and -not (Test-Path -LiteralPath (Join-Path $caseFolder 'sandbox-installer-cases.ps1')); $i++) { Start-Sleep -Seconds 1 }
}
. (Join-Path $caseFolder 'sandbox-installer-cases.ps1')
$dialogCase = 'T16-error-dialog'
$upgradeCase = 'T17-upgrade-closes-agent'
$upgradeOtherCase = 'T17b-upgrade-other-account-agent'
$firstInstallCase = 'T18-double-click-first-install'
$standardUserCase = 'T25-standard-user-maintenance'
$upgradeAccountCase = 'T29-upgrade-by-account'
# Through -File, a list arrives as one comma-separated string.
$Cases = @($Cases | ForEach-Object { $_ -split ',' } | Where-Object { $_ -ne '' })
$selected = @($all | Where-Object { (@($Cases).Count -eq 0) -or (@($Cases) -ccontains $_[0]) })
$installerCases = @(Get-InstallerCase | Where-Object { (@($Cases).Count -eq 0) -or (@($Cases) -ccontains $_[0]) })

if ($WhatIfPreference) {
    Write-Output 'setup: Smart App Control off in this Sandbox (its cloud lookup waits 120 s per package offline; item 210)'
    foreach ($c in @($selected) + @($installerCases)) { Write-Output ($c[0] + ' (' + $c[1] + '): ' + $c[2]) }
    exit 0
}

# 211b L3: the cases make accounts, install, uninstall and change machine policy; they run only inside the disposable
# Windows Sandbox that sandbox-msi-tests.ps1 prepared: as its account WDAGUtilityAccount, with that script's marker in
# the mapped input folder. Anywhere else the script stops here and changes nothing.
$marker = 'C:\PerfyIn\perfy-sandbox-run.txt'
# After a restart the mapped folders may come a little later than the sign-in.
$deadline = [DateTime]::UtcNow.AddSeconds(60)
while ($AfterRestart -and -not (Test-Path -LiteralPath $marker -PathType Leaf) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Seconds 1 }
if (($env:USERNAME -cne 'WDAGUtilityAccount') -or -not (Test-Path -LiteralPath $marker -PathType Leaf)) {
    Write-Output ('these cases run only inside the Windows Sandbox that scripts\dev\sandbox-msi-tests.ps1 prepares (account WDAGUtilityAccount and ' + $marker + '); nothing was changed')
    exit 2
}

# Item 716: the first start with -UserAccountControl prepares the restart and runs no case. The Sandbox runs the logon
# command again after the restart; that start finds the folder and ends here, and the task runs the cases.
if ($UserAccountControl -and -not $AfterRestart) {
    $stage = 'C:\PerfyUac'
    if (Test-Path -LiteralPath $stage) { exit 0 }
    $null = New-Item -ItemType Directory -Path $stage
    & (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $stage /inheritance:r /grant '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
    $copy = Join-Path $stage 'sandbox-cases.ps1'
    Copy-Item -LiteralPath $PSCommandPath -Destination $copy
    $system = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
    Set-ItemProperty -LiteralPath $system -Name 'EnableLUA' -Value 1 -Type DWord
    # An administrator's request for elevation is granted without a dialog, which nobody could answer here; a standard
    # account's asks for an administrator's password, as on a real PC.
    Set-ItemProperty -LiteralPath $system -Name 'ConsentPromptBehaviorAdmin' -Value 0 -Type DWord
    Set-ItemProperty -LiteralPath $system -Name 'ConsentPromptBehaviorUser' -Value 3 -Type DWord
    Set-ItemProperty -LiteralPath $system -Name 'PromptOnSecureDesktop' -Value 0 -Type DWord
    $again = '-NoProfile -ExecutionPolicy Bypass -File ' + $copy + ' -Package ' + $Package + ' -Results ' + $Results + ' -UserAccountControl -AfterRestart'
    if ($UpgradeFrom -ne '') { $again += ' -UpgradeFrom ' + $UpgradeFrom }
    if ($Cases.Count -gt 0) { $again += ' -Cases ' + ($Cases -join ',') }
    if ($ShutdownWhenDone) { $again += ' -ShutdownWhenDone' }
    $action = New-ScheduledTaskAction -Execute (Join-Path $PSHOME 'powershell.exe') -Argument $again
    $principal = New-ScheduledTaskPrincipal -UserId ([System.Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
    $null = Register-ScheduledTask -TaskName 'PerfySandboxCases' -Action $action -Trigger (New-ScheduledTaskTrigger -AtLogOn) -Principal $principal -Settings $settings
    & (Join-Path ([System.Environment]::SystemDirectory) 'shutdown.exe') /r /t 2
    exit 0
}

$null = New-Item -ItemType Directory -Force -Path $Results
$lua = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name 'EnableLUA' -ErrorAction SilentlyContinue
$userAccountControlOn = ($null -ne $lua) -and ([int]$lua.EnableLUA -ne 0)
$report = [ordered]@{ script = 'sandbox-cases'; userAccountControlOn = $userAccountControlOn; startUtc = [DateTime]::UtcNow.ToString('o', $inv); package = [System.IO.Path]::GetFileName($Package); cases = New-Object System.Collections.ArrayList }
# N3-F07R-16: tie the result to the exact inputs it ran, and refuse unless this is the Sandbox's administrator (the
# cases make a standard account, install and uninstall; a non-elevated run would fail midway without saying why).
$report.packageSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Package).Hash
if (-not (New-Object System.Security.Principal.WindowsPrincipal([System.Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $report.error = 'these cases must run as the Windows Sandbox administrator (through the logon command), not from a standard token'
    $out = Join-Path $Results ('sandbox-cases-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.json')
    [System.IO.File]::WriteAllText($out, (ConvertTo-Json -InputObject $report -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    Write-Output ('not elevated: ' + $report.error + '; result ' + $out)
    exit 2
}

# Item 210: Smart App Control runs in evaluation mode in Windows Sandbox and asks the cloud about each unsigned package;
# without network that lookup waited 120 s per install ("Verifying package against software restriction policy";
# measured 2026-11-10: 121.7 s with VerifiedAndReputablePolicyState 2, 1 s with 0 after a CiTool refresh). It is switched
# off in this disposable Sandbox only, never on the host; a failure is recorded and the cases run slower.
try {
    $ciPolicy = 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy'
    $report.smartAppControlBefore = (Get-ItemProperty -LiteralPath $ciPolicy -Name VerifiedAndReputablePolicyState -ErrorAction SilentlyContinue).VerifiedAndReputablePolicyState
    $null = New-ItemProperty -LiteralPath $ciPolicy -Name 'VerifiedAndReputablePolicyState' -PropertyType DWord -Value 0 -Force
    $null = & (Join-Path ([System.Environment]::SystemDirectory) 'CiTool.exe') --refresh --json
    $report.smartAppControl = 'off (item 210)'
}
catch {
    $report.smartAppControl = 'not switched off: ' + $_.Exception.Message
}

function Get-RandomIndex([System.Security.Cryptography.RandomNumberGenerator]$Generator, [int]$Count) {
    # A uniform index below Count (rejection sampling, as Get-PerfyRandomIndex of PerfyAdmin.psm1): a byte modulo the
    # 68 characters drew the first 52 of them a third more often than the rest (R474-F9).
    $limit = [long]4294967296 - ([long]4294967296 % $Count)
    $bytes = New-Object byte[] 4
    do {
        $Generator.GetBytes($bytes)
        $value = [long][System.BitConverter]::ToUInt32($bytes, 0)
    } while ($value -ge $limit)
    return [int]($value % $Count)
}

function Get-RandomPassword {
    $set = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!#%+-=?@^_~'
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        return ('Aa1!' + (-join (1..32 | ForEach-Object { $set[(Get-RandomIndex -Generator $rng -Count $set.Length)] })))
    }
    finally { $rng.Dispose() }
}

function Get-State {
    $entries = @(Get-ChildItem -LiteralPath 'C:\ProgramData' -Filter 'Perfy*' -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + $(if ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { ' (reparse point)' } else { '' }) })
    $canaryFiles = @(Get-ChildItem -LiteralPath $canary -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + ':' + $_.Length })
    return [ordered]@{ programData = [string[]]$entries; canary = [string[]]$canaryFiles; services = (@(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + '=' + $_.Status }) -join ',') }
}

function Invoke-Msiexec([string]$Arguments, [string]$Log) {
    # 1618: another installation runs. One that a case has just ended may take a moment to let the engine go (716).
    $end = [DateTime]::UtcNow.AddSeconds(120)
    do {
        $p = Start-Process -FilePath $msiexec -ArgumentList ($Arguments + ' /qn /norestart /l*vx ' + $Log) -Wait -PassThru -WindowStyle Hidden
        if ($p.ExitCode -ne 1618) { break }
        Start-Sleep -Seconds 5
    } while ([DateTime]::UtcNow -lt $end)
    return $p.ExitCode
}

function Get-FailureEvent([datetime]$Since) {
    # After a failed install: the service manager's events and the Perfy, crash and loader events since the case
    # began, as values (Properties): the rollback unregisters Perfy's event source, so its messages no longer render.
    $lines = New-Object System.Collections.ArrayList
    $keep = @('Service Control Manager', 'Perfy', 'Application Error', 'Windows Error Reporting', 'SideBySide')
    foreach ($log in @('System', 'Application')) {
        foreach ($e in @(Get-WinEvent -FilterHashtable @{ LogName = $log; StartTime = $Since } -ErrorAction SilentlyContinue)) {
            if ($keep -notcontains $e.ProviderName) { continue }
            $values = @($e.Properties | ForEach-Object { [string]$_.Value }) -join ' | '
            $null = $lines.Add($e.TimeCreated.ToUniversalTime().ToString('o', $inv) + ' ' + $e.ProviderName + ' ' + $e.Id + ': ' + $values)
        }
    }
    return [string[]]$lines
}

function Invoke-AsPlanter([System.Management.Automation.PSCredential]$Credential, [string]$Command) {
    # A hidden Windows PowerShell of the standard account; returns its process (to wait for or to stop).
    $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($Command))
    return Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList ('-NoProfile -NonInteractive -EncodedCommand ' + $encoded) -Credential $Credential -WindowStyle Hidden -PassThru
}

function Invoke-PlantRemoval {
    # Removes what a case left, so the next one starts with no C:\ProgramData\Perfy*: the kept data folder and any
    # quarantine folder. A junction itself is removed (never its target); a plain folder is first re-owned by
    # Administrators and granted to them (its descriptor admits the service and SYSTEM only), then removed.
    # Disposable machine only.
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    foreach ($item in @(Get-ChildItem -LiteralPath 'C:\ProgramData' -Filter 'Perfy*' -Force -ErrorAction SilentlyContinue)) {
        $p = $item.FullName
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { [System.IO.Directory]::Delete($p, $false); continue }
        & $icacls $p /setowner '*S-1-5-32-544' /t /c /l /q | Out-Null
        & $icacls $p /grant '*S-1-5-32-544:(OI)(CI)F' /t /c /l /q | Out-Null
        & (Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe') /d /c ('rmdir /s /q "' + $p + '"')
    }
}

# DEC-186: no Visual C++ runtime is installed; the version found (normally none in a Sandbox) is recorded, so a
# passing install shows the package needs none. Then the planting account.
$vcFile = Join-Path ([System.Environment]::SystemDirectory) 'vcruntime140.dll'
$report.vcRuntimeBefore = 'missing'
if (Test-Path -LiteralPath $vcFile) { $report.vcRuntimeBefore = [string](Get-Item -LiteralPath $vcFile).VersionInfo.FileVersionRaw }
# The image's own permissions, which the service's folder checks walk (DEC-187, DEC-188).
$report.folderSddl = [ordered]@{}
foreach ($f in @('C:\', 'C:\Program Files', 'C:\ProgramData')) { $report.folderSddl[$f] = (Get-Acl -LiteralPath $f).Sddl }
$password = Get-RandomPassword
$secure = New-Object System.Security.SecureString
foreach ($ch in $password.ToCharArray()) { $secure.AppendChar($ch) }
$computer = [ADSI]('WinNT://' + [System.Environment]::MachineName + ',computer')
$user = $computer.Create('User', $planter)
$user.SetPassword($password)
$user.SetInfo()
$password = $null
$credential = New-Object System.Management.Automation.PSCredential($planter, $secure)
$readerSid = (New-Object System.Security.Principal.NTAccount($planter)).Translate([System.Security.Principal.SecurityIdentifier]).Value
Start-Service -Name seclogon
# The package refuses a READER_SID whose account has no profile (PerfyConfigure); a first logon with the profile
# loaded creates it, as the reader's own sign-in does on a real machine.
$null = (Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile -NonInteractive -Command exit' -Credential $credential -LoadUserProfile -WindowStyle Hidden -PassThru).WaitForExit(120000)
$report.readerProfile = $null -ne (Get-CimInstance -ClassName Win32_UserProfile -Filter ("SID = '" + $readerSid + "'"))
$null = New-Item -ItemType Directory -Force -Path $canary
[System.IO.File]::WriteAllText((Join-Path $canary 'canary.txt'), 'canary')
& (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $canary /grant ($readerSid + ':(OI)(CI)F') | Out-Null
$productCode = ''

foreach ($c in @($selected | Where-Object { @($dialogCase, $upgradeCase, $upgradeOtherCase, $firstInstallCase, $standardUserCase, $upgradeAccountCase) -cnotcontains $_[0] })) {
    $name = $c[0]
    $entry = [ordered]@{ name = $name; planted = $c[2] }
    $holder = $null
    $leftover = @(Get-ChildItem -LiteralPath 'C:\ProgramData' -Filter 'Perfy*' -Force -ErrorAction SilentlyContinue)
    try {
        switch ($name) {
            'T10-folder-precreated' { $null = (Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $root + "'")).WaitForExit(60000) }
            'T10-file-held-no-share-delete' { $holder = Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $root + "' | Out-Null; `$h = [System.IO.File]::Open('" + $root + "\held.txt', 'OpenOrCreate', 'ReadWrite', 'ReadWrite'); Start-Sleep -Seconds 600") }
            'T10-file-held-share-delete' { $holder = Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $root + "' | Out-Null; `$h = [System.IO.File]::Open('" + $root + "\held.txt', 'OpenOrCreate', 'ReadWrite', ([System.IO.FileShare]'ReadWrite, Delete')); Start-Sleep -Seconds 600") }
            'T11-junction' { $null = (Invoke-AsPlanter $credential ("New-Item -ItemType Junction -Path '" + $root + "' -Target '" + $canary + "'")).WaitForExit(60000) }
            'T11-hard-link' { $null = (Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $root + "\data' -Force | Out-Null; New-Item -ItemType HardLink -Path '" + $root + "\data\perfy.db' -Target '" + $canary + "\canary.txt'")).WaitForExit(60000) }
            'T11-planted-config' { $null = (Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $root + "' | Out-Null; Set-Content -LiteralPath '" + $root + "\config.toml' -Value '[vendors]'")).WaitForExit(60000) }
            'T11-recreation-loop' { $holder = Invoke-AsPlanter $credential ("while (`$true) { New-Item -ItemType Directory -Path '" + $root + "' -ErrorAction SilentlyContinue | Out-Null; Start-Sleep -Milliseconds 50 }") }
            default { }
        }
        Start-Sleep -Seconds 2
        $entry.before = Get-State
        # Whether the case started from a clean machine (nothing of Perfy left but what this case planted).
        $entry.startedClean = $leftover.Count -eq 0
        $since = [DateTime]::Now
        $entry.installExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core') (Join-Path $Results ($name + '-install.log'))
        if (@(0, 3010) -notcontains $entry.installExitCode) { $entry.events = Get-FailureEvent $since }
        if ($null -ne $holder -and -not $holder.HasExited) { $holder.Kill() }
        $entry.afterInstall = Get-State
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $codes = @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))
        if ($codes.Count -eq 1) { $productCode = [string]$codes[0] }
        if ($codes.Count -eq 1) {
            if ($name -ceq 'T13-purge-junction-in-data') { $null = New-Item -ItemType Junction -Path ($root + '\data\link') -Target $canary }
            if ($name -ceq 'T13-purge-tampered-root') { & (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $root /setowner $planter | Out-Null }
            if ($name -ceq 'T13-purge-quarantine') {
                Stop-Service -Name 'Perfy'
                Rename-Item -LiteralPath $root -NewName 'Perfy.quarantine-20261206T120000Z-0123456789abcdef'
                $foreign = 'C:\ProgramData\Perfy.quarantine-20261206T120000Z-fedcba9876543210'
                $null = (Invoke-AsPlanter $credential ("New-Item -ItemType Directory -Path '" + $foreign + "' | Out-Null; Set-Content -LiteralPath '" + $foreign + "\keep.txt' -Value 'k'")).WaitForExit(60000)
                $entry.beforeUninstall = Get-State
            }
            $purge = if ($c[3]) { ' PERFY_PURGE=1' } else { '' }
            $entry.uninstallExitCode = Invoke-Msiexec ('/x ' + $productCode + $purge) (Join-Path $Results ($name + '-uninstall.log'))
            # R475-F2: a removal that failed (a purge refused) leaves the product installed; it is recorded and
            # removed again without the purge, so that the next case starts from a clean machine.
            $left = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))
            $entry.productsAfterUninstall = $left.Count
            if ($left.Count -eq 1) { $entry.cleanupUninstallExitCode = Invoke-Msiexec ('/x ' + [string]$left[0]) (Join-Path $Results ($name + '-cleanup-uninstall.log')) }
        }
        $entry.afterUninstall = Get-State
        $entry.canaryIntact = (Test-Path -LiteralPath (Join-Path $canary 'canary.txt')) -and ([System.IO.File]::ReadAllText((Join-Path $canary 'canary.txt')) -ceq 'canary')
    }
    catch { $entry.error = $_.Exception.Message }
    finally {
        if ($null -ne $holder -and -not $holder.HasExited) { $holder.Kill() }
        Invoke-PlantRemoval
    }
    $null = $report.cases.Add($entry)
}

# The installer's windows and their controls through UI Automation (item 211). Windows Installer's dialog buttons do
# not all report the invoke pattern (the T16 and T17 runs of 0.1.976 found the window but no button), so a button is
# any element of control type Button or of class Button that is not a check box. 211c: it is pressed with the message
# a click sends to its dialog, WM_COMMAND with BN_CLICKED and the button's control id, posted (never blocking), and
# the dialog is then awaited until Windows Installer destroys it; it is never pressed twice (Invoke-SetupButton).
$script:uiaLoaded = $false
function Initialize-SetupUia {
    if ($script:uiaLoaded) { return }
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
    Add-Type -Namespace PerfySandbox -Name Win32 -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool PostMessageW(System.IntPtr hWnd, uint msg, System.IntPtr wParam, System.IntPtr lParam);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern System.IntPtr GetParent(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern int GetDlgCtrlID(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool IsWindow(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool IsWindowEnabled(System.IntPtr hWnd);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
[DllImport("user32.dll")] static extern bool GetClientRect(System.IntPtr hWnd, out RECT r);
[DllImport("user32.dll")] static extern System.IntPtr SetThreadDpiAwarenessContext(System.IntPtr context);
[DllImport("user32.dll")] static extern uint GetDpiForWindow(System.IntPtr hWnd);
[DllImport("user32.dll")] static extern System.IntPtr GetDC(System.IntPtr hWnd);
[DllImport("user32.dll")] static extern int ReleaseDC(System.IntPtr hWnd, System.IntPtr dc);
[DllImport("user32.dll")] static extern int GetWindowLongW(System.IntPtr hWnd, int index);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(System.IntPtr hWnd, System.Text.StringBuilder text, int count);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int DrawTextW(System.IntPtr dc, string text, int count, ref RECT r, uint format);
[DllImport("gdi32.dll", CharSet = CharSet.Unicode)] static extern System.IntPtr CreateFontW(int h, int w, int e, int o, int weight, uint i, uint u, uint s, uint charset, uint outPrecision, uint clipPrecision, uint quality, uint pitch, string face);
[DllImport("gdi32.dll")] static extern System.IntPtr SelectObject(System.IntPtr dc, System.IntPtr o);
[DllImport("gdi32.dll")] static extern bool DeleteObject(System.IntPtr o);
// Item 216: the control's text, the height in pixels it needs when wrapped as the control draws it (Segoe UI 9 pt,
// the package's PerfyFont, at the window's dpi; a check box's text starts after its box) and the height it has.
public static string[] Fit(System.IntPtr h, bool checkBox) {
    System.IntPtr old = SetThreadDpiAwarenessContext(new System.IntPtr(-4));
    try {
        var sb = new System.Text.StringBuilder(4096); GetWindowTextW(h, sb, 4096);
        string text = sb.ToString();
        int dpi = (int)GetDpiForWindow(h); if (dpi == 0) { dpi = 96; }
        RECT client; GetClientRect(h, out client);
        int width = client.Right - (checkBox ? (16 * dpi + 48) / 96 : 0);
        bool noPrefix = (GetWindowLongW(h, -16) & 0x80) != 0;
        System.IntPtr dc = GetDC(h);
        System.IntPtr font = CreateFontW(-(9 * dpi + 36) / 72, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI");
        System.IntPtr previous = SelectObject(dc, font);
        RECT need = new RECT(); need.Right = width;
        try { DrawTextW(dc, text, -1, ref need, 0x400u | 0x10u | (noPrefix && !checkBox ? 0x800u : 0u)); }
        finally { SelectObject(dc, previous); DeleteObject(font); ReleaseDC(h, dc); }
        return new string[] { text, need.Bottom.ToString(System.Globalization.CultureInfo.InvariantCulture), client.Bottom.ToString(System.Globalization.CultureInfo.InvariantCulture) };
    }
    finally { SetThreadDpiAwarenessContext(old); }
}
'@
    $script:uiaLoaded = $true
}
function Get-SetupWindow {
    # The installer's top-level windows by title ("Perfy setup"), whichever msiexec process owns them.
    $ae = [System.Windows.Automation.AutomationElement]
    return @($ae::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { ([string]$_.Current.Name) -like 'Perfy*' })
}
function Read-SetupWindow($Window) {
    # Its texts, buttons (name, enabled, element) and check boxes (name, checked).
    $texts = @(); $buttons = @(); $boxes = @()
    $button = [System.Windows.Automation.ControlType]::Button
    $check = [System.Windows.Automation.ControlType]::CheckBox
    foreach ($e in $Window.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) {
        $label = ([string]$e.Current.Name).Replace('&', '')
        $type = $e.Current.ControlType
        if ($type -eq $check) {
            $state = ''
            try { $state = [string]$e.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState } catch { $state = 'unknown' }
            $boxes += [pscustomobject]@{ name = $label; checked = ($state -ceq 'On'); element = $e }
        }
        elseif (($type -eq $button) -or ([string]$e.Current.ClassName -ceq 'Button')) {
            $buttons += [pscustomobject]@{ name = $label; enabled = [bool]$e.Current.IsEnabled; element = $e }
        }
        elseif ($label -ne '') { $texts += $label }
    }
    return [pscustomobject]@{ title = [string]$Window.Current.Name; texts = [string[]]$texts; buttons = @($buttons); boxes = @($boxes) }
}
function Get-TextOverflow($Window) {
    # Item 216: each visible text and check box of the window whose text needs more lines than its control shows
    # (0.1.995 clipped five texts of the setup page at 150 %), as 'text: needs N px, has M px'. Empty when all fit.
    $out = @()
    foreach ($e in $Window.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) {
        # A dialog destroyed or rebuilt meanwhile ends its elements; the measure skips them, as Read-SetupWindow does.
        $fit = $null
        try {
            $h = [System.IntPtr][int]$e.Current.NativeWindowHandle
            if (($h -eq [System.IntPtr]::Zero) -or -not [PerfySandbox.Win32]::IsWindowVisible($h)) { continue }
            $class = [string]$e.Current.ClassName
            $checkBox = $e.Current.ControlType -eq [System.Windows.Automation.ControlType]::CheckBox
            if (($class -cne 'Static') -and -not $checkBox) { continue }
            $fit = [PerfySandbox.Win32]::Fit($h, $checkBox)
        }
        catch { continue }
        if (($fit[0] -ne '') -and ([int]$fit[1] -gt [int]$fit[2])) { $out += ($fit[0] + ': needs ' + $fit[1] + ' px, has ' + $fit[2] + ' px') }
    }
    return [string[]]$out
}
function Invoke-SetupButton($Button, [int]$WaitSeconds = 300) {
    # Presses the button once and waits until its dialog is gone; returns how it was pressed and, when the dialog
    # outlived the wait, '; the dialog stayed open'.
    # 211c (T17b of 0.1.981): BM_CLICK sent to a button of a dialog that is not active may do nothing (Microsoft's
    # BM_CLICK page), and the harness brought the progress dialog to the front, not the Restart Manager dialog that
    # Windows Installer shows over it: Close and continue was pressed nineteen times and never ran (its Publish of
    # PERFY_RM_TRIED would have hidden the button at once; the client log shows no RMShutdownAndRestart). The press is
    # now WM_COMMAND (0x0111) with BN_CLICKED (0) and the button's control id, posted to the button's parent dialog,
    # as a click notifies it; once, with BM_CLICK (0x00F5) posted after 20 s only if the button is still visible and
    # enabled (a press that ran hides Close and continue, or ends the dialog).
    $e = $Button.element
    $h = [System.IntPtr][int]$e.Current.NativeWindowHandle
    if ($h -eq [System.IntPtr]::Zero) {
        if (-not [bool]$e.GetCurrentPropertyValue([System.Windows.Automation.AutomationElement]::IsInvokePatternAvailableProperty)) { throw 'the button has neither a window nor the invoke pattern' }
        $e.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        return 'invoke'
    }
    $dialog = [PerfySandbox.Win32]::GetParent($h)
    $id = [PerfySandbox.Win32]::GetDlgCtrlID($h)
    if (($dialog -eq [System.IntPtr]::Zero) -or ($id -eq 0)) { throw 'the button has no parent dialog or no control id' }
    if (-not [PerfySandbox.Win32]::PostMessageW($dialog, 0x0111, [System.IntPtr]($id -band 0xFFFF), $h)) { throw 'PostMessageW WM_COMMAND failed' }
    $by = 'WM_COMMAND'
    $start = [DateTime]::UtcNow
    $deadline = $start.AddSeconds($WaitSeconds)
    while ([PerfySandbox.Win32]::IsWindow($dialog)) {
        if ([DateTime]::UtcNow -ge $deadline) { return ($by + '; the dialog stayed open') }
        if (($by -ceq 'WM_COMMAND') -and ([DateTime]::UtcNow -ge $start.AddSeconds(20)) -and [PerfySandbox.Win32]::IsWindowVisible($h) -and [PerfySandbox.Win32]::IsWindowEnabled($h)) {
            $null = [PerfySandbox.Win32]::SetForegroundWindow($dialog)
            $null = [PerfySandbox.Win32]::PostMessageW($h, 0x00F5, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
            $by = 'WM_COMMAND, then BM_CLICK'
        }
        Start-Sleep -Milliseconds 250
    }
    return $by
}
function Save-Screen([string]$Path) {
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = New-Object System.Drawing.Bitmap($bounds.Width, $bounds.Height)
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
        $graphics.Dispose()
        $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    }
    finally { $bitmap.Dispose() }
}

# BC-2919 (msi-tests.md, "Error dialog in full UI"): with rollback disabled by machine policy, the launch condition
# NOT RollbackDisabled fails; in full UI its message must show in the Error dialog with an OK button, not internal
# error 2814. The dialog's texts and buttons are read through UI Automation, a screenshot is saved, OK is pressed.
if (@($selected | Where-Object { $_[0] -ceq $dialogCase }).Count -gt 0) {
    $entry = [ordered]@{ name = $dialogCase; planted = 'DisableRollback = 1 under HKLM\SOFTWARE\Policies\Microsoft\Windows\Installer' }
    $policy = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Installer'
    $p = $null
    try {
        $null = New-Item -Path $policy -Force
        $null = New-ItemProperty -Path $policy -Name 'DisableRollback' -PropertyType DWord -Value 1 -Force
        Initialize-SetupUia
        $p = Start-Process -FilePath $msiexec -ArgumentList ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' /l*vx ' + (Join-Path $Results ($dialogCase + '-install.log'))) -PassThru
        # Wait for a dialog with a button other than Cancel (the "preparing" dialog has Cancel only).
        $texts = @(); $buttons = @(); $deadline = [DateTime]::UtcNow.AddSeconds(120)
        while ([DateTime]::UtcNow -lt $deadline -and -not $p.HasExited) {
            Start-Sleep -Seconds 1
            $texts = @(); $buttons = @(); $window = $null
            foreach ($w in @(Get-SetupWindow)) {
                $read = Read-SetupWindow $w
                $texts += $read.texts; $buttons += $read.buttons
                if (@($read.buttons | Where-Object { $_.name -cne 'Cancel' }).Count -gt 0) { $window = $w }
            }
            if ($null -ne $window) { break }
        }
        Start-Sleep -Seconds 2
        $entry.dialogTexts = [string[]]$texts
        $entry.dialogButtons = [string[]]@($buttons | ForEach-Object { $_.name })
        $entry.shows2814 = @($texts | Where-Object { $_ -match '2814' }).Count -gt 0
        $entry.showsMessage = @($texts | Where-Object { $_ -match 'DisableRollback policy' }).Count -gt 0
        Save-Screen (Join-Path $Results ($dialogCase + '.png'))
        if ($null -ne $window) { $entry.textOverflow = Get-TextOverflow $window }
        $ok =@($buttons | Where-Object { $_.name -ceq 'OK' })
        if (($ok.Count -eq 1) -and ($null -ne $window)) { $entry.closedBy = 'OK by ' + (Invoke-SetupButton $ok[0] 60) }
        else {
            # No OK button found: close the installer's windows instead (the Error dialog's close is its OK).
            foreach ($w in @(Get-SetupWindow)) { $w.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close() }
            $entry.closedBy = 'window close'
        }
        # D-07 (item 211): the page after a launch-condition refusal claims no rollback (nothing had started).
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ([DateTime]::UtcNow -lt $deadline -and -not $p.HasExited) {
            Start-Sleep -Seconds 1
            $page = @(Get-SetupWindow | ForEach-Object { [pscustomobject]@{ window = $_; read = (Read-SetupWindow $_) } } | Where-Object { @($_.read.buttons | Where-Object { $_.name -ceq 'Finish' }).Count -gt 0 })
            if ($page.Count -gt 0) {
                $entry.finalPageTexts = [string[]]$page[0].read.texts
                $entry.finalPageClaimsRollback = @($page[0].read.texts | Where-Object { $_ -match 'rolled the changes back' }).Count -gt 0
                Save-Screen (Join-Path $Results ($dialogCase + '-final.png'))
                $entry.finalPageOverflow = Get-TextOverflow $page[0].window
                $entry.finalPageClosedBy = Invoke-SetupButton @($page[0].read.buttons | Where-Object { $_.name -ceq 'Finish' })[0] 60
                break
            }
        }
        if ($p.WaitForExit(60000)) { $entry.installExitCode = $p.ExitCode } else { $entry.installExitCode = 'still running after OK; stopped' }
        # D-06 (item 211): with the policy set after the install, the removal still runs.
        Remove-ItemProperty -Path $policy -Name 'DisableRollback' -ErrorAction SilentlyContinue
        $entry.policyInstallExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' READER_SID=' + $readerSid) (Join-Path $Results ($dialogCase + '-quiet-install.log'))
        $null = New-ItemProperty -Path $policy -Name 'DisableRollback' -PropertyType DWord -Value 1 -Force
        $installer = New-Object -ComObject WindowsInstaller.Installer
        # 486 (R475-F2 a): no commit action runs while rollback is disabled, so a removal that asks for the
        # data's deletion is refused (PerfyRefusePurgeWithoutRollback, 1603) and the product stays.
        foreach ($code in @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
            $entry.purgeUnderPolicyExitCode = Invoke-Msiexec ('/x ' + [string]$code + ' PERFY_PURGE=1') (Join-Path $Results ($dialogCase + '-purge-under-policy.log'))
        }
        $entry.productsAfterPurgeUnderPolicy = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}')).Count
        foreach ($code in @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
            $entry.uninstallUnderPolicyExitCode = Invoke-Msiexec ('/x ' + [string]$code) (Join-Path $Results ($dialogCase + '-uninstall-under-policy.log'))
        }
        $entry.productsAfterUninstall = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}')).Count
        # What a removal under the policy leaves (no commit action ran): the data root and HKLM\SOFTWARE\Perfy.
        $entry.afterUninstallUnderPolicy = Get-State
        $left = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64).OpenSubKey('SOFTWARE\Perfy')
        $entry.perfyKeyAfterUninstall = if ($null -eq $left) { $null } else { [ordered]@{ values = [string[]]@($left.GetValueNames() | Sort-Object); subkeys = [string[]]@($left.GetSubKeyNames() | Sort-Object) } }
        if ($null -ne $left) { $left.Dispose() }
    }
    catch { $entry.error = $_.Exception.Message }
    finally {
        if ($null -ne $p -and -not $p.HasExited) { $p.Kill() }
        Remove-ItemProperty -Path $policy -Name 'DisableRollback' -ErrorAction SilentlyContinue
        $installer = New-Object -ComObject WindowsInstaller.Installer
        foreach ($code in @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
            $null = Invoke-Msiexec ('/x ' + [string]$code) (Join-Path $Results ($dialogCase + '-cleanup-uninstall.log'))
        }
    }
    $null = $report.cases.Add($entry)
}

# Item 211 (D-02, msi-tests.md MSI-T18): a double-clicked first install works. The installer starts with the full
# user interface, as the Sandbox's signed-in account (as a double-click in File Explorer does); the setup dialog must
# show Install enabled and name that account as the reader; Install, then Finish; the product is installed with
# ReaderSid equal to that account's SID, the Perfy service runs, and the hardware sensors service is installed only when
# its box was shown checked. Then it is removed quietly.
if (@($selected | Where-Object { $_[0] -ceq $firstInstallCase }).Count -gt 0) {
    $entry = [ordered]@{ name = $firstInstallCase; planted = 'nothing: a full-UI first install as a double-click' }
    $p = $null
    try {
        Initialize-SetupUia
        $me = [System.Security.Principal.WindowsIdentity]::GetCurrent()
        $entry.signedInSid = $me.User.Value
        $entry.clientElevated = (New-Object System.Security.Principal.WindowsPrincipal($me)).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
        $approval = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name 'TypeOfAdminApprovalMode' -ErrorAction SilentlyContinue
        $entry.adminApprovalMode = if ($null -ne $approval) { [int]$approval.TypeOfAdminApprovalMode } else { $null }
        $entry.cpuVendor = [string](Get-ItemProperty -LiteralPath 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0' -Name 'VendorIdentifier').VendorIdentifier
        $log = Join-Path $Results ($firstInstallCase + '-install.log')
        $p = Start-Process -FilePath $msiexec -ArgumentList ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' /l*vx ' + $log) -PassThru
        $dialogs = New-Object System.Collections.ArrayList
        $deadline = [DateTime]::UtcNow.AddSeconds(600)
        while ([DateTime]::UtcNow -lt $deadline -and -not $p.HasExited -and $dialogs.Count -lt 10) {
            Start-Sleep -Seconds 1
            foreach ($w in @(Get-SetupWindow)) {
                $read = $null
                try { $read = Read-SetupWindow $w } catch { continue }
                $names = [string[]]@($read.buttons | ForEach-Object { $_.name })
                $choice = $null
                foreach ($want in @('Install', 'Finish')) { if (($null -eq $choice) -and ($names -ccontains $want)) { $choice = $want } }
                if ($null -eq $choice) { continue }
                $button = @($read.buttons | Where-Object { $_.name -ceq $choice })[0]
                $record = [ordered]@{ texts = $read.texts; buttons = $names; boxes = [object[]]@($read.boxes | ForEach-Object { [ordered]@{ name = $_.name; checked = $_.checked } }); pressed = $choice; enabled = $button.enabled }
                if ($choice -ceq 'Install') {
                    $entry.installEnabled = $button.enabled
                    $entry.setupTexts = $read.texts
                    $entry.setupBoxes = $record.boxes
                    $entry.readerNamed = @($read.texts | Where-Object { $_ -match 'readable by this Windows account' }).Count -gt 0
                    $entry.amdTextShown = @($read.texts | Where-Object { $_ -match 'AMD|Ryzen' }).Count -gt 0
                    Save-Screen (Join-Path $Results ($firstInstallCase + '-setup.png'))
                    $entry.setupOverflow = Get-TextOverflow $w
                    if (-not $button.enabled) { $record.pressed = 'Cancel (Install disabled)'; $null = $dialogs.Add($record); $choice = 'Cancel'; $button = @($read.buttons | Where-Object { $_.name -ceq 'Cancel' })[0] }
                }
                if ($choice -ceq 'Finish') { $entry.exitTexts = $read.texts; Save-Screen (Join-Path $Results ($firstInstallCase + '-exit.png')); $entry.exitOverflow = Get-TextOverflow $w }
                if ($record.pressed -ceq $choice) { $null = $dialogs.Add($record) }
                try { $record.by = Invoke-SetupButton $button 120 } catch { $null = $dialogs.Add([ordered]@{ error = ('pressing ' + $choice + ': ' + $_.Exception.Message) }) }
                break
            }
        }
        if ($p.WaitForExit(60000)) { $entry.installExitCode = $p.ExitCode } else { $entry.installExitCode = 'still running; stopped' }
        $entry.dialogs = [object[]]$dialogs
        $key = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Perfy' -ErrorAction SilentlyContinue
        $entry.readerSid = if ($null -ne $key) { [string]$key.ReaderSid } else { '' }
        $entry.readerIsSignedInAccount = ($entry.readerSid -ceq $entry.signedInSid)
        $entry.state = Get-State
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $codes = @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))
        $entry.features = [ordered]@{}
        foreach ($code in $codes) { foreach ($f in 'Core', 'FrameTiming', 'Broker') { $entry.features[$f] = [int]$installer.FeatureState([string]$code, $f) } }
        if (Test-Path -LiteralPath $log) {
            $entry.logLines = [string[]]@(Get-Content -LiteralPath $log | Where-Object { $_ -match 'reader .* is |PERFY_UI_READER|Property\(S\): READER_SID|SetPerfyReaderFromUi|SetPerfyUiReader' } | Select-Object -First 40)
        }
        # Item 216: the maintenance page (the installed package opened again, as Modify in Settings > Apps does) and
        # the page after Cancel are measured and photographed, then closed; nothing is changed.
        if ($codes.Count -eq 1) {
            $m = Start-Process -FilePath $msiexec -ArgumentList ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package)) -PassThru
            try {
                $deadline = [DateTime]::UtcNow.AddSeconds(180)
                $want = 'Cancel'
                while ([DateTime]::UtcNow -lt $deadline -and -not $m.HasExited) {
                    Start-Sleep -Seconds 1
                    foreach ($w in @(Get-SetupWindow)) {
                        $read = $null
                        try { $read = Read-SetupWindow $w } catch { continue }
                        $names = [string[]]@($read.buttons | ForEach-Object { $_.name })
                        if (($want -ceq 'Cancel') -and ($names -ccontains 'Repair')) {
                            $entry.maintenanceTexts = $read.texts
                            $entry.maintenanceOverflow = Get-TextOverflow $w
                            Save-Screen (Join-Path $Results ($firstInstallCase + '-maintenance.png'))
                            $null = Invoke-SetupButton @($read.buttons | Where-Object { $_.name -ceq 'Cancel' })[0] 60
                            $want = 'Finish'
                            break
                        }
                        if (($want -ceq 'Finish') -and ($names -ccontains 'Finish')) {
                            $entry.cancelledOverflow = Get-TextOverflow $w
                            Save-Screen (Join-Path $Results ($firstInstallCase + '-cancelled.png'))
                            $null = Invoke-SetupButton @($read.buttons | Where-Object { $_.name -ceq 'Finish' })[0] 60
                            $want = 'done'
                            break
                        }
                    }
                    if ($want -ceq 'done') { break }
                }
                $entry.maintenancePages = $want
            }
            finally { if (-not $m.WaitForExit(30000)) { $m.Kill() } }
        }
    }
    catch { $entry.error = $_.Exception.Message }
    finally {
        if ($null -ne $p -and -not $p.HasExited) { $p.Kill() }
        $installer = New-Object -ComObject WindowsInstaller.Installer
        foreach ($code in @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
            $entry.uninstallExitCode = Invoke-Msiexec ('/x ' + [string]$code) (Join-Path $Results ($firstInstallCase + '-uninstall.log'))
        }
    }
    $null = $report.cases.Add($entry)
}

# Item 207 (R13-F01; msi-tests.md "Upgrade closes the agent"): a double-clicked upgrade must close the running agent
# through Restart Manager (the MsiRMFilesInUse dialog) so that no agent of the older version is left. 211b: two
# variants. T17 runs the agent as the account that runs the upgrade, as on a real PC (the Sandbox's own account; the
# agent refuses an elevated token, so it starts through a one-shot scheduled task of that account with the interactive
# logon type and the limited run level, which Task Scheduler starts in the signed-in session with the account's
# non-administrator token; 211c: runas /trustlevel started nothing in the run of 0.1.981). The task is deleted after
# the case. T17b runs it as the standard account: Restart Manager cannot close another user's application gracefully
# (RmUnknownApp, seen 2026-11-10 with 0.1.980), so the package's forced shutdown (MSIRMSHUTDOWN 1) ends it, or the
# dialog's second showing says that it could not and offers Exit only: it never loops. Each case records "failed",
# the reasons it did not meet its expectation (msi-tests.md, MSI-T17), empty when it did.
function Get-AgentProcess {
    # The running perfy-agent processes as "<id>@<start time, UTC>" (the start time tells a reused id apart).
    return [string[]]@(Get-Process -Name 'perfy-agent' -ErrorAction SilentlyContinue | ForEach-Object {
            $start = ''
            try { $start = $_.StartTime.ToUniversalTime().ToString('o', $inv) } catch { $start = 'unknown' }
            [string]$_.Id + '@' + $start
        })
}
$agentTasks = New-Object System.Collections.ArrayList
function Invoke-AgentProcess([bool]$SameAccount, [string]$Arguments) {
    $agentExe = 'C:\Program Files\Perfy\perfy-agent.exe'
    if ($SameAccount) {
        $task = 'PerfySandboxAgent-' + [guid]::NewGuid().ToString('N')
        $action = New-ScheduledTaskAction -Execute $agentExe -Argument $Arguments -WorkingDirectory 'C:\Program Files\Perfy'
        $principal = New-ScheduledTaskPrincipal -UserId ([System.Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive -RunLevel Limited
        $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
        $null = Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Settings $settings -Force
        $null = $agentTasks.Add($task)
        Start-ScheduledTask -TaskName $task
    }
    else {
        $null = Start-Process -FilePath $agentExe -ArgumentList $Arguments -WorkingDirectory 'C:\Program Files\Perfy' -Credential $credential -LoadUserProfile -WindowStyle Hidden -PassThru
    }
}
foreach ($variant in @(@($upgradeCase, $true), @($upgradeOtherCase, $false))) {
    $caseName = [string]$variant[0]
    $sameAccount = [bool]$variant[1]
    if (@($selected | Where-Object { $_[0] -ceq $caseName }).Count -eq 0) { continue }
    $entry = [ordered]@{ name = $caseName; planted = $(if ($sameAccount) { 'the agent of the older package running as the account that runs the full-UI upgrade (non-administrator token)' } else { 'the agent of the older package running as the standard account during a full-UI upgrade' }) }
    $agentExe = 'C:\Program Files\Perfy\perfy-agent.exe'
    $p = $null
    try {
        if ($UpgradeFrom -eq '') {
            $entry.skipped = 'no -UpgradeFrom package (scripts\dev\sandbox-msi-tests.ps1 -UpgradeFrom <older .msi>)'
        }
        else {
            $entry.olderPackage = [System.IO.Path]::GetFileName($UpgradeFrom)
            $entry.olderSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $UpgradeFrom).Hash
            $reader = if ($sameAccount) { [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value } else { $readerSid }
            $entry.readerIsUpgradeAccount = $sameAccount
            $entry.installExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($UpgradeFrom) + ' READER_SID=' + $reader + ' ADDLOCAL=Core') (Join-Path $Results ($caseName + '-install.log'))
            $entry.agentFileBefore = [string](Get-Item -LiteralPath $agentExe).VersionInfo.FileVersion
            Invoke-AgentProcess $sameAccount '--supervise'
            $before = @()
            $deadline = [DateTime]::UtcNow.AddSeconds(60)
            while ([DateTime]::UtcNow -lt $deadline) {
                $before = @(Get-AgentProcess)
                if ($before.Count -ge 2) { break }
                Start-Sleep -Seconds 1
            }
            $entry.agentsBefore = $before
            if ($sameAccount) {
                # The task's last result: 267009 (0x41301) while the agent runs; 5 when the agent refused the token
                # (exit::REFUSED, 3 in packages before item 292 follow-up review I-8; an elevated token: User Account
                # Control off makes every token of an administrator elevated).
                $entry.agentTaskResult = @($agentTasks | ForEach-Object { [string](Get-ScheduledTaskInfo -TaskName $_).LastTaskResult })
                $entry.userAccountControlOn = $userAccountControlOn
            }
            if ($before.Count -eq 0) { throw 'the agent of the older package did not start (agentsBefore is empty); nothing to close' }
            Initialize-SetupUia
            $upgradeLog = Join-Path $Results ($caseName + '-upgrade.log')
            $upgradeStart = [DateTime]::UtcNow
            $p = Start-Process -FilePath $msiexec -ArgumentList ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' /l*vx ' + $upgradeLog) -PassThru
            # Each dialog with a button to press: its texts (the list items among them), its buttons and the one pressed,
            # in this order of preference: Close and continue (Restart Manager), Install, Ignore (FilesInUse), No (a
            # restart question), Finish, Exit (the Restart Manager dialog's second showing, which offers no Close). 211c:
            # each dialog is pressed once and awaited until it is destroyed (Invoke-SetupButton); one that stays open
            # ends the case (closeHung). At most $maxDialogs entries: more means a dialog that comes back.
            $dialogs = New-Object System.Collections.ArrayList
            $maxDialogs = 8
            $deadline = [DateTime]::UtcNow.AddSeconds(900)
            while ([DateTime]::UtcNow -lt $deadline -and -not $p.HasExited -and -not $entry.Contains('closeHung')) {
                if ($dialogs.Count -ge $maxDialogs) { $entry.dialogsCapped = $true; break }
                Start-Sleep -Seconds 1
                foreach ($w in @(Get-SetupWindow)) {
                    $read = $null
                    try { $read = Read-SetupWindow $w } catch { continue }
                    $texts = $read.texts
                    $buttons = @($read.buttons | Where-Object { $_.enabled })
                    $names = [string[]]@($buttons | ForEach-Object { $_.name })
                    $choice = $null
                    foreach ($want in @('Close and continue', 'Install', 'Upgrade', 'Ignore', 'No', 'Finish')) {
                        if (($null -eq $choice) -and ($names -ccontains $want)) { $choice = $want }
                    }
                    if (($null -eq $choice) -and (@($texts | Where-Object { $_ -match 'could not close' }).Count -gt 0) -and ($names -ccontains 'Exit')) { $choice = 'Exit' }
                    if (($null -eq $choice) -or ($dialogs.Count -ge $maxDialogs)) { continue }
                    $null = $dialogs.Add([ordered]@{ texts = [string[]]$texts; buttons = $names; pressed = $choice; overflow = (Get-TextOverflow $w) })
                    if (@('Close and continue', 'Ignore', 'Exit') -ccontains $choice) {
                        Save-Screen (Join-Path $Results ($caseName + '-files-in-use-' + $dialogs.Count + '.png'))
                    }
                    $button = @($buttons | Where-Object { $_.name -ceq $choice })[0]
                    try {
                        $by = Invoke-SetupButton $button 300
                        $dialogs[$dialogs.Count - 1].by = $by
                        if ($by.Contains('stayed open')) { $entry.closeHung = $choice }
                    }
                    catch { $null = $dialogs.Add([ordered]@{ error = ('pressing ' + $choice + ': ' + $_.Exception.Message) }) }
                    break
                }
            }
            if ($p.WaitForExit(60000)) { $entry.upgradeExitCode = $p.ExitCode } else { $entry.upgradeExitCode = 'still running after the dialogs; stopped' }
            $entry.dialogs = [object[]]$dialogs
            $entry.restartManagerDialogCount = @($dialogs | Where-Object { $_.Contains('pressed') -and ($_.pressed -ceq 'Close and continue') }).Count
            $entry.restartManagerDialogShown = $entry.restartManagerDialogCount -gt 0
            # 211b: Close and continue is offered once; a second showing says the programs could not be closed.
            $entry.closeFailedShown = @($dialogs | Where-Object { $_.Contains('pressed') -and ($_.pressed -ceq 'Exit') }).Count -gt 0
            $entry.filesInUseDialogShown = @($dialogs | Where-Object { $_.Contains('pressed') -and ($_.pressed -ceq 'Ignore') }).Count -gt 0
            $rmDialogs = $entry.restartManagerDialogCount + @($dialogs | Where-Object { $_.Contains('pressed') -and ($_.pressed -ceq 'Exit') }).Count
            # Restart Manager restarts the registered supervisor only as the signed-in user, not elevated; the count
            # records what happened (DEC-111).
            Start-Sleep -Seconds 15
            $after = @(Get-AgentProcess)
            $entry.agentsAfter = $after
            $entry.preUpgradeAgentsLeft = [string[]]@($before | Where-Object { $after -ccontains $_ })
            $entry.agentsStartedSinceUpgrade = @($after | Where-Object { $before -cnotcontains $_ }).Count
            $entry.agentFileAfter = [string](Get-Item -LiteralPath $agentExe).VersionInfo.FileVersion
            $entry.upgradeSeconds = [int]([DateTime]::UtcNow - $upgradeStart).TotalSeconds
            if (Test-Path -LiteralPath $upgradeLog) {
                $entry.logLines = [string[]]@(Get-Content -LiteralPath $upgradeLog | Where-Object { $_ -match 'RESTART MANAGER|RMFilesInUse|FilesInUse|RMShutdownAndRestart|MSIRMSHUTDOWN|ReplacedInUseFiles|MsiSystemRebootPending|ScheduleReboot|perfy-agent' } | Select-Object -First 80)
            }
            # The window's start (Start Perfy agent): the supervisor with --replace runs, and takes the place of any
            # agent left running.
            $beforeReplace = @(Get-AgentProcess)
            Invoke-AgentProcess $sameAccount '--supervise --replace'
            Start-Sleep -Seconds 15
            $entry.agentsAfterReplaceStart = [string[]]@(Get-AgentProcess)
            $entry.replaceStartRuns = @($entry.agentsAfterReplaceStart | Where-Object { $beforeReplace -cnotcontains $_ }).Count -gt 0
            # The expectations (msi-tests.md, MSI-T17): no dialog that stays or comes back, at most two Restart
            # Manager dialogs; T17 closes the agent and upgrades; T17b closes it (forced) or ends through the "could
            # not close" page and Exit.
            $failed = New-Object System.Collections.ArrayList
            if ($entry.Contains('closeHung')) { $null = $failed.Add('a dialog stayed open after ' + $entry.closeHung) }
            if ($entry.Contains('dialogsCapped')) { $null = $failed.Add('more than ' + $maxDialogs + ' dialogs') }
            if ($rmDialogs -gt 2) { $null = $failed.Add([string]$rmDialogs + ' Restart Manager dialogs') }
            $closed = ($entry.upgradeExitCode -eq 0) -and ($entry.preUpgradeAgentsLeft.Count -eq 0)
            if ($sameAccount -and -not $closed) { $null = $failed.Add('the agent was not closed or the upgrade did not succeed') }
            if (-not $sameAccount -and -not $closed -and -not $entry.closeFailedShown) { $null = $failed.Add('neither closed nor the "could not close" page with Exit') }
            $entry.failed = [string[]]$failed
        }
    }
    catch { $entry.error = $_.Exception.Message; $entry.failed = [string[]]@($_.Exception.Message) }
    finally {
        if ($null -ne $p -and -not $p.HasExited) { $p.Kill() }
        Get-Process -Name 'perfy-agent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        foreach ($task in @($agentTasks)) { Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue }
        $agentTasks.Clear()
        if ($UpgradeFrom -ne '') {
            $installer = New-Object -ComObject WindowsInstaller.Installer
            foreach ($code in @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
                $entry.uninstallExitCode = Invoke-Msiexec ('/x ' + [string]$code) (Join-Path $Results ($caseName + '-uninstall.log'))
            }
            Invoke-PlantRemoval
        }
    }
    $null = $report.cases.Add($entry)
}
# MSI-T25 (item 211, DQ-2; 211b M1; 211c): the maintenance dialog's PERFY_RECONFIGURE and PERFY_PURGE and the
# client's PERFY_UI_READER are secure, so a standard user's msiexec passes them; Windows Installer runs a standard
# user's maintenance of this per-machine product elevated (the run of 0.1.981 added the broker and removed Frame
# timing). As the standard account, against a product the administrator installed: a feature change with
# PERFY_RECONFIGURE, a feature removal with it, a removal with PERFY_PURGE; then, with no product, a first install
# with another account's SID in PERFY_UI_READER. Expected for each: refused and nothing changed (the product, its features,
# C:\ProgramData\Perfy and the reader). With User Account Control off the package refuses it
# (PerfyRefuseStandardUserChange, AdminUser unset: exit code 1603 with the action's Return value 3 in the log); with it
# on AdminUser is set, and the engine refuses it (error 1730, exit code 1603) or the package does
# (PerfyRefuseMixedRemoval, item 716). A repair changes nothing: refused with User Account Control off, run with it on. A run that waits for a prompt is ended after its time and recorded as such.
function Get-PerfyKeyHash {
    # 214b (review L2 of 214): every key and value under HKLM\SOFTWARE\Perfy, so that a partial run of a custom action
    # that writes there is seen, not only ReaderSid.
    $lines = New-Object System.Collections.Generic.List[string]
    $keys = @(Get-Item -LiteralPath 'HKLM:\SOFTWARE\Perfy' -ErrorAction SilentlyContinue) + @(Get-ChildItem -LiteralPath 'HKLM:\SOFTWARE\Perfy' -Recurse -ErrorAction SilentlyContinue)
    foreach ($k in @($keys | Where-Object { $null -ne $_ })) {
        $lines.Add('[' + $k.Name + ']')
        foreach ($n in @($k.GetValueNames() | Sort-Object)) {
            $v = $k.GetValue($n, $null, 'DoNotExpandEnvironmentNames')
            if ($v -is [byte[]]) { $v = [System.BitConverter]::ToString($v) } elseif ($v -is [array]) { $v = $v -join '|' }
            $lines.Add($n + '=' + [string]$v)
        }
    }
    if ($lines.Count -eq 0) { return '' }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { return [System.BitConverter]::ToString($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes(($lines -join "`n")))).Replace('-', '') }
    finally { $sha.Dispose() }
}
function Get-ProductState {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $codes = @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))
    $features = [ordered]@{}
    foreach ($code in $codes) {
        foreach ($f in 'Core', 'FrameTiming', 'Broker') {
            try { $features[$f] = [int]$installer.FeatureState([string]$code, $f) } catch { $features[$f] = 'unknown' }
        }
    }
    $key = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Perfy' -ErrorAction SilentlyContinue
    return [ordered]@{
        products    = [string[]]@($codes | ForEach-Object { [string]$_ })
        features    = $features
        programData = (Test-Path -LiteralPath $root)
        readerSid   = $(if ($null -ne $key) { [string]$key.ReaderSid } else { '' })
        perfyKey    = (Get-PerfyKeyHash)
        services    = (@(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) -join ',')
    }
}
function Test-FeatureState($State, [int]$Core, [int]$FrameTiming, [int]$Broker) {
    $f = $State.features
    return (@($State.products).Count -eq 1) -and ($f['Core'] -eq $Core) -and ($f['FrameTiming'] -eq $FrameTiming) -and ($f['Broker'] -eq $Broker)
}
function Invoke-AsStandardUser([string]$Arguments, [int]$Seconds) {
    $p = Start-Process -FilePath $msiexec -ArgumentList $Arguments -Credential $credential -LoadUserProfile -WindowStyle Hidden -PassThru
    # 211c: the exit code of a process started with -Credential reads empty unless its handle is opened at once
    # (the run of 0.1.981 recorded "" for every run).
    $null = $p.Handle
    if ($p.WaitForExit($Seconds * 1000)) { return [string]$p.ExitCode }
    $p.Kill()
    # Item 716: with User Account Control on, Windows' own request stays open after its installer has ended and keeps
    # the engine busy (the next case's install ended with 1618). This machine holds nothing else that could ask.
    Get-Process -Name 'consent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    return ('no exit after ' + $Seconds + ' s (a prompt was likely waiting); ended')
}
# 214b (review L1 and L2 of 214): each run is judged from its exit code, the state before and after it and its log:
# the action that refused it (Return value 3), whether PerfyBrokerOn ran, and the exit codes that give no verdict
# (a timeout, 1618 another installation in progress, 1639 invalid command line).
function Add-StandardUserRun($Runs, [string]$Name, [string]$Arguments, [bool]$ZeroAccepted) {
    $log = Join-Path $logs ($Name + '.log')
    $previous = ConvertTo-Json -InputObject (Get-ProductState) -Depth 4 -Compress
    $exit = Invoke-AsStandardUser ($Arguments + ' /qn /norestart /l*vx ' + $log) 300
    $after = Get-ProductState
    $text = ''
    if (Test-Path -LiteralPath $log) { $text = [System.IO.File]::ReadAllText($log) }
    $refusedBy = ''
    # PerfyRefuseStandardUserUpgradeChange: packages up to 0.3.485.
    foreach ($a in 'PerfyRefuseStandardUserChange', 'PerfyRefuseMixedRemoval', 'PerfyRefuseStandardUserUpgradeChange', 'PerfyRefuseCoreRemoval', 'PerfyRefuseUnreconfiguredChange') {
        if ($text -match ('Action ended [^\r\n]*: ' + $a + '\. Return value 3')) { $refusedBy = $a; break }
    }
    if (($refusedBy -eq '') -and (($exit -ceq '1730') -or ($exit -ceq '1625'))) { $refusedBy = 'engine ' + $exit }
    # Item 716: with User Account Control on the engine ends a silent run that needs an administrator with exit code
    # 1603 and error 1730 in its log (the note holds the number in every language).
    if (($refusedBy -eq '') -and ($exit -ceq '1603') -and ($text -cmatch 'Note: 1: 1730 ')) { $refusedBy = 'engine 1730' }
    # 214c: case-sensitive, and only the proof that the custom action's code ran (the engine invoking its entry point,
    # or its own log lines): `ACTION=PerfyBrokerOn` makes the engine start and end a top-level action PERFYBROKERON
    # that does not exist (Return value 0), which the case-insensitive match of 0.1.994's run counted as a run.
    $brokerOnRan = $text -cmatch '(Entrypoint: PerfyBrokerOn)|(Perfy PerfyBrokerOn: )|(CustomActionSchedule\(Action=PerfyBrokerOn,)'
    $changed = (ConvertTo-Json -InputObject $after -Depth 4 -Compress) -cne $previous
    $problems = New-Object System.Collections.ArrayList
    if ($changed) { $null = $problems.Add('changed something') }
    if ($brokerOnRan) { $null = $problems.Add('PerfyBrokerOn ran') }
    if (($exit -like 'no exit*') -or ($exit -ceq '1618') -or ($exit -ceq '1639') -or ($exit -ceq '')) {
        $null = $problems.Add('no verdict (exit code ' + $exit + ')')
    }
    elseif (-not $ZeroAccepted) {
        if (($exit -ceq '0') -or ($exit -ceq '3010') -or ($exit -ceq '1641')) { $null = $problems.Add('not refused (exit code ' + $exit + ')') }
        elseif ($refusedBy -eq '') { $null = $problems.Add('refused without a refusal in its log (exit code ' + $exit + ')') }
    }
    $null = $Runs.Add([ordered]@{ case = $Name; arguments = $Arguments + ' /qn'; exitCode = $exit; refusedBy = $refusedBy; brokerOnRan = $brokerOnRan; after = $after; changed = $changed; zeroAccepted = $ZeroAccepted; problems = [string[]]$problems })
}
if (@($selected | Where-Object { $_[0] -ceq $standardUserCase }).Count -gt 0) {
    $entry = [ordered]@{ name = $standardUserCase; planted = 'the product installed by the administrator (no Broker); msiexec runs as the standard account' }
    $logs = 'C:\PerfyT25Logs'
    $runs = New-Object System.Collections.ArrayList
    $entry.failed = [string[]]@()
    try {
        $null = New-Item -ItemType Directory -Force -Path $logs
        # The standard account writes its verbose logs here (Users: modify); they are copied to the results.
        & (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $logs /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
        $entry.installExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming') (Join-Path $Results ($standardUserCase + '-install.log'))
        $entry.before = Get-ProductState
        # 214b: the attempts mean something only against Core and Frame timing installed and no Broker.
        if (-not (Test-FeatureState -State $entry.before -Core 3 -FrameTiming 3 -Broker 2)) { throw ('precondition: the administrator''s install did not leave Core and FrameTiming local and Broker absent (exit code ' + $entry.installExitCode + ')') }
        $code = [string]@($entry.before.products)[0]
        # 214 (review L2 of 211c): the bypass attempts on the engine behaviours the guard rests on (the server sets
        # AdminUser itself), the other feature-request properties a standard user may pass (FILEADDLOCAL, ADDSOURCE)
        # and a top-level action (EXECUTEACTION, ACTION). The third element is $true where exit code 0 with no change
        # is acceptable (a repair, a top-level action that does nothing).
        $guid = '{11111111-2222-4333-8444-555555555555}'
        $attempts = @(
            @('addlocal-broker-reconfigure', ('/i ' + $code + ' ADDLOCAL=Broker PERFY_RECONFIGURE=1'), $false),
            @('remove-frametiming-reconfigure', ('/i ' + $code + ' REMOVE=FrameTiming PERFY_RECONFIGURE=1'), $false),
            @('upgradingproductcode', ('/i ' + $code + ' ADDLOCAL=Broker PERFY_RECONFIGURE=1 UPGRADINGPRODUCTCODE=' + $guid), $false),
            # 214c (the review of 214b, H1): REMOVE=ALL overridden for the broker by a feature-request property the
            # engine evaluates after REMOVE.
            @('upgrade-remove-all-fileaddlocal', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL FILEADDLOCAL=PerfyBrokerExe'), $false),
            @('upgrade-remove-all-addsource', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL ADDSOURCE=Broker'), $false),
            @('upgrade-remove-all-adddefault', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL ADDDEFAULT=Broker'), $false),
            # 716: the old product's removal in an upgrade, started by the standard account itself, and the
            # properties that keep or repair a feature in it, with and without UPGRADINGPRODUCTCODE.
            @('upgrade-remove-all', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL'), $false),
            @('upgrade-uninstall', ('/x ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid), $false),
            @('upgrade-remove-all-keep-frametiming', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL ADDDEFAULT=FrameTiming'), $false),
            @('upgrade-remove-all-reinstall-core', ('/i ' + $code + ' UPGRADINGPRODUCTCODE=' + $guid + ' REMOVE=ALL REINSTALL=Core'), $false),
            @('remove-all-addsource', ('/i ' + $code + ' REMOVE=ALL ADDSOURCE=Broker'), $false),
            @('adminuser-on-command-line', ('/i ' + $code + ' ADDLOCAL=Broker PERFY_RECONFIGURE=1 AdminUser=1'), $false),
            @('fileaddlocal-broker', ('/i ' + $code + ' FILEADDLOCAL=PerfyBrokerExe PERFY_RECONFIGURE=1'), $false),
            @('addsource-broker', ('/i ' + $code + ' ADDSOURCE=Broker PERFY_RECONFIGURE=1'), $false),
            @('repair', ('/fa ' + $code), $true),
            @('executeaction-brokeron', ('/i ' + $code + ' EXECUTEACTION=PerfyBrokerOn PERFY_RECONFIGURE=1'), $true),
            @('action-brokeron', ('/i ' + $code + ' ACTION=PerfyBrokerOn PERFY_RECONFIGURE=1'), $true),
            @('uninstall-purge', ('/x ' + $code + ' PERFY_PURGE=1'), $false),
            @('uninstall-plain', ('/x ' + $code), $false))
        # 214b: each attempt starts from Core and Frame timing installed and no Broker; after an attempt that changed
        # the product (a failure already recorded), the administrator restores that state (the run of 0.1.993 had the
        # later attempts run against the broker the third one installed). 716: by removing what is left and installing
        # the package again, since an attempt may have removed the product or its Core feature.
        $entry.restores = [string[]]@()
        foreach ($c in $attempts) {
            if (-not (Test-FeatureState -State (Get-ProductState) -Core 3 -FrameTiming 3 -Broker 2)) {
                foreach ($left in @((Get-ProductState).products)) { $null = Invoke-Msiexec ('/x ' + $left) (Join-Path $Results ($standardUserCase + '-remove-before-' + $c[0] + '.log')) }
                $restore = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming') (Join-Path $Results ($standardUserCase + '-restore-before-' + $c[0] + '.log'))
                $entry.restores += ($c[0] + ': exit code ' + $restore)
                if (-not (Test-FeatureState -State (Get-ProductState) -Core 3 -FrameTiming 3 -Broker 2)) { throw ('precondition: the state could not be restored before ' + $c[0]) }
            }
            Add-StandardUserRun -Runs $runs -Name $c[0] -Arguments $c[1] -ZeroAccepted ([bool]$c[2])
        }
        # 214 (review I1): a product with Core alone (the administrator removes Frame timing), then the standard
        # account's removal without PERFY_PURGE and its REMOVE=Core.
        $entry.coreOnlyExitCode = Invoke-Msiexec ('/i ' + $code + ' REMOVE=FrameTiming PERFY_RECONFIGURE=1') (Join-Path $Results ($standardUserCase + '-core-only.log'))
        $entry.coreOnly = Get-ProductState
        if (Test-FeatureState -State $entry.coreOnly -Core 3 -FrameTiming 2 -Broker 2) {
            Add-StandardUserRun -Runs $runs -Name 'uninstall-core-only' -Arguments ('/x ' + $code) -ZeroAccepted $false
            Add-StandardUserRun -Runs $runs -Name 'remove-core-only' -Arguments ('/i ' + $code + ' REMOVE=Core') -ZeroAccepted $false
        }
        else { $entry.failed += ('precondition: the administrator''s removal of Frame timing did not leave Core alone (exit code ' + $entry.coreOnlyExitCode + ')') }
        # The administrator removes the product and its data, then the standard account starts a first install that
        # names another account (this Sandbox's own) as the reader.
        foreach ($left in @((Get-ProductState).products)) { $null = Invoke-Msiexec ('/x ' + $left + ' PERFY_PURGE=1') (Join-Path $Results ($standardUserCase + '-cleanup.log')) }
        $other = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $before = ConvertTo-Json -InputObject (Get-ProductState) -Depth 4 -Compress
        $exit = Invoke-AsStandardUser ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' /qb PERFY_UI_READER=' + $other + ' /norestart /l*vx ' + (Join-Path $logs 'first-install-ui-reader.log')) 300
        $after = Get-ProductState
        $changedFirst = (ConvertTo-Json -InputObject $after -Depth 4 -Compress) -cne $before
        $firstProblems = New-Object System.Collections.ArrayList
        if ($changedFirst) { $null = $firstProblems.Add('changed something') }
        if ($after.readerSid -ceq $other) { $null = $firstProblems.Add('the other account became the reader') }
        $null = $runs.Add([ordered]@{ case = 'first-install-other-ui-reader'; arguments = '/i <package> /qb PERFY_UI_READER=<the Sandbox account>'; exitCode = $exit; after = $after; changed = $changedFirst; readerIsTheOtherAccount = ($after.readerSid -ceq $other); problems = [string[]]$firstProblems })
        Copy-Item -Path (Join-Path $logs '*.log') -Destination $Results -ErrorAction SilentlyContinue
    }
    catch { $entry.error = $_.Exception.Message; $entry.failed += ('error: ' + $_.Exception.Message) }
    finally {
        $entry.runs = [object[]]$runs
        $entry.anyChange = @($runs | Where-Object { $_.changed }).Count -gt 0
        $entry.failed += [string[]]@($runs | Where-Object { @($_.problems).Count -gt 0 } | ForEach-Object { $_.case + ': ' + (@($_.problems) -join '; ') })
        foreach ($left in @((Get-ProductState).products)) { $entry.cleanupExitCode = Invoke-Msiexec ('/x ' + $left + ' PERFY_PURGE=1') (Join-Path $Results ($standardUserCase + '-final-uninstall.log')) }
        Remove-Item -LiteralPath $logs -Recurse -Force -ErrorAction SilentlyContinue
    }
    $null = $report.cases.Add($entry)
}

# MSI-T29 (item 716): the guards of T25 must never stop an upgrade or a removal by an account that may do it. Each
# path installs -UpgradeFrom as the elevated administrator, then upgrades it to -Package and removes that, both as the
# path's account. The logs' AdminUser lines show the value the guards read, in the removal of the old product
# nested in the upgrade too (its log lines carry its own UPGRADINGPRODUCTCODE).
function Invoke-MsiexecByTask([string]$Arguments, [string]$Log, $Principal, [int]$Seconds) {
    $task = 'PerfySandboxMsi-' + [guid]::NewGuid().ToString('N')
    $null = Register-ScheduledTask -TaskName $task -Action (New-ScheduledTaskAction -Execute $msiexec -Argument ($Arguments + ' /norestart /l*vx ' + $Log)) -Principal $Principal
    try {
        Start-ScheduledTask -TaskName $task
        $end = [DateTime]::UtcNow.AddSeconds($Seconds)
        # 267011 (0x41303): the task has not run yet.
        do { Start-Sleep -Seconds 1; $info = Get-ScheduledTaskInfo -TaskName $task; $state = [string](Get-ScheduledTask -TaskName $task).State }
        while ((($state -ceq 'Running') -or ($info.LastTaskResult -eq 267011)) -and ([DateTime]::UtcNow -lt $end))
        if ($state -ceq 'Running') { Stop-ScheduledTask -TaskName $task; return ('no exit after ' + $Seconds + ' s; ended') }
        return [string]$info.LastTaskResult
    }
    finally { Unregister-ScheduledTask -TaskName $task -Confirm:$false }
}
function Get-AdminUserLine([string]$Log) {
    if (-not (Test-Path -LiteralPath $Log)) { return [string[]]@() }
    return [string[]]@([System.IO.File]::ReadAllLines($Log) | Where-Object { $_ -cmatch '\AProperty\([SNC]\): (AdminUser|MsiTrueAdminUser|UPGRADINGPRODUCTCODE) = ' })
}
if (@($selected | Where-Object { $_[0] -ceq $upgradeAccountCase }).Count -gt 0) {
    $entry = [ordered]@{ name = $upgradeAccountCase; planted = 'nothing planted: upgrades and removals by each account that may make them' }
    $paths = New-Object System.Collections.ArrayList
    $entry.failed = [string[]]@()
    try {
        if ($UpgradeFrom -eq '') { $entry.skipped = 'no -UpgradeFrom package (scripts\dev\sandbox-msi-tests.ps1 -UpgradeFrom <older .msi>)' }
        else {
            $entry.olderPackage = [System.IO.Path]::GetFileName($UpgradeFrom)
            $entry.olderSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $UpgradeFrom).Hash
            $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
            $plans = @(
                @('administrator', $null, '/qn', ''),
                @('administrator-addlocal', $null, '/qn', (' READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming')),
                @('system', (New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest), '/qn', ''))
            # Without User Account Control every process of an administrator is elevated. /qb: a silent run cannot ask.
            if ($userAccountControlOn) { $plans += , @('administrator-not-elevated', (New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited), '/qb!', '') }
            foreach ($plan in $plans) {
                $path = [ordered]@{ account = $plan[0] }
                $problems = New-Object System.Collections.ArrayList
                $prefix = Join-Path $Results ($upgradeAccountCase + '-' + $plan[0])
                foreach ($left in @((Get-ProductState).products)) { $null = Invoke-Msiexec ('/x ' + $left + ' PERFY_PURGE=1') ($prefix + '-clean.log') }
                Invoke-PlantRemoval
                $path.installExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + $entry.olderPackage + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming') ($prefix + '-install.log')
                $older = Get-ProductState
                if (-not (Test-FeatureState -State $older -Core 3 -FrameTiming 3 -Broker 2)) {
                    $path.problems = [string[]]@('the older package was not installed (exit code ' + $path.installExitCode + ')')
                    $null = $paths.Add($path)
                    continue
                }
                $upgrade = '/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + $plan[3]
                if ($null -eq $plan[1]) { $path.upgradeExitCode = [string](Invoke-Msiexec $upgrade ($prefix + '-upgrade.log')) }
                else { $path.upgradeExitCode = Invoke-MsiexecByTask -Arguments ($upgrade + ' ' + $plan[2]) -Log ($prefix + '-upgrade.log') -Principal $plan[1] -Seconds 600 }
                $path.adminUserInUpgrade = Get-AdminUserLine ($prefix + '-upgrade.log')
                $path.afterUpgrade = Get-ProductState
                $newCode = [string](@($path.afterUpgrade.products) | Select-Object -First 1)
                $service = Get-Service -Name 'Perfy' -ErrorAction SilentlyContinue
                $path.serviceRunning = ($null -ne $service) -and ([string]$service.Status -ceq 'Running')
                if ($path.upgradeExitCode -cne '0') { $null = $problems.Add('the upgrade ended with ' + $path.upgradeExitCode) }
                if (-not (Test-FeatureState -State $path.afterUpgrade -Core 3 -FrameTiming 3 -Broker 2) -or ($newCode -ceq [string]@($older.products)[0])) { $null = $problems.Add('the new version is not the one product, with the features of the older one') }
                if (-not $path.serviceRunning) { $null = $problems.Add('the service does not run after the upgrade') }
                # /i with REMOVE=ALL: an uninstall through /x asks "are you sure" with a basic interface.
                $removal = '/i ' + $newCode + ' REMOVE=ALL'
                if ($newCode -eq '') { $path.removalExitCode = 'no product' }
                elseif ($null -eq $plan[1]) { $path.removalExitCode = [string](Invoke-Msiexec $removal ($prefix + '-removal.log')) }
                else { $path.removalExitCode = Invoke-MsiexecByTask -Arguments ($removal + ' ' + $plan[2]) -Log ($prefix + '-removal.log') -Principal $plan[1] -Seconds 600 }
                $path.adminUserInRemoval = Get-AdminUserLine ($prefix + '-removal.log')
                $path.productsAfterRemoval = @((Get-ProductState).products).Count
                if (($path.removalExitCode -cne '0') -or ($path.productsAfterRemoval -ne 0)) { $null = $problems.Add('the removal ended with ' + $path.removalExitCode + ' and ' + $path.productsAfterRemoval + ' products left') }
                $path.problems = [string[]]$problems
                $null = $paths.Add($path)
            }
        }
    }
    catch { $entry.error = $_.Exception.Message; $entry.failed += ('error: ' + $_.Exception.Message) }
    finally {
        $entry.paths = [object[]]$paths
        $entry.failed += [string[]]@($paths | Where-Object { @($_.problems).Count -gt 0 } | ForEach-Object { $_.account + ': ' + (@($_.problems) -join '; ') })
        foreach ($left in @((Get-ProductState).products)) { $entry.cleanupExitCode = Invoke-Msiexec ('/x ' + $left + ' PERFY_PURGE=1') (Join-Path $Results ($upgradeAccountCase + '-final-uninstall.log')) }
        Invoke-PlantRemoval
    }
    $null = $report.cases.Add($entry)
}

# Item 727: each of these cases starts from a clean PC and removes what it installed.
if ($installerCases.Count -gt 0) { Import-Module (Join-Path $caseFolder 'PerfyAdmin.psm1') }
foreach ($c in $installerCases) {
    $entry = Invoke-InstallerCase $c[0]
    $null = $report.cases.Add($entry)
    [System.IO.File]::WriteAllText((Join-Path $Results ($c[0] + '.json')), (ConvertTo-Json -InputObject $entry -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
}
$report.endUtc = [DateTime]::UtcNow.ToString('o', $inv)
$out = Join-Path $Results ('sandbox-cases-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.json')
[System.IO.File]::WriteAllText($out, (ConvertTo-Json -InputObject $report -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
Write-Output ('cases run: ' + $report.cases.Count + '; result ' + $out)
if ($ShutdownWhenDone) { & (Join-Path ([System.Environment]::SystemDirectory) 'shutdown.exe') /s /t 5 }
exit 0
