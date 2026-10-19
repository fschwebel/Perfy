#Requires -RunAsAdministrator
# Staged step DD2 (DEC-96, M8.8): removes the reader's own account (by its SID, -ReaderSid) from Performance Log
# Users (S-1-5-32-559), reads the membership back by SID, and records the result; with -Revert it adds the account
# back (also staged as dd2-user-log-users-revert.ps1, since the bootstrap passes only -Staging and -ReaderSid).
# The service account's own 559 membership (FrameTiming feature) is only read. Effective at the account's
# next sign-in. Run only after PresentMon works inside the service (after gate SG4). Runs only from
# <staging>\bundle (see PerfyAdmin.psm1); -WhatIf records the plan without changing any membership.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid,
    [switch]$Revert
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, and every
# extracted file exactly as listed in STAGE.txt. Nothing is written before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'the reader SID is not an account SID' }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$name = if ($Revert) { 'dd2-user-log-users-revert' } else { 'dd2-user-log-users' }
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ')
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $ReaderSid -Revert:$Revert -WhatIf:$WhatIfPreference
    Remove-PerfyOldStaging -Keep $Staging -WhatIf:$WhatIfPreference
    foreach ($step in $result.steps) {
        if (-not $step.ok) { $exitCode = 1 }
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
