# Engine evaluation of Perfy's setup dialog (DEC-79, DEC-114; architecture.md 7.1 "User interface"). Development
# tool, run non-elevated; nothing is installed and no dialog is shown.
#
# Every scenario runs in a process of its own (one session per process): it opens a non-installing session with
# WindowsInstaller.Installer OpenPackage on a scratch copy of the package (UILevel 2, none), runs AppSearch,
# FindRelatedProducts and the costing actions, applies the scenario's property overrides, and asks
# Session.EvaluateCondition for the InstallUISequence condition of the SDK dialog and every ControlCondition row of
# that dialog, read from the package. Each control's Show/Hide (or Enable/Disable) pair must give exactly one true
# value. The 'machine' row keeps this machine's real search results and compares them with an independent oracle:
# the SDK counts as found when both Platform.dll and Device.dll exist in the pinned folder.
#
# DEC-114 (M3b.18), DEC-115: Install is enabled with READER_SID (a staged step) or for a double-clicked upgrade,
# opened from any folder (one row sets OriginalDatabase to another user-writable folder; it changes nothing); one of
# the texts NoReader and UpgradeHere shows without READER_SID.
#
# Every row states the expected state of each control, and every dialog of the package must return NoAction (0,
# nothing shown) when run at UI level none, the level of a /qn install. Any other result fails the run with exit
# code 1.
#
# Usage: msi-sdk-dialog.ps1 -Package <perfy.msi> -Work <scratch folder> -Out <file.json>
# Output: the JSON rows and, on standard output, a Markdown table (shown/hidden, enabled/disabled).
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Work,
    [Parameter(Mandatory)][string]$Out,
    [string]$ChildScenario = '',
    [string]$ChildResult = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Dialog = 'PerfySdkDlg'
$SdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
$Reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$Controls = @('SdkFound', 'SdkMissing', 'Download', 'DownloadAddress', 'NoReader', 'UpgradeHere', 'Install')

function Get-DialogCondition([string]$Path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($Path, 0)
    $view = $db.OpenView("SELECT ``Control_``, ``Action``, ``Condition`` FROM ``ControlCondition`` WHERE ``Dialog_`` = '" + $Dialog + "'")
    $null = $view.Execute()
    $rows = New-Object System.Collections.ArrayList
    while ($null -ne ($record = $view.Fetch())) {
        $null = $rows.Add([ordered]@{ control = $record.StringData(1); action = $record.StringData(2); condition = $record.StringData(3) })
    }
    $null = $view.Close()
    $sequence = $db.OpenView("SELECT ``Condition`` FROM ``InstallUISequence`` WHERE ``Action`` = '" + $Dialog + "'")
    $null = $sequence.Execute()
    $record = $sequence.Fetch()
    $shown = if ($null -eq $record) { '' } else { $record.StringData(1) }
    $null = $sequence.Close()
    $all = $db.OpenView('SELECT `Dialog` FROM `Dialog`')
    $null = $all.Execute()
    $dialogs = New-Object System.Collections.ArrayList
    while ($null -ne ($record = $all.Fetch())) { $null = $dialogs.Add($record.StringData(1)) }
    $null = $all.Close()
    return [pscustomobject]@{ rows = @($rows); sequence = $shown; dialogs = @($dialogs) }
}

function Invoke-Scenario([pscustomobject]$Scenario) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $installer.UILevel = 2
    # 1 = msiOpenPackageFlagsIgnoreMachineState.
    $session = $installer.OpenPackage($Scenario.path, [int]$Scenario.openFlags)
    foreach ($p in $Scenario.before.PSObject.Properties) { $session.Property($p.Name) = [string]$p.Value }
    $status = [ordered]@{}
    foreach ($action in 'AppSearch', 'FindRelatedProducts', 'CostInitialize', 'FileCost', 'CostFinalize') {
        $status[$action] = [int]$session.DoAction($action)
    }
    foreach ($p in $Scenario.after.PSObject.Properties) { $session.Property($p.Name) = [string]$p.Value }
    $context = [ordered]@{}
    foreach ($n in 'PERFY_RMSDK_PLATFORM', 'PERFY_RMSDK_DEVICE', 'MsiRunningElevated', 'READER_SID', 'WIX_UPGRADE_DETECTED', 'Installed', 'OriginalDatabase') {
        $context[$n] = [string]$session.Property($n)
    }
    $evaluated = New-Object System.Collections.ArrayList
    foreach ($row in $Scenario.rows) {
        $null = $evaluated.Add([ordered]@{ control = $row.control; action = $row.action; value = [int]$session.EvaluateCondition([string]$row.condition) })
    }
    $dialog = if ([string]$Scenario.sequence -eq '') { -1 } else { [int]$session.EvaluateCondition([string]$Scenario.sequence) }
    # At UI level none (the level of /qn) a dialog action shows nothing and returns NoAction (0).
    $quiet = [ordered]@{}
    foreach ($d in @($Scenario.dialogs)) { $quiet[[string]$d] = [int]$session.DoAction([string]$d) }
    return [ordered]@{ actions = $status; context = $context; conditions = @($evaluated); dialog = $dialog; quiet = $quiet }
}

# The state of each control from its evaluated Show/Hide or Enable/Disable pair ('?' when not exactly one is true).
function Get-ControlState($Evaluated, [string]$Control) {
    $value = @{}
    foreach ($e in @($Evaluated | Where-Object { $_.control -eq $Control })) { $value[[string]$e.action] = [int]$e.value }
    foreach ($pair in @(@('Show', 'Hide', 'shown', 'hidden'), @('Enable', 'Disable', 'enabled', 'disabled'))) {
        if ($value.ContainsKey($pair[0]) -and $value.ContainsKey($pair[1])) {
            if ($value[$pair[0]] -eq 1 -and $value[$pair[1]] -eq 0) { return $pair[2] }
            if ($value[$pair[0]] -eq 0 -and $value[$pair[1]] -eq 1) { return $pair[3] }
            return '?'
        }
    }
    return '?'
}

if ($ChildScenario -ne '') {
    $scenario = [System.IO.File]::ReadAllText($ChildScenario) | ConvertFrom-Json
    $result = Invoke-Scenario -Scenario $scenario
    [System.IO.File]::WriteAllText($ChildResult, ($result | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    exit 0
}

$null = New-Item -ItemType Directory -Path $Work -Force
$copy = Join-Path $Work 'sdk-dialog.msi'
Copy-Item -LiteralPath $Package -Destination $copy -Force
$conditions = Get-DialogCondition -Path $copy
if (@($conditions.rows).Count -eq 0) { throw ('the package has no ControlCondition rows for ' + $Dialog) }
$found = (Test-Path -LiteralPath (Join-Path $SdkDir 'Platform.dll') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $SdkDir 'Device.dll') -PathType Leaf)

$scenarios = New-Object System.Collections.ArrayList
function Add-Scenario($Name, $Flags, $Before, $After, [hashtable]$Expect) {
    $b = [ordered]@{}
    foreach ($k in $Before.Keys) { $b[$k] = $Before[$k] }
    $a = [ordered]@{}
    foreach ($k in $After.Keys) { $a[$k] = $After[$k] }
    $e = [ordered]@{}
    foreach ($k in $Expect.Keys) { $e[$k] = $Expect[$k] }
    $null = $scenarios.Add([pscustomobject]@{ name = $Name; path = $copy; openFlags = $Flags; before = $b; after = $a; rows = $conditions.rows; sequence = $conditions.sequence; dialogs = $conditions.dialogs; expect = $e })
}

$sdk = if ($found) { @{ SdkFound = 'shown'; SdkMissing = 'hidden'; Download = 'hidden'; DownloadAddress = 'hidden' } } else { @{ SdkFound = 'hidden'; SdkMissing = 'shown'; Download = 'shown'; DownloadAddress = 'shown' } }
$missing = @{ SdkFound = 'hidden'; SdkMissing = 'shown'; Download = 'shown'; DownloadAddress = 'shown' }
$present = @{ SdkFound = 'shown'; SdkMissing = 'hidden'; Download = 'hidden'; DownloadAddress = 'hidden' }
$noReader = @{ NoReader = 'shown'; UpgradeHere = 'hidden'; Install = 'disabled' }
$canInstall = @{ NoReader = 'hidden'; UpgradeHere = 'hidden'; Install = 'enabled' }
# DEC-114, DEC-115: a double-clicked upgrade, opened from any folder.
$upgradeHere = @{ NoReader = 'hidden'; UpgradeHere = 'shown'; Install = 'enabled' }
$clearSdk = @{ PERFY_RMSDK_PLATFORM = ''; PERFY_RMSDK_DEVICE = '' }
$fakeSdk = @{ PERFY_RMSDK_PLATFORM = (Join-Path $SdkDir 'Platform.dll'); PERFY_RMSDK_DEVICE = (Join-Path $SdkDir 'Device.dll') }
# A first install: no related product, whatever FindRelatedProducts found on this machine.
$clearSdk['WIX_UPGRADE_DETECTED'] = ''
$fakeSdk['WIX_UPGRADE_DETECTED'] = ''
$related = '{00000000-0000-0000-0000-000000000000}'
$installedPerfy = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}')).Count -gt 0

# Machine row: this machine's search results, with READER_SID given as an explicit command line would.
$machine = $sdk.Clone()
foreach ($k in $canInstall.Keys) { $machine[$k] = $canInstall[$k] }
$machine['dialog'] = 'shown'
Add-Scenario -Name ('this machine, READER_SID given (SDK files present: ' + $found + ')') -Flags 0 -Before @{ READER_SID = $Reader } -After @{} -Expect $machine
# Machine row, double-clicked: no property; this machine's FindRelatedProducts decides first install or upgrade.
$machine = $sdk.Clone()
$state = if ($installedPerfy) { $upgradeHere } else { $noReader }
foreach ($k in $state.Keys) { $machine[$k] = $state[$k] }
$machine['dialog'] = 'shown'
Add-Scenario -Name ('this machine, double-clicked from a scratch folder (Perfy installed: ' + $installedPerfy + ')') -Flags 0 -Before @{} -After @{} -Expect $machine
$e = $missing.Clone(); foreach ($k in $noReader.Keys) { $e[$k] = $noReader[$k] }; $e['dialog'] = 'shown'
Add-Scenario -Name 'first install, SDK missing, no READER_SID' -Flags 1 -Before @{} -After $clearSdk -Expect $e
$e = $missing.Clone(); foreach ($k in $canInstall.Keys) { $e[$k] = $canInstall[$k] }; $e['dialog'] = 'shown'
Add-Scenario -Name 'first install, SDK missing, READER_SID given' -Flags 1 -Before @{ READER_SID = $Reader } -After $clearSdk -Expect $e
$e = $missing.Clone(); $e['Download'] = 'hidden'; foreach ($k in $canInstall.Keys) { $e[$k] = $canInstall[$k] }; $e['dialog'] = 'shown'
$elevated = $clearSdk.Clone(); $elevated['MsiRunningElevated'] = '1'
Add-Scenario -Name 'first install, SDK missing, elevated user interface' -Flags 1 -Before @{ READER_SID = $Reader } -After $elevated -Expect $e
$e = $present.Clone(); foreach ($k in $noReader.Keys) { $e[$k] = $noReader[$k] }; $e['dialog'] = 'shown'
Add-Scenario -Name 'first install, SDK present, no READER_SID' -Flags 1 -Before @{} -After $fakeSdk -Expect $e
$e = $missing.Clone(); foreach ($k in $upgradeHere.Keys) { $e[$k] = $upgradeHere[$k] }; $e['dialog'] = 'shown'
$only = $clearSdk.Clone(); $only['PERFY_RMSDK_PLATFORM'] = (Join-Path $SdkDir 'Platform.dll'); $only['WIX_UPGRADE_DETECTED'] = $related
Add-Scenario -Name 'major upgrade without READER_SID (double-click) from a user folder, only Platform.dll found' -Flags 1 -Before @{} -After $only -Expect $e
$e = $present.Clone(); foreach ($k in $upgradeHere.Keys) { $e[$k] = $upgradeHere[$k] }; $e['dialog'] = 'shown'
$here = $fakeSdk.Clone(); $here['WIX_UPGRADE_DETECTED'] = $related
Add-Scenario -Name 'major upgrade without READER_SID (double-click) from a user folder, SDK present' -Flags 1 -Before @{} -After $here -Expect $e
$e = $missing.Clone(); foreach ($k in $upgradeHere.Keys) { $e[$k] = $upgradeHere[$k] }; $e['dialog'] = 'shown'
$near = $clearSdk.Clone(); $near['WIX_UPGRADE_DETECTED'] = $related; $near['OriginalDatabase'] = 'C:\ProgramData\Perfy Setup\perfy-upgrade.msi'
Add-Scenario -Name 'major upgrade without READER_SID (double-click), OriginalDatabase in C:\ProgramData\Perfy Setup\ (user-writable)' -Flags 1 -Before @{} -After $near -Expect $e
$e = $missing.Clone(); foreach ($k in $canInstall.Keys) { $e[$k] = $canInstall[$k] }; $e['dialog'] = 'shown'
$staged = $clearSdk.Clone(); $staged['WIX_UPGRADE_DETECTED'] = $related; $staged['READER_SID'] = $Reader
Add-Scenario -Name 'major upgrade with READER_SID (a full-UI command line) from a user folder' -Flags 1 -Before @{} -After $staged -Expect $e
$e = $missing.Clone(); foreach ($k in $canInstall.Keys) { $e[$k] = $canInstall[$k] }; $e['dialog'] = 'hidden'
$maintenance = $clearSdk.Clone(); $maintenance['Installed'] = '00/00/0000'; $maintenance['READER_SID'] = $Reader
Add-Scenario -Name 'maintenance run (Installed set): no SDK dialog' -Flags 1 -Before @{} -After $maintenance -Expect $e

$shell = (Get-Process -Id $PID).Path
$rows = New-Object System.Collections.ArrayList
$i = 0
foreach ($s in $scenarios) {
    $i++
    $scenarioFile = Join-Path $Work ('sdk-scenario-' + $i + '.json')
    $resultFile = Join-Path $Work ('sdk-result-' + $i + '.json')
    [System.IO.File]::WriteAllText($scenarioFile, ($s | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    $output = & $shell -NoProfile -File $PSCommandPath -Package $Package -Work $Work -Out $Out -ChildScenario $scenarioFile -ChildResult $resultFile 2>&1
    if ($LASTEXITCODE -ne 0) { throw ('scenario ' + $s.name + ' failed: ' + ($output -join ' ')) }
    $r = [System.IO.File]::ReadAllText($resultFile) | ConvertFrom-Json
    $state = [ordered]@{}
    foreach ($c in $Controls) { $state[$c] = Get-ControlState -Evaluated $r.conditions -Control $c }
    $state['dialog'] = switch ([int]$r.dialog) { 1 { 'shown' } 0 { 'hidden' } default { '?' } }
    $mismatch = New-Object System.Collections.ArrayList
    foreach ($k in $s.expect.Keys) {
        if ([string]$state[$k] -ne [string]$s.expect[$k]) { $null = $mismatch.Add($k + ' is ' + $state[$k] + ', expected ' + $s.expect[$k]) }
    }
    foreach ($q in $r.quiet.PSObject.Properties) {
        if ([int]$q.Value -ne 0) { $null = $mismatch.Add('dialog ' + $q.Name + ' returned ' + $q.Value + ' at UI level none, expected 0 (not shown)') }
    }
    $null = $rows.Add([ordered]@{ scenario = $s.name; expect = $s.expect; state = $state; mismatches = @($mismatch); result = $r })
}
[System.IO.File]::WriteAllText($Out, ($rows | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))

$columns = @('dialog') + $Controls
Write-Output ('| Scenario | ' + ($columns -join ' | ') + ' |')
Write-Output ('|---|' + (($columns | ForEach-Object { '---' }) -join '|') + '|')
foreach ($row in $rows) {
    $cells = foreach ($c in $columns) { [string]$row.state[$c] }
    Write-Output ('| ' + $row.scenario + ' | ' + ($cells -join ' | ') + ' |')
}
$machineRow = $rows[0].result.context
Write-Output ('machine: PERFY_RMSDK_PLATFORM=' + $machineRow.PERFY_RMSDK_PLATFORM + '; PERFY_RMSDK_DEVICE=' + $machineRow.PERFY_RMSDK_DEVICE + '; MsiRunningElevated=' + $machineRow.MsiRunningElevated + '; WIX_UPGRADE_DETECTED set: ' + ($machineRow.WIX_UPGRADE_DETECTED -ne ''))
$failed = @($rows | Where-Object { @($_.mismatches).Count -gt 0 })
foreach ($row in $failed) { Write-Output ('MISMATCH ' + $row.scenario + ': ' + (@($row.mismatches) -join '; ')) }
if ($failed.Count -gt 0) { exit 1 }
Write-Output ('sdk dialog: ' + $rows.Count + ' scenarios as expected; at UI level none every dialog (' + (@($conditions.dialogs) -join ', ') + ') returned NoAction')
