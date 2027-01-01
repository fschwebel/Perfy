# Condition truth table of Perfy's custom actions evaluated by the real Windows Installer engine (SG2-23,
# architecture.md 7.8; M4b.10). Development tool, run non-elevated; nothing is installed, repaired or removed.
#
# Every scenario runs in a process of its own (one session per process): it opens a non-installing session with
# WindowsInstaller.Installer OpenPackage on a scratch copy of a package, sets the scenario's properties, runs only
# the costing actions CostInitialize, FileCost and CostFinalize (and FindRelatedProducts for the upgrade rows), and
# asks Session.EvaluateCondition for the InstallExecuteSequence condition of every Perfy custom action. Copies:
# -Package (the new package) and, for the maintenance rows, -InstalledPackage (a copy of the installed product's
# cached package, opened with the machine state, so Installed and the installed feature states are the real ones).
# Rows that assume an installed Broker state (installed, or absent) replace the terms !Broker and &Broker with
# properties holding the simulated states, and say so in the 'simulated' column, so the result does not depend on
# whether this machine has the Broker feature installed (BC-97).
#
# A double-clicked upgrade runs from any folder (DEC-115; the M3b.17 guard PerfyRefuseUserWritableSource is gone,
# and the run fails if the package holds a guard PerfyRefuse* this script does not list). The interactive-upgrade rows
# open the scratch copy in -Work, a user-writable folder, and run the order of a double-clicked
# package's InstallUISequence with no command-line property: FindRelatedProducts, AppSearch, LaunchConditions (the
# action must succeed), the costing actions and MigrateFeatureStates (which copies the installed product's feature
# states, since no ADDLOCAL is given).
#
# The evaluating session is this non-elevated process: AdminUser is set in it for an administrator and, with User
# Account Control on, for every user of a per-machine product (item 716). The rows therefore set AdminUser themselves
# (the property of an administrator, a system account, or a standard user with User Account Control on) or clear it
# (a standard user with it off), and say so.
#
# Every row states the actions that must run; any other result (another action true, an expected one false, an
# evaluation error) fails the run with exit code 1.
#
# Usage: msi-truth-table.ps1 -Package <new.msi> -InstalledPackage <copy of cached.msi> -Work <scratch folder> -Out <file.json>
# Output: the JSON table and, on standard output, a Markdown table (1 = the action runs, 0 = it does not, - = the
# package has no such action).
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Package,
    [string]$InstalledPackage = '',
    [Parameter(Mandatory)][string]$Work,
    [Parameter(Mandatory)][string]$Out,
    [string]$ChildScenario = '',
    [string]$ChildResult = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$RmsdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
$PawnioDir = 'C:\Program Files\PawnIO'
$Actions = @('PerfyRefuseCoreRemoval', 'PerfyRefuseStandardUserChange', 'PerfyRefuseMixedRemoval', 'PerfyRefuseUnreconfiguredChange',
    'PerfyRefusePurgeWithoutRollback', 'PerfyServicesRollback', 'SetPerfyConfigure', 'PerfyConfigure', 'PerfyFrameTimingOn',
    'PerfyFrameTimingOff', 'SetPerfyBrokerOn', 'PerfyBrokerOn', 'PerfyBrokerOff', 'PerfyUnconfigure', 'PerfyPurge', 'PerfyCommit')

function Get-SequenceCondition([string]$Path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($Path, 0)
    $view = $db.OpenView('SELECT `Action`, `Condition` FROM `InstallExecuteSequence`')
    $null = $view.Execute()
    $out = [ordered]@{}
    while ($null -ne ($record = $view.Fetch())) {
        $name = $record.StringData(1)
        if ($name -clike 'Perfy*' -or $name -clike 'SetPerfy*') { $out[$name] = $record.StringData(2) }
    }
    $null = $view.Close()
    $product = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = 'ProductCode'")
    $null = $product.Execute()
    $code = $product.Fetch().StringData(1)
    $null = $product.Close()
    $upgrade = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = 'UpgradeCode'")
    $null = $upgrade.Execute()
    $upgradeCode = $upgrade.Fetch().StringData(1)
    $null = $upgrade.Close()
    return [pscustomobject]@{ conditions = $out; productCode = $code; upgradeCode = $upgradeCode }
}

# The installed feature states of the one installed product of the UpgradeCode (read-only), or $null when none.
function Get-InstalledFeature([string]$UpgradeCode) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $products = @($installer.RelatedProducts($UpgradeCode))
    if ($products.Count -ne 1) { return $null }
    $states = [ordered]@{ product = [string]$products[0]; version = [string]$installer.ProductInfo($products[0], 'VersionString') }
    foreach ($f in 'Core', 'FrameTiming', 'Broker') { $states[$f] = [int]$installer.FeatureState($products[0], $f) }
    return [pscustomobject]$states
}

function Invoke-Scenario([pscustomobject]$Scenario) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $installer.UILevel = 2
    # 1 = msiOpenPackageFlagsIgnoreMachineState.
    $session = $installer.OpenPackage($Scenario.path, [int]$Scenario.openFlags)
    foreach ($p in $Scenario.properties.PSObject.Properties) { $session.Property($p.Name) = [string]$p.Value }
    $status = [ordered]@{}
    foreach ($action in @($Scenario.costing)) { $status[$action] = [int]$session.DoAction($action) }
    # Simulated migrated states (M3b.19): the request state MigrateFeatureStates would set for an installed product
    # with another feature combination than this machine's.
    foreach ($f in $Scenario.featureRequests.PSObject.Properties) { $session.FeatureRequestState($f.Name) = [int]$f.Value }
    $features = [ordered]@{}
    foreach ($f in 'Core', 'FrameTiming', 'Broker') {
        $features[$f] = [string]$session.FeatureCurrentState($f) + '->' + [string]$session.FeatureRequestState($f)
    }
    $row = [ordered]@{}
    foreach ($c in $Scenario.conditions.PSObject.Properties) {
        $text = [string]$c.Value
        foreach ($s in $Scenario.substitute.PSObject.Properties) { $text = $text.Replace($s.Name, $s.Value) }
        $row[$c.Name] = [int]$session.EvaluateCondition($text)
    }
    $context = [ordered]@{}
    foreach ($n in 'Installed', 'AdminUser', 'REINSTALL', 'REMOVE', 'ADDLOCAL', 'UPGRADINGPRODUCTCODE', 'WIX_UPGRADE_DETECTED', 'PERFY_RECONFIGURE', 'Preselected', 'OriginalDatabase') {
        $context[$n] = [string]$session.Property($n)
    }
    return [ordered]@{ actions = $status; features = $features; context = $context; conditions = $row }
}

if ($ChildScenario -ne '') {
    $scenario = [System.IO.File]::ReadAllText($ChildScenario) | ConvertFrom-Json
    $result = Invoke-Scenario -Scenario $scenario
    [System.IO.File]::WriteAllText($ChildResult, ($result | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    exit 0
}

$null = New-Item -ItemType Directory -Path $Work -Force
$newCopy = Join-Path $Work 'new.msi'
Copy-Item -LiteralPath $Package -Destination $newCopy -Force
$new = Get-SequenceCondition -Path $newCopy
# DEC-115: every guard (PerfyRefuse*) of the package is a column, so a restored or new guard cannot pass unseen.
$unlisted = @($new.conditions.Keys | Where-Object { $_ -clike 'PerfyRefuse*' -and $Actions -cnotcontains $_ })
if ($unlisted.Count -gt 0) { throw ('the package has guards this script does not list: ' + ($unlisted -join ', ')) }
$oldCopy = ''
$old = $null
if ($InstalledPackage -ne '') {
    $oldCopy = Join-Path $Work 'installed.msi'
    Copy-Item -LiteralPath $InstalledPackage -Destination $oldCopy -Force
    $old = Get-SequenceCondition -Path $oldCopy
}
$cost = @('CostInitialize', 'FileCost', 'CostFinalize')
$sim = { param($installed, $action) [ordered]@{ '!Broker' = 'PERFYTT_IBROKER'; '&Broker' = 'PERFYTT_ABROKER'; installedValue = $installed; actionValue = $action } }
$scenarios = New-Object System.Collections.ArrayList
function Add-Scenario($Name, $Path, $Flags, $Properties, $Costing, $Conditions, [string[]]$Expect, $Simulated = $null, $Source = 'new package', [string]$Annotation = '', $FeatureRequests = @{}, [string[]]$Skipped = @(), [bool]$AdminUser = $true) {
    $props = [ordered]@{ AdminUser = $(if ($AdminUser) { '1' } else { '' }) }
    foreach ($k in $Properties.Keys) { $props[$k] = $Properties[$k] }
    $substitute = [ordered]@{}
    $requests = [ordered]@{}
    foreach ($k in $FeatureRequests.Keys) { $requests[$k] = [int]$FeatureRequests[$k] }
    $note = $Annotation
    if ($null -ne $Simulated) {
        $props['PERFYTT_IBROKER'] = [string]$Simulated.installedValue
        $props['PERFYTT_ABROKER'] = [string]$Simulated.actionValue
        $substitute['!Broker'] = 'PERFYTT_IBROKER'
        $substitute['&Broker'] = 'PERFYTT_ABROKER'
        $note = ((@($Annotation) + ('!Broker=' + $Simulated.installedValue + ', &Broker=' + $Simulated.actionValue)) | Where-Object { $_ -ne '' }) -join '; '
    }
    $null = $scenarios.Add([pscustomobject]@{ name = $Name; path = $Path; openFlags = $Flags; properties = $props; costing = $Costing; conditions = $Conditions; substitute = $substitute; featureRequests = $requests; skipped = @($Skipped); simulated = $note; source = $Source; expect = @($Expect) })
}

$install = @('SetPerfyConfigure', 'PerfyConfigure', 'PerfyFrameTimingOn', 'PerfyCommit')
$broker = @('SetPerfyBrokerOn', 'PerfyBrokerOn')
$none = @()
# SG4-F08: a new product without FrameTiming runs FrameTimingOff (a no-op unless the service SID is in 559).
$noFrameTiming = @('SetPerfyConfigure', 'PerfyConfigure', 'PerfyFrameTimingOff', 'PerfyCommit')
# SG5-F14: a new product without Broker runs BrokerOff (a no-op unless RmsdkDir or PawnioDir is stored).
$noBroker = @('PerfyBrokerOff')
# 732: every run that deletes a service, an upgrade and its removal of the older version included, records the
# rollback that gives the services their settings back.
$rollback = @('PerfyServicesRollback')
Add-Scenario -Name 'first install, no ADDLOCAL' -Path $newCopy -Flags 1 -Properties @{ READER_SID = $Reader } -Costing $cost -Conditions $new.conditions -Expect ($install + $noBroker)
Add-Scenario -Name 'first install, ADDLOCAL=Core,FrameTiming' -Path $newCopy -Flags 1 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming' } -Costing $cost -Conditions $new.conditions -Expect ($install + $noBroker)
Add-Scenario -Name 'first install, ADDLOCAL=Core' -Path $newCopy -Flags 1 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core' } -Costing $cost -Conditions $new.conditions -Expect ($noFrameTiming + $noBroker)
Add-Scenario -Name 'first install, ADDLOCAL=Core,FrameTiming,Broker' -Path $newCopy -Flags 1 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming,Broker'; RMSDK_DIR = $RmsdkDir } -Costing $cost -Conditions $new.conditions -Expect ($install + $broker)
Add-Scenario -Name 'upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming,Broker' -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming,Broker'; RMSDK_DIR = $RmsdkDir } -Costing (@('FindRelatedProducts') + $cost) -Conditions $new.conditions -Expect ($rollback + $install + $broker)
Add-Scenario -Name 'upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming,Broker, PAWNIO_DIR' -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming,Broker'; RMSDK_DIR = $RmsdkDir; PAWNIO_DIR = $PawnioDir } -Costing (@('FindRelatedProducts') + $cost) -Conditions $new.conditions -Expect ($rollback + $install + $broker)
Add-Scenario -Name 'upgrade from the installed version: new product, ADDLOCAL=Core,FrameTiming (SG5-F14)' -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming' } -Costing (@('FindRelatedProducts') + $cost) -Conditions $new.conditions -Expect ($rollback + $install + $noBroker)
Add-Scenario -Name 'upgrade from the installed version: new product, ADDLOCAL=Core (SG4-F08, SG5-F14)' -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core' } -Costing (@('FindRelatedProducts') + $cost) -Conditions $new.conditions -Expect ($rollback + $noFrameTiming + $noBroker)
Add-Scenario -Name 'upgrade from the installed version: new product, ADDLOCAL=Core,Broker (SG4-F08)' -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,Broker'; RMSDK_DIR = $RmsdkDir } -Costing (@('FindRelatedProducts') + $cost) -Conditions $new.conditions -Expect ($rollback + $noFrameTiming + $broker)
# Interactive upgrade (DEC-114): a double-clicked package gives no property, so MigrateFeatureStates keeps the
# installed product's features. The machine rows follow this machine's installed features (3 = local); the
# combination rows (M3b.19) set the request states MigrateFeatureStates would set for the other combinations, after
# it ran, and say so in the 'simulated' column.
$installedFeatures = Get-InstalledFeature -UpgradeCode $new.upgradeCode
# (Parameter names differ from $broker: PowerShell variable names ignore case.)
function Get-KeptAction([int]$FrameTimingState, [int]$BrokerState) {
    $keep = @('PerfyServicesRollback', 'SetPerfyConfigure', 'PerfyConfigure', 'PerfyCommit')
    $keep += if ($FrameTimingState -eq 3) { 'PerfyFrameTimingOn' } else { 'PerfyFrameTimingOff' }
    $keep += if ($BrokerState -eq 3) { $broker } else { $noBroker }
    return $keep
}
if ($null -ne $installedFeatures) {
    # The order of a double-clicked package's InstallUISequence: FindRelatedProducts (25), AppSearch (50), LaunchConditions
    # (100), the costing actions, MigrateFeatureStates (1200).
    $interactive = @('FindRelatedProducts', 'AppSearch', 'LaunchConditions') + $cost + @('MigrateFeatureStates')
    $keep = Get-KeptAction -FrameTimingState $installedFeatures.FrameTiming -BrokerState $installedFeatures.Broker
    $machine = 'installed ' + $installedFeatures.version + ': Core ' + $installedFeatures.Core + ', FrameTiming ' + $installedFeatures.FrameTiming + ', Broker ' + $installedFeatures.Broker
    Add-Scenario -Name ('interactive upgrade (double-click, no property) from a user-writable folder, ' + $machine) -Path $newCopy -Flags 0 -Properties @{} -Costing $interactive -Conditions $new.conditions -Expect $keep
    foreach ($combination in @(@(3, 2), @(2, 3), @(2, 2), @(3, 3))) {
        $ft = $combination[0]; $br = $combination[1]
        $name = 'interactive upgrade from a user-writable folder, installed Core, FrameTiming ' + $(if ($ft -eq 3) { 'installed' } else { 'absent' }) + ', Broker ' + $(if ($br -eq 3) { 'installed' } else { 'absent' })
        Add-Scenario -Name $name -Path $newCopy -Flags 0 -Properties @{} -Costing $interactive -Conditions $new.conditions -Expect (Get-KeptAction -FrameTimingState $ft -BrokerState $br) -Annotation ('migrated FrameTiming=' + $ft + ', Broker=' + $br) -FeatureRequests @{ Core = 3; FrameTiming = $ft; Broker = $br }
    }
    # Contrast (SG3B-F15): ADDLOCAL on a command line sets Preselected, and MigrateFeatureStates then migrates nothing,
    # so an installed Broker that ADDLOCAL does not name is dropped; the staged steps name every installed feature.
    # A property set in this session does not set Preselected, so the row sets it as the command line would; the
    # engine then skips MigrateFeatureStates (it returns 0, NoAction).
    Add-Scenario -Name ('staged-style upgrade, ADDLOCAL=Core,FrameTiming (Preselected), then MigrateFeatureStates, ' + $machine + ': Broker not migrated') -Path $newCopy -Flags 0 -Properties @{ READER_SID = $Reader; ADDLOCAL = 'Core,FrameTiming'; Preselected = '1' } -Costing $interactive -Conditions $new.conditions -Expect ($rollback + $install + $noBroker) -Annotation 'Preselected set' -Skipped @('MigrateFeatureStates')
}
if ($null -ne $old) {
    # An upgrade's removal has AdminUser: the upgrade runs as an administrator or as SYSTEM, or User Account Control is
    # on (MSI-T25, T29). The same command line without it is a standard user's.
    $upgrading = @{ REMOVE = 'ALL'; UPGRADINGPRODUCTCODE = $new.productCode }
    # An installed package of 0.3.485 or older has no PerfyServicesRollback.
    $oldRollback = @($rollback | Where-Object { $old.conditions.Contains($_) })
    Add-Scenario -Name 'upgrade: removal of the installed version (its own conditions)' -Path $oldCopy -Flags 0 -Properties $upgrading -Costing $cost -Conditions $old.conditions -Expect $oldRollback -Simulated $null -Source 'installed package'
    Add-Scenario -Name 'upgrade: removal of an installed version (these conditions)' -Path $oldCopy -Flags 0 -Properties $upgrading -Costing $cost -Conditions $new.conditions -Expect $rollback
    Add-Scenario -Name 'upgrade: removal of an installed version with Broker (these conditions)' -Path $oldCopy -Flags 0 -Properties $upgrading -Costing $cost -Conditions $new.conditions -Expect $rollback -Simulated (& $sim 3 2)
    Add-Scenario -Name 'repair, REINSTALL=ALL' -Path $oldCopy -Flags 0 -Properties @{ REINSTALL = 'ALL'; REINSTALLMODE = 'omus' } -Costing $cost -Conditions $new.conditions -Expect $none
    Add-Scenario -Name 'repair, REINSTALL=ALL with PERFY_RECONFIGURE=1' -Path $oldCopy -Flags 0 -Properties @{ REINSTALL = 'ALL'; REINSTALLMODE = 'omus'; PERFY_RECONFIGURE = '1' } -Costing $cost -Conditions $new.conditions -Expect $none
    Add-Scenario -Name 'repair, REINSTALL=ALL with PERFY_RECONFIGURE=1, Broker installed' -Path $oldCopy -Flags 0 -Properties @{ REINSTALL = 'ALL'; REINSTALLMODE = 'omus'; PERFY_RECONFIGURE = '1' } -Costing $cost -Conditions $new.conditions -Expect $none -Simulated (& $sim 3 3)
    Add-Scenario -Name 'maintenance without properties' -Path $oldCopy -Flags 0 -Properties @{} -Costing $cost -Conditions $new.conditions -Expect $none
    Add-Scenario -Name 'feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, Broker absent' -Path $oldCopy -Flags 0 -Properties @{ ADDLOCAL = 'Broker'; PERFY_RECONFIGURE = '1'; RMSDK_DIR = $RmsdkDir } -Costing $cost -Conditions $new.conditions -Expect ($broker + 'PerfyCommit') -Simulated (& $sim 2 3)
    Add-Scenario -Name 'feature change: ADDLOCAL=Broker, PERFY_RECONFIGURE=1, PAWNIO_DIR, Broker absent' -Path $oldCopy -Flags 0 -Properties @{ ADDLOCAL = 'Broker'; PERFY_RECONFIGURE = '1'; RMSDK_DIR = $RmsdkDir; PAWNIO_DIR = $PawnioDir } -Costing $cost -Conditions $new.conditions -Expect ($broker + 'PerfyCommit') -Simulated (& $sim 2 3)
    Add-Scenario -Name 'ADDLOCAL=Broker without PERFY_RECONFIGURE, Broker absent' -Path $oldCopy -Flags 0 -Properties @{ ADDLOCAL = 'Broker'; RMSDK_DIR = $RmsdkDir } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseUnreconfiguredChange') -Simulated (& $sim 2 3)
    Add-Scenario -Name 'feature change: REMOVE=Broker, PERFY_RECONFIGURE=1, Broker installed' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'Broker'; PERFY_RECONFIGURE = '1' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyBrokerOff', 'PerfyCommit') -Simulated (& $sim 3 2)
    Add-Scenario -Name 'REMOVE=Broker without PERFY_RECONFIGURE, Broker installed' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'Broker' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseUnreconfiguredChange') -Simulated (& $sim 3 2)
    Add-Scenario -Name 'feature change: REMOVE=FrameTiming, PERFY_RECONFIGURE=1' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'FrameTiming'; PERFY_RECONFIGURE = '1' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyFrameTimingOff', 'PerfyCommit')
    Add-Scenario -Name 'REMOVE=FrameTiming without PERFY_RECONFIGURE' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'FrameTiming' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseUnreconfiguredChange')
    # SG4-F09: a feature change combined with REINSTALL. The feature actions require NOT REINSTALL, so the change must be
    # refused like one without PERFY_RECONFIGURE, never carried out without its feature action.
    Add-Scenario -Name 'REMOVE=FrameTiming REINSTALL=Core PERFY_RECONFIGURE=1 (SG4-F09)' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'FrameTiming'; REINSTALL = 'Core'; REINSTALLMODE = 'omus'; PERFY_RECONFIGURE = '1' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseUnreconfiguredChange')
    Add-Scenario -Name 'ADDLOCAL=Broker REINSTALL=Core PERFY_RECONFIGURE=1, Broker absent (SG4-F09)' -Path $oldCopy -Flags 0 -Properties @{ ADDLOCAL = 'Broker'; REINSTALL = 'Core'; REINSTALLMODE = 'omus'; PERFY_RECONFIGURE = '1'; RMSDK_DIR = $RmsdkDir } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseUnreconfiguredChange') -Simulated (& $sim 2 3)
    Add-Scenario -Name 'REMOVE=Core' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'Core' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseCoreRemoval')
    Add-Scenario -Name 'REMOVE=Core,FrameTiming,Broker' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'Core,FrameTiming,Broker' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyRefuseCoreRemoval', 'PerfyRefuseUnreconfiguredChange')
    Add-Scenario -Name 'real uninstall, REMOVE=ALL' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'ALL' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyUnconfigure', 'PerfyCommit')
    Add-Scenario -Name 'real uninstall, REMOVE=ALL PERFY_PURGE=1, Broker installed' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'ALL'; PERFY_PURGE = '1' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyUnconfigure', 'PerfyPurge', 'PerfyCommit') -Simulated (& $sim 3 2)
    Add-Scenario -Name 'real uninstall, REMOVE=ALL PERFY_PURGE=1 while rollback is disabled (486)' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'ALL'; PERFY_PURGE = '1'; RollbackDisabled = '1' } -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyRefusePurgeWithoutRollback', 'PerfyUnconfigure', 'PerfyPurge', 'PerfyCommit')
    # 716: REMOVE=ALL with a property that keeps, adds or repairs one feature: refused for every user, whatever
    # Perfy's own actions would do.
    $uninstall = @('PerfyUnconfigure', 'PerfyCommit')
    Add-Scenario -Name 'upgrade: removal that keeps FrameTiming, ADDDEFAULT=FrameTiming (716)' -Path $oldCopy -Flags 0 -Properties ($upgrading + @{ ADDDEFAULT = 'FrameTiming' }) -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyRefuseMixedRemoval')
    Add-Scenario -Name 'upgrade: removal that reinstalls Core, REINSTALL=Core (716)' -Path $oldCopy -Flags 0 -Properties ($upgrading + @{ REINSTALL = 'Core' }) -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyRefuseMixedRemoval')
    Add-Scenario -Name 'upgrade: removal that adds the broker, ADDSOURCE=Broker, Broker absent (716)' -Path $oldCopy -Flags 0 -Properties ($upgrading + @{ ADDSOURCE = 'Broker' }) -Costing $cost -Conditions $new.conditions -Expect @('PerfyServicesRollback', 'PerfyRefuseMixedRemoval') -Simulated (& $sim 2 3)
    Add-Scenario -Name 'REMOVE=ALL ADDSOURCE=Broker, Broker absent (716)' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'ALL'; ADDSOURCE = 'Broker' } -Costing $cost -Conditions $new.conditions -Expect ($rollback + @('PerfyRefuseMixedRemoval') + $uninstall) -Simulated (& $sim 2 3)
    # 211c, 716: a maintenance run without AdminUser (a standard user where User Account Control is off).
    $standard = @('PerfyRefuseStandardUserChange')
    Add-Scenario -Name 'standard user: REMOVE=ALL UPGRADINGPRODUCTCODE (716)' -Path $oldCopy -Flags 0 -Properties $upgrading -Costing $cost -Conditions $new.conditions -Expect ($rollback + $standard) -AdminUser $false -Annotation 'no AdminUser'
    Add-Scenario -Name 'standard user: REMOVE=ALL' -Path $oldCopy -Flags 0 -Properties @{ REMOVE = 'ALL' } -Costing $cost -Conditions $new.conditions -Expect ($rollback + $standard + $uninstall) -AdminUser $false -Annotation 'no AdminUser'
    Add-Scenario -Name 'standard user: ADDLOCAL=Broker PERFY_RECONFIGURE=1, Broker absent' -Path $oldCopy -Flags 0 -Properties @{ ADDLOCAL = 'Broker'; PERFY_RECONFIGURE = '1'; RMSDK_DIR = $RmsdkDir } -Costing $cost -Conditions $new.conditions -Expect ($standard + $broker + 'PerfyCommit') -Simulated (& $sim 2 3) -AdminUser $false -Annotation 'no AdminUser'
    Add-Scenario -Name 'standard user: repair, REINSTALL=ALL' -Path $oldCopy -Flags 0 -Properties @{ REINSTALL = 'ALL'; REINSTALLMODE = 'omus' } -Costing $cost -Conditions $new.conditions -Expect $standard -AdminUser $false -Annotation 'no AdminUser'
}

$shell = (Get-Process -Id $PID).Path
$rows = New-Object System.Collections.ArrayList
$i = 0
foreach ($s in $scenarios) {
    $i++
    $scenarioFile = Join-Path $Work ('scenario-' + $i + '.json')
    $resultFile = Join-Path $Work ('result-' + $i + '.json')
    [System.IO.File]::WriteAllText($scenarioFile, ($s | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    $output = & $shell -NoProfile -File $PSCommandPath -Package $Package -Work $Work -Out $Out -ChildScenario $scenarioFile -ChildResult $resultFile 2>&1
    if ($LASTEXITCODE -ne 0) { throw ('scenario ' + $s.name + ' failed: ' + ($output -join ' ')) }
    $r = [System.IO.File]::ReadAllText($resultFile) | ConvertFrom-Json
    $mismatch = New-Object System.Collections.ArrayList
    foreach ($a in $Actions) {
        $p = $r.conditions.PSObject.Properties[$a]
        if ($null -eq $p) { continue }
        $want = if (@($s.expect) -ccontains $a) { 1 } else { 0 }
        if ([int]$p.Value -ne $want) { $null = $mismatch.Add($a + ' is ' + $p.Value + ', expected ' + $want) }
    }
    # Every action a row runs must succeed (1), LaunchConditions included, except the ones the row expects the
    # engine to skip (0, NoAction).
    foreach ($done in $r.actions.PSObject.Properties) {
        $want = if (@($s.skipped) -ccontains $done.Name) { 0 } else { 1 }
        if ([int]$done.Value -ne $want) { $null = $mismatch.Add('the action ' + $done.Name + ' returned ' + $done.Value + ', expected ' + $want) }
    }
    $null = $rows.Add([ordered]@{ scenario = $s.name; source = $s.source; simulated = $s.simulated; properties = $s.properties; expect = $s.expect; mismatches = @($mismatch); result = $r })
}
[System.IO.File]::WriteAllText($Out, ($rows | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))

Write-Output ('| Scenario | ' + ($Actions -join ' | ') + ' | Features (installed->action) | Simulated |')
Write-Output ('|---|' + (($Actions | ForEach-Object { '---' }) -join '|') + '|---|---|')
foreach ($row in $rows) {
    $cells = foreach ($a in $Actions) {
        $p = $row.result.conditions.PSObject.Properties[$a]
        if ($null -eq $p) { '-' } else { [string]$p.Value }
    }
    $f = ($row.result.features.PSObject.Properties | ForEach-Object { $_.Name + ' ' + $_.Value }) -join ', '
    $name = $row.scenario
    Write-Output ('| ' + $name + ' | ' + ($cells -join ' | ') + ' | ' + $f + ' | ' + $row.simulated + ' |')
}
$failed = @($rows | Where-Object { @($_.mismatches).Count -gt 0 })
foreach ($row in $failed) { Write-Output ('MISMATCH ' + $row.scenario + ': ' + (@($row.mismatches) -join '; ')) }
if ($failed.Count -gt 0) { exit 1 }
Write-Output ('truth table: ' + $rows.Count + ' scenarios as expected')
