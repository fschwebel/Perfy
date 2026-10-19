# Prepares MSI-T10, T11 and T13 in Windows Sandbox (SG6D-F07; DEC-148 items 2 and 4): the planting cases need
# C:\ProgramData\Perfy absent and the purge removes the data, so they run in a disposable Windows Sandbox, never on
# this machine. Non-elevated, by the user, after the staged step sandbox-feature-enable and a restart:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\sandbox-msi-tests.ps1 -Package <perfy.msi>
#       -Runtime <vc_redist.x64.exe> [-Out <folder>]
# It copies the package, the Visual C++ runtime installer (the package's launch condition needs it; a Sandbox has
# none) and scripts\dev\sandbox-cases.ps1 into <Out>\in, makes <Out>\results, and writes <Out>\perfy-msi-tests.wsb:
# <Out>\in mapped read-only to C:\PerfyIn, <Out>\results writable at C:\PerfyResults, networking and the virtual GPU
# off, and a logon command that runs the cases. The user opens the .wsb; the cases write their result JSON and logs
# into <Out>\results, and the Sandbox and everything in it are discarded when it closes. Nothing runs here.
# Default -Out: target\sandbox\msi-tests-<UTC> in the repository. Exit codes: 0 written; 2 a precondition failed.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Runtime,
    [string]$Out = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($Out -eq '') { $Out = Join-Path $repo ('target\sandbox\msi-tests-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv)) }
foreach ($p in @(@($Package, '.msi'), @($Runtime, '.exe'))) {
    if (-not (Test-Path -LiteralPath $p[0] -PathType Leaf) -or -not $p[0].EndsWith($p[1], [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-Output ('not a ' + $p[1] + ' file: ' + $p[0])
        exit 2
    }
}
if (Test-Path -LiteralPath $Out) {
    Write-Output ('the folder exists already: ' + $Out)
    exit 2
}
$cases = Join-Path $PSScriptRoot 'sandbox-cases.ps1'
$in = Join-Path $Out 'in'
$results = Join-Path $Out 'results'
$packageName = [System.IO.Path]::GetFileName($Package)
$runtimeName = [System.IO.Path]::GetFileName($Runtime)
# N3-F07R-15: the names are joined, unquoted, into the Sandbox logon command; a space or quote (a second download is
# named `vc_redist.x64 (1).exe`) would split the arguments. Refuse anything but plain file-name characters.
foreach ($n in $packageName, $runtimeName) {
    if ($n -cnotmatch '\A[A-Za-z0-9._-]+\z') {
        Write-Output ('rename this file to plain characters (letters, digits, dot, dash, underscore) first: ' + $n)
        exit 2
    }
}
$escape = { param([string]$s) [System.Security.SecurityElement]::Escape($s) }
$logon = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\PerfyIn\sandbox-cases.ps1 -Package C:\PerfyIn\' + $packageName + ' -Runtime C:\PerfyIn\' + $runtimeName + ' -Results C:\PerfyResults'
$wsb = @(
    '<Configuration>',
    '  <Networking>Disable</Networking>',
    '  <vGPU>Disable</vGPU>',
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
if ($PSCmdlet.ShouldProcess($Out, 'write the Sandbox configuration and copy the package, the runtime installer and the cases')) {
    $null = New-Item -ItemType Directory -Path $in -Force
    $null = New-Item -ItemType Directory -Path $results -Force
    Copy-Item -LiteralPath $Package -Destination (Join-Path $in $packageName)
    Copy-Item -LiteralPath $Runtime -Destination (Join-Path $in $runtimeName)
    Copy-Item -LiteralPath $cases -Destination (Join-Path $in 'sandbox-cases.ps1')
    [System.IO.File]::WriteAllText((Join-Path $Out 'perfy-msi-tests.wsb'), $wsb, (New-Object System.Text.UTF8Encoding($false)))
    Write-Output ('written: ' + (Join-Path $Out 'perfy-msi-tests.wsb') + '; open it to run the cases; results in ' + $results)
}
else {
    Write-Output $wsb
}
exit 0
