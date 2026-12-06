#Requires -RunAsAdministrator
# Staged step (M0b.5, SG1-08, SG1-12): runs the staged rm_probe.exe once as SYSTEM from a one-shot task. It
# removes every privilege but SeChangeNotifyPrivilege, refuses to load the SDK unless the pinned driver
# service is RUNNING with the pinned image hash (DriverNotRunning otherwise, DD1), snapshots the services
# before and after, runs its helpers in a job with the mitigations at creation, and logs RAPL power during
# 60 s idle and 60 s under a 32-thread load. Payload: payload/rm_probe.exe (built with feature rmsdk).
# -Variants is the helper variant list (M0b.5b, rm_probe --variants): the default is the batch-1 set
# enabled-set,strict; the first diagnostic variant that succeeds ends the list (see
# docs/design/security-architecture.md section 8.1 for what each variant relaxes).
# The pins below are set by an audited commit after the SDK files and the driver are read (M0b.5
# preparation); while any is empty or malformed the step stops with exit code 2. They never come from the
# environment. SdkDir is the SDK's bin folder (it holds Device.dll and Platform.dll, SG1A-F02); the same
# commit sets the identical block in m0b5-batch.ps1. Before staging, check them against the files,
# non-elevated: scripts/dev/check-rm-probe-pins.ps1 (rm_probe --check-pins).
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf creates and runs nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid,
    [string[]]$Variants = @('enabled-set', 'strict')
)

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
# extracted file exactly as listed in STAGE.txt, rm_probe in the payload, and complete pins.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'payload\rm_probe.exe') -PathType Leaf)) {
        throw 'the bundle must carry payload/rm_probe.exe'
    }
    $problems = @(Test-PerfyRmProbePin -Pins $Pins)
    if ($problems.Count -gt 0) { throw ('the rm_probe pins are not set: ' + ($problems -join '; ')) }
    $problems = @(Test-PerfyRmProbeVariant -Variant $Variants)
    if ($problems.Count -gt 0) { throw ('the rm_probe variants are not usable: ' + ($problems -join '; ')) }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('rm-probe-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'rm-probe'
$exitCode = 0
try {
    Invoke-PerfyRmProbeStep -Result $result -Staging $Staging -ResultFolder $results -Pins $Pins -Variant $Variants -WhatIf:$WhatIfPreference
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
