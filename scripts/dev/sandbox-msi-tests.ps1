# Prepares MSI-T10, T11 and T13 in Windows Sandbox (SG6D-F07; DEC-148 items 2 and 4): the planting cases need
# C:\ProgramData\Perfy absent and the purge removes the data, so they run in a disposable Windows Sandbox, never on
# this machine. Non-elevated, by the user, after the staged step sandbox-feature-enable and a restart:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\sandbox-msi-tests.ps1 -Package <perfy.msi>
#       [-Out <folder>] [-UpgradeFrom <older perfy.msi>] [-FailingPackage <perfy-...-test-injected-failure.msi>]
#       [-UserAccountControl]
# -UpgradeFrom (item 207) adds an older package for T17-upgrade-closes-agent, which installs it, runs its agent and
# upgrades to -Package through the full user interface, for T29-upgrade-by-account (item 716) and for some cases of
# item 727; without it these cases are skipped.
# -FailingPackage (item 727) adds the package that fails on purpose (`cargo xtask msi --test-variant`) for the T3 cases.
# -UserAccountControl (item 716) runs the cases with User Account Control on, as Windows has it by default: a Sandbox
# starts with it off, so the cases first switch it on and restart the Sandbox. T25 must pass both ways.
# It copies the packages, scripts\dev\sandbox-cases.ps1 and what its cases use (sandbox-installer-cases.ps1,
# sandbox-probe.ps1, msi-standard-user.ps1, scripts\admin\PerfyAdmin.psm1) into <Out>\in (no Visual C++ runtime: the package carries
# it, DEC-186, and a Sandbox has none, so the run proves it), makes <Out>\results, and writes <Out>\perfy-msi-tests.wsb:
# <Out>\in mapped read-only to C:\PerfyIn, <Out>\results writable at C:\PerfyResults, networking and the virtual GPU
# off (-VirtualGpu turns the latter on, for the cases that open Perfy's window), and a logon command that runs the cases. Opening the .wsb needs no elevation once the Sandbox feature is on
# (`WindowsSandbox.exe <file>.wsb`, by the user or an agent); the cases write their result JSON and logs
# into <Out>\results, and the Sandbox and everything in it are discarded when it closes. Nothing runs here.
# Default -Out: target\sandbox\msi-tests-<UTC> in the repository. Exit codes: 0 written; 2 a precondition failed.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Package,
    [string]$Out = '',
    # Case names of sandbox-cases.ps1 to run (default: all), for example T10-baseline,T16-error-dialog.
    [string[]]$Cases = @(),
    # Keep the Sandbox open after the cases (by default it shuts itself down, so the next run can start).
    [switch]$KeepOpen,
    # An older package that T17-upgrade-closes-agent and T29-upgrade-by-account upgrade from (items 207 and 716), and
    # some cases of item 727.
    [string]$UpgradeFrom = '',
    # The package that fails on purpose, for the T3 cases (item 727).
    [string]$FailingPackage = '',
    # Give the Sandbox a virtual GPU, which Perfy's window needs (OpenGL 2); off by default (item 727).
    [switch]$VirtualGpu,
    # Run the cases with User Account Control on (item 716).
    [switch]$UserAccountControl
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($Out -eq '') { $Out = Join-Path $repo ('target\sandbox\msi-tests-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv)) }
$packages = @(, @($Package, '.msi'))
if ($UpgradeFrom -ne '') { $packages += , @($UpgradeFrom, '.msi') }
if ($FailingPackage -ne '') { $packages += , @($FailingPackage, '.msi') }
foreach ($p in $packages) {
    if (-not (Test-Path -LiteralPath $p[0] -PathType Leaf) -or -not $p[0].EndsWith($p[1], [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-Output ('not a ' + $p[1] + ' file: ' + $p[0])
        exit 2
    }
}
if (Test-Path -LiteralPath $Out) {
    Write-Output ('the folder exists already: ' + $Out)
    exit 2
}
$scripts = [string[]]@(@('sandbox-cases.ps1', 'sandbox-installer-cases.ps1', 'sandbox-probe.ps1', 'msi-standard-user.ps1' | ForEach-Object { Join-Path $PSScriptRoot $_ }) + (Join-Path $repo 'scripts\admin\PerfyAdmin.psm1'))
$in = Join-Path $Out 'in'
$results = Join-Path $Out 'results'
$packageName = [System.IO.Path]::GetFileName($Package)
$olderName = ''
if ($UpgradeFrom -ne '') { $olderName = [System.IO.Path]::GetFileName($UpgradeFrom) }
$failingName = ''
if ($FailingPackage -ne '') { $failingName = [System.IO.Path]::GetFileName($FailingPackage) }
# N3-F07R-15: the name is joined, unquoted, into the Sandbox logon command; a space or quote (a second download is
# named `perfy-x64 (1).msi`) would split the arguments. Refuse anything but plain file-name characters.
foreach ($n in @(@($packageName, $olderName, $failingName) | Where-Object { $_ -ne '' })) {
    if ($n -cnotmatch '\A[A-Za-z0-9._-]+\z') {
        Write-Output ('rename this file to plain characters (letters, digits, dot, dash, underscore) first: ' + $n)
        exit 2
    }
}
if (($olderName -ne '') -and ($olderName -ceq $packageName)) {
    Write-Output ('-UpgradeFrom needs another file name than -Package: ' + $olderName)
    exit 2
}
if (($failingName -ne '') -and (@($packageName, $olderName) -ccontains $failingName)) {
    Write-Output ('-FailingPackage needs another file name than the other packages: ' + $failingName)
    exit 2
}
$Cases = @($Cases | ForEach-Object { $_ -split ',' } | Where-Object { $_ -ne '' })
foreach ($n in $Cases) {
    if ($n -cnotmatch '\A[A-Za-z0-9-]+\z') {
        Write-Output ('not a case name: ' + $n)
        exit 2
    }
}
$escape = { param([string]$s) [System.Security.SecurityElement]::Escape($s) }
$logon = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\PerfyIn\sandbox-cases.ps1 -Package C:\PerfyIn\' + $packageName + ' -Results C:\PerfyResults'
if ($olderName -ne '') { $logon += ' -UpgradeFrom C:\PerfyIn\' + $olderName }
if ($Cases.Count -gt 0) { $logon += ' -Cases ' + ($Cases -join ',') }
if (-not $KeepOpen) { $logon += ' -ShutdownWhenDone' }
if ($UserAccountControl) { $logon += ' -UserAccountControl' }
$wsb = @(
    '<Configuration>',
    '  <Networking>Disable</Networking>',
    ('  <vGPU>' + $(if ($VirtualGpu) { 'Enable' } else { 'Disable' }) + '</vGPU>'),
    '  <ClipboardRedirection>Disable</ClipboardRedirection>',
    '  <PrinterRedirection>Disable</PrinterRedirection>',
    '  <AudioInput>Disable</AudioInput>',
    '  <VideoInput>Disable</VideoInput>',
    '  <MappedFolders>',
    '    <MappedFolder>',
    ('      <HostFolder>' + (& $escape $in) + '</HostFolder>'),
    '      <SandboxFolder>C:\PerfyIn</SandboxFolder>',
    '      <ReadOnly>true</ReadOnly>',
    '    </MappedFolder>',
    '    <MappedFolder>',
    ('      <HostFolder>' + (& $escape $results) + '</HostFolder>'),
    '      <SandboxFolder>C:\PerfyResults</SandboxFolder>',
    '      <ReadOnly>false</ReadOnly>',
    '    </MappedFolder>',
    '  </MappedFolders>',
    '  <LogonCommand>',
    ('    <Command>' + (& $escape $logon) + '</Command>'),
    '  </LogonCommand>',
    '</Configuration>'
) -join "`r`n"
if ($PSCmdlet.ShouldProcess($Out, 'write the Sandbox configuration and copy the package and the cases')) {
    $null = New-Item -ItemType Directory -Path $in -Force
    $null = New-Item -ItemType Directory -Path $results -Force
    Copy-Item -LiteralPath $Package -Destination (Join-Path $in $packageName)
    if ($olderName -ne '') { Copy-Item -LiteralPath $UpgradeFrom -Destination (Join-Path $in $olderName) }
    if ($failingName -ne '') { Copy-Item -LiteralPath $FailingPackage -Destination (Join-Path $in $failingName) }
    Copy-Item -LiteralPath $scripts -Destination $in
    # 211b L3: the marker sandbox-cases.ps1 requires before it changes anything (with the Sandbox's own account).
    [System.IO.File]::WriteAllText((Join-Path $in 'perfy-sandbox-run.txt'), ('written by scripts\dev\sandbox-msi-tests.ps1 at ' + [DateTime]::UtcNow.ToString('o', $inv)), (New-Object System.Text.UTF8Encoding($false)))
    [System.IO.File]::WriteAllText((Join-Path $Out 'perfy-msi-tests.wsb'), $wsb, (New-Object System.Text.UTF8Encoding($false)))
    Write-Output ('written: ' + (Join-Path $Out 'perfy-msi-tests.wsb') + '; open it to run the cases; results in ' + $results)
}
else {
    Write-Output $wsb
}
exit 0
