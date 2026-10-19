# Non-elevated pin check before staging the M0b.5 batch (SG1A-F02, SG1A-F09). Reads the $Pins blocks of
# scripts/admin/steps/rm-probe.ps1, m0b5-batch.ps1 and m0b5b-batch.ps1 through the PowerShell parser (nothing of them runs),
# requires them to be identical, complete and well formed, then runs rm_probe --check-pins with those pins:
# the driver pre-flight and, for Device.dll and Platform.dll, every check of the verified loader on held
# handles (path, one link, admin-only file and folders, SHA-256, version, signer), without loading anything.
# Usage (any build of rm_probe; the check does not need the rmsdk feature):
#   cargo build -p perfy-broker --bin rm_probe --locked
#   powershell.exe -NoProfile -File scripts\dev\check-rm-probe-pins.ps1 -RmProbe target\x86_64-pc-windows-msvc\debug\rm_probe.exe
# Exit code: 0 every pin holds; 2 the pin blocks differ, are incomplete or malformed; otherwise rm_probe's
# (6: a pin does not hold the file it names).
[CmdletBinding()]
param([Parameter(Mandatory)][string]$RmProbe)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
$admin = Join-Path (Split-Path -Parent $PSScriptRoot) 'admin'
Import-Module (Join-Path $admin 'PerfyAdmin.psm1') -Force

try {
    $pins = Get-PerfyRmProbePinBlock -Path (Join-Path $admin 'steps\rm-probe.ps1')
    foreach ($other in 'm0b5-batch.ps1', 'm0b5b-batch.ps1') {
        $batch = Get-PerfyRmProbePinBlock -Path (Join-Path $admin ('steps\' + $other))
        foreach ($name in $pins.Keys) {
            if ($pins[$name] -cne $batch[$name]) { throw ('the pin ' + $name + ' differs between rm-probe.ps1 and ' + $other) }
        }
    }
    $problems = @(Test-PerfyRmProbePin -Pins $pins)
    if ($problems.Count -gt 0) { throw ('the pins are not usable: ' + ($problems -join '; ')) }
    $exe = (Get-Item -LiteralPath $RmProbe -ErrorAction Stop).FullName
}
catch {
    Write-Output ('pin check not run: ' + $_.Exception.Message)
    exit 2
}
$arguments = Get-PerfyRmProbeArgument -Pins $pins -CheckPins
& $exe @arguments
exit $LASTEXITCODE
