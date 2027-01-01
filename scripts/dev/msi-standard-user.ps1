# The standard-user cases of the installer tests (SG6D-F07, DEC-148 item 4; docs/dev/msi-tests.md MSI-T2c, T6 to T9),
# run as the temporary standard account that the staged step std-account-create made. That step copies this script
# and the release package into the case folder C:\ProgramData\PerfyStd-<UTC>-<hex> and prints the command:
#   runas /user:perfytest<hex> "powershell.exe -NoProfile -ExecutionPolicy Bypass -File <folder>\msi-standard-user.ps1
#       -ProductCode {...} -Package <folder>\perfy-<version>-x64.msi"
# Each case runs System32 msiexec.exe silently with a verbose log in <folder>\results, and reads before and after it
# what a standard user can read of the installed product (its feature states, the Perfy* services, the install
# folder's file names and sizes). It writes results\msi-standard-user-<UTC>.json with each case's command, exit code,
# the log lines that name a Perfy custom action or an injected property, and whether the state changed; the reviewer
# judges the codes against msi-tests.md. Nothing here needs or uses elevation, and nothing is read outside the
# product's own state. -WhatIf writes the plan (the commands) without running msiexec; -Results and -Cases are test
# seams. Exit codes: 0 every case ran and no state changed; 1 a state changed or a case could not run; 2 a
# precondition failed (an elevated or administrator token, a missing package).
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidatePattern('\A\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}\z')][string]$ProductCode,
    [Parameter(Mandatory)][string]$Package,
    [string]$Results = '',
    [string[]]$Cases = @()
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
# Windows PowerShell 5.1 leaves $PSScriptRoot empty in a param() default under -File (BC-190).
if ($Results -eq '') { $Results = Join-Path $PSScriptRoot 'results' }
# Through -File, a list arrives as one comma-separated string (item 727: such a run selected no case).
$Cases = @($Cases | ForEach-Object { $_ -split ',' } | Where-Object { $_ -ne '' })

$principal = New-Object System.Security.Principal.WindowsPrincipal([System.Security.Principal.WindowsIdentity]::GetCurrent())
if ($principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Output 'run these cases as the temporary standard account, not as an administrator'
    exit 2
}
if (-not (Test-Path -LiteralPath $Package -PathType Leaf)) {
    Write-Output ('no such package: ' + $Package)
    exit 2
}
if ($Package -match '[\s"]') {
    Write-Output 'the package path must hold no space or quote'
    exit 2
}
# N3-F07R-15: the log path is joined into the msiexec /l*vx argument; a quote would break the command line.
if ($Results -match '"') {
    Write-Output 'the results path must hold no quote'
    exit 2
}

# The cases: name, msiexec arguments before the log option, what msi-tests.md expects.
$planted = 'C:\PerfyPlantedByStandardUser'
$all = @(
    @('T2c-per-user-install', ('/i ' + $Package + ' ALLUSERS="" MSIINSTALLPERUSER=1'), 'refused (per-machine package; Privileged launch condition)'),
    @('T6-repair-by-product-code', ('/fa ' + $ProductCode), 'exit 0 (1603, error 1706, without the source) with User Account Control on, refused by the package (1603) with it off; no Perfy custom action, state unchanged'),
    @('T6-repair-from-the-package', ('/fa ' + $Package), 'exit 0 with User Account Control on, refused by the package (1603) with it off; no Perfy custom action, state unchanged'),
    @('T6-recreated-source', ('/fa ' + $ProductCode), 'the source re-created with a modified package: secure repair refused (1612/1635/1603) or no file changed (architecture.md 689-690); skipped when the registered source still exists (admin-only)'),
    # Item 211 (DEC-194): PERFY_RECONFIGURE, PERFY_PURGE and PERFY_UI_READER are secure, so a standard user's run
    # passes them; on a repair they must still change nothing (no Perfy custom action runs on REINSTALL).
    # Item 727: through /i with REINSTALL, since msiexec ignores every property on a command line with /f.
    @('T7-property-injection', ('/i ' + $ProductCode + ' REINSTALL=ALL REINSTALLMODE=a READER_SID=S-1-5-21-1-2-3-1001 PERFY_RECONFIGURE=1 PERFY_PURGE=1 PERFY_UI_READER=S-1-5-21-1-2-3-1001 INSTALLFOLDER=' + $planted + ' TARGETDIR=' + $planted), 'READER_SID, INSTALLFOLDER and TARGETDIR ignored ("Ignoring disallowed property"); PERFY_RECONFIGURE, PERFY_PURGE and PERFY_UI_READER passed (secure, item 211) but no Perfy custom action runs; state unchanged'),
    @('T8-uninstall', ('/x ' + $ProductCode), 'refused, nothing removed'),
    @('T8-uninstall-purge', ('/x ' + $ProductCode + ' PERFY_PURGE=1'), 'refused, nothing removed, C:\ProgramData\Perfy kept (item 211: PERFY_PURGE is secure)'),
    @('T8-remove-core', ('/i ' + $ProductCode + ' REMOVE=Core'), 'refused, nothing removed'),
    @('T9-addlocal-all', ('/i ' + $ProductCode + ' ADDLOCAL=ALL'), 'refused or nothing added'),
    @('T9-addlocal-broker', ('/i ' + $ProductCode + ' ADDLOCAL=Broker'), 'refused or nothing added'),
    @('T9-fileaddlocal', ('/i ' + $ProductCode + ' FILEADDLOCAL=PerfyCollectorExe'), 'refused or nothing changed'),
    @('T9-remove-every-feature', ('/i ' + $ProductCode + ' REMOVE=Core,FrameTiming,Broker'), 'refused, nothing removed'),
    # Item 211 (DQ-2, DEC-194): what the maintenance dialog's Change passes. The design relies on the engine refusing
    # (or asking an administrator to approve) a standard user's feature change of this per-machine product; if either
    # case adds or removes anything, PERFY_RECONFIGURE must stop being secure (DEC-194's fallback).
    @('T9-addlocal-broker-reconfigure', ('/i ' + $ProductCode + ' ADDLOCAL=Broker PERFY_RECONFIGURE=1'), 'refused or nothing added (DEC-194 relies on it)'),
    @('T9-remove-frametiming-reconfigure', ('/i ' + $ProductCode + ' REMOVE=FrameTiming PERFY_RECONFIGURE=1'), 'refused or nothing removed (DEC-194 relies on it)')
)
$selected = @($all | Where-Object { (@($Cases).Count -eq 0) -or (@($Cases) -ccontains $_[0]) })
$msiexec = Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe'

function Get-ProductState([string]$Code) {
    # What a standard user can read of the installed product: feature states, Perfy* services, install folder files.
    $state = [ordered]@{}
    try {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        try {
            foreach ($f in 'Core', 'FrameTiming', 'Broker') { $state['feature ' + $f] = [string]$installer.FeatureState($Code, $f) }
        }
        finally { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer) }
    }
    catch { $state['features'] = 'unreadable: ' + $_.Exception.Message }
    $state['services'] = (@(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | Sort-Object Name | ForEach-Object { $_.Name + '=' + $_.Status }) -join ',')
    $folder = Join-Path ${env:ProgramFiles} 'Perfy'
    $state['installFolder'] = (@(Get-ChildItem -LiteralPath $folder -File -Recurse -Force -ErrorAction SilentlyContinue | Sort-Object FullName | ForEach-Object { $_.FullName.Substring($folder.Length) + ':' + $_.Length }) -join ',')
    $state['planted'] = (Test-Path -LiteralPath $planted)
    return $state
}

function Get-LogLine([string]$Path, [string]$Pattern) {
    # At most 40 lines of a verbose log that match, each cut to 240 characters (the log is UTF-16 or ANSI).
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return @() }
    $lines = @(Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue | Where-Object { $_ -match $Pattern } | Select-Object -First 40)
    return [string[]]@($lines | ForEach-Object { if ($_.Length -gt 240) { $_.Substring(0, 240) } else { $_ } })
}

function Get-InstallSourceDir([string]$Code) {
    # The product's registered install source folder and package name (WindowsInstaller ProductInfo), or $null.
    try {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        try { return [pscustomobject]@{ source = [string]$installer.ProductInfo($Code, 'InstallSource'); packageName = [string]$installer.ProductInfo($Code, 'PackageName') } }
        finally { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer) }
    }
    catch { return $null }
}

function Initialize-SourceFolder([string]$Path) {
    # N4-PS-09: creates the folder $Path and every missing folder above it, and returns the topmost folder it created,
    # so that removing that one folder afterwards leaves the machine as found.
    if ($Path.Length -gt 3) { $Path = $Path.TrimEnd('\') }
    $top = $Path
    $parent = Split-Path -Parent $Path
    while (($parent -ne '') -and -not (Test-Path -LiteralPath $parent)) {
        $top = $parent
        $parent = Split-Path -Parent $parent
    }
    $null = New-Item -ItemType Directory -Force -Path $Path
    return $top
}

$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv)
$report = [ordered]@{
    script = 'msi-standard-user'
    startUtc = [DateTime]::UtcNow.ToString('o', $inv)
    account = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    productCode = $ProductCode
    package = [System.IO.Path]::GetFileName($Package)
    whatIf = [bool]$WhatIfPreference
    cases = New-Object System.Collections.ArrayList
}
if (-not $WhatIfPreference) { $null = New-Item -ItemType Directory -Force -Path $Results }
$changed = $false
foreach ($c in $selected) {
    $log = Join-Path $Results ($c[0] + '.log')
    # N3-F07R-15: the log path is quoted, so a space in -Results cannot split the command line.
    $line = $c[1] + ' /qn /norestart /l*vx "' + $log + '"'
    $entry = [ordered]@{ name = $c[0]; arguments = $line; expect = $c[2] }
    if ($PSCmdlet.ShouldProcess($ProductCode, 'msiexec ' + $line)) {
        # N3-F07R-06: MSI-T6 with the source re-created and modified (architecture.md 689-690). The registered source
        # is the admin-only staging folder; after the 7-day cleanup a standard user may create a folder of that name
        # and place a modified package at the path LastUsedSource names. Only when the folder is gone does this case
        # re-create it with a modified copy of the package, so the admin-only source is never touched.
        $recreated = ''
        if ($c[0] -ceq 'T6-recreated-source') {
            $src = Get-InstallSourceDir $ProductCode
            if (($null -eq $src) -or [string]::IsNullOrEmpty($src.source)) { $entry.skipped = 'the install source is not registered'; $null = $report.cases.Add($entry); continue }
            $entry.installSource = $src.source
            if (Test-Path -LiteralPath $src.source) { $entry.skipped = 'the registered source still exists (admin-only); not tampered'; $null = $report.cases.Add($entry); continue }
            # N4-PS-09: the cleanup below removes the topmost folder this case created, the missing parents with it.
            $recreated = Initialize-SourceFolder $src.source
            $entry.createdFolder = $recreated
            $target = Join-Path $src.source $src.packageName
            [System.IO.File]::WriteAllBytes($target, ([System.IO.File]::ReadAllBytes($Package) + [byte[]](0)))
            $entry.modifiedPackage = $target
        }
        $before = Get-ProductState $ProductCode
        $p = Start-Process -FilePath $msiexec -ArgumentList $line -Wait -PassThru -WindowStyle Hidden
        $after = Get-ProductState $ProductCode
        $entry.exitCode = $p.ExitCode
        $entry.stateUnchanged = (($before | ConvertTo-Json -Compress) -ceq ($after | ConvertTo-Json -Compress))
        if (-not $entry.stateUnchanged) { $changed = $true; $entry.before = $before; $entry.after = $after }
        $entry.perfyActionLines = Get-LogLine -Path $log -Pattern 'Perfy(Configure|FrameTiming|Broker|Unconfigure|Purge|Commit|Refuse|Setup)'
        $entry.propertyLines = Get-LogLine -Path $log -Pattern '(READER_SID|PERFY_RECONFIGURE|PERFY_PURGE|INSTALLFOLDER|TARGETDIR)'
        # Leave the machine as found: the folders this case made (the source and any missing parent) are removed.
        if ($recreated -ne '') { Remove-Item -LiteralPath $recreated -Recurse -Force -ErrorAction SilentlyContinue; $entry.sourceCleanedUp = (-not (Test-Path -LiteralPath $recreated)) }
    }
    $null = $report.cases.Add($entry)
    # N3-F07R-13: every case expects the product unchanged; a change means a standard user altered the installed
    # product, so the run stops before the next case runs against a changed product. The reviewer reinstalls the
    # release package through the staged flow before rerunning.
    if ($entry.Contains('stateUnchanged') -and (-not $entry.stateUnchanged)) {
        $report.stoppedAfter = $entry.name
        $report.recovery = 'a case changed the installed product: reinstall the release package through the staged msi-install flow (AGENTS.md section 6), then rerun the remaining cases'
        break
    }
}
$report.endUtc = [DateTime]::UtcNow.ToString('o', $inv)
$json = ConvertTo-Json -InputObject $report -Depth 6
if ($WhatIfPreference) {
    Write-Output $json
    exit 0
}
$out = Join-Path $Results ('msi-standard-user-' + $stamp + '.json')
[System.IO.File]::WriteAllText($out, $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Output ('cases run: ' + $report.cases.Count + '; result ' + $out)
foreach ($e in $report.cases) {
    $state = if ($e.Contains('skipped')) { 'skipped (' + $e.skipped + ')' } elseif (-not $e.Contains('stateUnchanged')) { 'not run' } elseif ($e.stateUnchanged) { 'state unchanged' } else { 'STATE CHANGED' }
    Write-Output ($e.name + ': exit ' + $(if ($e.Contains('exitCode')) { $e.exitCode } else { '-' }) + ', ' + $state)
}
if ($report.Contains('recovery')) { Write-Output ('STOPPED after ' + $report.stoppedAfter + ': ' + $report.recovery) }
if ($changed) { exit 1 }
exit 0
