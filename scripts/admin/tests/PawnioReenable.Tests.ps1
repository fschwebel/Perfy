# Non-elevated behaviour tests of the pawnio-reenable step (DEC-154, BC-2512): PawnioDisabled is cleared
# and the broker proves it starts the PawnIO helper again, through stand-ins only (-ReadState, -ClearMark,
# -WaitEvidence, -ReadDriver), which the module accepts only in a non-elevated process. Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Valid with Perfy installed: the only real
# read is Get-PerfyPawnioDisabledState on HKLM\SOFTWARE\Perfy (read-only); no value is deleted, no service
# is touched.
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

$pinnedDir = 'C:\Program Files\PawnIO'
$disabledText = 'UnexpectedSideEffect: 2 side effect(s): service VendorFake disappeared; service key VendorFake disappeared'

function Get-State([bool]$Disabled, [string]$Dir = $pinnedDir, [bool]$Key = $true) {
    return [ordered]@{
        keyExists       = $Key
        pawnioDir       = $Dir
        disabledPresent = ($Key -and $Disabled)
        disabledText    = $(if ($Key -and $Disabled) { $disabledText } else { '' })
    }
}
function Get-RunningEvidence([string]$State = 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege); foreign changes ignored: service VendorFake disappeared') {
    $e = [ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-10-17T00:00:00Z'; text = $State }
    return Get-PerfyRmsdkEvidence -Events @($e) -Source pawnio
}
function Get-StepList($Result) { return (@($Result.steps) | ForEach-Object { [string]$_.name + ':' + [string]$_.ok }) -join ',' }

# The real read-only state read has the recorded shape (valid with or without an installed Perfy).
$real = Get-PerfyPawnioDisabledState
Assert-That (($real.keyExists -is [bool]) -and ($real.disabledPresent -is [bool]) -and ($real.pawnioDir -is [string]) -and ($real.disabledText -is [string])) 'the real PawnioDisabled state read has the recorded shape'

# Clear + Running: every step ok, the mark is cleared once, the wait starts before the clear time.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $false))
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 3 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-reenable:True,pawnio-helper-running:True,settings-after:True') ('the re-enable steps pass in order: ' + (Get-StepList $result))
Assert-That (($calls -join ',') -ceq 'clear,wait') ('the value is cleared once, then waited for: ' + ($calls -join ','))
Assert-That ([bool]$result.before.disabledPresent -and (-not [bool]$result.after.disabledPresent) -and ([int]$result.evidence.waitedSeconds -eq 3)) 'before, after and the wait are recorded'

# Nothing to clear: no delete, the running helper is still proven.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $false)); $reads.Enqueue((Get-State $false))
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-reenable:True,pawnio-helper-running:True,settings-after:True') ('an absent mark is an ok re-enable step: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is deleted when the mark is absent'

# A PawnioDir that is not the pinned folder ends the step before any delete.
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { Get-State -Disabled $true -Dir 'C:\Elsewhere' } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-dir:False') ('a foreign PawnioDir fails before the delete: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is cleared or waited for with a foreign PawnioDir'

# No settings key: settings-before fails and nothing else runs.
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { Get-State -Disabled $false -Dir '' -Key $false } `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:False') ('a missing key fails settings-before only: ' + (Get-StepList $result))

# WhatIf: the plan only - no delete, no wait, no failed step.
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result -WhatIf `
    -ReadState { Get-State $true } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-reenable:True,whatif:True') ('WhatIf records the plan with no failed step: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'WhatIf deletes nothing and waits for nothing'

# The broker disables it again (a real side effect this time): the helper and settings-after steps fail.
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $true))
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence 'pawnio: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): new service NewDrv'); waitedSeconds = 1 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @() }
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-reenable:True,pawnio-helper-running:False,settings-after:False') ('a new disable fails the running and after steps: ' + (Get-StepList $result))

# ADM-SR-01: a PawnIO stop the broker holds only in memory (its mark could not be written) is not ended by the
# delete: unwritten-hold fails before anything is cleared or waited for, whatever newer event claims a recorded stop
# (ADM-SR-07: events are forgeable). The mark present in the key, or a hold of the other source, does not stop it.
$unwritten = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:00:00Z'; text = 'pawnio: the disabled state could not be persisted (Access is denied. (os error 5)); it holds until the broker restarts, and the broker writes HKLM\SOFTWARE\Perfy PawnioDisabled again at every recheck. UnexpectedSideEffect: 1 side effect(s): service X changed type' }
$recorded = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:01:00Z'; text = 'pawnio: PawnIO changed the service configuration; the helper was stopped and the source disabled until an administrator deletes HKLM\SOFTWARE\Perfy PawnioDisabled. UnexpectedSideEffect: 1 side effect(s): service X changed type' }
$rmsdkHold = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:02:00Z'; text = 'rmsdk: the disabled state could not be persisted (Access is denied. (os error 5)); it holds until the broker restarts' }
$calls = New-Object System.Collections.ArrayList
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { Get-State $false } `
    -ClearMark { $null = $calls.Add('clear'); $true }.GetNewClosure() `
    -WaitEvidence { param($since) $null = $since; $null = $calls.Add('wait'); [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } }.GetNewClosure() `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @($recorded, $unwritten) }.GetNewClosure()
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,unwritten-hold:False') ('an unwritten PawnIO hold fails before the delete: ' + (Get-StepList $result))
Assert-That ($calls.Count -eq 0) 'nothing is cleared or waited for while the broker holds an unwritten stop'
$reads = [System.Collections.Queue]::new()
$reads.Enqueue((Get-State $true)); $reads.Enqueue((Get-State $false))
$result = Initialize-PerfyResult -Name 'pawnio-reenable'
Invoke-PerfyPawnioReenableStep -Result $result `
    -ReadState { $reads.Dequeue() }.GetNewClosure() `
    -ClearMark { $true } `
    -WaitEvidence { param($since) $null = $since; [pscustomobject]@{ events = @(); pawnio = (Get-RunningEvidence); waitedSeconds = 0 } } `
    -ReadDriver { [ordered]@{ exists = $true; state = 'Running'; startMode = 'Manual' } } -ReadHold { @($rmsdkHold, $recorded, $unwritten) }.GetNewClosure()
Assert-That ((Get-StepList $result) -ceq 'settings-before:True,pawnio-reenable:True,pawnio-helper-running:True,settings-after:True') ('a recorded PawnIO stop and an rmsdk hold do not stop the re-enable: ' + (Get-StepList $result))
# Wait-PerfyPawnioEvidence through its Read seam: empty, then the verified start; and a timeout (-ConfirmMilliseconds
# 0: the confirmation of a Running state, integration follow-up review SR-01, is tested in RmsdkReenable.Tests.ps1).
$polls = [System.Collections.Queue]::new()
$polls.Enqueue(@()); $polls.Enqueue(@([ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-10-17T00:00:00Z'; text = 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)' }))
$wait = Wait-PerfyPawnioEvidence -Since ([DateTime]::UtcNow) -TimeoutSeconds 5 -PollMilliseconds 1 -ConfirmMilliseconds 0 -Read { param($since) $null = $since; $polls.Dequeue() }.GetNewClosure()
Assert-That ($wait.pawnio.running -and [bool]$wait.confirmed -and ($polls.Count -eq 0)) 'the wait ends on the verified start'
$wait = Wait-PerfyPawnioEvidence -Since ([DateTime]::UtcNow) -TimeoutSeconds 0 -PollMilliseconds 1 -Read { param($since) $null = $since; @() }
Assert-That (-not $wait.pawnio.running) 'a timeout returns the evidence so far'

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'PawnioReenable tests passed'
exit 0
