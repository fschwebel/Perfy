# Structural tests of the staged entry scripts (scripts/admin/steps), read through the PowerShell parser.
# Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Nothing is executed.
# - Every step checks -NoProfile, the staging folder and the bundle before it creates the results folder,
#   and exits with code 2 when a precondition fails.
# - The M0b.5 batch runs the PATH fix first, then the probe service, rm_probe and the elevated tests.
# - The M0b.5b batch (batch 2) runs the elevated tests, then rm_probe with the diagnostic variant list, and
#   checks the pins, the variant list and that the PATH ACL fix still holds before anything is written.
# - The M0b.5c batch (batch 3) runs the SYSTEM and administrator parts of the workstation diagnostic, then
#   rm_probe with the batch-2 control and the preload variant (20 s idle, 20 s load), with valid configuration
#   lists, pins and variants checked among the preconditions.
# - The rm_probe pins are identical in the batches, rm-probe.ps1 and rmsdk-diag.ps1 (#148), and either all empty (the steps then
#   stop with exit code 2 at their preconditions) or all set and well formed (SG1A-F09); every step checks
#   them before anything is written, the M0b.5 batch before the PATH fix.
# - DEC-121: the routine upgrade steps reach no agent wait and no frame-timing evidence through any module function;
#   the frame-timing-evidence step reaches both and never msiexec.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$steps = Join-Path (Split-Path -Parent $PSScriptRoot) 'steps'
# Command names of a script in source order.
function Get-CommandOrder([string]$Path) {
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($Path, [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw ('parse errors in ' + $Path) }
    $commands = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true)
    return @($commands | Sort-Object -Property { $_.Extent.StartOffset } | ForEach-Object { $_.GetCommandName() })
}
function Get-PinBlock([string]$Path) {
    $text = [System.IO.File]::ReadAllText($Path)
    if ($text -cnotmatch '(?s)\$Pins = \[ordered\]@\{(.*?)\}') { return $null }
    return $Matches[1].Trim()
}

$scripts = @(Get-ChildItem -LiteralPath $steps -Filter '*.ps1' -File)
Assert-That ($scripts.Count -ge 8) ('step scripts found: ' + $scripts.Count)
foreach ($script in $scripts) {
    $order = @(Get-CommandOrder $script.FullName)
    $text = [System.IO.File]::ReadAllText($script.FullName)
    $first = [Array]::IndexOf($order, 'Initialize-PerfyResultFolder')
    foreach ($check in 'Assert-PerfyHost', 'Assert-PerfyStaging', 'Assert-PerfyBundle') {
        $at = [Array]::IndexOf($order, $check)
        Assert-That (($at -ge 0) -and ($first -gt $at)) ($script.Name + ': ' + $check + ' runs before the results folder is created')
    }
    Assert-That ($text.Contains('exit 2')) ($script.Name + ': a failed precondition exits with code 2')
    Assert-That ($text.StartsWith('#Requires -RunAsAdministrator')) ($script.Name + ': requires an administrator')
    Assert-That ($text.Contains("`$global:PSModuleAutoLoadingPreference = 'None'")) ($script.Name + ': module autoloading off')

    # N3-F07R-01: a missing line break joined `-WhatIf:$false` to the next statement (`-WhatIf:$false$name = ...`).
    # The parser accepted it (so a parse-only check misses it) but it bound `$false$name` to the switch and left `=`
    # and the name as positional arguments. These AST checks catch that class: every `-WhatIf:` argument must be a
    # plain boolean, no Initialize-PerfyResultFolder call carries a stray `=` or an expandable-string argument, and
    # `$name` is its own assignment before Start-Transcript.
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$tokens, [ref]$errors)
    Assert-That (@($errors).Count -eq 0) ($script.Name + ': parses without error')
    foreach ($cmd in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true)) {
        $elements = @($cmd.CommandElements)
        for ($i = 0; $i -lt $elements.Count; $i++) {
            $e = $elements[$i]
            if (($e -is [System.Management.Automation.Language.CommandParameterAst]) -and ($e.ParameterName -ieq 'WhatIf')) {
                $arg = if ($null -ne $e.Argument) { $e.Argument } elseif (($i + 1) -lt $elements.Count) { $elements[$i + 1] } else { $null }
                $argText = if ($null -ne $arg) { $arg.Extent.Text } else { '' }
                Assert-That (($argText -ceq '$false') -or ($argText -ceq '$true') -or ($argText -ceq '$WhatIfPreference')) ($script.Name + ': a -WhatIf argument is $false/$true/$WhatIfPreference, not ' + $argText)
            }
        }
        if ($cmd.GetCommandName() -ceq 'Initialize-PerfyResultFolder') {
            $stray = @($elements | Where-Object { (($_ -is [System.Management.Automation.Language.StringConstantExpressionAst]) -and ($_.Value -ceq '=')) -or ($_ -is [System.Management.Automation.Language.ExpandableStringExpressionAst]) })
            Assert-That ($stray.Count -eq 0) ($script.Name + ': Initialize-PerfyResultFolder binds named arguments only (no joined line)')
        }
    }
    $nameAssign = @($ast.FindAll({ param($n) ($n -is [System.Management.Automation.Language.AssignmentStatementAst]) -and ($n.Left -is [System.Management.Automation.Language.VariableExpressionAst]) -and ($n.Left.VariablePath.UserPath -ceq 'name') }, $true))
    $transcript = @($ast.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Start-Transcript') }, $true))
    if (($nameAssign.Count -gt 0) -and ($transcript.Count -gt 0)) {
        Assert-That ($nameAssign[0].Extent.StartOffset -lt $transcript[0].Extent.StartOffset) ($script.Name + ': $name is assigned before Start-Transcript')
    }
}

$batch = @(Get-CommandOrder (Join-Path $steps 'm0b5-batch.ps1'))
$parts = @($batch | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' })
Assert-That (($parts -join ',') -ceq 'Invoke-PerfyPathAclFixStep,Invoke-PerfyProbeServiceStep,Invoke-PerfyRmProbeStep,Invoke-PerfyElevatedTestStep') ('batch order: ' + ($parts -join ','))

# M0b5B-F01: a failed elevated test stops the batch before rm_probe runs as SYSTEM.
$moduleText = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\PerfyAdmin.psm1'))
$testStep = $moduleText.Substring($moduleText.IndexOf('function Invoke-PerfyElevatedTestStep'))
$next = $testStep.IndexOf("`nfunction ")
if ($next -lt 0) { $next = $testStep.IndexOf('Export-ModuleMember') }
$testStep = $testStep.Substring(0, $next)
Assert-That ($testStep.Contains("Add-PerfyBatchStop -Result `$Result -Reason ('elevated tests failed: '")) 'a failed elevated test stops the batch'

$batch2 = @(Get-CommandOrder (Join-Path $steps 'm0b5b-batch.ps1'))
$parts2 = @($batch2 | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' })
Assert-That (($parts2 -join ',') -ceq 'Invoke-PerfyElevatedTestStep,Invoke-PerfyRmProbeStep') ('batch 2 order: ' + ($parts2 -join ','))
foreach ($forbidden in 'Invoke-PerfyPathAclFixStep', 'Invoke-PerfyProbeServiceStep', 'Invoke-PerfyPathAclRestoreStep') {
    Assert-That ($batch2 -notcontains $forbidden) ('batch 2 does not run ' + $forbidden)
}
$first2 = [Array]::IndexOf($batch2, 'Initialize-PerfyResultFolder')
foreach ($check in 'Test-PerfyRmProbeVariant', 'Assert-PerfyPathAclHeld') {
    $at = [Array]::IndexOf($batch2, $check)
    Assert-That (($at -ge 0) -and ($at -lt $first2)) ('batch 2: ' + $check + ' runs among the preconditions')
}
# The batch-2 variant list is a valid list that starts with the batch-1 helper and never names strict.
$batch2Text = [System.IO.File]::ReadAllText((Join-Path $steps 'm0b5b-batch.ps1'))
if ($batch2Text -cmatch "(?m)^\`$Variants = @\(([^)]*)\)") {
    $list = @($Matches[1].Split(',') | ForEach-Object { $_.Trim().Trim("'") })
    Assert-That (@(Test-PerfyRmProbeVariant -Variant $list).Count -eq 0) ('batch 2 variants are valid: ' + ($list -join ','))
    Assert-That ($list[0] -ceq 'enabled-set') 'batch 2 starts with the batch-1 helper (baseline)'
    Assert-That ($list -cnotcontains 'strict') 'batch 2 does not repeat the strict run'
}
else {
    Assert-That $false 'batch 2 has a literal $Variants list'
}
# The M0b.5c batch (batch 3) runs the SYSTEM part of the workstation diagnostic, then the administrator part,
# then rm_probe (the only part with SDK code, last), and nothing else: no PATH fix, no service, no elevated tests.
$batch3 = @(Get-CommandOrder (Join-Path $steps 'm0b5c-batch.ps1'))
$parts3 = @($batch3 | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' })
Assert-That (($parts3 -join ',') -ceq 'Invoke-PerfyWkstaSystemStep,Invoke-PerfyWkstaAdminStep,Invoke-PerfyRmProbeStep') ('batch 3 order: ' + ($parts3 -join ','))
$first3 = [Array]::IndexOf($batch3, 'Initialize-PerfyResultFolder')
foreach ($check in 'Test-PerfyWkstaConfig', 'Test-PerfyRmProbeVariant', 'Assert-PerfyPathAclHeld') {
    $at = [Array]::IndexOf($batch3, $check)
    Assert-That (($at -ge 0) -and ($at -lt $first3)) ('batch 3: ' + $check + ' runs among the preconditions')
}
$batch3Text = [System.IO.File]::ReadAllText((Join-Path $steps 'm0b5c-batch.ps1'))
if ($batch3Text -cmatch "(?m)^\`$Variants = @\(([^)]*)\)") {
    $list = @($Matches[1].Split(',') | ForEach-Object { $_.Trim().Trim("'") })
    Assert-That (($list -join ',') -ceq 'enabled-set,preload') ('batch 3 runs the batch-2 control, then the preload variant: ' + ($list -join ','))
}
else {
    Assert-That $false 'batch 3 has a literal $Variants list'
}
Assert-That ($batch3Text.Contains('-Variant $Variants -IdleSeconds 20 -LoadSeconds 20')) 'batch 3 shortens the SDK phases to 20 s each'
foreach ($list in @(@('SystemConfigs', 'System'), @('AdminConfigs', 'Admin'))) {
    if ($batch3Text -cmatch ("(?m)^\`$" + $list[0] + " = @\(([^)]*)\)")) {
        $ids = @($Matches[1].Split(',') | ForEach-Object { $_.Trim().Trim("'") })
        Assert-That (@(Test-PerfyWkstaConfig -Config $ids -Part $list[1]).Count -eq 0) ('batch 3 ' + $list[0] + ' are valid: ' + ($ids -join ','))
        Assert-That (($ids -ccontains 'C4') -or ($list[1] -ceq 'Admin')) 'batch 3 keeps the batch-2 helper (C4) as its control'
    }
    else {
        Assert-That $false ('batch 3 has a literal $' + $list[0] + ' list')
    }
}
Assert-That (@($parts3).Count -eq 3 -and $batch3Text.Contains('-Config $SystemConfigs -Sweep') -and $batch3Text.Contains('-Config $AdminConfigs -Sweep')) 'batch 3 passes its lists and sweeps in both parts'
$stepText = [System.IO.File]::ReadAllText((Join-Path $steps 'rm-probe.ps1'))
Assert-That ($stepText.Contains("[string[]]`$Variants = @('enabled-set', 'strict')")) 'rm-probe.ps1 defaults to the batch-1 variants'

$stepPins = Get-PinBlock (Join-Path $steps 'rm-probe.ps1')
foreach ($name in 'm0b5-batch.ps1', 'm0b5b-batch.ps1', 'm0b5c-batch.ps1', 'rmsdk-diag.ps1') {
    $batchPins = Get-PinBlock (Join-Path $steps $name)
    Assert-That (($null -ne $batchPins) -and ($batchPins -ceq $stepPins)) ($name + ' and rm-probe.ps1 carry the same pins')
}
# SG1A-F09: the committed pins are all empty (the steps stop with exit 2) or all set and well formed.
$values = Get-PerfyRmProbePinBlock -Path (Join-Path $steps 'rm-probe.ps1')
$set = @($values.Values | Where-Object { $_ }).Count
$problems = @(Test-PerfyRmProbePin -Pins $values)
if ($set -eq 0) {
    Assert-That ($problems.Count -eq 8) ('empty pins are all reported, so the steps stop with exit 2: ' + ($problems -join '; '))
}
else {
    Assert-That ($problems.Count -eq 0) ('the committed pins are all set and well formed: ' + ($problems -join '; '))
}
foreach ($name in 'm0b5-batch.ps1', 'm0b5b-batch.ps1', 'm0b5c-batch.ps1', 'rm-probe.ps1', 'rmsdk-diag.ps1') {
    $order = @(Get-CommandOrder (Join-Path $steps $name))
    $check = [Array]::IndexOf($order, 'Test-PerfyRmProbePin')
    $first = [Array]::IndexOf($order, 'Initialize-PerfyResultFolder')
    Assert-That (($check -ge 0) -and ($check -lt $first)) ($name + ': the pins are checked among the preconditions')
}
$order = @(Get-CommandOrder (Join-Path $steps 'm0b5-batch.ps1'))
Assert-That ([Array]::IndexOf($order, 'Test-PerfyRmProbePin') -lt [Array]::IndexOf($order, 'Invoke-PerfyPathAclFixStep')) 'the batch checks the pins before the PATH fix'
# M9.18: the PawnIO batch checks the payload pins, PawnIOLib.dll and the driver before anything is written, and
# runs the batch step once.
$order = @(Get-CommandOrder (Join-Path $steps 'm9-pawnio-batch.ps1'))
$first = [Array]::IndexOf($order, 'Initialize-PerfyResultFolder')
foreach ($check in 'Get-PerfyPawnioPayloadProblem', 'Test-PerfyPawnioFolder', 'Get-PerfyPawnioDriverProblem') {
    $at = [Array]::IndexOf($order, $check)
    Assert-That (($at -ge 0) -and ($at -lt $first)) ('m9-pawnio-batch.ps1: ' + $check + ' is a precondition')
}
Assert-That ((@($order | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' }) -join ',') -ceq 'Invoke-PerfyPawnioBatchStep') 'm9-pawnio-batch.ps1 runs the batch step only'
$order = @(Get-CommandOrder (Join-Path $steps 'msi-upgrade-pawnio.ps1'))
Assert-That (([Array]::IndexOf($order, 'Test-PerfyPawnioFolder') -ge 0) -and ([Array]::IndexOf($order, 'Test-PerfyPawnioFolder') -lt [Array]::IndexOf($order, 'Initialize-PerfyResultFolder'))) 'msi-upgrade-pawnio.ps1: the PawnIO folder is a precondition'
Assert-That ([System.IO.File]::ReadAllText((Join-Path $steps 'msi-upgrade-pawnio.ps1')).Contains('Invoke-PerfyMsiUpgradeStep -Result $result -Staging $Staging -ReaderSid $ReaderSid -ResultFolder $results -WithPawnio')) 'msi-upgrade-pawnio.ps1 passes -WithPawnio'
Assert-That (-not [System.IO.File]::ReadAllText((Join-Path $steps 'msi-upgrade.ps1')).Contains('-WithPawnio')) 'msi-upgrade.ps1 never passes PAWNIO_DIR'

# DEC-121: the routine upgrade steps never wait for the agent or run the SG4 C4 frame-timing evidence, directly or
# through another function of the module; the frame-timing-evidence step does both and never runs msiexec.
$tokens = $null
$errors = $null
$moduleAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot '..\PerfyAdmin.psm1'), [ref]$tokens, [ref]$errors)
$functions = @{}
foreach ($f in $moduleAst.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) { $functions[$f.Name] = $f }
# The module functions a function calls, directly or through other module functions.
function Get-Reach([string]$Name) {
    $seen = New-Object System.Collections.Generic.HashSet[string]
    $todo = New-Object System.Collections.Generic.Queue[string]
    $todo.Enqueue($Name)
    while ($todo.Count -gt 0) {
        $at = $todo.Dequeue()
        if (-not $seen.Add($at)) { continue }
        if (-not $functions.ContainsKey($at)) { continue }
        foreach ($c in $functions[$at].Body.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true)) {
            $called = $c.GetCommandName()
            if (($null -ne $called) -and $functions.ContainsKey($called)) { $todo.Enqueue($called) }
        }
    }
    return @($seen)
}
$slow = @('Invoke-PerfyFrameTimingEvidence', 'Invoke-PerfyServiceStopWindow', 'Wait-PerfyAgentReturn', 'Invoke-PerfyAgentConnectedStep', 'Get-PerfyFrameTimingSkip', 'Get-PerfyAgentRequest', 'Measure-PerfyPresentMonChild', 'Wait-PerfyFpsSummary')
$upgradeReach = @(Get-Reach 'Invoke-PerfyMsiUpgradeStep')
foreach ($name in $slow) {
    Assert-That ($upgradeReach -notcontains $name) ('the routine upgrade does not call ' + $name)
}
Assert-That ($upgradeReach -contains 'Read-PerfyAgentAfterUpgrade') 'the routine upgrade reads the agent once'
# DEC-121: no fixed settle in the routine upgrade: the collector is judged on its start record, and every service
# read of the step passes -SettleSeconds 0 (the default is the install step's 20 s).
Assert-That ($upgradeReach -contains 'Wait-PerfyServiceStarted') 'the routine upgrade waits for the collector''s start record'
# R25-F01: the helpers are listed and judged only after the broker events (no listing right after msiexec).
$upgradeOrder = @($functions['Invoke-PerfyMsiUpgradeStep'].Body.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true) | Sort-Object -Property { $_.Extent.StartOffset } | ForEach-Object { $_.GetCommandName() })
$evidenceAt = [Array]::IndexOf($upgradeOrder, 'Wait-PerfyBrokerEvidence')
$helperAt = [Array]::IndexOf($upgradeOrder, 'Invoke-PerfyHelperMitigationCheck')
Assert-That (($evidenceAt -ge 0) -and ($helperAt -gt $evidenceAt)) ('the upgrade judges the helpers after the broker events: ' + $evidenceAt + ', ' + $helperAt)
Assert-That ($upgradeOrder -cnotcontains 'Get-PerfyBrokerHelper') 'the upgrade lists the helpers only through the helper check'
# R25b-F01: the routine step (no -WithPawnio) expects the PawnIO helper from the configuration and the driver too, and
# waits for its event when the driver runs.
$upgradeCalls = @($functions['Invoke-PerfyMsiUpgradeStep'].Body.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true))
$roleCall = @($upgradeCalls | Where-Object { $_.GetCommandName() -ceq 'Get-PerfyHelperExpectation' } | ForEach-Object { $_.Extent.Text })
Assert-That (($roleCall.Count -eq 1) -and $roleCall[0].Contains('-PawnioConfigured:$pawnioConfigured') -and $roleCall[0].Contains('-PawnioDriver') -and $roleCall[0].Contains('-PawnioDisabled:')) ('the upgrade expects a configured PawnIO helper unless PawnioDisabled holds: ' + ($roleCall -join ' | '))
# UPGRADE-PRIOR-OFF (BC-2860, BC-2861): the marks set before the upgrade are recorded before msiexec, and the helper
# check names why each role is expected.
$priorAt = [Array]::IndexOf($upgradeOrder, 'Add-PerfyPriorMarkStep')
Assert-That (($priorAt -ge 0) -and ($priorAt -lt [Array]::IndexOf($upgradeOrder, 'Invoke-PerfyMsiexec'))) ('the upgrade records the prior marks before msiexec: ' + $priorAt)
$checkCall = @($upgradeCalls | Where-Object { $_.GetCommandName() -ceq 'Invoke-PerfyHelperMitigationCheck' } | ForEach-Object { $_.Extent.Text })
Assert-That (($checkCall.Count -eq 1) -and $checkCall[0].Contains('-Reason $expectation')) ('the helper check gets the reasons: ' + ($checkCall -join ' | '))
# ADM-SR-02: a listed helper under its prior mark is judged after the listing.
$markedAt = [Array]::IndexOf($upgradeOrder, 'Add-PerfyMarkedHelperProblem')
Assert-That (($markedAt -gt [Array]::IndexOf($upgradeOrder, 'Invoke-PerfyHelperMitigationCheck')) -and ([Array]::IndexOf($upgradeOrder, 'Invoke-PerfyHelperMitigationCheck') -ge 0)) ('the upgrade judges a listed helper under its mark after the listing: ' + $markedAt)
# ADM-SR-08: the helpers are listed once more after the log check and before the broker's last read.
$lateAt = [Array]::IndexOf($upgradeOrder, 'Add-PerfyLateMarkedHelperProblem')
Assert-That (($lateAt -gt [Array]::IndexOf($upgradeOrder, 'Get-PerfyMsiLogProblem')) -and ($lateAt -lt [Array]::LastIndexOf($upgradeOrder, 'Get-PerfyBrokerEndProblem'))) ('the upgrade lists the helpers again before the broker''s last read: ' + $lateAt)
$waitCall = @($upgradeCalls | Where-Object { $_.GetCommandName() -ceq 'Wait-PerfyBrokerEvidence' } | ForEach-Object { $_.Extent.Text })
Assert-That (($waitCall.Count -eq 1) -and $waitCall[0].Contains('-Pawnio:($WithPawnio -or $pawnioRuns)')) ('the upgrade waits for the PawnIO event when its driver runs: ' + ($waitCall -join ' | '))
# R25-F06: the broker state is judged again after the last check (BC-500).
$endAt = [Array]::LastIndexOf($upgradeOrder, 'Get-PerfyBrokerEndProblem')
Assert-That (($endAt -gt [Array]::IndexOf($upgradeOrder, 'Get-PerfyMsiLogProblem')) -and ([Array]::IndexOf($upgradeOrder, 'Get-PerfyMsiLogProblem') -ge 0)) 'the upgrade reads the broker again at the end'
foreach ($name in @($upgradeReach | Where-Object { $_ -cne 'Get-PerfyServiceRuntime' })) {
    if (-not $functions.ContainsKey($name)) { continue }
    foreach ($c in $functions[$name].Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Get-PerfyServiceRuntime') }, $true)) {
        $text = $c.Extent.Text
        Assert-That ($text -cmatch '-SettleSeconds 0(\s|$|\))') ($name + ' reads a service without the fixed settle: ' + $text)
    }
}
Assert-That ($functions.ContainsKey('Invoke-PerfyFrameTimingStep')) 'the module defines the frame-timing step'
$frameReach = @(Get-Reach 'Invoke-PerfyFrameTimingStep')
foreach ($name in 'Invoke-PerfyFrameTimingEvidence', 'Invoke-PerfyAgentConnectedStep', 'Get-PerfyFrameTimingSkip', 'Measure-PerfyPresentMonChild', 'Wait-PerfyFpsSummary') {
    Assert-That ($frameReach -contains $name) ('the frame-timing step calls ' + $name)
}
foreach ($name in 'Invoke-PerfyMsiexec', 'Invoke-PerfyMsiUpgradeStep', 'Invoke-PerfyMsiInstallStep', 'Invoke-PerfyMsiUninstallStep') {
    Assert-That ($frameReach -notcontains $name) ('the frame-timing step does not call ' + $name)
}
foreach ($name in 'msi-upgrade.ps1', 'msi-upgrade-pawnio.ps1') {
    $order = @(Get-CommandOrder (Join-Path $steps $name))
    Assert-That ((@($order | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' }) -join ',') -ceq 'Invoke-PerfyMsiUpgradeStep') ($name + ' runs the upgrade step only')
}
$frameStep = Join-Path $steps 'frame-timing-evidence.ps1'
Assert-That (Test-Path -LiteralPath $frameStep -PathType Leaf) 'the frame-timing-evidence step exists'
if (Test-Path -LiteralPath $frameStep -PathType Leaf) {
    $order = @(Get-CommandOrder $frameStep)
    Assert-That ((@($order | Where-Object { $_ -cmatch '\AInvoke-Perfy.*Step\z' }) -join ',') -ceq 'Invoke-PerfyFrameTimingStep') 'frame-timing-evidence.ps1 runs the frame-timing step only'
    Assert-That (@($order | Where-Object { $_ -cmatch 'Msi' }).Count -eq 0) ('frame-timing-evidence.ps1 runs nothing of msiexec: ' + ($order -join ','))
    $first = [Array]::IndexOf($order, 'Initialize-PerfyResultFolder')
    foreach ($check in 'Test-PerfyReaderSidShape', 'Get-PerfyRelatedProduct', 'Get-PerfyInstalledFeature') {
        $at = [Array]::IndexOf($order, $check)
        Assert-That (($at -ge 0) -and ($at -lt $first)) ('frame-timing-evidence.ps1: ' + $check + ' is a precondition')
    }
    $frameText = [System.IO.File]::ReadAllText($frameStep)
    Assert-That ($frameText.Contains('[CmdletBinding(SupportsShouldProcess)]') -and $frameText.Contains('-WhatIf:$WhatIfPreference')) 'frame-timing-evidence.ps1 supports -WhatIf'
}

# W2S-F05: every step that removes old staging folders records a folder left as the step staging-cleanup
# (-Result $result), and its exit code leaves that step out: the step's own work decides it.
$cleanups = 0
foreach ($script in @(Get-ChildItem -LiteralPath $steps -Filter '*.ps1' -File)) {
    $parseTokens = $null
    $parseErrors = $null
    $scriptAst = [System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$parseTokens, [ref]$parseErrors)
    $calls = @($scriptAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Remove-PerfyOldStaging') }, $true))
    if ($calls.Count -eq 0) { continue }
    $cleanups += 1
    $withResult = @($calls | Where-Object { $_.Extent.Text -cmatch ' -Result \$result( |\z)' })
    $text = [System.IO.File]::ReadAllText($script.FullName)
    Assert-That (($withResult.Count -eq $calls.Count) -and $text.Contains("(`$step.name -cne 'staging-cleanup')")) ($script.Name + ': the old staging cleanup is recorded with -Result and left out of the exit code')
}
Assert-That ($cleanups -ge 20) ('the steps that remove old staging folders: ' + $cleanups)

# R474 follow-up: a step that judges the staging folders left (a module function that calls
# Get-PerfyRemovedStateProblem: the uninstall steps' machine-state) runs its own cleanup before that function, so an
# Administrators-owned staging folder that turned 7 days old since the last staged run is removed, not reported.
# Before, the uninstall steps cleaned up after the check, and such a folder failed machine-state once.
$moduleTokens = $null
$moduleErrors = $null
$moduleAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'), [ref]$moduleTokens, [ref]$moduleErrors)
$judges = @($moduleAst.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true) | Where-Object {
        @($_.Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Get-PerfyRemovedStateProblem') }, $true)).Count -gt 0
    } | ForEach-Object { $_.Name })
Assert-That ($judges -ccontains 'Invoke-PerfyMsiUninstallStep') ('the module functions that judge the staging folders left: ' + ($judges -join ','))
$judged = 0
foreach ($script in @(Get-ChildItem -LiteralPath $steps -Filter '*.ps1' -File)) {
    $parseTokens = $null
    $parseErrors = $null
    $scriptAst = [System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$parseTokens, [ref]$parseErrors)
    $judgeCalls = @($scriptAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($judges -ccontains $n.GetCommandName()) }, $true))
    if ($judgeCalls.Count -eq 0) { continue }
    $judged += 1
    $firstJudge = ($judgeCalls | ForEach-Object { $_.Extent.StartOffset } | Measure-Object -Minimum).Minimum
    $cleanupsBefore = @($scriptAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Remove-PerfyOldStaging') }, $true) | Where-Object { $_.Extent.StartOffset -lt $firstJudge })
    Assert-That ($cleanupsBefore.Count -ge 1) ($script.Name + ': the old staging cleanup runs before the step that judges the staging folders left')
}
Assert-That ($judged -ge 2) ('the steps that judge the staging folders left: ' + $judged)

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'StepScripts tests passed'
exit 0
