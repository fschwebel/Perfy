#Requires -RunAsAdministrator
# Staged step (DEC-176 (3)): re-enables the broker's Ryzen Master SDK helper after a side-effect disable by
# deleting RmsdkDisabled from HKLM\SOFTWARE\Perfy - the record an administrator deletes to re-enable the source
# (supervisor gate 1) - and proves the broker then starts the helper to a verified Running without a broker
# restart (Invoke-PerfyRmsdkReenableStep in PerfyAdmin.psm1). Run it only on a release that carries the
# DEC-176 attribution fix (changes of unrelated Win32 services, such as Windows' IsolationSession at boot, no
# longer disable), or the same foreign change can disable the helper again at its next start. No payload.
# Exit codes: 0 ok, 1 a step failed, 2 precondition. Runs only from <staging>\bundle (see PerfyAdmin.psm1);
# -WhatIf deletes nothing and waits for nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, an installed PerfyBroker service and the pinned SDK folder
# holding Device.dll and Platform.dll (read-only: nothing of the SDK is loaded or opened). Nothing is written
# before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'the reader SID is not an account SID' }
    if ($null -eq (Get-Service -Name 'PerfyBroker' -ErrorAction SilentlyContinue)) { throw 'the PerfyBroker service is not installed' }
    if (-not (Test-PerfyRmsdkFolder)) { throw 'the pinned Ryzen Master SDK folder lacks Device.dll or Platform.dll' }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$name = 'rmsdk-reenable'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    Invoke-PerfyRmsdkReenableStep -Result $result -WhatIf:$WhatIfPreference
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
