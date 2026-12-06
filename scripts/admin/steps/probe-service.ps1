#Requires -RunAsAdministrator
# Staged step (M0b.5, SG1-07 to SG1-09): runs the staged perfy-probe.exe as the real virtual account
# NT SERVICE\Perfy through a temporary demand-start service in three group states (no extra group,
# + Performance Monitor Users S-1-5-32-558, + Performance Log Users S-1-5-32-559), then once from a SYSTEM
# task with --drop-privileges; copies each result JSON into results\ and removes the service, the
# memberships, C:\Program Files\Perfy\probe and C:\ProgramData\Perfy\probe. Payload: payload/perfy-probe.exe
# (its SHA-256 is checked against STAGE.txt again after the copy into Program Files).
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf creates and runs nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, and the probe in the payload. Nothing is written before
# they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'payload\perfy-probe.exe') -PathType Leaf)) {
        throw 'the bundle must carry payload/perfy-probe.exe'
    }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('probe-service-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'probe-service'
$exitCode = 0
try {
    Invoke-PerfyProbeServiceStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WhatIf:$WhatIfPreference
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
