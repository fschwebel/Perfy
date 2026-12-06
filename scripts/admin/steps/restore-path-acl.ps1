#Requires -RunAsAdministrator
# Staged step: re-applies the DACLs backed up by fix-path-acl.ps1. The backup file travels as the only
# payload/*.backup.json of the bundle, so its SHA-256 is checked against STAGE.txt like every other file; it is
# validated (target on the allow-list and on the machine PATH, items limited to the target chain and tree,
# well-formed DACLs) before anything is written, and the restore is refused while the chain is user-writable.
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf validates without writing any DACL.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, and exactly one backup in the payload. Nothing is written
# before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    $backups = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'payload') -Filter '*.backup.json' -File -Force)
    if ($backups.Count -ne 1) { throw 'the bundle must carry exactly one payload/*.backup.json' }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('restore-path-acl-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'restore-path-acl'
$exitCode = 0
try {
    Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backups[0].FullName -WhatIf:$WhatIfPreference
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
