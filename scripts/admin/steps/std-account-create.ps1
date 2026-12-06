#Requires -RunAsAdministrator
# Staged step SG6D-F07 (DEC-148 item 4; MSI-T2c, T6 to T9): creates the temporary standard account perfytest<hex>
# (Users only), its case folder C:\ProgramData\PerfyStd-<UTC>-<hex> with the case script msi-standard-user.ps1 and the
# package from the payload, and prints the runas command. The random password is shown once in this window, after the
# transcript has stopped: no file, transcript or result JSON holds it. Stage with
#   cargo xtask stage std-account-create --payload scripts\dev\msi-standard-user.ps1=<sha256> --payload <package>=<sha256>
# Afterwards std-account-remove deletes the account, its profile and the folder. A check that fails deletes the case
# folder and the account again before the step stops (std-rollback); the result names std-account-remove only when
# that did not complete. Runs only from <staging>\bundle; -WhatIf records the plan without creating anything.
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
$name = 'std-account-create'
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$transcript = Join-Path $results ($name + '-' + $stamp + '.transcript.txt')
$null = Start-Transcript -LiteralPath $transcript -WhatIf:$false
$result = Initialize-PerfyResult -Name $name
$exitCode = 0
$password = $null
try {
    $password = New-PerfyStandardTestAccount -Result $result -Bundle $PSScriptRoot -WhatIf:$WhatIfPreference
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
if (($exitCode -eq 0) -and ($null -ne $password)) {
    # N3-F07R-10: shown only when every check passed; outside the transcript and the result, once, then forgotten.
    # N3-F07R-09: the password is written straight to the console here, never passed as a function argument, so no
    # module-logging event records it (and no transcript: this runs after Stop-Transcript). Type it at the runas
    # prompt rather than pasting it (clipboard history), and close this window after use.
    $out = [System.Console]::Out
    $out.WriteLine('')
    $out.WriteLine('Temporary standard account: ' + $result.standard.account)
    $out.WriteLine('Password (shown once, type it when runas asks; do not paste): ' + $password)
    $out.WriteLine('')
    $out.WriteLine('In a window of your own (not elevated), run:')
    $out.WriteLine('  ' + $result.standard.runas)
    $out.WriteLine('')
    $out.WriteLine('The account expires in one day; run std-account-remove when done, and close this window.')
    $out.WriteLine('')
    $out.Flush()
    $password = $null
}
elseif ($null -ne $password) {
    $password = $null
    Write-Output 'a check failed: the password is not shown; run std-account-remove.'
}
exit $exitCode
