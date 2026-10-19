#Requires -RunAsAdministrator
# Staged step SG6D-F07 (DEC-148 item 4): after the standard-user cases, copies each case folder's results\ into
# this step's results folder, then deletes every temporary test account perfytest<hex>, its profile (through
# Win32_UserProfile) and its case folder C:\ProgramData\PerfyStd-* (item by item, refused when it holds a reparse
# point), and reads all three back. Runs only from <staging>\bundle; -WhatIf records the plan without deleting.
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
$name = 'std-account-remove'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ')
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    Remove-PerfyStandardTestAccount -Result $result -ResultFolder $results -WhatIf:$WhatIfPreference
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
