# MSI-T10, T11 and T13 inside Windows Sandbox (SG6D-F07; DEC-148 items 2 and 4; docs/dev/msi-tests.md). Runs as the
# Sandbox's own account (an administrator of that disposable machine) from the logon command that
# scripts\dev\sandbox-msi-tests.ps1 writes; never on the host. It installs the Visual C++ runtime, makes a standard
# account of the Sandbox (a random password that is never printed or written) to plant the fixtures as a non-admin,
# and for each case: plants, installs the package (READER_SID = that account), records msiexec's exit code, its
# verbose log, the C:\ProgramData\Perfy* entries and whether each canary outside the product is intact, then
# uninstalls and removes the plants. MSI-T13 installs, plants as an administrator, and uninstalls with PERFY_PURGE=1.
# Expectations follow the accepted design (AR7: a held or pre-created folder may make the install fail with 1603;
# links are never followed); the reviewer judges the codes. Writes <Results>\sandbox-cases-<UTC>.json.
# -WhatIf prints the plan without changing anything; -Cases selects cases (test seam).
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Runtime,
    [Parameter(Mandatory)][string]$Results,
    [string[]]$Cases = @()
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$root = 'C:\ProgramData\Perfy'
$canary = 'C:\PerfyCanary'
$msiexec = Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe'
$planter = 'perfyplant'

# N3-F07R-15: the names are joined, unquoted, into C:\PerfyIn\<name> on the msiexec command line; refuse anything
# but plain file-name characters so a space or quote cannot split the arguments.
foreach ($p in $Package, $Runtime) {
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
    @('T13-purge-tampered-root', 'admin', 'after the install, the root re-owned by the standard user; uninstall with PERFY_PURGE=1', $true)
)
$selected = @($all | Where-Object { (@($Cases).Count -eq 0) -or (@($Cases) -ccontains $_[0]) })

if ($WhatIfPreference) {
    foreach ($c in $selected) { Write-Output ($c[0] + ' (' + $c[1] + '): ' + $c[2]) }
    exit 0
}

$null = New-Item -ItemType Directory -Force -Path $Results
$report = [ordered]@{ script = 'sandbox-cases'; startUtc = [DateTime]::UtcNow.ToString('o', $inv); package = [System.IO.Path]::GetFileName($Package); cases = New-Object System.Collections.ArrayList }
# N3-F07R-16: tie the result to the exact inputs it ran, and refuse unless this is the Sandbox's administrator (the
# cases make a standard account, install and uninstall; a non-elevated run would fail midway without saying why).
$report.packageSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Package).Hash
$report.runtimeSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Runtime).Hash
if (-not (New-Object System.Security.Principal.WindowsPrincipal([System.Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $report.error = 'these cases must run as the Windows Sandbox administrator (through the logon command), not from a standard token'
    $out = Join-Path $Results ('sandbox-cases-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.json')
    [System.IO.File]::WriteAllText($out, (ConvertTo-Json -InputObject $report -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    Write-Output ('not elevated: ' + $report.error + '; result ' + $out)
    exit 2
}

function Get-RandomPassword {
    $set = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!#%+-=?@^_~'
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $bytes = New-Object byte[] 32
        $rng.GetBytes($bytes)
        return ('Aa1!' + (-join ($bytes | ForEach-Object { $set[$_ % $set.Length] })))
    }
    finally { $rng.Dispose() }
}

function Get-State {
    $entries = @(Get-ChildItem -LiteralPath 'C:\ProgramData' -Filter 'Perfy*' -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + $(if ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { ' (reparse point)' } else { '' }) })
    $canaryFiles = @(Get-ChildItem -LiteralPath $canary -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + ':' + $_.Length })
    return [ordered]@{ programData = [string[]]$entries; canary = [string[]]$canaryFiles; services = (@(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + '=' + $_.Status }) -join ',') }
}

function Invoke-Msiexec([string]$Arguments, [string]$Log) {
    $p = Start-Process -FilePath $msiexec -ArgumentList ($Arguments + ' /qn /norestart /l*vx ' + $Log) -Wait -PassThru -WindowStyle Hidden
    return $p.ExitCode
}

function Invoke-AsPlanter([System.Management.Automation.PSCredential]$Credential, [string]$Command) {
    # A hidden Windows PowerShell of the standard account; returns its process (to wait for or to stop).
    $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($Command))
    return Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList ('-NoProfile -NonInteractive -EncodedCommand ' + $encoded) -Credential $Credential -WindowStyle Hidden -PassThru
}

function Invoke-PlantRemoval {
    # Removes what a case left: a junction itself (never its target), then plain items. Disposable machine only.
    foreach ($p in @($root)) {
        $item = Get-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue
        if ($null -eq $item) { continue }
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { [System.IO.Directory]::Delete($p, $false) }
        else { & (Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe') /d /c ('rmdir /s /q "' + $p + '"') }
    }
}

# The Visual C++ runtime (the package's launch condition) and the planting account.
$vc = Start-Process -FilePath $Runtime -ArgumentList '/install /quiet /norestart' -Wait -PassThru
$report.vcRedistExitCode = $vc.ExitCode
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
$null = New-Item -ItemType Directory -Force -Path $canary
[System.IO.File]::WriteAllText((Join-Path $canary 'canary.txt'), 'canary')
& (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $canary /grant ($readerSid + ':(OI)(CI)F') | Out-Null
$productCode = ''

foreach ($c in $selected) {
    $name = $c[0]
    $entry = [ordered]@{ name = $name; planted = $c[2] }
    $holder = $null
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
        $entry.installExitCode = Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package) + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core') (Join-Path $Results ($name + '-install.log'))
        if ($null -ne $holder -and -not $holder.HasExited) { $holder.Kill() }
        $entry.afterInstall = Get-State
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $codes = @($installer.RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}'))
        if ($codes.Count -eq 1) { $productCode = [string]$codes[0] }
        if ($codes.Count -eq 1) {
            if ($name -ceq 'T13-purge-junction-in-data') { $null = New-Item -ItemType Junction -Path ($root + '\data\link') -Target $canary }
            if ($name -ceq 'T13-purge-tampered-root') { & (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $root /setowner $planter | Out-Null }
            $purge = if ($c[3]) { ' PERFY_PURGE=1' } else { '' }
            $entry.uninstallExitCode = Invoke-Msiexec ('/x ' + $productCode + $purge) (Join-Path $Results ($name + '-uninstall.log'))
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
$report.endUtc = [DateTime]::UtcNow.ToString('o', $inv)
$out = Join-Path $Results ('sandbox-cases-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.json')
[System.IO.File]::WriteAllText($out, (ConvertTo-Json -InputObject $report -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
Write-Output ('cases run: ' + $report.cases.Count + '; result ' + $out)
exit 0
