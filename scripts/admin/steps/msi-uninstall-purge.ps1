#Requires -RunAsAdministrator
# Staged step (M3b.7, MSI-T13; SG2-39, SG2-53): uninstalls the one installed Perfy product (found by its
# UpgradeCode) with System32 msiexec.exe and PERFY_PURGE=1 (the commit action deletes a trusted C:\ProgramData\Perfy
# and keeps an untrusted one), then checks that nothing of Perfy remains. No payload is needed.
# Exit codes: 0 ok, 3010 ok with a reboot required, 1 msiexec or a check failed, 2 precondition.
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf runs no msiexec and changes nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force
$Purge = $true

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt and a canonical reader SID. Nothing is written before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('msi-uninstall-purge-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'msi-uninstall-purge'
$exitCode = 0
try {
    # The step judges the staging folders left (machine-state), so the cleanup runs first: a folder that turned 7 days
    # old since the last staged run is removed, not reported (R474 follow-up). A folder it cannot remove is recorded
    # (staging-cleanup) and then judged as left.
    Remove-PerfyOldStaging -Keep $Staging -Result $result -WhatIf:$WhatIfPreference
    Invoke-PerfyMsiUninstallStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -Purge:$Purge -WhatIf:$WhatIfPreference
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
