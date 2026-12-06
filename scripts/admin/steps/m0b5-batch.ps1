#Requires -RunAsAdministrator
# Staged batch M0b.5 (one bootstrap for the whole sub-milestone): in this order,
# 1. the PATH ACL fix (fix-path-acl), so that every later part runs without the user-writable PATH entry; if
#    it fails, the batch stops there;
# 2. the probe as NT SERVICE\Perfy in three group states and from a SYSTEM task (probe-service);
# 3. rm_probe from a SYSTEM task (rm-probe);
# 4. the elevated tests (run-elevated-tests).
# The rm_probe pins are checked before anything runs (exit code 2 while any is empty or malformed, so that
# a bad pin set spends nothing, SG1A-F09); check them against the files first, non-elevated, with
# scripts/dev/check-rm-probe-pins.ps1 (rm_probe --check-pins, SG1A-F02).
# Payload: payload/perfy-probe.exe, payload/rm_probe.exe and payload/perfy_elevated_tests-<hash>.exe. Each
# part adds its steps to one result JSON. As composed, part 4 always fails after parts 1 to 3 have run: the
# elevated-test step refuses a payload that holds rm_probe.exe (N4-DSR-B-01, N4-W2P-05, W2PR-F05), so the
# elevated tests run from a bundle of their own (run-elevated-tests). Runs only from <staging>\bundle (see
# PerfyAdmin.psm1); -WhatIf creates, runs and changes nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

# The same pins as rm-probe.ps1, set by the same audited commit.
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

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, the payloads, and complete, well-formed rm_probe pins.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    foreach ($name in 'perfy-probe.exe', 'rm_probe.exe') {
        if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot ('payload\' + $name)) -PathType Leaf)) { throw ('the bundle must carry payload/' + $name) }
    }
    $problems = @(Test-PerfyRmProbePin -Pins $Pins)
    if ($problems.Count -gt 0) { throw ('the rm_probe pins are not usable: ' + ($problems -join '; ')) }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the batch's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('m0b5-batch-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'm0b5-batch'
$exitCode = 0
try {
    Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $results -Target 'C:\Tools\bin' -WhatIf:$WhatIfPreference
    if (@($result.steps | Where-Object { -not $_.ok }).Count -gt 0) { throw 'the PATH ACL fix failed: the batch stops before the probes' }
    $parts = @(
        @{ name = 'probe-service'; block = { Invoke-PerfyProbeServiceStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WhatIf:$WhatIfPreference } },
        @{ name = 'rm-probe'; block = { Invoke-PerfyRmProbeStep -Result $result -Staging $Staging -ResultFolder $results -Pins $Pins -WhatIf:$WhatIfPreference } },
        @{ name = 'elevated-tests'; block = { Invoke-PerfyElevatedTestStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WhatIf:$WhatIfPreference } }
    )
    # An unexpected side effect of rm_probe stops the batch before the elevated tests (SG1A-F03).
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
