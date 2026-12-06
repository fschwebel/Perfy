#Requires -RunAsAdministrator
# Staged step (M4b.9; MSI-T4, SG3b-03 to SG3b-05, SG3b-07, SG3b-09): the major upgrade of the installed Perfy to the
# staged package with the Broker feature, run with System32 msiexec.exe: READER_SID, ADDLOCAL=Core[,FrameTiming],Broker
# (FrameTiming kept as installed unless -AddFrameTiming or -RemoveFrameTiming names the change; SG4-F10;
# -RemoveFrameTiming over an installed FrameTiming is refused before msiexec unless the package has the SG4-F08 fix, R4-F03) and RMSDK_DIR set to the one SDK folder the custom action accepts (PerfyAdmin $PerfyRmsdkDir, equal to the SdkDir
# pin of rm-probe.ps1). Then the post-upgrade checks of both services, the broker's controls and mitigations, the
# helper's mitigations if it runs, the collector's connection to the broker pipe, the broker's events (a verified
# helper start with SeChangeNotifyPrivilege only while the AMD driver runs, an admitted collector), no SDK side
# effect, and the MSI-T4 checks (one product, reader, memberships and data kept, the old product's unconfigure not run).
# From M9.14 the Broker feature also installs the pinned PawnIO modules into C:\Program Files\Perfy\pawnio (checked by
# hash); this step passes no PAWNIO_DIR, so PawnioDir stays as it was (msi-upgrade-pawnio.ps1 sets it, after SG5).
# Payload: payload/perfy-<version>-x64.msi and its lint record (lint ok, clean tree, broker_features rmsdk).
# DEC-121: a routine upgrade. The reader's agent is read once (whether Restart Manager restarted it; one printed line
# says where to start it) and never waited for; the SG4 C4 frame-timing evidence is the separate optional step
# frame-timing-evidence.ps1, run only when the capture or PresentMon code changes.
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

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, a canonical reader SID, one package with its matching lint
# record, exactly one installed Perfy product to replace, the SDK files in the pinned folder, and the broker pipe
# name free while no broker runs (SG3B-F11: a process holding it would make the new broker refuse its start and the
# upgrade roll back), and no safety stop that the running broker holds only in memory (ADM-SR-01: the broker restart
# would end it). Nothing is written before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    $null = Get-PerfyStagedPackage -Bundle $PSScriptRoot
    if (@(Get-PerfyRelatedProduct).Count -ne 1) { throw 'an upgrade needs exactly one installed Perfy product' }
    if (-not (Test-PerfyRmsdkFolder)) { throw 'the pinned Ryzen Master Monitoring SDK folder lacks Device.dll or Platform.dll' }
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
$null = Start-Transcript -LiteralPath (Join-Path $results ('msi-upgrade-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'msi-upgrade'
$exitCode = 0
try {
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -AddFrameTiming:$AddFrameTiming -RemoveFrameTiming:$RemoveFrameTiming -WhatIf:$WhatIfPreference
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
