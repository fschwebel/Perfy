# Non-elevated behaviour tests of the rmsdk-reenable step (DEC-176 (3)): RmsdkDisabled is cleared and the broker
# proves it starts the Ryzen Master SDK helper again, through stand-ins only (-ReadState, -ClearMark, -WaitEvidence,
# -ReadDriver, -ReadHold), which the module accepts only in a non-elevated process. Run by `cargo xtask check` in
# Windows PowerShell 5.1 and PowerShell 7. Valid with Perfy installed: the only real read is
# Get-PerfyHelperDisabledState -Source rmsdk on HKLM\SOFTWARE\Perfy (read-only); no value is deleted, no service is
# touched. The step shares Invoke-PerfyHelperReenableStep with pawnio-reenable (PawnioReenable.Tests.ps1).
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Security', 'Utility') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$pinnedDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
$disabledText = 'UnexpectedSideEffect: 1 side effect(s): service IsolationSession changed its start type (2 to 3)'

function Get-State([bool]$Disabled, [string]$Dir = $pinnedDir, [bool]$Key = $true) {
    return [ordered]@{
        keyExists       = $Key
        rmsdkDir        = $Dir
        disabledPresent = ($Key -and $Disabled)
        disabledText    = $(if ($Key -and $Disabled) { $disabledText } else { '' })
    }
}
function Get-RunningEvidence([string]$State = 'rmsdk: Running after a passed side-effect check (modules=31; privileges=SeChangeNotifyPrivilege); foreign changes ignored: service IsolationSession changed its start type (unrelated Win32 service)') {
    $e = [ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-10-17T00:00:00Z'; text = $State }
    return Get-PerfyRmsdkEvidence -Events @($e) -Source rmsdk
}
function Get-StepList($Result) { return (@($Result.steps) | ForEach-Object { [string]$_.name + ':' + [string]$_.ok }) -join ',' }

# The real read-only state read has the recorded shape (valid with or without an installed Perfy).
$real = Get-PerfyHelperDisabledState -Source rmsdk
Assert-That (($real.keyExists -is [bool]) -and ($real.disabledPresent -is [bool]) -and ($real.rmsdkDir -is [string]) -and ($real.disabledText -is [string])) 'the real RmsdkDisabled state read has the recorded shape'

# Clear + Running: every step ok, the mark is cleared once, the wait starts before the clear time.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $false))
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 3; confirmed = $true } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,rmsdk-helper-running:True,settings-after:True') ('the re-enable steps pass in order: ' + (Get-StepList $result))
Assert-That (($calls -join ',') -ceq 'clear,wait') ('the value is cleared once, then waited for: ' + ($calls -join ','))
Assert-That ([bool]$result.before.disabledPresent -and (-not [bool]$result.after.disabledPresent) -and ([int]$result.evidence.waitedSeconds -eq 3)) 'before, after and the wait are recorded'
# Integration follow-up review SR-01: the Running state the wait confirmed proves the readings.
Assert-That ([bool]$result.readings.proven) ('a confirmed Running state proves the readings: ' + ($result.readings | ConvertTo-Json -Compress))

# Nothing to clear: no delete, the running helper is still proven.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $false)); $reads.Enqueue((Get-State $false))
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,rmsdk-helper-running:True,settings-after:True') ('an absent mark is an ok re-enable step: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is deleted when the mark is absent'
# Integration follow-up review SR-01: a wait that does not say it confirmed the Running state proves no reading.
Assert-That (-not [bool]$result.readings.proven) ('an unconfirmed Running state proves no reading: ' + ($result.readings | ConvertTo-Json -Compress))

# A RmsdkDir that is not the pinned folder ends the step before any delete.
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { Get-State -Disabled $true -Dir 'C:\Elsewhere' } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-dir:False') ('a foreign RmsdkDir fails before the delete: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is cleared or waited for with a foreign RmsdkDir'

# No settings key: settings-before fails and nothing else runs.
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { Get-State -Disabled $false -Dir '' -Key $false } `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:False') ('a missing key fails settings-before only: ' + (Get-StepList $result))

# WhatIf: the plan only - no delete, no wait, no failed step.
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result -WhatIf `
    -ReadState { Get-State $true } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,whatif:True') ('WhatIf records the plan with no failed step: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'WhatIf deletes nothing and waits for nothing'

# The broker disables it again (a real side effect this time): the helper and settings-after steps fail.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $true))
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence 'rmsdk: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): new service NewDrv'); waitedSeconds = 1 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,rmsdk-helper-running:False,settings-after:False') ('a new disable fails the running and after steps: ' + (Get-StepList $result))

# ADM-SR-01: an SDK stop the broker holds only in memory (its mark could not be written) is not ended by the delete:
# unwritten-hold fails before anything is cleared or waited for, whatever newer event claims a recorded stop
# (ADM-SR-07: events are forgeable). The mark present in the key, or a hold of the other source, does not stop it.
$unwritten = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-05T19:55:00Z'; text = 'rmsdk: the disabled state could not be persisted (Access is denied. (os error 5)); it holds until the broker restarts, and the broker writes HKLM\SOFTWARE\Perfy RmsdkDisabled again at every recheck. UnexpectedSideEffect: 1 side effect(s): new service NewDrv' }
$recorded = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-05T19:56:00Z'; text = 'rmsdk: the Ryzen Master SDK changed the service configuration; the helper was stopped and the source disabled until an administrator deletes HKLM\SOFTWARE\Perfy RmsdkDisabled. UnexpectedSideEffect: 1 side effect(s): new service NewDrv' }
$pawnioHold = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-05T19:57:00Z'; text = 'pawnio: the disabled state could not be persisted (Access is denied. (os error 5)); it holds until the broker restarts' }
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { Get-State $false } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @($recorded, $unwritten) }.GetNewClosure()
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,unwritten-hold:False') ('an unwritten SDK hold fails before the delete: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is cleared or waited for while the broker holds an unwritten stop'
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $false))
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @($pawnioHold, $recorded, $unwritten) }.GetNewClosure()
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,rmsdk-helper-running:True,settings-after:True') ('a recorded SDK stop and a PawnIO hold do not stop the re-enable: ' + (Get-StepList $result))
# Review L2: an upper-case source is the same source, not an error.
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyHelperReenableStep -Source 'RMSDK' -Result $result -WhatIf `
    -ReadState { Get-State $true } -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,rmsdk-reenable:True,whatif:True') ('-Source RMSDK runs the rmsdk step: ' + (Get-StepList $result))

# Review L1: with the Ryzen Master driver stopped the broker starts no helper; the step says the start is not proven.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $false))
$result = Initialize-PerfyResult -Name 'rmsdk-reenable'
Invoke-PerfyRmsdkReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); rmsdk = (Get-PerfyRmsdkEvidence -Events @() -Source rmsdk); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Stopped'; startMode = 'Auto' } } -ReadHold { @() }
$running = @($result.steps | Where-Object { $_.name -ceq 'rmsdk-helper-running' })[0]
Assert-That ([string]$running.detail).StartsWith('not proven: the AMDRyzenMasterDriverV32 driver is Stopped', [System.StringComparison]::Ordinal) ('a stopped driver is named: ' + [string]$running.detail)

# Wait-PerfyHelperEvidence -Source rmsdk through its Read seam: empty, then the verified start; and a timeout
# (-ConfirmMilliseconds 0: the confirmation has its own tests below).
$polls = [System.Collections.Queue]::new()
$polls.Enqueue(@()); $polls.Enqueue(@([ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-11-05T20:00:00Z'; text = 'rmsdk: Running after a passed side-effect check (modules=31; privileges=SeChangeNotifyPrivilege)' }))
$wait = Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::UtcNow) -TimeoutSeconds 5 -PollMilliseconds 1 -ConfirmMilliseconds 0 -Read { param($since) $null = $since; $polls.Dequeue() }.GetNewClosure()
Assert-That ($wait.rmsdk.running -and ($polls.Count -eq 0)) 'the wait ends on the verified start'
$wait = Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::UtcNow) -TimeoutSeconds 0 -PollMilliseconds 1 -Read { param($since) $null = $since; @() }
Assert-That (-not $wait.rmsdk.running) 'a timeout returns the evidence so far'
# A pawnio Running event is not an rmsdk start.
$other = @([ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-11-05T20:00:00Z'; text = 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)' })
$wait = Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::UtcNow) -TimeoutSeconds 0 -PollMilliseconds 1 -Read { param($since) $null = $since; $other }.GetNewClosure()
Assert-That (-not $wait.rmsdk.running) 'another source''s start does not count'
# Integration follow-up review SR-01: the rmsdk helper reports Running before its first read, so a newest Running state
# ends the wait once it lasted two read periods (here 0.3 s): a verified start whose first record is refused 0.1 s
# after the poll that saw it is not confirmed and proves no reading; a start that stays Running is confirmed. Before,
# the wait ended at the first poll.
$start = [ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-11-05T20:00:00Z'; text = 'rmsdk: Running after a passed side-effect check (modules=31; privileges=SeChangeNotifyPrivilege)' }
$refusal = [ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-11-05T20:00:01Z'; text = 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (SoC voltage 0.4 V)' }
$script:firstRead = $null
$wait = Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::UtcNow) -TimeoutSeconds 0 -PollMilliseconds 20 -ConfirmMilliseconds 300 -Read { param($since) $null = $since; if ($null -eq $script:firstRead) { $script:firstRead = [System.Diagnostics.Stopwatch]::StartNew() }; if ($script:firstRead.ElapsedMilliseconds -ge 100) { @($refusal, $start) } else { @($start) } }
$proof = Get-PerfyReadingsProof -Evidence $wait.rmsdk -Confirmed:([bool]$wait.confirmed)
Assert-That ((-not [bool]$wait.confirmed) -and (-not [bool]$proof.proven) -and ([string]$proof.newestState -ceq [string]$refusal.text)) ('a start refused 0.1 s later is not confirmed: ' + ($proof | ConvertTo-Json -Compress))
$wait = Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::UtcNow) -TimeoutSeconds 0 -PollMilliseconds 20 -ConfirmMilliseconds 300 -Read { param($since) $null = $since; @($start) }
Assert-That ([bool]$wait.confirmed -and [bool](Get-PerfyReadingsProof -Evidence $wait.rmsdk -Confirmed:([bool]$wait.confirmed)).proven) 'a start that stays Running is confirmed and proves its readings'

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'RmsdkReenable tests passed'
exit 0
