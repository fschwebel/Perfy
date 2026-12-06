#Requires -RunAsAdministrator
# Staged step SG6D-F07 (DEC-148 items 2 and 4): enables the Windows Sandbox optional feature
# (Containers-DisposableClientVM) with System32 dism.exe for MSI-T10, T11 and T13 in Windows Sandbox, and reads its
# state back from CIM. The feature takes effect after a restart, which this step does not start: its output says so.
# An enabled feature is left as it is. The output also gives the way back to the state found before (BC-2620): the
# recorded dism command that disables the feature again when this step enabled it, nothing when it was enabled
# before. Runs only from <staging>\bundle; -WhatIf records the command only.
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
$name = 'sandbox-feature-enable'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ($name + '-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
try {
    $tmp = Join-Path $Staging 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) { $null = New-PerfyProtectedFolder -Path $tmp -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference }
    Invoke-PerfySandboxFeatureStep -Result $result -Tmp $tmp -WhatIf:$WhatIfPreference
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
if ($result.Contains('sandbox') -and $result.sandbox.Contains('restartNeeded') -and $result.sandbox.restartNeeded) {
    Write-Output 'Windows Sandbox is enabled after a restart: restart Windows, then open the .wsb that scripts\dev\sandbox-msi-tests.ps1 wrote.'
}
if ($result.Contains('sandbox')) {
    $note = Get-PerfySandboxUndoNote -Sandbox $result.sandbox
    if ($note) { Write-Output $note }
}
exit $exitCode
