#Requires -RunAsAdministrator
# Staged batch M0b.5b (batch 2 of M0b.5, one bootstrap): after batch 1 (2026-10-04), in this order,
# 1. the elevated tests (run-elevated-tests), with the fixed v9_staging_folder_is_admin_only (BC-62);
# 2. rm_probe from a SYSTEM task with the diagnostic variant list (rm-probe): enabled-set, no-com-preset,
#    base-priority, relaxed (the first that initialises the SDK ends the list and runs the idle and load
#    phases), then the dyncode compatibility run; what each relaxes: docs/design/security-architecture.md
#    section 8.1.
# No PATH fix and no probe service: batch 1 did both. The batch checks that the PATH ACL fix of batch 1
# still holds and that the rm_probe pins are complete before anything runs (exit code 2 otherwise); check
# the pins against the files first, non-elevated, with scripts/dev/check-rm-probe-pins.ps1.
# Payload: payload/rm_probe.exe (feature rmsdk) and payload/perfy_elevated_tests-<hash>.exe. Each part adds
# its steps to one result JSON; a failed or refused elevated-test part, an rm_probe side effect (exit 5) or a
# SYSTEM task that did not end cleanly stops the batch. As composed it stops at its first part: the elevated-test
# step refuses a payload that holds rm_probe.exe (N4-DSR-B-01, N4-W2P-05), so the elevated tests run from a
# bundle of their own (run-elevated-tests) before rm_probe is staged again. Runs only from <staging>\bundle (see
# PerfyAdmin.psm1); -WhatIf creates, runs and changes nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

# The same pins as rm-probe.ps1 and m0b5-batch.ps1, set by the same audited commit.
$Pins = [ordered]@{
    SdkDir          = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
    DriverService   = 'AMDRyzenMasterDriverV32'
    DriverSha256    = '2580552296BFDF750DF74E5FCD7AC6FF50286D5F076AFD03436B5F2345A51070'
    DeviceSha256    = '8DB02788D268AAEC250B332BF343AF49CF6562AC101F1FC2F170F0BBB81BB497'
    DeviceVersion   = '3.1.1.5478'
    PlatformSha256  = '38FB8D5D2A815DD0AD7903E5CF5C016C992F0A3BF9E2BE718B972D6BF4669C88'
    PlatformVersion = '3.1.1.5478'
    Signer          = 'Advanced Micro Devices'
}

# The batch-2 variant list (rm_probe --variants).
$Variants = @('enabled-set', 'no-com-preset', 'base-priority', 'relaxed', 'dyncode')

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, the payloads, complete and well-formed rm_probe pins, a
# valid variant list, and the PATH ACL fix of batch 1 still in place.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'payload\rm_probe.exe') -PathType Leaf)) { throw 'the bundle must carry payload/rm_probe.exe' }
    $problems = @(Test-PerfyRmProbePin -Pins $Pins)
    if ($problems.Count -gt 0) { throw ('the rm_probe pins are not usable: ' + ($problems -join '; ')) }
    $problems = @(Test-PerfyRmProbeVariant -Variant $Variants)
    if ($problems.Count -gt 0) { throw ('the rm_probe variants are not usable: ' + ($problems -join '; ')) }
    Assert-PerfyPathAclHeld -Target 'C:\Tools\bin'
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the batch's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('m0b5b-batch-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'm0b5b-batch'
$exitCode = 0
try {
    $parts = @(
        @{ name = 'elevated-tests'; block = { Invoke-PerfyElevatedTestStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WhatIf:$WhatIfPreference } },
        @{ name = 'rm-probe'; block = { Invoke-PerfyRmProbeStep -Result $result -Staging $Staging -ResultFolder $results -Pins $Pins -Variant $Variants -WhatIf:$WhatIfPreference } }
    )
    Invoke-PerfyBatchPart -Result $result -Part $parts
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
