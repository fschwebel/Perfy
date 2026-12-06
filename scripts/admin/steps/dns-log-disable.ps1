#Requires -RunAsAdministrator
# Staged step SG6-09 (SG6D-F08, DEC-148 item 3): after the 24 h no-network watch, restores the state of the DNS
# Client operational log (Microsoft-Windows-DNS-Client/Operational) that dns-log-enable.ps1 recorded in
# C:\ProgramData\PerfyAdmin-state\dns-log.json (N3-F07R-03): a log that was disabled (the Windows default) is disabled
# with System32 wevtutil.exe and cleared, since interactive users may read the names it holds (N3-F07R-08), and read
# back disabled and empty; a log that was enabled is left enabled with its events. Without a marker that passes its
# checks (owner and DACL of the folder, kind and content of the file) the log is left as it is and the step fails.
# The marker is removed once the log reads back as recorded. Its events are not read here. Runs only from
# <staging>\bundle (see PerfyAdmin.psm1); -WhatIf records the plan only.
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
$name = 'dns-log-disable'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    $tmp = Join-Path $Staging 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) { $null = New-PerfyProtectedFolder -Path $tmp -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference }
    Invoke-PerfyDnsLogStep -Result $result -Tmp $tmp -WhatIf:$WhatIfPreference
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
