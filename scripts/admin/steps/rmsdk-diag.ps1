#Requires -RunAsAdministrator
# Staged step (#148): why the Ryzen Master SDK fails. Runs the staged rm_probe.exe once as SYSTEM from a one-shot
# task with the diagnostic variant preload (the broker helper's configuration, BC-64; 60 s idle, 60 s load): the CPU identity getters once, then
# GetCPUParameters at 1 Hz, the first three reads with the shim's diagnostics (the SDK's debug strings and
# first-chance exceptions, GetLastError), each call while Global\Access_PCI is held (DEC-107 D3 B). The probe
# keeps its own guard: the pinned driver must run with the pinned image, and a service change during the run is
# reported (exit code 5). Its output stays inside the staging folder; nothing under ProgramData\Perfy is touched.
# The broker (PerfyBroker) is stopped for the run and started again whatever happens, so that its own SDK helper
# never runs at the same time; the collector keeps running. Records the processes that load a Ryzen Master SDK
# DLL before and after. Payload: payload/rm_probe.exe, built and checked by
# `cargo xtask hardening --rmsdk-probe` (feature rmsdk, pinned SDK headers), which prints its SHA-256.
# The pins are those of rm-probe.ps1 (StepScripts.Tests.ps1 checks that they are identical); they never come
# from the environment.
# Runs only from <staging>\bundle (see PerfyAdmin.psm1); -WhatIf creates and runs nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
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
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('rmsdk-diag-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'rmsdk-diag'
$exitCode = 0
try {
    Invoke-PerfyRmsdkDiagStep -Result $result -Staging $Staging -ResultFolder $results -Pins $Pins -WhatIf:$WhatIfPreference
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
