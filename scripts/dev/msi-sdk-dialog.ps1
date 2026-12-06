# Engine evaluation of Perfy's setup dialogs (DEC-79, DEC-114, DEC-194; architecture.md 7.1 "User interface").
# Development tool, run non-elevated; nothing is installed and no dialog is shown.
#
# Every scenario runs in a process of its own (one session per process): it opens a non-installing session with
# WindowsInstaller.Installer OpenPackage on a scratch copy of the package (UILevel 2, none), runs AppSearch,
# FindRelatedProducts, applies the scenario's property overrides (the detection results, a related product or none,
# the elevation, the account), runs the costing actions and, for an upgrade, MigrateFeatureStates, then the package's own
# user-interface property setters whose sequence condition holds (the type 51 custom actions of InstallUISequence, in
# their order), and asks Session.EvaluateCondition for the
# InstallUISequence condition of the setup and maintenance dialogs and every ControlCondition row of both, read from
# the package. Each control's Show/Hide (or Enable/Disable) pair must give exactly one true value. The 'machine' row
# keeps this machine's real search results and compares them with an independent oracle: the CPU vendor read from
# the registry, the SDK found when both Platform.dll and Device.dll exist in the pinned folder, PawnIO when
# PawnIOLib.dll exists in its pinned folder.
#
# Item 211 (DEC-194): a double-clicked first install has Install enabled on every CPU vendor, with or without the
# optional components; the AMD texts show on an AMD CPU only; the reader is the signed-in user, never the account of
# an elevated window under Administrator protection; the hardware sensors box shows, checked, when the SDK (AMD) or
# PawnIO is found.
#
# Every row states the expected state of each control, and every dialog of the package must return NoAction (0,
# nothing shown) when run at UI level none, the level of a /qn install. Any other result fails the run with exit
# code 1. The output names no account.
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

$Dialogs = @('PerfySetupDlg', 'PerfyMaintenanceDlg')
$SdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
$PawnioDir = 'C:\Program Files\PawnIO'
$Reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$Controls = @('Setup.TitleInstall', 'Setup.TitleUpgrade', 'Setup.Sensors', 'Setup.SensorsAmd', 'Setup.SensorsPawnio', 'Setup.AmdMissing',
    'Setup.Download', 'Setup.DownloadAddress', 'Setup.ReaderUser', 'Setup.ReaderElevated', 'Setup.ReaderGiven', 'Setup.ReaderUnknown', 'Setup.ReaderUnsupported',
    'Setup.UpgradeText', 'Setup.Install', 'Maintenance.Intro', 'Maintenance.IntroUser', 'Maintenance.FrameTiming', 'Maintenance.Sensors',
    'Maintenance.Change', 'Maintenance.Purge', 'Maintenance.Remove', 'Setup.EarlierData', 'Setup.StartEmpty')
$SetterValues = @('PERFY_UI_READER', 'PERFY_UI_SENSORS', 'PERFY_UI_FRAMETIMING', 'PERFY_SENSORS_FOUND', 'PERFY_EARLIER_DATA')

function Get-DialogCondition([string]$Path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($Path, 0)
    $rows = New-Object System.Collections.ArrayList
    $sequences = [ordered]@{}
    foreach ($d in $Dialogs) {
        $view = $db.OpenView("SELECT ``Control_``, ``Action``, ``Condition`` FROM ``ControlCondition`` WHERE ``Dialog_`` = '" + $d + "'")
        $null = $view.Execute()
        $short = $d.Replace('Perfy', '').Replace('Dlg', '')
        while ($null -ne ($record = $view.Fetch())) {
            $null = $rows.Add([ordered]@{ control = ($short + '.' + $record.StringData(1)); action = $record.StringData(2); condition = $record.StringData(3) })
        }
        $null = $view.Close()
        $sequence = $db.OpenView("SELECT ``Condition`` FROM ``InstallUISequence`` WHERE ``Action`` = '" + $d + "'")
        $null = $sequence.Execute()
        $record = $sequence.Fetch()
        $sequences[$short] = if ($null -eq $record) { '' } else { $record.StringData(1) }
        $null = $sequence.Close()
    }
    # The user-interface setters: the type 51 custom actions sequenced in InstallUISequence, in their order.
    $setters = New-Object System.Collections.ArrayList
    $view = $db.OpenView('SELECT `InstallUISequence`.`Action`, `InstallUISequence`.`Condition` FROM `InstallUISequence`, `CustomAction` WHERE `InstallUISequence`.`Action` = `CustomAction`.`Action` AND `CustomAction`.`Type` = 51 ORDER BY `InstallUISequence`.`Sequence`')
    $null = $view.Execute()
    while ($null -ne ($record = $view.Fetch())) { $null = $setters.Add([ordered]@{ action = $record.StringData(1); condition = $record.StringData(2) }) }
    $null = $view.Close()
    $all = $db.OpenView('SELECT `Dialog` FROM `Dialog`')
    $null = $all.Execute()
    $names = New-Object System.Collections.ArrayList
    while ($null -ne ($record = $all.Fetch())) { $null = $names.Add($record.StringData(1)) }
    $null = $all.Close()
    return [pscustomobject]@{ rows = @($rows); sequences = $sequences; setters = @($setters); dialogs = @($names) }
}

function Invoke-Scenario([pscustomobject]$Scenario) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $installer.UILevel = 2
    # 1 = msiOpenPackageFlagsIgnoreMachineState.
    $session = $installer.OpenPackage($Scenario.path, [int]$Scenario.openFlags)
    foreach ($p in $Scenario.before.PSObject.Properties) { $session.Property($p.Name) = [string]$p.Value }
    $status = [ordered]@{}
    foreach ($action in 'AppSearch', 'FindRelatedProducts') { $status[$action] = [int]$session.DoAction($action) }
    # The overrides come after the searches. MigrateFeatureStates migrates the related products FindRelatedProducts
    # found on this machine whatever the property says, so it runs only for an upgrade scenario: a real first install
    # has nothing to migrate.
    foreach ($p in $Scenario.after.PSObject.Properties) { $session.Property($p.Name) = [string]$p.Value }
    foreach ($action in 'CostInitialize', 'FileCost', 'CostFinalize') { $status[$action] = [int]$session.DoAction($action) }
    if ([string]$session.Property('WIX_UPGRADE_DETECTED') -ne '') { $status['MigrateFeatureStates'] = [int]$session.DoAction('MigrateFeatureStates') }
    # Session.DoAction ignores the sequence condition: each setter runs only when its own condition holds, as in a
    # real user-interface sequence.
    foreach ($setter in @($Scenario.setters)) {
        $holds = ([string]$setter.condition -eq '') -or ([int]$session.EvaluateCondition([string]$setter.condition) -eq 1)
        $status[[string]$setter.action] = if ($holds) { [int]$session.DoAction([string]$setter.action) } else { 'condition false' }
    }
    $context = [ordered]@{}
    foreach ($n in 'PERFY_CPU_VENDOR', 'PERFY_RMSDK_PLATFORM', 'PERFY_RMSDK_DEVICE', 'PERFY_PAWNIO', 'PERFY_ADMIN_APPROVAL', 'MsiRunningElevated', 'WIX_UPGRADE_DETECTED', 'Installed') {
        $context[$n] = [string]$session.Property($n)
    }
    # The values of the setters; PERFY_UI_READER only as whether it equals this session's UserSID (no account in the output).
    $values = [ordered]@{}
    foreach ($n in $SetterValues) { $values[$n] = [string]$session.Property($n) }
    $values['PERFY_UI_READER'] = if ($values['PERFY_UI_READER'] -eq '') { '' } elseif ($values['PERFY_UI_READER'] -ceq [string]$session.Property('UserSID')) { 'UserSID' } else { 'other' }
    # 485: whether the search found the data folder, not its path.
    $values['PERFY_EARLIER_DATA'] = if ($values['PERFY_EARLIER_DATA'] -eq '') { '' } else { 'found' }
    $evaluated = New-Object System.Collections.ArrayList
    foreach ($row in $Scenario.rows) {
        $null = $evaluated.Add([ordered]@{ control = $row.control; action = $row.action; value = [int]$session.EvaluateCondition([string]$row.condition) })
    }
    $shown = [ordered]@{}
    foreach ($p in $Scenario.sequences.PSObject.Properties) {
        $shown[$p.Name] = if ([string]$p.Value -eq '') { -1 } else { [int]$session.EvaluateCondition([string]$p.Value) }
    }
    # At UI level none (the level of /qn) a dialog action shows nothing and returns NoAction (0).
    $quiet = [ordered]@{}
    foreach ($d in @($Scenario.dialogs)) { $quiet[[string]$d] = [int]$session.DoAction([string]$d) }
    return [ordered]@{ actions = $status; context = $context; values = $values; conditions = @($evaluated); shown = $shown; quiet = $quiet }
}

# The state of each control from its evaluated Show/Hide and Enable/Disable pairs, joined with ', ' when it has both
# (211c: the maintenance dialog's hardware sensors box), '?' when a pair has not exactly one true value.
function Get-ControlState($Evaluated, [string]$Control) {
    $value = @{}
    foreach ($e in @($Evaluated | Where-Object { $_.control -eq $Control })) { $value[[string]$e.action] = [int]$e.value }
    $states = @()
    foreach ($pair in @(@('Show', 'Hide', 'shown', 'hidden'), @('Enable', 'Disable', 'enabled', 'disabled'))) {
        if ($value.ContainsKey($pair[0]) -and $value.ContainsKey($pair[1])) {
            if ($value[$pair[0]] -eq 1 -and $value[$pair[1]] -eq 0) { $states += $pair[2] }
            elseif ($value[$pair[0]] -eq 0 -and $value[$pair[1]] -eq 1) { $states += $pair[3] }
            else { return '?' }
        }
    }
    if ($states.Count -eq 0) { return '?' }
    return ($states -join ', ')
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
if (@($conditions.rows).Count -eq 0) { throw 'the package has no ControlCondition rows for the setup dialogs' }
# Seven since item 229 (SetPerfyUiButton, the Upgrade label); the check said six until R475-F9's run.
if (@($conditions.setters).Count -ne 7) { throw ('the package has ' + @($conditions.setters).Count + ' user-interface setters, not 7') }

# The oracle of this machine.
$vendor = ''
try { $vendor = [string](Get-ItemProperty -LiteralPath 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0' -Name 'VendorIdentifier').VendorIdentifier } catch { $vendor = '' }
$found = (Test-Path -LiteralPath (Join-Path $SdkDir 'Platform.dll') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $SdkDir 'Device.dll') -PathType Leaf)
$pawnioFound = Test-Path -LiteralPath (Join-Path $PawnioDir 'PawnIOLib.dll') -PathType Leaf
$installedPerfy = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts('{C369DA8C-23C8-403C-84DD-C049264E65D2}')).Count -gt 0

$scenarios = New-Object System.Collections.ArrayList
function Add-Scenario($Name, $Flags, $Before, $After, [hashtable]$Expect) {
    $b = [ordered]@{}
    foreach ($k in $Before.Keys) { $b[$k] = $Before[$k] }
    $a = [ordered]@{}
    foreach ($k in $After.Keys) { $a[$k] = $After[$k] }
    $e = [ordered]@{}
    foreach ($k in ($Expect.Keys | Sort-Object)) { $e[$k] = $Expect[$k] }
    $null = $scenarios.Add([pscustomobject]@{ name = $Name; path = $copy; openFlags = $Flags; before = $b; after = $a; rows = $conditions.rows; sequences = $conditions.sequences; setters = $conditions.setters; dialogs = $conditions.dialogs; expect = $e })
}
function Join-Map([hashtable[]]$Maps) {
    $m = @{}
    foreach ($x in $Maps) { foreach ($k in $x.Keys) { $m[$k] = $x[$k] } }
    return $m
}

# The detection overrides: a CPU vendor, the SDK files, PawnIO.
function Get-Machine([string]$CpuVendor, [bool]$Sdk, [bool]$Pawnio) {
    return @{
        PERFY_CPU_VENDOR     = $CpuVendor
        PERFY_RMSDK_PLATFORM = $(if ($Sdk) { Join-Path $SdkDir 'Platform.dll' } else { '' })
        PERFY_RMSDK_DEVICE   = $(if ($Sdk) { Join-Path $SdkDir 'Device.dll' } else { '' })
        PERFY_PAWNIO         = $(if ($Pawnio) { Join-Path $PawnioDir 'PawnIOLib.dll' } else { '' })
    }
}
# The expected texts of the components part for a vendor and what is found.
function Get-ComponentExpect([string]$CpuVendor, [bool]$Sdk, [bool]$Pawnio, [bool]$Elevated) {
    $amd = $CpuVendor -ceq 'AuthenticAMD'
    $sensors = ($amd -and $Sdk) -or $Pawnio
    return @{
        'Setup.Sensors'         = $(if ($sensors) { 'shown' } else { 'hidden' })
        'Setup.SensorsAmd'      = $(if ($amd -and $Sdk) { 'shown' } else { 'hidden' })
        'Setup.SensorsPawnio'   = $(if ($Pawnio) { 'shown' } else { 'hidden' })
        'Setup.AmdMissing'      = $(if ($amd -and -not $Sdk) { 'shown' } else { 'hidden' })
        'Setup.DownloadAddress' = $(if ($amd -and -not $Sdk -and $Elevated) { 'shown' } else { 'hidden' })
        'Setup.Download'        = $(if ($amd -and -not $Sdk -and -not $Elevated) { 'shown' } else { 'hidden' })
        'value PERFY_UI_SENSORS' = $(if ($sensors) { '1' } else { '' })
    }
}
# 485: no earlier installation's data unless a scenario says so (this machine's own search may find it).
$firstInstall = @{ WIX_UPGRADE_DETECTED = ''; READER_SID = ''; MsiRunningElevated = ''; PERFY_ADMIN_APPROVAL = ''; PERFY_EARLIER_DATA = '' }
$readerUser = @{ 'Setup.EarlierData' = 'hidden'; 'Setup.StartEmpty' = 'hidden'; 'Setup.ReaderUser' = 'shown'; 'Setup.ReaderElevated' = 'hidden'; 'Setup.ReaderGiven' = 'hidden'; 'Setup.ReaderUnknown' = 'hidden'; 'Setup.ReaderUnsupported' = 'hidden'; 'Setup.UpgradeText' = 'hidden'; 'Setup.TitleInstall' = 'shown'; 'Setup.TitleUpgrade' = 'hidden'; 'Setup.Install' = 'enabled'; 'value PERFY_UI_READER' = 'UserSID'; 'value PERFY_UI_FRAMETIMING' = '1'; 'dialog Setup' = 'shown'; 'dialog Maintenance' = 'hidden' }
$related = '{00000000-0000-0000-0000-000000000000}'

# First installs, double-clicked (non-elevated): every vendor, with and without the optional components.
foreach ($case in @(
        @('AuthenticAMD', $true, $true), @('AuthenticAMD', $true, $false), @('AuthenticAMD', $false, $true), @('AuthenticAMD', $false, $false),
        @('GenuineIntel', $false, $true), @('GenuineIntel', $false, $false), @('', $true, $false), @('', $false, $false))) {
    $name = 'first install, double-clicked, CPU ' + $(if ($case[0] -eq '') { 'unknown (virtual machine)' } else { $case[0] }) + ', SDK ' + $(if ($case[1]) { 'found' } else { 'missing' }) + ', PawnIO ' + $(if ($case[2]) { 'found' } else { 'missing' })
    $expect = Join-Map @($readerUser, (Get-ComponentExpect -CpuVendor $case[0] -Sdk $case[1] -Pawnio $case[2] -Elevated $false))
    Add-Scenario -Name $name -Flags 1 -Before @{} -After (Join-Map @($firstInstall, (Get-Machine -CpuVendor $case[0] -Sdk $case[1] -Pawnio $case[2]))) -Expect $expect
}
# D-12: a non-elevated full-UI command line with READER_SID (which never reaches the server): the reader is the user.
Add-Scenario -Name 'first install, READER_SID on a non-elevated command line' -Flags 1 -Before @{ READER_SID = $Reader } -After (Join-Map @($firstInstall, @{ READER_SID = $Reader }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect $readerUser
# An elevated window under Administrator protection runs as a separate system account: no reader from it.
$e = Join-Map @($readerUser, @{ 'Setup.ReaderUser' = 'hidden'; 'Setup.ReaderUnknown' = 'shown'; 'Setup.Install' = 'disabled'; 'value PERFY_UI_READER' = '' })
Add-Scenario -Name 'first install, elevated window, Administrator protection, no READER_SID' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ MsiRunningElevated = '1'; PERFY_ADMIN_APPROVAL = '#2' }, (Get-Machine -CpuVendor 'AuthenticAMD' -Sdk $true -Pawnio $false))) -Expect $e
$e = Join-Map @($readerUser, @{ 'Setup.ReaderUser' = 'hidden'; 'Setup.ReaderGiven' = 'shown'; 'value PERFY_UI_READER' = '' })
Add-Scenario -Name 'first install, elevated window, Administrator protection, READER_SID given' -Flags 1 -Before @{ READER_SID = $Reader } -After (Join-Map @($firstInstall, @{ READER_SID = $Reader; MsiRunningElevated = '1'; PERFY_ADMIN_APPROVAL = '#2' }, (Get-Machine -CpuVendor 'AuthenticAMD' -Sdk $true -Pawnio $false))) -Expect $e
# Without Administrator protection an elevated window runs as the signed-in user; the page still names no account
# (211b L1: [LogonUser] only in a non-elevated client).
$e = Join-Map @($readerUser, @{ 'Setup.ReaderUser' = 'hidden'; 'Setup.ReaderElevated' = 'shown' })
Add-Scenario -Name 'first install, elevated window, no Administrator protection' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ MsiRunningElevated = '1'; PERFY_ADMIN_APPROVAL = '#1' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect $e
# An account that cannot be the reader (here the local system's SID).
$e = Join-Map @($readerUser, @{ 'Setup.ReaderUser' = 'hidden'; 'Setup.ReaderUnsupported' = 'shown'; 'Setup.Install' = 'disabled'; 'value PERFY_UI_READER' = '' })
Add-Scenario -Name 'first install, an account type that cannot be the reader' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ UserSID = 'S-1-5-18' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect $e
# 485 (R475-F6): a first install over the data an earlier installation left: the page says so and offers Start
# empty (unchecked).
$e = Join-Map @($readerUser, @{ 'Setup.EarlierData' = 'shown'; 'Setup.StartEmpty' = 'shown' })
Add-Scenario -Name 'first install, double-clicked, data of an earlier installation found' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ PERFY_EARLIER_DATA = 'C:\ProgramData\Perfy\' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect $e
# Upgrades, double-clicked (DEC-114, DEC-115): from a user-writable folder too.
$upgrade = @{ 'Setup.EarlierData' = 'hidden'; 'Setup.StartEmpty' = 'hidden'; 'Setup.ReaderUser' = 'hidden'; 'Setup.ReaderElevated' = 'hidden'; 'Setup.ReaderGiven' = 'hidden'; 'Setup.ReaderUnknown' = 'hidden'; 'Setup.ReaderUnsupported' = 'hidden'; 'Setup.UpgradeText' = 'shown'; 'Setup.TitleInstall' = 'hidden'; 'Setup.TitleUpgrade' = 'shown'; 'Setup.Install' = 'enabled'; 'value PERFY_UI_READER' = ''; 'dialog Setup' = 'shown'; 'dialog Maintenance' = 'hidden' }
Add-Scenario -Name 'major upgrade, double-clicked, AMD, SDK found, from a user folder' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ WIX_UPGRADE_DETECTED = $related; OriginalDatabase = 'C:\ProgramData\Perfy Setup\perfy-upgrade.msi' }, (Get-Machine -CpuVendor 'AuthenticAMD' -Sdk $true -Pawnio $false))) -Expect $upgrade
Add-Scenario -Name 'major upgrade, double-clicked, Intel' -Flags 1 -Before @{} -After (Join-Map @($firstInstall, @{ WIX_UPGRADE_DETECTED = $related }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect (Join-Map @($upgrade, @{ 'Setup.AmdMissing' = 'hidden'; 'Setup.Download' = 'hidden' }))
# Maintenance (Installed set): the maintenance dialog, not the setup dialog. 211c: for an administrator (AdminUser
# set) every choice is enabled; for a user who is not one, Change components, its boxes and the data deletion are
# disabled and the intro says how to change components (PerfyRefuseStandardUserChange refuses them anyway).
$maintAdmin = @{ 'dialog Setup' = 'hidden'; 'dialog Maintenance' = 'shown'; 'Maintenance.Intro' = 'shown'; 'Maintenance.IntroUser' = 'hidden'; 'Maintenance.FrameTiming' = 'enabled'; 'Maintenance.Change' = 'enabled'; 'Maintenance.Purge' = 'enabled'; 'Maintenance.Remove' = 'enabled' }
$maintUser = @{ 'dialog Setup' = 'hidden'; 'dialog Maintenance' = 'shown'; 'Maintenance.Intro' = 'hidden'; 'Maintenance.IntroUser' = 'shown'; 'Maintenance.FrameTiming' = 'disabled'; 'Maintenance.Change' = 'disabled'; 'Maintenance.Purge' = 'disabled'; 'Maintenance.Remove' = 'disabled' }
Add-Scenario -Name 'maintenance (Modify), administrator, PawnIO found' -Flags 1 -Before @{} -After (Join-Map @(@{ Installed = '00/00/0000'; AdminUser = '1' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $true))) -Expect (Join-Map @($maintAdmin, @{ 'Maintenance.Sensors' = 'shown, enabled' }))
Add-Scenario -Name 'maintenance (Modify), administrator, nothing found' -Flags 1 -Before @{} -After (Join-Map @(@{ Installed = '00/00/0000'; AdminUser = '1' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $false))) -Expect (Join-Map @($maintAdmin, @{ 'Maintenance.Sensors' = 'hidden, enabled' }))
Add-Scenario -Name 'maintenance (Modify), standard user, PawnIO found' -Flags 1 -Before @{} -After (Join-Map @(@{ Installed = '00/00/0000'; AdminUser = '' }, (Get-Machine -CpuVendor 'GenuineIntel' -Sdk $false -Pawnio $true))) -Expect (Join-Map @($maintUser, @{ 'Maintenance.Sensors' = 'shown, disabled' }))
# This machine as it is, double-clicked: its own search results against the oracle.
$machine = Join-Map @((Get-ComponentExpect -CpuVendor $vendor -Sdk $found -Pawnio $pawnioFound -Elevated $false))
$machine.Remove('value PERFY_UI_SENSORS')
# 485: the directory search finds the data folder from this non-elevated session although only administrators can
# open it (C:\ProgramData is listable).
$machine['value PERFY_EARLIER_DATA'] = $(if (Test-Path -LiteralPath 'C:\ProgramData\Perfy') { 'found' } else { '' })
if ($installedPerfy) { $machine['dialog Setup'] = 'shown'; $machine['Setup.UpgradeText'] = 'shown'; $machine['Setup.Install'] = 'enabled' }
else { $machine['dialog Setup'] = 'shown'; $machine['Setup.ReaderUser'] = 'shown'; $machine['Setup.Install'] = 'enabled' }
Add-Scenario -Name ('this machine, double-clicked (Perfy installed: ' + $installedPerfy + ')') -Flags 0 -Before @{} -After @{} -Expect $machine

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
    foreach ($p in $r.shown.PSObject.Properties) { $state['dialog ' + $p.Name] = switch ([int]$p.Value) { 1 { 'shown' } 0 { 'hidden' } default { '?' } } }
    foreach ($p in $r.values.PSObject.Properties) { $state['value ' + $p.Name] = [string]$p.Value }
    $mismatch = New-Object System.Collections.ArrayList
    foreach ($k in $s.expect.Keys) {
        if ([string]$state[$k] -ne [string]$s.expect[$k]) { $null = $mismatch.Add($k + ' is ' + $state[$k] + ', expected ' + $s.expect[$k]) }
    }
    foreach ($c in $Controls) {
        if ($state[$c] -ceq '?') { $null = $mismatch.Add($c + ': its Show/Hide or Enable/Disable pair is not exactly one true value') }
    }
    foreach ($q in $r.quiet.PSObject.Properties) {
        if ([int]$q.Value -ne 0) { $null = $mismatch.Add('dialog ' + $q.Name + ' returned ' + $q.Value + ' at UI level none, expected 0 (not shown)') }
    }
    $null = $rows.Add([ordered]@{ scenario = $s.name; expect = $s.expect; state = $state; mismatches = @($mismatch); result = $r })
}
[System.IO.File]::WriteAllText($Out, ($rows | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))

$columns = @('dialog Setup', 'dialog Maintenance') + $Controls + @('value PERFY_UI_READER', 'value PERFY_UI_SENSORS')
Write-Output ('| Scenario | ' + (($columns | ForEach-Object { $_.Replace('Setup.', '') }) -join ' | ') + ' |')
Write-Output ('|---|' + (($columns | ForEach-Object { '---' }) -join '|') + '|')
foreach ($row in $rows) {
    $cells = foreach ($c in $columns) { [string]$row.state[$c] }
    Write-Output ('| ' + $row.scenario + ' | ' + ($cells -join ' | ') + ' |')
}
$machineRow = $rows[$rows.Count - 1].result.context
Write-Output ('machine: PERFY_CPU_VENDOR=' + $machineRow.PERFY_CPU_VENDOR + '; SDK files found: ' + (($machineRow.PERFY_RMSDK_PLATFORM -ne '') -and ($machineRow.PERFY_RMSDK_DEVICE -ne '')) + '; PawnIO found: ' + ($machineRow.PERFY_PAWNIO -ne '') + '; PERFY_ADMIN_APPROVAL=' + $machineRow.PERFY_ADMIN_APPROVAL + '; MsiRunningElevated=' + $machineRow.MsiRunningElevated + '; WIX_UPGRADE_DETECTED set: ' + ($machineRow.WIX_UPGRADE_DETECTED -ne ''))
$failed = @($rows | Where-Object { @($_.mismatches).Count -gt 0 })
foreach ($row in $failed) { Write-Output ('MISMATCH ' + $row.scenario + ': ' + (@($row.mismatches) -join '; ')) }
if ($failed.Count -gt 0) { exit 1 }
Write-Output ('setup dialogs: ' + $rows.Count + ' scenarios as expected; at UI level none every dialog (' + (@($conditions.dialogs) -join ', ') + ') returned NoAction')
