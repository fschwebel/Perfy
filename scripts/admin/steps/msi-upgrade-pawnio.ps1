#Requires -RunAsAdministrator
# Staged step (M9.14, DEC-105 Q1; run only after SG5 passed): the msi-upgrade step (see msi-upgrade.ps1) that also
# passes PAWNIO_DIR="C:\Program Files\PawnIO" (PerfyAdmin $PerfyPawnioDir, equal to setup/plan.rs PAWNIO_DIR), so the
# custom action writes PawnioDir and the broker starts its PawnIO helper with the pinned modules the Broker feature
# installs into C:\Program Files\Perfy\pawnio. Extra checks: PawnioDir is the pinned folder after the upgrade, no
# PawnioDisabled set by this upgrade, the PawnIO driver state is recorded, and every running helper's mitigations are
# checked. A PawnioDisabled set before the step is a prior state (step prior-PawnioDisabled, UPGRADE-PRIOR-OFF): the
# helper stays off and is recorded, not judged; pawnio-reenable.ps1 clears the mark and proves the helper's start.
# Item 211 (D-03): the AMD SDK is not a precondition. Without Device.dll and Platform.dll in the pinned SDK folder the
# step passes no RMSDK_DIR (-WithoutRmsdk: PawnIO alone, and a lint record without broker_features rmsdk is accepted);
# the package then configures the SDK folder on an AMD CPU only (SetPerfyRmsdkDefault).
# FrameTiming as in msi-upgrade.ps1 (-RemoveFrameTiming over an installed FrameTiming needs a package with the SG4-F08 fix, R4-F03).
# DEC-121: a routine upgrade like msi-upgrade.ps1: no agent wait, no frame-timing evidence (frame-timing-evidence.ps1).
# Payload: payload/perfy-<version>-x64.msi and its lint record (lint ok, clean tree, broker_features rmsdk, the
# pinned PawnIO module hashes).
# Exit codes: 0 ok, 3010 ok with a reboot required, 1 msiexec or a check failed, 2 precondition. Runs only from
# <staging>\bundle (see PerfyAdmin.psm1); -WhatIf runs no msiexec and changes nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid,
    # SG4-F10, DEC-106 D3: FrameTiming is kept as installed; these name an explicit change.
    [switch]$AddFrameTiming,
    [switch]$RemoveFrameTiming
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): those of msi-upgrade.ps1 but the SDK files, and PawnIOLib.dll in the pinned PawnIO
# folder (read-only: nothing of PawnIO is loaded or opened). Nothing is written before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    $null = Get-PerfyStagedPackage -Bundle $PSScriptRoot
    if (@(Get-PerfyRelatedProduct).Count -ne 1) { throw 'an upgrade needs exactly one installed Perfy product' }
    $withoutRmsdk = -not (Test-PerfyRmsdkFolder)
    if (-not (Test-PerfyPawnioFolder)) { throw 'the pinned PawnIO folder lacks PawnIOLib.dll' }
    $squatted = Get-PerfyBrokerPipeProblem
    if ($squatted -ne '') { throw $squatted }
    # ADM-SR-01: the upgrade restarts the broker, which would end a safety stop it holds only in memory.
    Assert-PerfyNoUnwrittenHold -Events @(Get-PerfyBrokerHoldEvent) -Marks (Get-PerfyDisabledMark)
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('msi-upgrade-pawnio-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
$exitCode = 0
try {
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WithPawnio -WithoutRmsdk:$withoutRmsdk -AddFrameTiming:$AddFrameTiming -RemoveFrameTiming:$RemoveFrameTiming -WhatIf:$WhatIfPreference
    Remove-PerfyOldStaging -Keep $Staging -Result $result -WhatIf:$WhatIfPreference
    foreach ($step in $result.steps) {
        # W2S-F05: a staging folder left (staging-cleanup) is shown, the step's own work sets the exit code.
        if ((-not $step.ok) -and ($step.name -cne 'staging-cleanup')) { $exitCode = 1 }
    }
    if (($exitCode -eq 0) -and $result.Contains('msiexec') -and $result.msiexec.reboot) { $exitCode = 3010 }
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
