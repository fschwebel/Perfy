#Requires -RunAsAdministrator
# Staged step (M9.18; security-architecture.md 6.2, SG5, DEC-105 Q4; run only after SG5 passed): the staged PawnIO
# batch. Runs the staged perfy-broker.exe once as SYSTEM from a one-shot task in console mode for 120 s with
# --pawnio-dir "C:\Program Files\PawnIO" (PerfyAdmin $PerfyPawnioDir) and the pinned modules copied into
# <staging>\bundle\payload\pawnio; no Ryzen Master source. Its output goes to results\pawnio-console-<UTC>.txt.
# Checks: before, the PawnIO driver RUNNING with the pinned image, PawnIOLib.dll with the pinned SHA-256, the bus
# mutexes and a digest of the services and drivers; while it runs, the helper's account (SYSTEM) and mitigations
# and the bus mutexes; after, the same snapshots (no driver and no Perfy or PawnIO service changed), the verified
# start with SeChangeNotifyPrivilege only, the devices line, values in every group, few contended cycles and
# plausible values. The value table for the comparison with HWiNFO is results\pawnio-values-<UTC>.csv. Nothing of
# PawnIO is loaded or opened by this script; the installed Perfy services are neither stopped nor contacted.
# Payload: payload/perfy-broker.exe (release build), payload/LpcIO.bin, payload/AMDFamily17.bin,
# payload/SmbusPIIX4.bin, payload/COPYING (the pinned module release 0.2.11).
# Exit codes: 0 ok, 1 the task or a check failed, 2 precondition. Runs only from <staging>\bundle (see
# PerfyAdmin.psm1); -WhatIf creates and runs nothing. Expected duration: about 4 minutes.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every extracted
# file exactly as listed in STAGE.txt, a canonical reader SID, the payload files with their pins, PawnIOLib.dll in
# the pinned folder, and the PawnIO driver RUNNING with the pinned image (all read-only). Nothing is written
# before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    $problems = @(Get-PerfyPawnioPayloadProblem -Payload (Join-Path $PSScriptRoot 'payload'))
    if ($problems.Count -gt 0) { throw ('the payload is not the pinned one: ' + ($problems -join '; ')) }
    if (-not (Test-PerfyPawnioFolder)) { throw 'the pinned PawnIO folder lacks PawnIOLib.dll' }
    $problems = @(Get-PerfyPawnioDriverProblem -Driver (Get-PerfyDriverState -Name 'PawnIO') -ImageSha256 (Get-PerfyDriverImageHash -Name 'PawnIO'))
    if ($problems.Count -gt 0) { throw ('the PawnIO driver is not usable: ' + ($problems -join '; ')) }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('m9-pawnio-batch-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'm9-pawnio-batch'
$exitCode = 0
try {
    Invoke-PerfyPawnioBatchStep -Result $result -Staging $Staging -ResultFolder $results -WhatIf:$WhatIfPreference
    Remove-PerfyOldStaging -Keep $Staging -Result $result -WhatIf:$WhatIfPreference
    foreach ($step in $result.steps) {
        # W2S-F05: a staging folder left (staging-cleanup) is shown, the step's own work sets the exit code.
        if ((-not $step.ok) -and ($step.name -cne 'staging-cleanup')) { $exitCode = 1 }
    }
}
catch {
    Add-PerfyStep -Result $result -Name 'exception' -Ok $false -Detail $_.Exception.Message
    $exitCode = 1
}
finally {
    $null = Save-PerfyResult -Result $result -Directory $results -ExitCode $exitCode -WhatIf:$false
    $null = Stop-Transcript
}
exit $exitCode
