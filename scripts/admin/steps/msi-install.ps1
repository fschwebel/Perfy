#Requires -RunAsAdministrator
# Staged step (M3b.7, MSI-T1; SG2-39, SG2-40, SG2-43 to SG2-51): installs the staged Perfy package with
# System32 msiexec.exe, then runs the scripted post-install checks. Payload: payload/perfy-<version>-x64.msi
# and its lint record payload/perfy-<version>-x64.msi.lint.json (added by `cargo xtask stage`). Features: Core
# and FrameTiming as installed (a machine without Perfy gets it, DEC-95; -AddFrameTiming or -RemoveFrameTiming names
# a change, SG4-F10; -RemoveFrameTiming over an installed FrameTiming needs a package with the SG4-F08 fix, R4-F03) (Broker is
# not selected; over an installed product with the Broker feature the step refuses before msiexec, SG3B-F15:
# msi-upgrade keeps the broker). The Windows Installer policy is re-read first and any SG2-39 value
# stops the step. Exit codes: 0 ok, 3010 ok with a reboot required, 1 msiexec or a check failed, 2 precondition.
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf runs no msiexec and changes nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid,
    # SG4-F10, DEC-106 D3: FrameTiming is kept as installed; these name an explicit change.
    [switch]$AddFrameTiming,
    [switch]$RemoveFrameTiming
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, a canonical reader SID, one package with its matching lint
# record, readable features of an installed product whatever the switches (R4-F04, R6-F01), and no installed
# Broker or FrameTiming feature that this install would drop (SG3B-F15, R4-F03). Nothing is written before they
# hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    $staged = Get-PerfyStagedPackage -Bundle $PSScriptRoot
    $products = @(Get-PerfyRelatedProduct)
    $installed = @(Get-PerfyInstalledFeature -Products $products)
    # R4-F04, R6-F01: over an installed product whose features cannot be read, the step stops whatever the
    # switches: it names no Broker, and the drop check below could not see an installed one.
    $unread = Get-PerfyFeatureReadProblem -Products $products -Installed $installed -AddFrameTiming:$AddFrameTiming
    if ($unread -ne '') { throw $unread }
    $features = @(if (Resolve-PerfyFrameTimingFeature -Installed $installed -Add:$AddFrameTiming -Remove:$RemoveFrameTiming) { 'FrameTiming' })
    $drop = Get-PerfyFeatureDropProblem -Installed $installed -Features $features -PackageRemovesFrameTiming:(Test-PerfyPackageRemovesFrameTiming -Package $staged.package)
    if ($drop -ne '') { throw $drop }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('msi-install-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'msi-install'
$exitCode = 0
try {
    Invoke-PerfyMsiInstallStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -AddFrameTiming:$AddFrameTiming -RemoveFrameTiming:$RemoveFrameTiming -WhatIf:$WhatIfPreference
    Remove-PerfyOldStaging -Keep $Staging -Result $result -WhatIf:$WhatIfPreference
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
