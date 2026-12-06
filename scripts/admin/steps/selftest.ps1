#Requires -RunAsAdministrator
# Staged self-test: proves the staged elevated flow end to end (elevation, staging-folder protection,
# bundle integrity, results readable by the reader). Runs only from <staging>\bundle (see PerfyAdmin.psm1).
[CmdletBinding()]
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
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('selftest-' + $stamp + '.transcript.txt'))
$result = Initialize-PerfyResult -Name 'selftest'
$exitCode = 0
try {
    Add-PerfyStep -Result $result -Name 'elevated' -Ok (Test-PerfyElevated)

    $acl = Get-Acl -LiteralPath $Staging
    $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    $access = $acl.GetSecurityDescriptorSddlForm('Access')
    Add-PerfyStep -Result $result -Name 'staging-owner-administrators' -Ok ($owner -eq 'S-1-5-32-544') -Detail $owner
    Add-PerfyStep -Result $result -Name 'staging-dacl-protected' -Ok ($access -ceq (Get-PerfyStagingSddl -ReaderSid $ReaderSid)) -Detail $access
    Add-PerfyStep -Result $result -Name 'bundle-matches-stage-manifest' -Ok $true

    $policy = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
    $mode = $policy.PSObject.Properties['TypeOfAdminApprovalMode']
    $modeText = if ($mode) { [string]$mode.Value } else { 'absent' }
    Add-PerfyStep -Result $result -Name 'admin-approval-mode' -Ok $true -Detail ('TypeOfAdminApprovalMode=' + $modeText)

    Remove-PerfyOldStaging -Keep $Staging -Result $result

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
    $null = Save-PerfyResult -Result $result -Directory $results -ExitCode $exitCode
    $null = Stop-Transcript
}
exit $exitCode
