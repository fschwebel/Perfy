#Requires -RunAsAdministrator
# Staged step (DEC-121; SG4 C4, gate-checklists.md SG4-01 to SG4-04): the frame-timing evidence of the installed
# Perfy service, optional and separate from the routine upgrade. Run it only when the capture or PresentMon code
# changes (the evidence was taken on 2026-10-10). No payload, no msiexec. Before the paste:
# Perfy installed with FrameTiming, the agent running in the reader session, a 3D app ready to bring to the front.
# The step records the ETW session presence, checks the collector, waits for the reader's agent (up to 60 s for its
# connection record, or up to 5 minutes after one printed request when it does not run), then prints a request to
# bring a 3D app of the reader session to the front and keep it there, without switching to another window, until
# the step prints that the capture is done; waits up to 3 minutes for the service's PresentMon child, measures for
# about 75 s the CPU of every PresentMon child the collector runs (it starts a new one each time the app comes back
# to the front, item 361), waits up to 60 s for the collector's frame-rate summary of one of their targets (log lines
# after the collector's start, R4-F05), stops and restarts the Perfy service, and records the evidence in
# 'frameTiming' (step 'frame-timing'). Expected duration: about 3 minutes with the agent running and the app in front.
# Without a connected agent or a 3D app in front the step reports 'frame-timing' failed; when the app left the front
# during the capture, it names that as why the evidence is incomplete.
# Exit codes: 0 ok, 1 a check failed, 2 precondition. Runs only from <staging>\bundle (see PerfyAdmin.psm1);
# -WhatIf records the reads before the capture and waits for, stops and starts nothing.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Staging,
    [Parameter(Mandatory)][string]$ReaderSid
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
Import-Module (Join-Path $PSScriptRoot 'PerfyAdmin.psm1') -Force

# Preconditions (exit code 2): the genuine staging folder, this script inside its bundle folder, every extracted
# file exactly as listed in STAGE.txt, a canonical reader SID, and exactly one installed Perfy product with the
# FrameTiming feature. Nothing is written before they hold.
try {
    Assert-PerfyHost
    Assert-PerfyStaging -Staging $Staging -ReaderSid $ReaderSid
    if ($PSScriptRoot -ne (Join-Path $Staging 'bundle')) { throw 'the step must run from <staging>\bundle' }
    Assert-PerfyBundle -Bundle $PSScriptRoot
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    $products = @(Get-PerfyRelatedProduct)
    if ($products.Count -ne 1) { throw 'the frame-timing evidence needs exactly one installed Perfy product' }
    if (@(Get-PerfyInstalledFeature -Products $products) -cnotcontains 'FrameTiming') { throw 'the FrameTiming feature is not installed' }
}
catch {
    Write-Output ('precondition failed, nothing was changed: ' + $_.Exception.Message)
    exit 2
}

# The results folder, transcript and result JSON are written even with -WhatIf: they are the step's report.
$results = Initialize-PerfyResultFolder -Staging $Staging -ReaderSid $ReaderSid -WhatIf:$false
$stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
$null = Start-Transcript -LiteralPath (Join-Path $results ('frame-timing-evidence-' + $stamp + '.transcript.txt')) -WhatIf:$false
$result = Initialize-PerfyResult -Name 'frame-timing-evidence'
$exitCode = 0
try {
    Invoke-PerfyFrameTimingStep -Result $result -ReaderSid $ReaderSid -WhatIf:$WhatIfPreference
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
