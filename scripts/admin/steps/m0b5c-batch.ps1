#Requires -RunAsAdministrator
# Staged batch M0b.5c (batch 3 of M0b.5, one bootstrap): after batch 2 (2026-10-04) found NetWkstaGetInfo(NULL, 100)
# returning 87 in every Ryzen Master helper, caused by the restricted DLL search (BC-64). In this order,
# 1. rm_probe --wksta-diag from a SYSTEM task (wksta-system): C0-C5 with the restricted DLL search of the batch-2
#    helpers, P0-P5 the same with wkscli.dll loaded from System32 first, U4 the batch-2 helper with the default DLL
#    search, then one helper per privilege of the task's token (--sweep); no SDK code;
# 2. rm_probe --wksta-diag run directly as the elevated administrator (wksta-admin): C7, C8, P7, P8 and the sweep;
# 3. rm_probe from a SYSTEM task with the SDK (rm-probe): the batch-2 helper enabled-set (control, no preload), then
#    the preload variant (the same helper with wkscli.dll preloaded); the first that initialises the SDK runs 20 s
#    idle and 20 s load with readings, as batch 2 would have.
# What each configuration and variant changes: docs/design/security-architecture.md section 8.1. Payload:
# payload/rm_probe.exe, release build with feature rmsdk (the --wksta-diag parts never reach the SDK paths). No
# service, no driver, no PATH change. A SYSTEM task that did not end cleanly, an rm_probe side effect (exit 5) or an
# exception in a part that starts tasks stops the batch. The batch checks that the PATH ACL fix of batch 1 still
# holds and that the rm_probe pins are complete before anything runs (exit code 2 otherwise); check the pins
# against the files first, non-elevated, with scripts/dev/check-rm-probe-pins.ps1. Runs only from <staging>\bundle
# (see PerfyAdmin.psm1); -WhatIf creates, runs and changes nothing.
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

# The batch-3 rm_probe variant list (rm_probe --variants): the batch-2 control first, then the BC-64 preload.
$Variants = @('enabled-set', 'preload')

# The batch-3 configurations (rm_probe wksta_diag::table()).
$SystemConfigs = @('C0', 'C1', 'C2', 'C3', 'C4', 'C5', 'P0', 'P1', 'P2', 'P3', 'P4', 'P5', 'U4')
$AdminConfigs = @('C7', 'C8', 'P7', 'P8')

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every
# extracted file exactly as listed in STAGE.txt, the payload, valid configuration lists, complete and well-formed
# rm_probe pins, a valid variant list, and the PATH ACL fix of batch 1 still in place.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'payload\rm_probe.exe') -PathType Leaf)) { throw 'the bundle must carry payload/rm_probe.exe' }
    $problems = @(Test-PerfyWkstaConfig -Config $SystemConfigs -Part System) + @(Test-PerfyWkstaConfig -Config $AdminConfigs -Part Admin)
    if ($problems.Count -gt 0) { throw ('the wksta configurations are not usable: ' + ($problems -join '; ')) }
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
$null = Start-Transcript -LiteralPath (Join-Path $results ('m0b5c-batch-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'm0b5c-batch'
$exitCode = 0
try {
    $parts = @(
        @{ name = 'wksta-system'; block = { Invoke-PerfyWkstaSystemStep -Result $result -Staging $Staging -ResultFolder $results -Config $SystemConfigs -Sweep -WhatIf:$WhatIfPreference } },
        @{ name = 'wksta-admin'; block = { Invoke-PerfyWkstaAdminStep -Result $result -Staging $Staging -ResultFolder $results -Config $AdminConfigs -Sweep -WhatIf:$WhatIfPreference } },
        @{ name = 'rm-probe'; block = { Invoke-PerfyRmProbeStep -Result $result -Staging $Staging -ResultFolder $results -Pins $Pins -Variant $Variants -IdleSeconds 20 -LoadSeconds 20 -WhatIf:$WhatIfPreference } }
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
