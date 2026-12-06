#Requires -RunAsAdministrator
# Staged step DD2 revert (DEC-96, M8.8; BC-2620): restores the Performance Log Users (S-1-5-32-559) membership of
# the reader's own account (by its SID, -ReaderSid) that dd2-user-log-users.ps1 recorded before its removal in
# C:\ProgramData\PerfyAdmin-state\dd2-log-users-<SID>.json: a reader that was a member is added back and read back
# by SID; one that was not stays as it is. Without a marker that passes its checks (owner and DACL of the folder;
# kind, group, member and state of the file) the membership is left as it is and the step fails. The marker is
# removed once the membership reads back as recorded. The undo of dd2-user-log-users.ps1 (its -Revert switch, as an
# entry script of its own because the staged bootstrap passes only -Staging and -ReaderSid).
# The service account's own 559 membership (FrameTiming feature) is only read. Effective at the account's
# next sign-in. Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf records the plan without changing
# any membership.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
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
$name = 'dd2-user-log-users-revert'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $ReaderSid -Revert -WhatIf:$WhatIfPreference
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
