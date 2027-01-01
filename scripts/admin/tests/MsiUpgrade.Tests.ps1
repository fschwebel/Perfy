# Behaviour tests of the staged major upgrade with the Broker feature (msi-upgrade; M4b.9, MSI-T4, SG3b-03 to
# SG3b-05, SG3b-07, SG3b-09, SG3b-10). Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7,
# non-elevated. Nothing is installed: msiexec is never started (the step runs with -WhatIf), the package fixture
# is a database with a Property table only, product lists come from the -Products seam, and the pipe, mitigation
# and folder fixtures belong to this test process or live under TEMP. Valid on a machine where Perfy is installed.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Assert-Throw([scriptblock]$Block, [string]$Message) {
    $threw = $false
    try { $null = & $Block } catch { $threw = $true }
    Assert-That $threw $Message
}

if (Test-PerfyElevated) { Write-Output 'MsiUpgrade tests must run non-elevated'; exit 1 }
$reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$id = [guid]::NewGuid().ToString('N')
$scratchKey = 'Software\perfy-test-' + $id
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-msiupgrade-' + $id)
$null = New-Item -ItemType Directory -Path $work
$hkcu = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Registry64)
$sdk = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
$packageCode = '{11111111-2222-4333-8444-555555555555}'
$installedCode = '{22222222-3333-4444-8555-666666666666}'
$repo = Join-Path $PSScriptRoot '..\..\..'
$pawnio = 'C:\Program Files\PawnIO'
$modules = & (Get-Module PerfyAdmin) { $script:PerfyPawnioModules }

# A package fixture: a database with a Property table only (msiOpenDatabaseModeCreate), never installable. Every
# Windows Installer object is released here (FinalReleaseComObject), so msi.dll closes the file before this returns;
# leaving it to the garbage collector let a read of the new file fail with a sharing violation under load (BC-87).
# -FrameTimingOff: when given, an InstallExecuteSequence table with PerfyFrameTimingOff and its rollback twin under
# that condition (SG4-F08).
function Initialize-PackageFixture([string]$Path, [string]$FrameTimingOff = '', [string]$ProductVersion = '0.1.99') {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $null
    try {
        $db = $installer.OpenDatabase($Path, 3)
        $statements = @('CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL LOCALIZABLE PRIMARY KEY `Property`)')
        foreach ($row in @(@('ProductCode', $packageCode), @('ProductVersion', $ProductVersion), @('UpgradeCode', '{C369DA8C-23C8-403C-84DD-C049264E65D2}'))) {
            $statements += "INSERT INTO ``Property`` (``Property``, ``Value``) VALUES ('" + $row[0] + "', '" + $row[1] + "')"
        }
        if ($FrameTimingOff -ne '') {
            $statements += 'CREATE TABLE `InstallExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)'
            foreach ($row in @(@('PerfyFrameTimingOffRollback', 5857), @('PerfyFrameTimingOff', 5858))) {
                $statements += "INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Condition``, ``Sequence``) VALUES ('" + $row[0] + "', '" + $FrameTimingOff + "', " + $row[1] + ")"
            }
        }
        foreach ($sql in $statements) {
            $view = $db.OpenView($sql)
            try { $null = $view.Execute(); $null = $view.Close() }
            finally { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
        }
        $null = $db.Commit()
    } finally {
        if ($null -ne $db) { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) }
        $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer)
    }
}
# The SHA-256 of a file just written. Another process (an on-access scanner) may hold it for a moment: a sharing
# violation (0x80070020, matched by code, never by message text) is retried for at most 5 s (BC-87).
function Get-FixtureHash([string]$Path) {
    for ($i = 0; ; $i++) {
        try { return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash }
        catch {
            $e = $_.Exception
            $sharing = $false
            while ($null -ne $e) {
                if ($e.HResult -eq -2147024864) { $sharing = $true }
                $e = $e.InnerException
            }
            if (-not $sharing -or $i -ge 25) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
}
function Write-Record([string]$Path, [System.Collections.IDictionary]$Pairs) {
    $lines = @('{')
    $keys = @($Pairs.Keys)
    for ($i = 0; $i -lt $keys.Count; $i++) {
        $comma = if ($i + 1 -lt $keys.Count) { ',' } else { '' }
        $lines += '  "' + $keys[$i] + '": "' + $Pairs[$keys[$i]] + '"' + $comma
    }
    $lines += '}'
    [System.IO.File]::WriteAllText($Path, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
}
# A staging-like folder with bundle\payload\<package> and its lint record; -BrokerFeatures '' leaves the field out.
function Initialize-StagingFixture([string]$Name, [string]$BrokerFeatures = 'rmsdk', [string]$FrameTimingOff = '', [string]$ProductVersion = '0.1.99') {
    $staging = Join-Path $work $Name
    $payload = Join-Path $staging 'bundle\payload'
    $null = New-Item -ItemType Directory -Path $payload
    $package = Join-Path $payload 'perfy-0.1.99-x64.msi'
    Initialize-PackageFixture -Path $package -FrameTimingOff $FrameTimingOff -ProductVersion $ProductVersion
    $record = [ordered]@{
        package                       = 'perfy-0.1.99-x64.msi'
        sha256                        = (Get-FixtureHash -Path $package)
        commit                        = '0123456789abcdef0123456789abcdef01234567'
        tree                          = 'clean'
        lint                          = 'ok'
        'payload perfy-collector.exe' = ('A' * 64)
        'payload perfy-agent.exe'     = ('B' * 64)
        'payload perfy.exe'           = ('C' * 64)
        'payload perfy-broker.exe'    = ('D' * 64)
        'payload perfy_setup.dll'     = ('E' * 64)
        'payload THIRD-PARTY-NOTICES.txt' = ('1' * 64)
    }
    foreach ($m in $modules.Keys) { $record['payload ' + $m] = $modules[$m] }
    if ($BrokerFeatures -ne '') { $record['broker_features'] = $BrokerFeatures }
    Write-Record -Path ($package + '.lint.json') -Pairs $record
    $results = Join-Path $staging 'results'
    $null = New-Item -ItemType Directory -Path $results
    return [pscustomobject]@{ staging = $staging; package = $package; results = $results }
}
function Initialize-PolicySeam([string]$Name) {
    $path = $scratchKey + '\' + $Name + '\Software\Policies\Microsoft\Windows\Installer'
    $key = $hkcu.CreateSubKey($path)
    $key.Dispose()
    return @([pscustomobject]@{ name = $Name; root = $hkcu; path = $path; needsHive = $false })
}
function Copy-Map([System.Collections.IDictionary]$Map) {
    $copy = [ordered]@{}
    foreach ($k in $Map.Keys) { $copy[$k] = $Map[$k] }
    return $copy
}

$pipes = New-Object System.Collections.ArrayList
try {
    # --- the one SDK folder: module, custom action and audited pin agree (BC-72, SG3b-10) -------------------------
    $plan = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\setup\plan.rs'))
    Assert-That ($plan.Contains('pub const RMSDK_DIR: &str = r"' + $sdk + '";')) 'setup/plan.rs RMSDK_DIR is the module folder'
    $pins = Get-PerfyRmProbePinBlock -Path (Join-Path $repo 'scripts\admin\steps\rm-probe.ps1')
    Assert-That ($pins['SdkDir'] -ceq $sdk) 'the rm-probe.ps1 SdkDir pin is the module folder'
    Assert-That ((& (Get-Module PerfyAdmin) { $script:PerfyRmsdkDir }) -ceq $sdk) 'the module folder'

    # --- the one PawnIO folder and the pinned modules: module, custom action and pins agree (BC-72, M9.14) ----------
    Assert-That ($plan.Contains('pub const PAWNIO_DIR: &str = r"' + $pawnio + '";')) 'setup/plan.rs PAWNIO_DIR is the module PawnIO folder'
    Assert-That ((& (Get-Module PerfyAdmin) { $script:PerfyPawnioDir }) -ceq $pawnio) 'the module PawnIO folder'
    $xtaskPins = [System.IO.File]::ReadAllText((Join-Path $repo 'xtask\src\pawnio.rs'))
    Assert-That ((@($modules.Keys) -join ',') -ceq 'LpcIO.bin,AMDFamily17.bin,SmbusPIIX4.bin,COPYING') 'the four module files'
    foreach ($m in $modules.Keys) {
        $h = [string]$modules[$m]
        Assert-That (($h -cmatch '\A[0-9A-F]{64}\z') -and $xtaskPins.Contains('"' + $m + '",') -and $xtaskPins.Contains('"' + $h.ToLowerInvariant() + '"')) ('the ' + $m + ' hash is the xtask pin')
    }
    $wxs = [System.IO.File]::ReadAllText((Join-Path $repo 'installer\perfy.wxs'))
    Assert-That ($wxs.Contains('<Directory Id="PAWNIOFOLDER" Name="' + (& (Get-Module PerfyAdmin) { $script:PerfyPawnioSubfolder }) + '" />')) 'the module subfolder is the installer folder'
    $fakePawnio = Join-Path $work 'pawnio-folder'
    $null = New-Item -ItemType Directory -Path $fakePawnio
    Assert-That (-not (Test-PerfyPawnioFolder -Folder $fakePawnio)) 'a PawnIO folder without PawnIOLib.dll is refused'
    [System.IO.File]::WriteAllText((Join-Path $fakePawnio 'PawnIOLib.dll'), 'x')
    Assert-That (Test-PerfyPawnioFolder -Folder $fakePawnio) 'a PawnIO folder with PawnIOLib.dll passes'

    # --- msiexec arguments and their command line (SG2-40, SG3b-10) -------------------------------------------------
    $pkg = 'C:\ProgramData\PerfyAdmin-20261004T120000Z-0123abcd\bundle\payload\perfy-0.1.99-x64.msi'
    $log = 'C:\ProgramData\PerfyAdmin-20261004T120000Z-0123abcd\results\msi-upgrade.log'
    $a = Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming', 'Broker') -RmsdkDir $sdk
    Assert-That (($a -join '|') -ceq ('/i|' + $pkg + '|/qn|/norestart|/l*vx|' + $log + '|READER_SID=' + $reader + '|ADDLOCAL=Core,FrameTiming,Broker|RMSDK_DIR=' + $sdk)) ('upgrade arguments: ' + ($a -join '|'))
    $line = ConvertTo-PerfyMsiexecArgumentLine -Arguments $a
    Assert-That ($line -ceq ('/i ' + $pkg + ' /qn /norestart /l*vx ' + $log + ' READER_SID=' + $reader + ' ADDLOCAL=Core,FrameTiming,Broker RMSDK_DIR="' + $sdk + '"')) ('msiexec property syntax: ' + $line)
    $full = Get-PerfyMsiexecCommandLine -Arguments $a
    Assert-That ($full -ceq ((Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe') + ' ' + $line)) 'System32 msiexec runs the line'
    Assert-That ((ConvertTo-PerfyMsiexecArgumentLine -Arguments @('/x', 'C:\a b\c.msi')) -ceq '/x "C:\a b\c.msi"') 'a path with a space is quoted whole'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming', 'Broker') } 'Broker without RMSDK_DIR or PAWNIO_DIR is refused'
    # Item 211 (D-03): PawnIO alone, without the AMD SDK.
    $a = Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio
    Assert-That (($a -join '|') -ceq ('/i|' + $pkg + '|/qn|/norestart|/l*vx|' + $log + '|READER_SID=' + $reader + '|ADDLOCAL=Core,FrameTiming,Broker|PAWNIO_DIR=' + $pawnio)) ('PawnIO alone: ' + ($a -join '|'))
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('Broker') -RmsdkDir 'C:\SDK\bin' } 'another SDK folder is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('Broker') -RmsdkDir $sdk.ToUpperInvariant() } 'the folder is compared exactly'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming') -RmsdkDir $sdk } 'RMSDK_DIR without Broker is refused'
    $a = Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming', 'Broker') -RmsdkDir $sdk -PawnioDir $pawnio
    Assert-That (($a -join '|').EndsWith('|RMSDK_DIR=' + $sdk + '|PAWNIO_DIR=' + $pawnio)) ('PAWNIO_DIR follows RMSDK_DIR: ' + ($a -join '|'))
    Assert-That ((ConvertTo-PerfyMsiexecArgumentLine -Arguments $a).EndsWith(' PAWNIO_DIR="' + $pawnio + '"')) 'PAWNIO_DIR in msiexec property syntax'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('Broker') -RmsdkDir $sdk -PawnioDir 'C:\PawnIO' } 'another PawnIO folder is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('Broker') -RmsdkDir $sdk -PawnioDir $pawnio.ToUpperInvariant() } 'the PawnIO folder is compared exactly'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming') -PawnioDir $pawnio } 'PAWNIO_DIR without Broker is refused'
    Assert-Throw { ConvertTo-PerfyMsiexecArgumentLine -Arguments @('RMSDK_DIR=C:\x" ADDLOCAL=ALL') } 'a quote cannot end the value and add a property'
    Assert-Throw { ConvertTo-PerfyMsiexecArgumentLine -Arguments @('RMSDK_DIR=C:\x\') } 'a trailing backslash is refused'
    Assert-Throw { ConvertTo-PerfyMsiexecArgumentLine -Arguments @('') } 'an empty argument is refused'
    $cmd = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
    $environment = Get-PerfyMsiexecEnvironment -Tmp $work
    $r = Invoke-PerfyProcess -Exe $cmd -ArgumentLine '/d /c exit 7' -WorkingDirectory $work -Environment $environment -TimeoutSeconds 30
    Assert-That ($r.exitCode -eq 7) ('a pre-rendered argument line reaches the process: ' + $r.exitCode)
    Assert-Throw { Invoke-PerfyProcess -Exe $cmd -Arguments @('/d') -ArgumentLine '/c exit 1' -WorkingDirectory $work -Environment $environment } 'arguments and a line exclude each other'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $none = Invoke-PerfyMsiexec -Arguments $a -Staging $work -Tmp $work -WhatIf
    Assert-That (($null -eq $none) -and ($sw.ElapsedMilliseconds -lt 5000)) '-WhatIf starts no msiexec'

    # --- the broker service's configuration (SG3b-03) -----------------------------------------------------------------
    $fa = [byte[]](0x80, 0x51, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0x14, 0, 0, 0, 1, 0, 0, 0, 0x88, 0x13, 0, 0, 1, 0, 0, 0, 0x30, 0x75, 0, 0, 1, 0, 0, 0, 0x60, 0xEA, 0, 0)
    $broker = [ordered]@{
        Type = 16; Start = 2; ErrorControl = 1; ImagePath = '"C:\Program Files\Perfy\perfy-broker.exe" --service'
        ObjectName = 'LocalSystem'; ServiceSidType = 1; RequiredPrivileges = [string[]]@('SeChangeNotifyPrivilege')
        PreshutdownTimeout = 10000; FailureActions = $fa; FailureActionsOnNonCrashFailures = 1
        FailureCommand = $null; RebootMessage = $null; DelayedAutostart = $null
    }
    $p = @(Get-PerfyServiceRegistryProblem -Values $broker -Name 'PerfyBroker')
    Assert-That ($p.Count -eq 0) ('the designed broker passes: ' + ($p -join '; '))
    Assert-That (@(Get-PerfyServiceRegistryProblem -Values $broker -Name 'Perfy').Count -eq 2) 'the broker image and account are not the collector service'
    foreach ($change in @(
            @('ObjectName', 'NT AUTHORITY\LocalService'), @('ObjectName', 'NT SERVICE\PerfyBroker'),
            @('RequiredPrivileges', [string[]]@('SeChangeNotifyPrivilege', 'SeLoadDriverPrivilege')), @('RequiredPrivileges', [string[]]@('SeImpersonatePrivilege')),
            @('Start', 3), @('ServiceSidType', 0), @('ImagePath', '"C:\Program Files\Perfy\perfy-broker.exe" --console'), @('PreshutdownTimeout', 0))) {
        $copy = Copy-Map $broker
        $copy[$change[0]] = $change[1]
        Assert-That (@(Get-PerfyServiceRegistryProblem -Values $copy -Name 'PerfyBroker').Count -gt 0) ('broker deviation reported: ' + $change[0] + ' ' + [string]$change[1])
    }
    Assert-That (@(Get-PerfyServiceRegistryProblem -Values $null -Name 'PerfyBroker')[0].Contains('PerfyBroker does not exist')) 'a missing broker is named'

    # --- the running broker: account, state and controls (SERVICE_ACCEPT_POWEREVENT) --------------------------------
    $runtime = [ordered]@{ exists = $true; state = 'Running'; exitCode = 0; serviceExitCode = 0; startName = 'LocalSystem'; processId = 4242 }
    $control = [ordered]@{ status = 'Running'; controlsAccepted = 0x145; canStop = $true; canPauseAndContinue = $false; canShutdown = $true; canParamChange = $false; canHandlePowerEvent = $true; canSessionChange = $false; canPreshutdown = $true }
    Assert-That (@(Get-PerfyBrokerRuntimeProblem -Runtime $runtime -Control $control).Count -eq 0) 'the designed broker runtime passes'
    foreach ($case in @(
            @('canHandlePowerEvent', $false, 'power events'), @('canStop', $false, 'stop'), @('canShutdown', $false, 'shutdown'),
            @('canPreshutdown', $false, 'preshutdown'), @('canPauseAndContinue', $true, 'PauseAndContinue'), @('canSessionChange', $true, 'SessionChange'),
            @('canParamChange', $true, 'ParamChange'))) {
        $c = Copy-Map $control
        $c[$case[0]] = $case[1]
        $found = (Get-PerfyBrokerRuntimeProblem -Runtime $runtime -Control $c) -join '; '
        Assert-That ($found.Contains($case[2])) ('control deviation reported: ' + $case[0] + ': ' + $found)
    }
    foreach ($case in @(@('startName', 'NT SERVICE\PerfyBroker', 'runs as'), @('state', 'Stopped', 'is Stopped'))) {
        $rt = Copy-Map $runtime
        $rt[$case[0]] = $case[1]
        Assert-That (((Get-PerfyBrokerRuntimeProblem -Runtime $rt -Control $control) -join ';').Contains($case[2])) ('runtime deviation reported: ' + $case[0])
    }
    Assert-That (((Get-PerfyBrokerRuntimeProblem -Runtime $runtime -Control $null) -join ';').Contains('cannot be read')) 'unreadable controls are reported'
    Assert-That (((Get-PerfyBrokerRuntimeProblem -Runtime ([ordered]@{ exists = $false }) -Control $null) -join ';').Contains('does not exist')) 'a missing broker is reported'
    Assert-That ($null -eq (Get-PerfyServiceControl -Name ('perfy-test-' + $id))) 'a missing service has no controls'
    # The Windows Event Log service accepts stop, shutdown and time change (0x205) on Windows 11, in both shells.
    $live = Get-PerfyServiceControl -Name 'EventLog'
    Assert-That (($null -ne $live) -and $live.canStop -and $live.canShutdown -and -not $live.canHandlePowerEvent -and ($live.controlsAccepted -band 0x1)) ('the controls of a running service are decoded: ' + ($live | ConvertTo-Json -Compress))
    $collector = Get-PerfyServiceControl -Name 'Perfy'
    Assert-That (($null -eq $collector) -or ($collector.canPreshutdown -is [bool])) 'the installed collector (if any) reports its controls'
    Assert-That (-not (Get-PerfyDriverState -Name ('perfytest' + $id.Substring(0, 8))).exists) 'a missing driver reads as absent'

    # --- mitigations (SG3b-04, SG3b-05) ----------------------------------------------------------------------------
    $mine = Get-PerfyProcessMitigation -Id $PID
    Assert-That ($mine.Contains('ASLR.BottomUp') -and $mine.Contains('SystemCall.DisableWin32kSystemCalls') -and $mine.Contains('CFG.StrictControlFlowGuard')) ('the mitigation record of this process: ' + (@($mine.Keys) -join ','))
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $mine -Role Broker).Count -gt 0) 'this unmitigated process is not a broker'
    $brokerSet = [ordered]@{}
    foreach ($k in (& (Get-Module PerfyAdmin) { $script:BrokerMitigationsOn })) { $brokerSet[$k] = 'ON' }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $brokerSet -Role Broker).Count -eq 0) 'the designed broker set passes'
    foreach ($k in @($brokerSet.Keys)) {
        $m = Copy-Map $brokerSet
        $m[$k] = 'OFF'
        $found = @(Get-PerfyMitigationProblem -Mitigation $m -Role Broker)
        Assert-That (($found.Count -eq 1) -and $found[0].Contains($k)) ('a missing broker mitigation is reported: ' + $k)
    }
    $helperSet = [ordered]@{}
    foreach ($k in (& (Get-Module PerfyAdmin) { $script:HelperMitigationsOn })) { $helperSet[$k] = 'ON' }
    foreach ($k in (& (Get-Module PerfyAdmin) { $script:HelperMitigationsNever })) { $helperSet[$k] = 'OFF' }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $helperSet -Role Helper).Count -eq 0) 'the designed helper set passes'
    foreach ($k in 'CFG.StrictControlFlowGuard', 'UserShadowStack.BlockNonCetBinaries', 'BinarySignature.MicrosoftSignedOnly', 'SystemCall.DisableWin32kSystemCalls') {
        $m = Copy-Map $helperSet
        $m[$k] = 'ON'
        Assert-That (((Get-PerfyMitigationProblem -Mitigation $m -Role Helper) -join ';').Contains($k)) ('a forbidden helper mitigation is reported: ' + $k)
    }
    $m = Copy-Map $helperSet
    $m['ChildProcess.DisallowChildProcessCreation'] = 'OFF'
    Assert-That (((Get-PerfyMitigationProblem -Mitigation $m -Role Helper) -join ';').Contains('ChildProcess')) 'a missing helper mitigation is reported'
    Assert-That (@(Get-PerfyBrokerHelperId -BrokerId $PID).Count -eq 0) 'this process has no helper child'
    # BC-2942 (item 217): a helper runs from perfy-broker.exe or from its copy perfy-broker-<16 hex>.exe.
    foreach ($n in 'perfy-broker.exe', 'perfy-broker-cfd315f49b9df5fb.exe') { Assert-That (Test-PerfyBrokerImageName -Name $n) ('a helper image name: ' + $n) }
    foreach ($n in '', 'perfy-broker-cfd315f49b9df5f.exe', 'perfy-broker-CFD315F49B9DF5FB.exe', 'perfy-broker-cfd315f49b9df5fb.tmp', 'perfy-broker-x.exe', 'perfy-collector.exe', 'perfy-broker.exe.exe') {
        Assert-That (-not (Test-PerfyBrokerImageName -Name $n)) ('not a helper image name: ' + $n)
    }
    # SG5-F11: each helper is judged against its own launch set, chosen by its command line.
    Assert-That (@(Get-PerfyBrokerHelper -BrokerId $PID).Count -eq 0) 'this process has no helper child (with roles)'
    Assert-That (@(Get-PerfyBrokerHelper -BrokerId 0).Count -eq 0) 'no broker process, no helper'
    # R474b-1: a helper is a process of LocalSystem created at or after the broker. A process ID is reused, so a
    # standard user's orphan (perfy-broker.exe --helper rmsdk started suspended, its parent ended) can name a later
    # broker as its parent; it is not the broker's helper. Before, the parent PID and the name alone listed it.
    $brokerStart = [DateTime]::new(2026, 12, 6, 10, 0, 0, [DateTimeKind]::Local)
    $rmsdkLine = '"C:\Program Files\Perfy\perfy-broker.exe" --helper rmsdk --sdk-dir "C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"'
    $orphans = @(
        [pscustomobject]@{ id = 601; name = 'perfy-broker.exe'; commandLine = $rmsdkLine; created = $brokerStart.AddSeconds(5); ownerSid = 'S-1-5-18' },
        [pscustomobject]@{ id = 602; name = 'perfy-broker.exe'; commandLine = $rmsdkLine; created = $brokerStart.AddSeconds(5); ownerSid = 'S-1-5-21-1111111111-2222222222-3333333333-1001' },
        [pscustomobject]@{ id = 603; name = 'perfy-broker.exe'; commandLine = $rmsdkLine; created = $brokerStart.AddSeconds(-30); ownerSid = 'S-1-5-18' },
        [pscustomobject]@{ id = 604; name = 'perfy-broker.exe'; commandLine = $rmsdkLine; created = $brokerStart.AddSeconds(5); ownerSid = '' },
        [pscustomobject]@{ id = 605; name = 'perfy-broker.exe'; commandLine = $rmsdkLine; created = $null; ownerSid = 'S-1-5-18' }
    )
    $kept = @(Select-PerfyBrokerHelper -BrokerCreated $brokerStart -Candidate $orphans)
    Assert-That (($kept.Count -eq 1) -and ($kept[0].id -eq 601) -and ($kept[0].role -ceq 'Helper')) ('only a LocalSystem helper created after the broker is listed (another owner, an earlier process, an unread owner or time are not): ' + ($kept | ConvertTo-Json -Compress))
    Assert-That (@(Select-PerfyBrokerHelper -BrokerCreated $null -Candidate $orphans).Count -eq 0) 'without the broker''s creation time no helper is listed'
    $roles = @(
        @('"C:\Program Files\Perfy\perfy-broker.exe" --helper pawnio --modules-dir "C:\Program Files\Perfy\pawnio" --pawnio-dir "C:\Program Files\PawnIO"', 'PawnioHelper'),
        @('"C:\Program Files\Perfy\perfy-broker.exe" --helper rmsdk --sdk-dir "C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"', 'Helper'),
        @('"C:\Program Files\Perfy\perfy-broker.exe" --service', ''),
        @('"C:\Program Files\Perfy\perfy-broker.exe" --helper pawnio2', ''),
        @('', '')
    )
    foreach ($r in $roles) { Assert-That ((Get-PerfyHelperRole -CommandLine $r[0]) -ceq $r[1]) ('helper role of ' + $r[0] + ': ' + (Get-PerfyHelperRole -CommandLine $r[0])) }
    $pawnioSet = Copy-Map $helperSet
    foreach ($k in (& (Get-Module PerfyAdmin) { $script:PawnioHelperMitigationsExtra })) { $pawnioSet[$k] = 'ON' }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $pawnioSet -Role (Get-PerfyHelperRole -CommandLine $roles[0][0])).Count -eq 0) 'the PawnIO helper set passes under the role of its command line'
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $pawnioSet -Role Helper).Count -gt 0) 'under the rmsdk role it would fail (the false failure of SG5-F11)'

    # --- SG6D-F05: the collector, the agent and the window (SG6-05) ------------------------------------------------
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $brokerSet -Role Collector).Count -eq 0) 'the collector set (the broker set) passes'
    foreach ($k in @($brokerSet.Keys)) {
        $m = Copy-Map $brokerSet
        $m[$k] = 'NOTSET'
        $found = @(Get-PerfyMitigationProblem -Mitigation $m -Role Collector)
        Assert-That (($found.Count -eq 1) -and $found[0].StartsWith('Collector: ' + $k)) ('a missing collector mitigation is reported: ' + $k)
    }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $mine -Role Collector).Count -gt 0) 'this unmitigated process is not a collector'
    $agentSet = Copy-Map $brokerSet
    foreach ($k in 'CFG.Enable', 'DEP.Enable', 'ASLR.HighEntropy', 'UserShadowStack.UserShadowStack') { $agentSet[$k] = 'ON' }
    $agentSet['SystemCall.DisableWin32kSystemCalls'] = 'OFF'
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $agentSet -Role Agent).Count -eq 0) 'the agent set as measured on 0.1.361 passes'
    $m = Copy-Map $agentSet
    $m['CFG.Enable'] = 'OFF'
    Assert-That (((Get-PerfyMitigationProblem -Mitigation $m -Role Agent) -join ';').Contains('Agent: CFG.Enable is OFF')) 'an agent image without CFG is reported'
    $m = Copy-Map $agentSet
    $m['SystemCall.DisableWin32kSystemCalls'] = 'ON'
    Assert-That (((Get-PerfyMitigationProblem -Mitigation $m -Role Agent) -join ';').Contains('DisableWin32kSystemCalls is ON')) 'the Win32k disable is never expected in the agent'
    $window = [ordered]@{ 'CFG.Enable' = 'ON'; 'DEP.Enable' = 'ON'; 'ASLR.HighEntropy' = 'ON'; 'UserShadowStack.UserShadowStack' = 'ON' }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $window -Role Window).Count -eq 0) 'the window needs only what its image asks'
    $window['SystemCall.DisableWin32kSystemCalls'] = 'ON'
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $window -Role Window).Count -eq 1) 'the Win32k disable is never expected in the window'
    # The step: a collector that does not run fails it; a running process without the set fails it with the names.
    foreach ($service in @($null, [ordered]@{ exists = $false }, [ordered]@{ exists = $true; state = 'Stopped'; processId = 0 })) {
        $r = Initialize-PerfyResult -Name 'msi-upgrade'
        Add-PerfyCollectorMitigationStep -Result $r -Service $service
        $s = @($r.steps | Where-Object { $_.name -ceq 'collector-mitigations' })
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('does not run')) ('a collector that does not run fails the step: ' + ($r.steps | ConvertTo-Json -Compress))
    }
    $r = Initialize-PerfyResult -Name 'msi-upgrade'
    Add-PerfyCollectorMitigationStep -Result $r -Service ([ordered]@{ exists = $true; state = 'Running'; processId = $PID })
    $s = @($r.steps | Where-Object { $_.name -ceq 'collector-mitigations' })
    Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('Collector: BinarySignature.MicrosoftSignedOnly')) ('this process read as the collector fails the step with the names: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ($r.Contains('collectorMitigations') -and $r.collectorMitigations.Contains('CFG.Enable')) 'the collector record is kept in the result'

    # --- R25-F01: the helpers are judged after the broker events; a helper the events show Running is never unjudged ---
    $running = { param($source) [ordered]@{ source = $source; running = $true; modules = 1; privileges = 'SeChangeNotifyPrivilege'; state = ($source + ': Running after a passed side-effect check (modules=1; privileges=SeChangeNotifyPrivilege)'); admitted = $true } }
    $rm = & $running 'rmsdk'
    $pw = & $running 'pawnio'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $pw) -join ',') -ceq 'Helper,PawnioHelper') 'both helpers Running are expected'
    $stopped = & $running 'rmsdk'
    $stopped.state = 'rmsdk: Unavailable (restart backoff)'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $stopped -Pawnio $null) -join ',') -ceq '') 'a helper no longer Running, or no pawnio evidence, is not expected'
    $notStarted = [ordered]@{ source = 'pawnio'; running = $false; modules = $null; privileges = ''; state = ''; admitted = $false }
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted) -join ',') -ceq 'Helper') 'a helper without a verified start is not expected'
    $judge = { param($Id) $null = $Id; Copy-Map $helperSet }
    $judgePawnio = { param($Id) if ($Id -eq 502) { Copy-Map $pawnioSet } else { Copy-Map $helperSet } }
    # R25b-F01: in the routine step a configured PawnIO with its driver running expects the PawnIO helper, whatever
    # the events read so far say.
    $pawnioUp = [ordered]@{ exists = $true; state = 'Running'; startType = 'Manual' }
    $pawnioDown = [ordered]@{ exists = $true; state = 'Stopped'; startType = 'Manual' }
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $pawnioUp) -join ',') -ceq 'Helper,PawnioHelper') 'a configured PawnIO with its driver running expects its helper before its event'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $pw -PawnioConfigured -PawnioDriver $pawnioUp) -join ',') -ceq 'Helper,PawnioHelper') 'the PawnIO role is expected once'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $pawnioDown) -join ',') -ceq 'Helper') 'a configured PawnIO without its driver expects no helper'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioDriver $pawnioUp) -join ',') -ceq 'Helper') 'PawnIO not configured expects no helper'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $null) -join ',') -ceq 'Helper') 'an unread driver state adds no role'
    $expectedPawnio = @(Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $pawnioUp)
    $calls = @{ n = 0 }
    $latePawnio = { param($Id) $null = $Id; $calls.n++; if ($calls.n -lt 3) { @([pscustomobject]@{ id = 501; role = 'Helper' }) } else { @([pscustomobject]@{ id = 501; role = 'Helper' }, [pscustomobject]@{ id = 502; role = 'PawnioHelper' }) } }
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles $expectedPawnio -Seconds 10 -List $latePawnio -Mitigation $judgePawnio -PollMilliseconds 10
    $s = @{}
    foreach ($step in $result.steps) { $s[$step.name] = $step }
    Assert-That ($s.ContainsKey('helper-mitigations-502') -and $s['helper-mitigations-502'].ok -and $s['helper-mitigations-501'].ok -and ($calls.n -eq 3)) ('a late PawnIO helper of a configured PawnIO is judged: ' + ($result.steps | ConvertTo-Json -Compress -Depth 3))
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles $expectedPawnio -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }) } -Mitigation $judgePawnio -PollMilliseconds 10
    $s = @{}
    foreach ($step in $result.steps) { $s[$step.name] = $step }
    Assert-That ($s.ContainsKey('helper-mitigations-PawnioHelper') -and -not $s['helper-mitigations-PawnioHelper'].ok) ('a PawnIO helper of a configured PawnIO that never appears fails: ' + ($result.steps | ConvertTo-Json -Compress -Depth 3))

    $byName = { param($r) $o = [ordered]@{}; foreach ($s in $r.steps) { $o[$s.name] = $s }; $o }

    # --- UPGRADE-PRIOR-OFF (BC-2861): why a helper is expected, and no PawnIO process expected while PawnioDisabled holds
    $expectWhy = Get-PerfyHelperExpectation -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $pawnioUp
    Assert-That (([string]$expectWhy['PawnioHelper']).Contains('PawnioDir is set and the PawnIO driver runs')) ('the driver rule names itself: ' + ($expectWhy | ConvertTo-Json -Compress))
    Assert-That (([string]$expectWhy['Helper']).Contains('broker events show a verified rmsdk helper start')) ('the event rule names the events: ' + ($expectWhy | ConvertTo-Json -Compress))
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $notStarted -PawnioConfigured -PawnioDriver $pawnioUp -PawnioDisabled) -join ',') -ceq 'Helper') 'PawnioDisabled after the upgrade expects no PawnIO helper from the driver rule'
    Assert-That (((Get-PerfyExpectedHelperRole -Rmsdk $rm -Pawnio $pw -PawnioConfigured -PawnioDriver $pawnioUp -PawnioDisabled) -join ',') -ceq 'Helper,PawnioHelper') 'a verified PawnIO start in the events is still judged under PawnioDisabled'
    # The 2026-11-03 run: PawnioDisabled set before the upgrade, the only pawnio event since the broker start is its
    # Disabled state, the PawnIO driver runs. The PawnIO role was expected by the driver rule, not by an event.
    $disabledEvent = [ordered]@{ id = 1; level = 'Information'; timeUtc = '2026-11-03T07:44:33Z'; text = 'pawnio: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): service X changed type' }
    $admittedEvent = [ordered]@{ id = 2; level = 'Information'; timeUtc = '2026-11-03T07:44:33Z'; text = 'broker: client admitted (protocol 2, build 0.1.798+bcd5293)' }
    $pawnioRun = Get-PerfyRmsdkEvidence -Events @($disabledEvent, $admittedEvent) -Source pawnio
    Assert-That ((-not $pawnioRun.running) -and $pawnioRun.state.StartsWith('pawnio: Disabled')) ('the run''s pawnio evidence is Disabled, never Running: ' + ($pawnioRun | ConvertTo-Json -Compress))
    $runWhy = Get-PerfyHelperExpectation -Rmsdk $rm -Pawnio $pawnioRun -PawnioConfigured -PawnioDriver $pawnioUp
    Assert-That (([string]$runWhy['PawnioHelper']).Contains('R25b-F01')) ('the run''s PawnIO role came from the driver rule: ' + ($runWhy | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles ([string[]]@($runWhy.Keys)) -Reason $runWhy -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }) } -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    $detail = if ($s.Contains('helper-mitigations-PawnioHelper')) { [string]$s['helper-mitigations-PawnioHelper'].detail } else { '' }
    Assert-That ($detail.Contains('expected because PawnioDir is set') -and -not $detail.Contains('broker events show')) ('a role from the driver rule says so, not that the events show it Running: ' + $detail)
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @('Helper') -Seconds 1 -List { param($Id) $null = $Id; @() } -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    Assert-That (([string]$s['helper-mitigations-Helper'].detail).Contains('expected because the broker events show this helper Running')) ('without a reason the events are named: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    $runOff = Get-PerfyHelperExpectation -Rmsdk $rm -Pawnio $pawnioRun -PawnioConfigured -PawnioDriver $pawnioUp -PawnioDisabled
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles ([string[]]@($runOff.Keys)) -Reason $runOff -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }) } -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    Assert-That ((-not $s.Contains('helper-mitigations-PawnioHelper')) -and $s['helper-mitigations-501'].ok) ('the run with PawnioDisabled kept expects no PawnIO process: ' + ($s | ConvertTo-Json -Compress -Depth 3))

    # --- UPGRADE-PRIOR-OFF (BC-2860): a mark set before the step is a prior state with its own step -----------------
    $markText = 'UnexpectedSideEffect: 1 side effect(s): service X changed type'
    $result = Initialize-PerfyResult -Name 'prior'
    $priorNames = @(Add-PerfyPriorMarkStep -Result $result -Marks ([ordered]@{ PawnioDisabled = $markText; Unrelated = 'x' }))
    $s = & $byName $result
    Assert-That ((($priorNames -join ',') -ceq 'PawnioDisabled') -and ($result.steps.Count -eq 1) -and $s['prior-PawnioDisabled'].ok) ('one passed step per known mark: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That (([string]$s['prior-PawnioDisabled'].detail).Contains('pawnio-reenable') -and ([string]$s['prior-PawnioDisabled'].detail).Contains($markText)) ('the prior step names the mark text and pawnio-reenable: ' + $s['prior-PawnioDisabled'].detail)
    Assert-That ([string]$result.priorMarks['PawnioDisabled'] -ceq $markText) 'the prior mark text is recorded'
    $result = Initialize-PerfyResult -Name 'prior'
    Assert-That ((@(Add-PerfyPriorMarkStep -Result $result -Marks $null).Count -eq 0) -and ($result.steps.Count -eq 0) -and ($result.priorMarks.Count -eq 0)) 'no mark before the step adds no step'
    $result = Initialize-PerfyResult -Name 'prior'
    $null = Add-PerfyPriorMarkStep -Result $result -Marks ([ordered]@{ RmsdkDisabled = ''; PawnioDisabled = $markText })
    Assert-That ((@($result.steps | ForEach-Object { $_.name }) -join ',') -ceq 'prior-RmsdkDisabled,prior-PawnioDisabled') ('both marks get a step: ' + ($result.steps | ConvertTo-Json -Compress))
    $j = Get-PerfyPriorMarkHelperJudgement -Evidence $pawnioRun -Mark PawnioDisabled -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDir', 'PawnioDisabled')
    Assert-That (($null -ne $j) -and [bool]$j.ok -and ([string]$j.detail).Contains('recorded, not judged') -and ([string]$j.detail).Contains('pawnio: Disabled')) ('a helper held off by a prior mark is recorded: ' + ($j | ConvertTo-Json -Compress))
    $j = Get-PerfyPriorMarkHelperJudgement -Evidence $pw -Mark PawnioDisabled -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDisabled')
    Assert-That (($null -ne $j) -and -not [bool]$j.ok) ('a helper that started although its mark held fails: ' + ($j | ConvertTo-Json -Compress))
    Assert-That ($null -eq (Get-PerfyPriorMarkHelperJudgement -Evidence $pawnioRun -Mark PawnioDisabled -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDir'))) 'a mark cleared during the step leaves the helper to the usual judgement'
    Assert-That ($null -eq (Get-PerfyPriorMarkHelperJudgement -Evidence $pawnioRun -Mark PawnioDisabled -PriorMarks @() -AfterValues @('PawnioDisabled'))) 'a mark set during the step is judged as usual (a failure)'
    Assert-That ($null -eq (Get-PerfyPriorMarkHelperJudgement -Evidence $stopped -Mark RmsdkDisabled -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDisabled'))) 'another source''s mark does not apply'
    $usual = @(Get-PerfyHelperRunningProblem -Evidence $pawnioRun -Driver $pawnioUp)
    Assert-That ($usual.Count -eq 1) ('without the prior mark the same evidence fails pawnio-helper-running: ' + ($usual -join '; '))
    # ADM-SR-02: a listed helper of a source whose mark held before and after fails its helper step, Running event or not.
    $result = Initialize-PerfyResult -Name 'marked'
    Add-PerfyStep -Result $result -Name 'pawnio-helper-running' -Ok $true -Detail 'recorded, not judged: PawnioDisabled was set before the upgrade and is still set'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @() -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }, [pscustomobject]@{ id = 502; role = 'PawnioHelper' }) } -Mitigation $judgePawnio -PollMilliseconds 10
    $found = @(Add-PerfyMarkedHelperProblem -Result $result -Roles @($result['helperRoles']) -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDir', 'PawnioDisabled'))
    $s = & $byName $result
    Assert-That (($found.Count -eq 1) -and (-not $s['pawnio-helper-running'].ok) -and ([string]$s['pawnio-helper-running'].detail).Contains('PawnioHelper process of the broker is listed although PawnioDisabled')) ('a listed PawnIO helper under its prior mark fails pawnio-helper-running: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    Assert-That (-not $s.Contains('helper-running')) 'the rmsdk helper without its mark is not judged here'
    $result = Initialize-PerfyResult -Name 'marked'
    $null = Add-PerfyMarkedHelperProblem -Result $result -Roles @('Helper') -PriorMarks @('RmsdkDisabled') -AfterValues @('RmsdkDisabled')
    $s = & $byName $result
    Assert-That ($s.Contains('helper-running') -and -not $s['helper-running'].ok) ('a listed rmsdk helper under its prior mark adds a failed helper-running: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    $result = Initialize-PerfyResult -Name 'marked'
    Assert-That (@(Add-PerfyMarkedHelperProblem -Result $result -Roles @('PawnioHelper') -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDir')).Count -eq 0) 'a mark cleared during the step leaves the listed helper to its usual judgement'
    Assert-That (@(Add-PerfyMarkedHelperProblem -Result $result -Roles @('PawnioHelper') -PriorMarks @() -AfterValues @('PawnioDisabled')).Count -eq 0) 'a mark set during the step is machine-state''s failure, not this one'
    Assert-That (@(Add-PerfyMarkedHelperProblem -Result $result -Roles @('Helper') -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDisabled')).Count -eq 0) 'another source''s mark does not fail a listed helper'
    Assert-That ($result.steps.Count -eq 0) 'no problem, no step'
    # The listing records the role of a helper whose mitigations could not be read.
    $result = Initialize-PerfyResult -Name 'marked'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @() -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 502; role = 'PawnioHelper' }) } -Mitigation { param($Id) throw ('unreadable ' + $Id) } -PollMilliseconds 10
    Assert-That ((@($result['helperRoles']) -join ',') -ceq 'PawnioHelper') ('an unreadable helper''s role is still listed: ' + (@($result['helperRoles']) -join ','))
    # ADM-SR-08: under a prior mark the helpers are listed once more at the end; a late PawnIO helper fails its step.
    $result = Initialize-PerfyResult -Name 'marked'
    Add-PerfyStep -Result $result -Name 'pawnio-helper-running' -Ok $true -Detail 'recorded, not judged'
    Add-PerfyLateMarkedHelperProblem -Result $result -BrokerId 4000 -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDisabled') -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 503; role = 'PawnioHelper' }) }
    $s = & $byName $result
    Assert-That ((-not $s['pawnio-helper-running'].ok) -and ((@($result['helperRolesEnd']) -join ',') -ceq 'PawnioHelper')) ('a late PawnIO helper under its prior mark fails pawnio-helper-running: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    $result = Initialize-PerfyResult -Name 'marked'
    Add-PerfyLateMarkedHelperProblem -Result $result -BrokerId 4000 -PriorMarks @() -AfterValues @('PawnioDisabled') -List { param($Id) throw ('listed for ' + $Id) }
    Assert-That (($result.steps.Count -eq 0) -and -not $result.Contains('helperRolesEnd')) 'without a prior mark nothing is listed again'
    $result = Initialize-PerfyResult -Name 'marked'
    Add-PerfyLateMarkedHelperProblem -Result $result -BrokerId 4000 -PriorMarks @('PawnioDisabled') -AfterValues @('PawnioDisabled') -List { param($Id) throw ('listed for ' + $Id) }
    $s = & $byName $result
    Assert-That ($s.Contains('helper-list-end') -and -not $s['helper-list-end'].ok) ('a listing that fails is a failed step: ' + ($s | ConvertTo-Json -Compress -Depth 3))    # --- ADM-SR-01: a safety stop the running broker holds only in memory stops the upgrade before anything runs ----
    $unwrittenEvent = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:00:00Z'; text = 'pawnio: the disabled state could not be persisted (Access is denied. (os error 5)); it holds until the broker restarts, and the broker writes HKLM\SOFTWARE\Perfy PawnioDisabled again at every recheck. UnexpectedSideEffect: 1 side effect(s): service X changed type' }
    $stopEvent = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:05:00Z'; text = 'pawnio: the disabled state could not be persisted at the broker''s stop either; the held stop ends with this broker process. UnexpectedSideEffect: 1 side effect(s): service X changed type' }
    $recordedEvent = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:01:00Z'; text = 'pawnio: PawnIO changed the service configuration; the helper was stopped and the source disabled until an administrator deletes HKLM\SOFTWARE\Perfy PawnioDisabled. UnexpectedSideEffect: 1 side effect(s): service X changed type' }
    $otherError = [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T08:02:00Z'; text = 'rmsdk: the helper crashed (exit 3)' }
    $marked = [ordered]@{ PawnioDisabled = 'UnexpectedSideEffect: 1 side effect(s): service X changed type' }
    $hold = @(Get-PerfyUnwrittenHoldProblem -Events @($unwrittenEvent))
    Assert-That (($hold.Count -eq 1) -and $hold[0].Contains('pawnio safety stop in memory') -and $hold[0].Contains('2026-11-03T08:00:00Z') -and $hold[0].Contains('stays failed until the broker restarts')) ('an unwritten hold is a problem that names how it ends: ' + ($hold -join '; '))
    # ADM-SR-07: only the admin-only key says that the stop is recorded; a forged newer "recorded" event clears nothing.
    $forged = @(Get-PerfyUnwrittenHoldProblem -Events @($recordedEvent, $otherError, $unwrittenEvent))
    Assert-That ($forged.Count -eq 1) ('a newer "recorded" event without the mark in the key is still a hold: ' + ($forged -join '; '))
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($recordedEvent, $unwrittenEvent) -Marks $marked).Count -eq 0) 'the mark present in the key ends the problem'
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($unwrittenEvent) -Marks ([ordered]@{ RmsdkDisabled = 'x' })).Count -eq 1) 'another source''s mark does not end the problem'
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($stopEvent)).Count -eq 1) 'a failed write at the broker''s stop is a problem'
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($otherError, $recordedEvent)).Count -eq 0) 'other broker errors, and a recorded stop alone, are no hold'
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @()).Count -eq 0) 'no event, no hold'
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($unwrittenEvent) -Source rmsdk).Count -eq 0) 'a pawnio hold is not judged for rmsdk alone'
    # ADM-SR-07: a read that reaches the cap may have lost the broker's own event behind forged ones: a hold.
    $flood = @(1..200 | ForEach-Object { [ordered]@{ id = 3; level = 'Error'; timeUtc = '2026-11-03T09:00:00Z'; text = 'rmsdk: forged ' + $_ } })
    $capped = @(Get-PerfyUnwrittenHoldProblem -Events $flood -Marks $marked -Source pawnio)
    Assert-That (($capped.Count -eq 1) -and $capped[0].Contains('cap of 200')) ('200 events are a hold, whatever their text and the marks: ' + ($capped -join '; '))
    Assert-That (@(Get-PerfyUnwrittenHoldProblem -Events @($flood | Select-Object -First 199) -Marks $marked).Count -eq 0) '199 events without an unwritten one are no hold'
    Assert-Throw { Assert-PerfyNoUnwrittenHold -Events @($unwrittenEvent) } 'the assertion throws on an unwritten hold'
    Assert-Throw { Assert-PerfyNoUnwrittenHold -Events @($recordedEvent, $unwrittenEvent) } 'the assertion throws on a forged recorded event'
    Assert-PerfyNoUnwrittenHold -Events @($recordedEvent, $unwrittenEvent) -Marks $marked
    $liveHold = @(Get-PerfyBrokerHoldEvent)
    Assert-That (@($liveHold | Where-Object { [int]$_['id'] -ne 3 }).Count -eq 0) 'the live hold read returns broker error events only'
    # The helper appears after two listings: the check waits for it and judges it.
    $calls = @{ n = 0 }
    $late = { param($Id) $null = $Id; $calls.n++; if ($calls.n -lt 3) { @() } else { @([pscustomobject]@{ id = 501; role = 'Helper' }) } }
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @('Helper') -Seconds 10 -List $late -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    Assert-That ($s.Contains('helper-mitigations-501') -and $s['helper-mitigations-501'].ok -and ($calls.n -eq 3) -and -not $result.Contains('helperNote')) ('a helper that appears late is judged: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    # The helper never appears: the role fails at the bound instead of passing on a note.
    $result = Initialize-PerfyResult -Name 'helpers'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @('Helper', 'PawnioHelper') -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }) } -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    Assert-That ($s['helper-mitigations-501'].ok -and $s.Contains('helper-mitigations-PawnioHelper') -and (-not $s['helper-mitigations-PawnioHelper'].ok) -and $s['helper-mitigations-PawnioHelper'].detail.Contains('mitigations were not judged') -and ($sw.Elapsed.TotalSeconds -lt 10)) ('a helper Running in the events but never listed fails: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    # Both roles listed, each judged against its own set; an unknown role fails.
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @('Helper', 'PawnioHelper') -Seconds 1 -List { param($Id) $null = $Id; @([pscustomobject]@{ id = 501; role = 'Helper' }, [pscustomobject]@{ id = 502; role = 'PawnioHelper' }, [pscustomobject]@{ id = 503; role = '' }) } -Mitigation $judgePawnio -PollMilliseconds 10
    $s = & $byName $result
    Assert-That ($s['helper-mitigations-501'].ok -and $s['helper-mitigations-502'].ok -and (-not $s['helper-mitigations-503'].ok) -and -not $s.Contains('helper-mitigations-PawnioHelper')) ('each listed helper is judged by its role: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    # No helper expected and none listed: a note, no failure, no wait.
    $result = Initialize-PerfyResult -Name 'helpers'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 4000 -ExpectedRoles @() -Seconds 10 -List { param($Id) $null = $Id; @() } -Mitigation $judge -PollMilliseconds 10
    Assert-That (($result.steps.Count -eq 0) -and $result.Contains('helperNote') -and ($sw.Elapsed.TotalSeconds -lt 5)) ('no helper expected passes at once with a note: ' + ($result | ConvertTo-Json -Compress -Depth 3))
    # R25-F06: the broker read again at the end must still run as the same process.
    $brokerUp = { param($procId) [ordered]@{ exists = $true; state = 'Running'; exitCode = 0; serviceExitCode = 0; startName = 'LocalSystem'; processId = $procId } }
    Assert-That (@(Get-PerfyBrokerEndProblem -First (& $brokerUp 3000) -Last (& $brokerUp 3000)).Count -eq 0) 'a broker still running as the same process passes'
    Assert-That ((@(Get-PerfyBrokerEndProblem -First (& $brokerUp 3000) -Last (& $brokerUp 3100)) -join '; ').Contains('changed from PID 3000 to 3100')) 'a restarted broker fails'
    $down = & $brokerUp 0
    $down.state = 'Stopped'
    Assert-That ((@(Get-PerfyBrokerEndProblem -First (& $brokerUp 3000) -Last $down) -join '; ').Contains('is Stopped at the end of the checks')) 'a stopped broker fails'
    Assert-That ((@(Get-PerfyBrokerEndProblem -First (& $brokerUp 3000) -Last ([ordered]@{ exists = $false })) -join '; ').Contains('does not exist')) 'a removed broker fails'
    # No broker process: an expected helper fails without a listing.
    $result = Initialize-PerfyResult -Name 'helpers'
    Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 0 -ExpectedRoles @('Helper') -Seconds 1 -List { param($Id) throw ('listed for ' + $Id) } -Mitigation $judge -PollMilliseconds 10
    $s = & $byName $result
    Assert-That ($s.Contains('helper-mitigations-Helper') -and -not $s['helper-mitigations-Helper'].ok) ('no broker process fails an expected helper: ' + ($s | ConvertTo-Json -Compress -Depth 3))

    # --- the collector's connection to the broker pipe: instance counts ---------------------------------------------
    $name = 'perfy-test-' + $id
    Assert-That ((Get-PerfyPipeInstanceCount -Name $name) -eq 0) 'a missing pipe has no instance'
    $first = New-Object System.IO.Pipes.NamedPipeServerStream($name, [System.IO.Pipes.PipeDirection]::InOut, 4)
    $null = $pipes.Add($first)
    Assert-That ((Get-PerfyPipeInstanceCount -Name $name) -eq 1) 'one listening instance'
    $w = Wait-PerfyBrokerClient -Name $name -TimeoutSeconds 0
    Assert-That (-not $w.connected -and $w.instances -eq 1) 'a listening instance alone is no client'
    $second = New-Object System.IO.Pipes.NamedPipeServerStream($name, [System.IO.Pipes.PipeDirection]::InOut, 4)
    $null = $pipes.Add($second)
    $w = Wait-PerfyBrokerClient -Name $name -TimeoutSeconds 0
    Assert-That ($w.connected -and $w.instances -eq 2) 'a second instance (created when a client connects) counts as connected'

    # --- SG3B-F11: a broker pipe name held while no broker runs stops the upgrade before msiexec -------------------
    $noBroker = 'perfytest' + $id.Substring(0, 8)
    $found = Get-PerfyBrokerPipeProblem -Name $name -BrokerService $noBroker
    Assert-That ($found.Contains('already exists (2 instance(s))') -and $found.Contains($noBroker)) ('a held name without a running broker is refused: ' + $found)
    Assert-That ((Get-PerfyBrokerPipeProblem -Name $name -BrokerService 'EventLog') -eq '') 'a name held while the broker service runs is its own'
    Assert-That ((Get-PerfyBrokerPipeProblem -Name ('perfy-test-free-' + $id) -BrokerService $noBroker) -eq '') 'a free name passes'

    # --- MSI-T4 on the pre- and post-state ---------------------------------------------------------------------------
    $member = { param($m) [ordered]@{ member = $m; detail = '' } }
    $before = [ordered]@{
        products    = [string[]]@($installedCode)
        perfyKey    = [ordered]@{ reader = $reader }
        memberships = [ordered]@{ 'S-1-5-32-544' = (& $member $false); 'S-1-5-32-558' = (& $member $true); 'S-1-5-32-559' = (& $member $true) }
        dataFiles   = [string[]]@('perfy.db', 'perfy.db-wal')
    }
    $after = Copy-Map $before
    $after.products = [string[]]@($packageCode)
    $after.dataFiles = [string[]]@('perfy.db', 'perfy.db-shm', 'perfy.db-wal')
    Assert-That (@(Get-PerfyUpgradeProblem -Before $before -After $after -NewProductCode $packageCode).Count -eq 0) 'the designed upgrade passes'
    $cases = @(
        @('products', [string[]]@($installedCode, $packageCode), 'products after'),
        @('perfyKey', [ordered]@{ reader = 'S-1-5-21-9-9-9-1001' }, 'ReaderSid changed'),
        @('memberships', [ordered]@{ 'S-1-5-32-558' = (& $member $true); 'S-1-5-32-559' = (& $member $false) }, 'S-1-5-32-559'),
        @('dataFiles', [string[]]@('perfy.db-wal'), 'perfy.db is gone'))
    foreach ($case in $cases) {
        $x = Copy-Map $after
        $x[$case[0]] = $case[1]
        $found = (Get-PerfyUpgradeProblem -Before $before -After $x -NewProductCode $packageCode) -join '; '
        Assert-That ($found.Contains($case[2])) ('upgrade deviation reported: ' + $case[0] + ': ' + $found)
    }
    # FZ-6 (0.1.299): the first v1 service renames perfy.v0.db and its log files to perfy.db at start.
    $v0 = Copy-Map $before
    $v0.dataFiles = [string[]]@('perfy.v0.db', 'perfy.v0.db-shm', 'perfy.v0.db-wal')
    Assert-That (@(Get-PerfyUpgradeProblem -Before $v0 -After $after -NewProductCode $packageCode).Count -eq 0) 'the v0 store renamed to perfy.db passes'
    $lost = Copy-Map $after
    $lost.dataFiles = [string[]]@('perfy.db-wal')
    Assert-That (((Get-PerfyUpgradeProblem -Before $v0 -After $lost -NewProductCode $packageCode) -join ';').Contains('perfy.v0.db is gone')) 'a v0 store without perfy.db after the upgrade is gone'
    # N2 review L1: with perfy.db already there before, no rename happens, so a lost perfy.v0.db is reported.
    $both = Copy-Map $before
    $both.dataFiles = [string[]]@('perfy.db', 'perfy.v0.db')
    Assert-That (((Get-PerfyUpgradeProblem -Before $both -After $after -NewProductCode $packageCode) -join ';').Contains('perfy.v0.db is gone')) 'a perfy.v0.db lost next to an existing perfy.db is gone'
    # N2 review L2: only the files the rename moves are accepted, not other names with the same prefix.
    $bak = Copy-Map $before
    $bak.dataFiles = [string[]]@('perfy.v0.db', 'perfy.v0.db.bak')
    Assert-That (((Get-PerfyUpgradeProblem -Before $bak -After $after -NewProductCode $packageCode) -join ';').Contains('perfy.v0.db.bak is gone')) 'a lost file with the v0 prefix is gone'
    $same = Copy-Map $before
    $same.products = [string[]]@($packageCode)
    Assert-That (((Get-PerfyUpgradeProblem -Before $same -After $after -NewProductCode $packageCode) -join ';').Contains('not a major upgrade')) 'the same ProductCode is not an upgrade'

    # --- the verbose log: the right actions ran, the old product's unconfigure did not ------------------------------
    $logLines = @(
        'MSI (s) (A0:B4) [12:00:01:001]: Doing action: PerfyConfigure',
        'MSI (s) (A0:B4) [12:00:01:002]: Doing action: PerfyFrameTimingOn',
        'MSI (s) (A0:B4) [12:00:01:003]: Doing action: PerfyBrokerOn',
        'MSI (s) (A0:B4) [12:00:01:004]: Doing action: PerfyCommit',
        'MSI (s) (A0:C8) [12:00:00:500]: Skipping action: PerfyUnconfigureRollback (condition is false)',
        'MSI (s) (A0:C8) [12:00:00:501]: Skipping action: PerfyUnconfigure (condition is false)',
        'MSI (s) (A0:C8) [12:00:00:502]: Skipping action: PerfyPurge (condition is false)')
    $text = ($logLines -join "`r`n") + "`r`n"
    $found = @(Get-PerfyMsiLogProblem -Text $text)
    Assert-That ($found.Count -eq 0) ('the designed upgrade log passes: ' + ($found -join '; '))
    $bad = $text + "MSI (s) (A0:C8) [12:00:00:600]: Doing action: PerfyUnconfigure`r`n"
    Assert-That (((Get-PerfyMsiLogProblem -Text $bad) -join ';').Contains('PerfyUnconfigure ran')) 'an unconfigure in an upgrade is reported'
    $bad = $text.Replace('Doing action: PerfyBrokerOn', 'Skipping action: PerfyBrokerOn (condition is false)')
    Assert-That (((Get-PerfyMsiLogProblem -Text $bad) -join ';').Contains('PerfyBrokerOn did not run')) 'a broker action that did not run is reported'
    Assert-That (((Get-PerfyMsiLogProblem -Text 'Doing action: PerfyBrokerOnRollback') -join ';').Contains('PerfyBrokerOn did not run')) 'a longer action name does not count'
    Assert-That (@(Get-PerfyMsiLogProblem -Text '').Count -eq 7) 'an empty log reports every action'

    # --- the installed state with the Broker feature (SG3b-07, SG3b-10) ---------------------------------------------
    $state = [ordered]@{
        services          = [string[]]@('Perfy', 'PerfyBroker')
        memberships       = [ordered]@{ 'S-1-5-32-544' = (& $member $false); 'S-1-5-32-558' = (& $member $true); 'S-1-5-32-559' = (& $member $true) }
        perfyKey          = [ordered]@{ values = [string[]]@('FrameTiming', 'ReaderSid', 'RmsdkDir', 'StartMenuShortcut'); subkeys = [string[]]@(); reader = $reader; rmsdkDir = $sdk; dacl = (ConvertTo-PerfyCanonicalDacl -Sddl (& (Get-Module PerfyAdmin) { $script:PerfyKeyDacl })) }
        runValue          = '"C:\Program Files\Perfy\perfy-agent.exe" --supervise'
        eventSource       = [ordered]@{ messageFile = '%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll'; types = 7 }
        brokerEventSource = [ordered]@{ messageFile = '%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll'; types = 7 }
        products          = [string[]]@($packageCode)
    }
    $p = @(Get-PerfyInstalledStateProblem -State $state -ReaderSid $reader -Features @('FrameTiming', 'Broker'))
    Assert-That ($p.Count -eq 0) ('the designed broker install passes: ' + ($p -join '; '))
    $x = Copy-Map $state
    $x.perfyKey = Copy-Map $state.perfyKey
    $x.perfyKey.values = [string[]]@('ReaderSid', 'RmsdkDir', 'RmsdkDisabled')
    Assert-That (((Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker')) -join ';').Contains('RmsdkDisabled')) 'an SDK side effect is reported'
    $x.perfyKey.values = [string[]]@('ReaderSid', 'RmsdkDir')
    $x.perfyKey.rmsdkDir = 'C:\SDK\bin'
    Assert-That (((Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker')) -join ';').Contains('RmsdkDir is C:\SDK\bin')) 'another SDK folder is reported'
    $x = Copy-Map $state
    $x.perfyKey = Copy-Map $state.perfyKey
    $x.perfyKey.pawnioDir = $pawnio
    $x.perfyKey.values = [string[]]@('FrameTiming', 'PawnioDir', 'ReaderSid', 'RmsdkDir', 'StartMenuShortcut')
    $p = @(Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio)
    Assert-That ($p.Count -eq 0) ('the designed broker install with PawnIO passes: ' + ($p -join '; '))
    $found = (Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker')) -join ';'
    Assert-That ($found.Contains('PawnioDir is ' + $pawnio + ', not absent')) ('a PawnioDir the step did not set is reported: ' + $found)
    $found = (Get-PerfyInstalledStateProblem -State $state -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio) -join ';'
    Assert-That ($found.Contains('PawnioDir is absent, not ' + $pawnio)) ('a missing PawnioDir is reported: ' + $found)
    $x.perfyKey.values = [string[]]@('PawnioDir', 'PawnioDisabled', 'ReaderSid', 'RmsdkDir')
    Assert-That (((Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio) -join ';').Contains('PawnioDisabled is set')) 'a PawnIO side effect is reported'
    # UPGRADE-PRIOR-OFF (BC-2860): a mark set before the step is its prior-<mark> step, not a machine-state problem.
    $p = @(Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio -PriorMarks @('PawnioDisabled'))
    Assert-That ($p.Count -eq 0) ('a PawnioDisabled set before the step is not a machine-state problem: ' + ($p -join '; '))
    $x.perfyKey.values = [string[]]@('PawnioDir', 'PawnioDisabled', 'ReaderSid', 'RmsdkDir', 'RmsdkDisabled')
    $found = (Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio -PriorMarks @('PawnioDisabled')) -join ';'
    Assert-That ($found.Contains('RmsdkDisabled is set') -and -not $found.Contains('PawnioDisabled')) ('a mark set during the step is still reported beside a prior one: ' + $found)
    Assert-That (@(Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir $pawnio -PriorMarks @('RmsdkDisabled', 'PawnioDisabled')).Count -eq 0) 'both prior marks are prior states'
    $x = Copy-Map $state
    $x.brokerEventSource = [ordered]@{ messageFile = 'C:\Program Files\Perfy\perfy-collector.exe'; types = 7 }
    Assert-That (((Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming', 'Broker')) -join ';').Contains('PerfyBroker event source')) 'a wrong broker message file is reported'
    $x = Copy-Map $state
    $x.services = [string[]]@('Perfy')
    $found = (Get-PerfyInstalledStateProblem -State $x -ReaderSid $reader -Features @('FrameTiming')) -join ';'
    Assert-That ($found.Contains('without the Broker feature')) ('a broker event source without the feature is reported: ' + $found)
    $live = Get-PerfyMachineState
    Assert-That ($live.Contains('brokerEventSource') -and ($live.dataFiles -is [string[]])) 'the live machine state has the broker and data entries'
    Assert-That (($null -eq $live.perfyKey) -or ($live.perfyKey.Contains('pawnioDir'))) 'the live machine state reads PawnioDir'

    # --- the SDK folder precondition ---------------------------------------------------------------------------------
    $fake = Join-Path $work 'sdk\bin'
    $null = New-Item -ItemType Directory -Path $fake
    [System.IO.File]::WriteAllText((Join-Path $fake 'Device.dll'), 'x')
    Assert-That (-not (Test-PerfyRmsdkFolder -Folder $fake)) 'a folder without Platform.dll is refused'
    [System.IO.File]::WriteAllText((Join-Path $fake 'Platform.dll'), 'x')
    Assert-That (Test-PerfyRmsdkFolder -Folder $fake) 'a folder with both DLLs passes'
    Assert-That (@(Get-PerfyBrokerEvent -Since ([DateTime]::Now.AddMinutes(1))).Count -eq 0) 'no broker event comes from the future'

    # --- the broker's evidence events (SG3B-F05, Q4 option B) -------------------------------------------------------
    # BC-72: the pipe name, the event ids and the event texts read here are the broker's own definitions.
    $wire = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-wire\src\broker.rs'))
    Assert-That ($wire.Contains('pub const PIPE_NAME: &str = "' + (& (Get-Module PerfyAdmin) { $script:PerfyBrokerPipe }) + '";')) 'the module broker pipe name is perfy-wire PIPE_NAME'
    $notice = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\notice.rs'))
    Assert-That ($notice.Contains('pub const STATE: u32 = 1;') -and $notice.Contains('pub const CLIENT: u32 = 2;')) 'event ids 1 and 2 are the broker notice ids'
    $supervisor = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\supervisor.rs'))
    # M9.6: the supervisor writes "<source>: Running ..." for each helper source; the rmsdk source's name is "rmsdk".
    Assert-That ($supervisor.Contains('"{}: Running after a passed side-effect check ({}){}"') -and $wire.Contains('Source::Rmsdk => "rmsdk",')) 'the Running text is the supervisor text'
    $server = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\server.rs'))
    Assert-That ($server.Contains('"broker: client admitted (protocol {PROTO_VERSION}, build {})"')) 'the admission text is the server text'
    $helper = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\rmsdk_helper.rs'))
    Assert-That ($helper.Contains('format!("modules={modules}; privileges={privileges}")')) 'the evidence text is the helper text'
    # Item 292 (follow-up review L-2): the state of the records of zeros is the broker's prefix and the helper's ZEROS.
    $transientPrefix = 'rmsdk: Unavailable (Transient): '
    $zerosState = & (Get-Module PerfyAdmin) { $script:PerfyZerosState }
    Assert-That ($zerosState.StartsWith($transientPrefix, [System.StringComparison]::Ordinal) -and $helper.Contains('pub const ZEROS: &str = "' + $zerosState.Substring($transientPrefix.Length) + '";')) ('the state of the records of zeros is the helper''s ZEROS: ' + $zerosState)
    # Item 301: so are the end of a run of records out of range (OUT_OF_RANGE) and the start of every refusal (NOT_READINGS).
    foreach ($tie in @(@('PerfyOutOfRangeState', 'OUT_OF_RANGE'), @('PerfyNotReadingsState', 'NOT_READINGS'))) {
        $text = & (Get-Module PerfyAdmin) ([scriptblock]::Create('$script:' + $tie[0]))
        Assert-That ($text.StartsWith($transientPrefix, [System.StringComparison]::Ordinal) -and $helper.Contains('pub const ' + $tie[1] + ': &str = "' + $text.Substring($transientPrefix.Length) + '";')) ('the state ' + $tie[0] + ' is the helper''s ' + $tie[1] + ': ' + $text)
    }
    $ev = { param($i, $t) [ordered]@{ id = $i; level = 'Information'; timeUtc = '2026-10-04T12:00:00Z'; text = $t } }
    $running = & $ev 1 'rmsdk: Running after a passed side-effect check (modules=87; privileges=SeChangeNotifyPrivilege)'
    $admitted = & $ev 2 'broker: client admitted (protocol 1, build 0.1.0)'
    $unavailable = & $ev 1 'rmsdk: Unavailable (DriverNotRunning): the driver service is not running (state 1)'
    $driverOn = [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' }
    $driverOff = [ordered]@{ exists = $true; state = 'Stopped'; startMode = 'Manual' }
    $e = Get-PerfyRmsdkEvidence -Events @($admitted, $running)
    Assert-That ($e.running -and $e.admitted -and ($e.modules -eq 87) -and ($e.privileges -ceq 'SeChangeNotifyPrivilege') -and $e.state.StartsWith('rmsdk: Running')) ('the evidence of a verified start: ' + ($e | ConvertTo-Json -Compress))
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $e -Driver $driverOn).Count -eq 0) 'a verified start with SeChangeNotifyPrivilege only passes'
    $e = Get-PerfyRmsdkEvidence -Events @($unavailable, $admitted)
    $found = (Get-PerfyHelperRunningProblem -Evidence $e -Driver $driverOn) -join '; '
    Assert-That ($found.Contains('never reached Running') -and $found.Contains('DriverNotRunning')) ('no Running while the driver runs fails with the last state: ' + $found)
    Assert-That (((Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @()) -Driver $driverOn) -join ';').Contains('no rmsdk event')) 'no event at all while the driver runs fails'
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $e -Driver $driverOff).Count -eq 0) 'a stopped driver is recorded, not failed'
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $e -Driver $null).Count -eq 0) 'an unread driver state is not a helper failure'
    Assert-That ($e.state.StartsWith('rmsdk: Unavailable (DriverNotRunning)') -and -not $e.running) 'the newest state event is the recorded state'
    $more = & $ev 1 'rmsdk: Running after a passed side-effect check (modules=87; privileges=SeChangeNotifyPrivilege,SeDebugPrivilege)'
    $found = (Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($more)) -Driver $driverOn) -join '; '
    Assert-That ($found.Contains('SeDebugPrivilege')) ('an extra helper privilege fails: ' + $found)
    # SG5-F10: a later Unavailable or Disabled state is not hidden by the verified start (events newest first); a
    # recovered helper whose newest state is Running again passes; the event budget note is accepted.
    $later = & $ev 1 'rmsdk: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): x'
    $found = (Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($later, $admitted, $running)) -Driver $driverOn) -join '; '
    Assert-That ($found.Contains('newest rmsdk state after the verified start is not Running: rmsdk: Disabled')) ('a Disabled state after the verified start fails: ' + $found)
    $recovered = & $ev 1 'rmsdk: Running'
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($recovered, $later, $running)) -Driver $driverOn).Count -eq 0) 'a helper running again after a failure passes'
    $budgeted = & $ev 1 'rmsdk: Running after a passed side-effect check (modules=87; privileges=SeChangeNotifyPrivilege) (2 earlier state events left out)'
    Assert-That ((Get-PerfyRmsdkEvidence -Events @($budgeted)).running) 'the event budget note after a verified start is accepted'
    # BC-2512 (DEC-154): foreign changes named after a verified start are accepted, privileges still read.
    $foreign = & $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege); foreign changes ignored: service VendorFake disappeared; service key VendorFake disappeared'
    $fe = Get-PerfyRmsdkEvidence -Events @($foreign) -Source pawnio
    Assert-That ($fe.running -and ($fe.modules -eq 24) -and ($fe.privileges -ceq 'SeChangeNotifyPrivilege')) ('foreign changes after a verified start are accepted: ' + ($fe | ConvertTo-Json -Compress))
    $foreignBudgeted = & $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege); foreign changes ignored: service VendorFake disappeared (2 earlier state events left out)'
    Assert-That ((Get-PerfyRmsdkEvidence -Events @($foreignBudgeted) -Source pawnio).running) 'foreign changes and the budget note after a verified start are accepted'
    # SG5-F11: the two sources' events interleave; each evidence reads its own source's events only, and the
    # PawnIO helper must reach Running while the PawnIO driver runs.
    $pawnioRunning = & $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)'
    $mixed = @($pawnioRunning, $admitted, $running)
    $r = Get-PerfyRmsdkEvidence -Events $mixed
    Assert-That ($r.running -and $r.state.StartsWith('rmsdk: Running') -and (@(Get-PerfyHelperRunningProblem -Evidence $r -Driver $driverOn).Count -eq 0)) ('the rmsdk evidence ignores a newer pawnio event: ' + ($r | ConvertTo-Json -Compress))
    $p = Get-PerfyRmsdkEvidence -Events $mixed -Source pawnio
    Assert-That ($p.running -and ($p.modules -eq 24) -and $p.admitted -and (@(Get-PerfyHelperRunningProblem -Evidence $p -Driver $driverOn).Count -eq 0)) ('the pawnio evidence of a verified start: ' + ($p | ConvertTo-Json -Compress))
    $found = (Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($admitted, $running) -Source pawnio) -Driver $driverOn) -join '; '
    Assert-That ($found.Contains('the pawnio helper never reached Running') -and $found.Contains('no pawnio event')) ('no PawnIO start while its driver runs fails: ' + $found)
    $pawnioDisabled = & $ev 1 'pawnio: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): x'
    $found = (Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($pawnioDisabled, $running, $pawnioRunning) -Source pawnio) -Driver $driverOn) -join '; '
    Assert-That ($found.Contains('newest pawnio state after the verified start is not Running')) ('a later PawnIO Disabled fails: ' + $found)
    $plain = & $ev 1 'rmsdk: Running'
    Assert-That (-not (Get-PerfyRmsdkEvidence -Events @($plain)).running) 'a Running without the side-effect check text is no evidence'
    $fake = & $ev 3 'rmsdk: Running after a passed side-effect check (modules=1; privileges=SeChangeNotifyPrivilege)'
    Assert-That (-not (Get-PerfyRmsdkEvidence -Events @($fake)).running) 'only event 1 counts'
    Assert-That (-not (Get-PerfyRmsdkEvidence -Events @((& $ev 1 'broker: client admitted (protocol 1, build 0.1.0)'))).admitted) 'only event 2 is an admission'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now.AddMinutes(1)) -TimeoutSeconds 0
    Assert-That ((-not $w.evidence.running) -and ($w.events.Count -eq 0) -and ($sw.ElapsedMilliseconds -lt 30000)) 'no evidence from the future, no wait with a zero timeout'

    # BC-350: a transient Unavailable (Contended) newest state is waited out (bounded), any other state is not.
    $cAdmitted = & $ev 2 'broker: client admitted (protocol 1, build 0.1.0)'
    $cRunning = & $ev 1 'rmsdk: Running after a passed side-effect check (modules=87; privileges=SeChangeNotifyPrivilege)'
    $cContended = & $ev 1 'rmsdk: Unavailable (Contended): 1 skipped, Global\Access_PCI held for the whole wait'
    $cOther = & $ev 1 'rmsdk: Unavailable (DriverNotRunning): the driver is not running'
    $cBack = & $ev 1 'rmsdk: Running'
    $cDriverOn = [ordered]@{ exists = $true; state = 'Running' }
    $script:cPolls = 0
    # -ConfirmMilliseconds 0 here and in the polls counted below: these test the bound of a transient state; the
    # confirmation of a Running state has its own tests (integration follow-up review SR-01).
    $recoverRead = { param($Since) $null = $Since; $script:cPolls++; if ($script:cPolls -lt 4) { @($cContended, $cAdmitted, $cRunning) } else { @($cBack, $cContended, $cAdmitted, $cRunning) } }
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read $recoverRead -PollMilliseconds 20 -ContendedSeconds 3 -ConfirmMilliseconds 0
    Assert-That (($script:cPolls -eq 4) -and (@(Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn).Count -eq 0) -and (@($w.contendedSeen) -contains 'rmsdk')) ('Contended then Running within the bound passes: polls ' + $script:cPolls + ', ' + (@(Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn) -join '; '))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { param($Since) $null = $Since; @($cContended, $cAdmitted, $cRunning) } -PollMilliseconds 50 -ContendedSeconds 1
    $found = (Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn) -join '; '
    # HELPER-OUTSIDE: a persisting Contended state after the bound is recorded, not failed.
    Assert-That (($found -eq '') -and ($sw.Elapsed.TotalSeconds -ge 1) -and ($sw.Elapsed.TotalSeconds -lt 10) -and (Get-PerfyHelperRunningDetail -Evidence $w.evidence).Contains('recorded, not failed')) ('a persisting Contended state is recorded after the bound: ' + $found + ' ' + $sw.Elapsed.TotalSeconds)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { param($Since) $null = $Since; @($cOther, $cAdmitted, $cRunning) } -PollMilliseconds 50 -ContendedSeconds 3
    $found = (Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn) -join '; '
    Assert-That ($found.Contains('is not Running: rmsdk: Unavailable (DriverNotRunning)') -and ($sw.Elapsed.TotalSeconds -lt 1.5) -and ($w.contendedSeen.Count -eq 0)) ('another Unavailable reason fails at once: ' + $found + ' ' + $sw.Elapsed.TotalSeconds)
    # Item 292 (follow-up review L-2): records of zeros are waited for as a Contended state is (bounded); a reading
    # after them passes, and records of zeros that persist are recorded with the note that no reading is proven.
    $cZeros = & $ev 1 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0)'
    $script:cPolls = 0
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -PollMilliseconds 20 -ContendedSeconds 3 -ConfirmMilliseconds 0 -Read { param($Since) $null = $Since; $script:cPolls++; if ($script:cPolls -lt 4) { @($cZeros, $cAdmitted, $cRunning) } else { @($cBack, $cZeros, $cAdmitted, $cRunning) } }
    Assert-That (($script:cPolls -eq 4) -and [bool]$w.zerosSeen -and (@(Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn).Count -eq 0) -and -not (Test-PerfyEvidenceUnfilled -Evidence $w.evidence)) ('records of zeros then Running within the bound pass: polls ' + $script:cPolls)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { param($Since) $null = $Since; @($cZeros, $cAdmitted, $cRunning) } -PollMilliseconds 50 -ContendedSeconds 1
    $found = (Get-PerfyHelperRunningProblem -Evidence $w.evidence -Driver $cDriverOn) -join '; '
    Assert-That (($found -eq '') -and ($sw.Elapsed.TotalSeconds -ge 1) -and ($sw.Elapsed.TotalSeconds -lt 10) -and [bool]$w.zerosSeen -and (Get-PerfyHelperRunningDetail -Evidence $w.evidence).Contains('no reading is proven')) ('records of zeros that persist are waited for, then recorded: ' + $found + ' ' + $sw.Elapsed.TotalSeconds)
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { param($Since) $null = $Since; @($cAdmitted, $cRunning) } -PollMilliseconds 50 -ContendedSeconds 1 -ConfirmMilliseconds 0
    Assert-That (-not [bool]$w.zerosSeen) 'no records of zeros, none seen'
    # HELPER-OUTSIDE (BC-2911): after a verified start, a read refused while another program holds the SDK
    # (the 0.1.878 upgrade, AMD Software running) is recorded with a note; a crash loop, a hang, a panic or a
    # safety stop still fails, and an outside failure without a verified start still fails.
    $refused = & $ev 1 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (PPT limit 0.0 W)'
    $oe = Get-PerfyRmsdkEvidence -Events @($refused, $cAdmitted, $cRunning)
    Assert-That ((@(Get-PerfyHelperRunningProblem -Evidence $oe -Driver $cDriverOn).Count -eq 0) -and (Get-PerfyHelperRunningDetail -Evidence $oe).Contains('recorded, not failed') -and (Get-PerfyHelperRunningDetail -Evidence $oe).Contains('outside the installation')) ('a refused read after a verified start is recorded: ' + (Get-PerfyHelperRunningDetail -Evidence $oe))
    # Item 292 (review I1, follow-up review L-2): the state events of records of zeros, which the helper skips (the
    # exact texts the broker writes: a record, alone and with its event budget's count, and the end of a run at its
    # bound), are recorded with the note that no reading is proven, never as a failure outside the installation.
    foreach ($unfilled in @('rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0) (3 earlier state events left out)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0 for 1800 s)')) {
        $ue = Get-PerfyRmsdkEvidence -Events @((& $ev 1 $unfilled), $cAdmitted, $cRunning)
        $ud = Get-PerfyHelperRunningDetail -Evidence $ue
        Assert-That ((@(Get-PerfyHelperRunningProblem -Evidence $ue -Driver $cDriverOn).Count -eq 0) -and $ud.Contains('recorded, not failed') -and $ud.Contains('no reading is proven') -and -not $ud.Contains('outside the installation')) ('records of zeros after a verified start are recorded as no reading proven: ' + $ud)
        Assert-That ((Test-PerfyEvidenceUnfilled -Evidence $ue) -and -not (Test-PerfyEvidenceOutside -Evidence $ue)) ('records of zeros are not an outside failure: ' + $unfilled)
    }
    # Item 301: the records the helper skips for a value outside its range (a reading or clock setting out of its range,
    # a limit above its ceiling, alone and with the event budget's count, and the end of a run at its bound) are
    # recorded with the same note; a limit below 1 beside readings (#152) stays a failed read outside the installation.
    foreach ($skipped in @('rmsdk: Unavailable (Transient): GetCPUParameters: not readings (SoC voltage 2.3 V)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (Tctl -40.1 C)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (peak core voltage -3.4e38 V)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (peak core clock 1.5e4 MHz) (3 earlier state events left out)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (EDC limit 9.8e8 A too high)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (values out of range for 1800 s)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (Tctl 0 C)', 'rmsdk: Unavailable (NotSupported): not readings (SoC voltage 2.3 V); retried in 24 h', 'rmsdk: Unavailable (NotSupported): not readings (TDC limit -2.0 A below 0); retried in 24 h (1 earlier state events left out)', 'rmsdk: Unavailable (NotSupported): not readings (values out of range for 1800 s); retried in 24 h', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (TDC limit -2.0 A below 0)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (HTC limit -3.4e38 C below 0) (5 earlier state events left out)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (peak core voltage 0 V) (2 earlier state events left out)')) {
        $se = Get-PerfyRmsdkEvidence -Events @((& $ev 1 $skipped), $cAdmitted, $cRunning)
        $sd = Get-PerfyHelperRunningDetail -Evidence $se
        Assert-That ((@(Get-PerfyHelperRunningProblem -Evidence $se -Driver $cDriverOn).Count -eq 0) -and $sd.Contains('no reading is proven') -and -not $sd.Contains('outside the installation')) ('a record out of range after a verified start is recorded as no reading proven: ' + $sd)
        Assert-That ((Test-PerfyEvidenceUnfilled -Evidence $se) -and -not (Test-PerfyEvidenceOutside -Evidence $se)) ('a record out of range is not an outside failure: ' + $skipped)
    }
    foreach ($other in @('rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 01)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0 for x s)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (PPT limit 0.0 W)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (TDC limit 0.5 A)', 'rmsdk: Unavailable (NotSupported): not readings (SoC voltage 2.3 V)', 'rmsdk: Unavailable (NotSupported): not readings (SoC voltage 2.3 V); retried in 12 h', 'rmsdk: Unavailable (NotSupported): GetCPUParameters: not readings (SoC voltage 2.3 V); retried in 24 h', 'rmsdk: Unavailable (Transient): not readings (SoC voltage 2.3 V); retried in 24 h', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (TDC limit -2.0 A)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (TDC limit -2.0 A below 1)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (PPT limit -2.0 W below 0)', 'rmsdk: Unavailable (NotSupported): not readings (PPT limit -2.0 W below 0); retried in 24 h', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (EDC limit 1.8e6 A)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (values out of range)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (SoC voltage 2.3 Ohm)', 'rmsdk: Unavailable (Contended): GetCPUParameters: not readings (every reading 0)', 'rmsdk: Unavailable (Contended): GetCPUParameters: not readings (SoC voltage 2.3 V)')) {
        Assert-That (-not (Test-PerfyEvidenceUnfilled -Evidence (Get-PerfyRmsdkEvidence -Events @((& $ev 1 $other), $cAdmitted, $cRunning)))) ('not a skipped record: ' + $other)
    }
    $pZeros = Get-PerfyRmsdkEvidence -Events @((& $ev 1 'pawnio: Unavailable (Transient): GetCPUParameters: not readings (every reading 0)'), (& $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)')) -Source pawnio
    Assert-That (-not (Test-PerfyEvidenceUnfilled -Evidence $pZeros)) 'records of zeros are the rmsdk helper''s state only'
    Assert-That (-not (Get-PerfyHelperRunningDetail -Evidence (Get-PerfyRmsdkEvidence -Events @($cAdmitted, $cRunning))).Contains('recorded')) 'a running helper has no note'
    # Item 304 (follow-up review N1): the state event of a field the helper un-learned is a Running one, the newest of a
    # healthy broker: no problem, no note.
    $unlearnedLine = & $ev 1 'rmsdk: Running: Tctl of 0 dropped again: 10 runs of 0 in 1 h'
    $le = Get-PerfyRmsdkEvidence -Events @($unlearnedLine, $cAdmitted, $cRunning)
    Assert-That ((@(Get-PerfyHelperRunningProblem -Evidence $le -Driver $cDriverOn).Count -eq 0) -and -not (Get-PerfyHelperRunningDetail -Evidence $le).Contains('recorded')) ('an un-learned field after a verified start is Running: ' + ((Get-PerfyHelperRunningProblem -Evidence $le -Driver $cDriverOn) -join '; '))
    $leOld = Get-PerfyRmsdkEvidence -Events @((& $ev 1 'rmsdk: Tctl of 0 dropped again: 10 runs of 0 in 1 h'), $cAdmitted, $cRunning)
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $leOld -Driver $cDriverOn).Count -eq 1) 'the form without Running is not Running'
    # Integration security review I5: the result says whether a reading is proven, and the newest state when it is not:
    # a recorded state of skipped records, or of a read failure outside the installation, passes the step. A Running
    # state proves readings only as confirmed by the wait (integration follow-up review SR-01).
    $proof = Get-PerfyReadingsProof -Evidence (Get-PerfyRmsdkEvidence -Events @($cAdmitted, $cRunning)) -Confirmed
    Assert-That ([bool]$proof.proven -and ([string]$proof.newestState).StartsWith('rmsdk: Running', [System.StringComparison]::Ordinal)) 'a running helper, confirmed, proves its readings'
    Assert-That (-not [bool](Get-PerfyReadingsProof -Evidence (Get-PerfyRmsdkEvidence -Events @($cAdmitted, $cRunning))).proven) 'a Running state not confirmed proves no reading'
    foreach ($recorded in @('rmsdk: Unavailable (Transient): GetCPUParameters: not readings (SoC voltage 2.3 V)', 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0 for 1800 s)', 'rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(-1)')) {
        $proof = Get-PerfyReadingsProof -Evidence (Get-PerfyRmsdkEvidence -Events @((& $ev 1 $recorded), $cAdmitted, $cRunning)) -Confirmed
        Assert-That ((-not [bool]$proof.proven) -and ([string]$proof.newestState -ceq $recorded)) ('a recorded state proves no reading: ' + $recorded)
    }
    Assert-That (-not [bool](Get-PerfyReadingsProof -Evidence (Get-PerfyRmsdkEvidence -Events @($cAdmitted)) -Confirmed).proven) 'no verified start proves no reading'
    Assert-That (-not [bool](Get-PerfyReadingsProof -Evidence $null -Confirmed).proven) 'no evidence proves no reading'
    # Integration follow-up review SR-01: the rmsdk helper reports Running before its first read, so the wait takes a
    # newest Running state only once it lasted two read periods. A verified start whose first record is refused 0.1 s
    # after the poll that saw it proves no reading: the confirming poll (here 0.3 s later) sees the refusal, the wait
    # for skipped records runs out, and the proof is false. Before, the wait ended at the first poll and the result said
    # proven. A start that stays Running is confirmed at the next poll, by default 2 s after the first.
    $refusedLater = & $ev 1 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (SoC voltage 0.4 V)'
    $script:firstRead = $null
    $lateRefusal = { param($Since) $null = $Since; if ($null -eq $script:firstRead) { $script:firstRead = [System.Diagnostics.Stopwatch]::StartNew() }; if ($script:firstRead.ElapsedMilliseconds -ge 100) { @($refusedLater, $cAdmitted, $cRunning) } else { @($cAdmitted, $cRunning) } }
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read $lateRefusal -PollMilliseconds 20 -ContendedSeconds 1 -ConfirmMilliseconds 300
    $proof = Get-PerfyReadingsProof -Evidence $w.evidence -Confirmed:([bool]$w.confirmed)
    Assert-That ((-not [bool]$w.confirmed) -and (-not [bool]$proof.proven) -and ([string]$proof.newestState -ceq [string]$refusedLater.text)) ('a verified start refused 0.1 s later proves no reading: ' + ($proof | ConvertTo-Json -Compress))
    $script:cPolls = 0
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { param($Since) $null = $Since; $script:cPolls++; @($cAdmitted, $cRunning) } -PollMilliseconds 20
    $proof = Get-PerfyReadingsProof -Evidence $w.evidence -Confirmed:([bool]$w.confirmed)
    Assert-That ([bool]$proof.proven -and ($script:cPolls -eq 2) -and ($sw.Elapsed.TotalSeconds -ge 2) -and ($sw.Elapsed.TotalSeconds -lt 10)) ('a start that stays Running is confirmed two read periods later: polls ' + $script:cPolls + ', ' + $sw.Elapsed.TotalSeconds + ' s')
    $sdkStatus = Get-PerfyRmsdkEvidence -Events @((& $ev 1 'rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(-1)'), $cAdmitted, $cRunning)
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $sdkStatus -Driver $cDriverOn).Count -eq 0) 'an SDK error status after a verified start is recorded'
    foreach ($bad in @('CrashLoop): x', 'Hung): x', 'Panicked): x', 'DriverNotRunning): x', 'Transient): GetCPUParameters: Seh(3221225477)', 'Transient): the helper exited with code 0xc0000005', 'Transient): record 7 out of sequence')) {
        $be = Get-PerfyRmsdkEvidence -Events @((& $ev 1 ('rmsdk: Unavailable (' + $bad)), $cAdmitted, $cRunning)
        Assert-That (((Get-PerfyHelperRunningProblem -Evidence $be -Driver $cDriverOn) -join ';').Contains('is not Running: rmsdk: Unavailable (' + $bad)) ('Unavailable (' + $bad + ' after a verified start still fails (review M1)')
    }
    $pt = Get-PerfyRmsdkEvidence -Events @((& $ev 1 'pawnio: Unavailable (Transient): GetCPUParameters: Sdk(-1)'), $cAdmitted, (& $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)')) -Source pawnio
    Assert-That (@(Get-PerfyHelperRunningProblem -Evidence $pt -Driver $cDriverOn).Count -eq 1) 'a Transient PawnIO state still fails: the read-failure allow-list is the rmsdk helper''s'
    $found = (Get-PerfyHelperRunningProblem -Evidence (Get-PerfyRmsdkEvidence -Events @($refused, $cAdmitted)) -Driver $cDriverOn) -join '; '
    Assert-That ($found.Contains('never reached Running')) ('a refused read without a verified start fails: ' + $found)
    Assert-That (-not (Test-PerfyEvidenceOutside -Evidence (Get-PerfyRmsdkEvidence -Events @((& $ev 1 'rmsdk: Unavailable (TransientX): x'), $cRunning)))) 'only the exact reason names count'
    $pContended = & $ev 1 'pawnio: Unavailable (Contended): 1 skipped, Global\Access_PCI held for the whole wait'
    $pRunning = & $ev 1 'pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)'
    $pBack = & $ev 1 'pawnio: Running'
    $script:cPolls = 0
    $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Pawnio -PollMilliseconds 20 -ContendedSeconds 3 -ConfirmMilliseconds 0 -Read { param($Since) $null = $Since; $script:cPolls++; if ($script:cPolls -lt 3) { @($pContended, $pRunning, $cAdmitted, $cRunning) } else { @($pBack, $pContended, $pRunning, $cAdmitted, $cRunning) } }
    Assert-That (($script:cPolls -eq 3) -and (@(Get-PerfyHelperRunningProblem -Evidence $w.pawnio -Driver $cDriverOn).Count -eq 0) -and (@($w.contendedSeen) -contains 'pawnio')) 'a contended pawnio state followed by Running passes'
    # Item 473, review R-2: since item 472 a bus that fails at every start no longer keeps the PawnIO helper from
    # Running; the broker names its hold in an event 5, which the check reports when it is newer than the newest
    # verified start (events newest first). An older one (before a Resume's verified start), another source's, or the
    # text in another event id is not a hold of this start.
    $pHeld = & $ev 5 'pawnio: the ISA bus (Super I/O) is held after 5 failed cycles in a row, until the next start or resume: ReadConfigWord(ChipId) failed: HRESULT 0x8007001F'
    $he = Get-PerfyRmsdkEvidence -Events @($pHeld, $pBack, $pRunning, $cAdmitted, $cRunning) -Source pawnio
    $found = (Get-PerfyHelperRunningProblem -Evidence $he -Driver $cDriverOn) -join '; '
    Assert-That (($he.held.Count -eq 1) -and $he.state.StartsWith('pawnio: Running') -and $found.Contains('the pawnio helper holds a bus after the verified start: pawnio: the ISA bus (Super I/O) is held')) ('a hold after the verified start fails while the state is Running: ' + $found)
    $two = Get-PerfyRmsdkEvidence -Events @($pHeld, (& $ev 5 'pawnio: the SMBus (DIMM temperatures) is held after 5 failed cycles in a row, until the next start or resume: x'), $pRunning) -Source pawnio
    Assert-That (((Get-PerfyHelperRunningProblem -Evidence $two -Driver $cDriverOn) -join '; ').Contains('(and 1 more)')) 'two holds are counted'
    $older = Get-PerfyRmsdkEvidence -Events @($pRunning, $pHeld, $pRunning) -Source pawnio
    Assert-That (($older.held.Count -eq 0) -and (@(Get-PerfyHelperRunningProblem -Evidence $older -Driver $cDriverOn).Count -eq 0)) 'a hold older than the newest verified start is not this start''s'
    $otherSource = Get-PerfyRmsdkEvidence -Events @((& $ev 5 'rmsdk: the ISA bus (Super I/O) is held after 5 failed cycles in a row, until the next start or resume: x'), $pRunning) -Source pawnio
    $otherId = Get-PerfyRmsdkEvidence -Events @((& $ev 4 ([string]$pHeld.text)), $pRunning) -Source pawnio
    Assert-That (($otherSource.held.Count -eq 0) -and ($otherId.held.Count -eq 0)) 'only the source''s own events 5 are holds'
    Assert-That ((Get-PerfyRmsdkEvidence -Events @($pHeld, $cRunning)).held.Count -eq 0) 'the rmsdk evidence has no PawnIO hold'
    # Review R472 of the fix of finding 2: a routine upgrade records a held bus, the PawnIO steps fail on it.
    $routine = Get-PerfyPawnioHelperJudgement -Evidence $he -Driver $cDriverOn -Routine
    $pawnioStep = Get-PerfyPawnioHelperJudgement -Evidence $he -Driver $cDriverOn
    Assert-That ([bool]$routine.ok -and ([string]$routine.detail).Contains('recorded, not judged in a routine upgrade: the pawnio helper holds a bus')) ('a routine upgrade records the hold: ' + ($routine | ConvertTo-Json -Compress))
    Assert-That ((-not [bool]$pawnioStep.ok) -and ([string]$pawnioStep.detail).Contains('holds a bus')) ('the PawnIO step fails on the hold: ' + ($pawnioStep | ConvertTo-Json -Compress))
    $neverRan = Get-PerfyPawnioHelperJudgement -Evidence (Get-PerfyRmsdkEvidence -Events @($cAdmitted) -Source pawnio) -Driver $cDriverOn -Routine
    Assert-That (-not [bool]$neverRan.ok) 'a routine upgrade still fails a helper that never ran'
    $noTime = Get-PerfyRmsdkEvidence -Events @([ordered]@{ id = 1; level = 'Information'; text = [string]$pRunning.text }) -Source pawnio
    Assert-That ([bool]$noTime.running -and ($noTime.startAt -eq '')) 'an event without its time reads as no time, not an error'
    # The waits keep a newest PawnIO Running for the hold window ($script:PawnioHoldMilliseconds, 25 s; 300 ms here),
    # so that the event 5, written seconds after the verified start, is read; with -ConfirmMilliseconds 0 the wait
    # ends at the first poll and does not see it (the wait before review R-2).
    $module = Get-Module PerfyAdmin
    $holdWas = & $module { $script:PawnioHoldMilliseconds }
    & $module { $script:PawnioHoldMilliseconds = 300 }
    try {
        $lateHold = { param($Since) $null = $Since; $script:cPolls++; if ($script:cPolls -lt 2) { @($pRunning, $cAdmitted, $cRunning) } else { @($pHeld, $pRunning, $cAdmitted, $cRunning) } }
        $script:cPolls = 0
        $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Pawnio -PollMilliseconds 20 -Read $lateHold
        Assert-That (($w.pawnio.held.Count -eq 1) -and (((Get-PerfyHelperRunningProblem -Evidence $w.pawnio -Driver $cDriverOn) -join ';').Contains('holds a bus'))) ('the upgrade''s wait reads a hold written after the verified start: polls ' + $script:cPolls)
        $script:cPolls = 0
        $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Pawnio -PollMilliseconds 20 -ConfirmMilliseconds 0 -Read $lateHold
        Assert-That (($script:cPolls -eq 1) -and ($w.pawnio.held.Count -eq 0)) ('without the hold window the wait ends before the hold: polls ' + $script:cPolls)
        $script:cPolls = 0
        $w = Wait-PerfyHelperEvidence -Source pawnio -Since ([DateTime]::Now) -TimeoutSeconds 0 -PollMilliseconds 20 -Read $lateHold
        Assert-That ([bool]$w.confirmed -and ($w.pawnio.held.Count -eq 1)) ('the re-enable step''s wait reads a hold written after the verified start: polls ' + $script:cPolls)
        # Final review of items 472 and 473, finding 1: the helper restarts inside the window (a hold, an end, a new
        # verified start); the new start restarts the window, so the hold it writes is read. Before, the window ran
        # from the first start, the wait ended at the second poll, and the older hold was not this start's.
        $pEnded = & $ev 1 'pawnio: Unavailable (Failed): the helper ended'
        $restart = { param($Since) $null = $Since; $script:cPolls++; if ($script:cPolls -lt 2) { @($pRunning, $cAdmitted, $cRunning) } elseif ($script:cPolls -lt 3) { @($pRunning, $pEnded, $pHeld, $pRunning, $cAdmitted, $cRunning) } else { @($pHeld, $pRunning, $pEnded, $pHeld, $pRunning, $cAdmitted, $cRunning) } }
        $script:cPolls = 0
        $w = Wait-PerfyHelperEvidence -Source pawnio -Since ([DateTime]::Now) -TimeoutSeconds 0 -PollMilliseconds 20 -Read $restart
        Assert-That ([bool]$w.confirmed -and ($script:cPolls -eq 3) -and ($w.pawnio.held.Count -eq 1) -and ($w.pawnio.starts -eq 2)) ('a restart inside the hold window restarts it: polls ' + $script:cPolls + ', held ' + $w.pawnio.held.Count)
        # Review R472 of the fix: a new verified start at every poll (forged events) restarts the window only until
        # -TimeoutSeconds plus two windows, so both waits end.
        $flood = { param($Since) $null = $Since; $script:cPolls++; @(@(1..$script:cPolls | ForEach-Object { $pRunning }) + @($cAdmitted, $cRunning)) }
        $script:cPolls = 0
        $w = Wait-PerfyHelperEvidence -Source pawnio -Since ([DateTime]::Now) -TimeoutSeconds 0 -PollMilliseconds 20 -Read $flood
        Assert-That ([bool]$w.confirmed -and ($script:cPolls -le 4)) ('a flood of starts ends the re-enable wait: polls ' + $script:cPolls)
        $script:cPolls = 0
        $w = Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Pawnio -PollMilliseconds 20 -Read $flood
        Assert-That ($script:cPolls -le 12) ('a flood of starts ends the upgrade''s wait: polls ' + $script:cPolls)
    }
    finally { & $module { param($v) $script:PawnioHoldMilliseconds = $v } $holdWas }

    # --- DEC-121: the collector's start record replaces the fixed 20 s settle of the upgrade --------------------------------
    $startedLogs = Join-Path $work 'started-logs'
    $null = New-Item -ItemType Directory -Path $startedLogs
    $processStart = [DateTime]::UtcNow.AddSeconds(-3)
    $at = { param($offset) $processStart.AddSeconds($offset).ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture) }
    $startedLog = Join-Path $startedLogs 'perfy-collector-20261010-00.log'
    $running = { [ordered]@{ exists = $true; state = 'Running'; exitCode = 0; serviceExitCode = 0; startName = 'NT SERVICE\Perfy'; processId = 4000 } }
    $startOf = { param($Id) $null = $Id; & $at 0 }
    # R25-F03: the record carries the build as its first field (version_text, quoted: '<version> (<commit>)').
    $newRecord = (& $at 1) + ' INFO  host: service started version="0.1.221 (abc1234)" providers=12 series=300'
    $oldRecord = (& $at -60) + ' INFO  host: service started version="0.1.220 (abc1230)" providers=12 series=300'
    [System.IO.File]::WriteAllText($startedLog, ($oldRecord + "`r`n" + $newRecord), (New-Object System.Text.UTF8Encoding($false)))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $started = Wait-PerfyServiceStarted -Version '0.1.221' -Seconds 10 -Read $running -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
    Assert-That ($started.startedRecord -and ($sw.Elapsed.TotalSeconds -lt 5)) ('a logged start returns at once, without the old 20 s settle: ' + $sw.Elapsed.TotalSeconds + ' s')
    Assert-That (@(Get-PerfyServiceStartedProblem -Started $started).Count -eq 0) ('a started collector passes: ' + (@(Get-PerfyServiceStartedProblem -Started $started) -join '; '))
    # Only the old build's record: the wait ends at its bound and the problem names the missing record.
    [System.IO.File]::WriteAllText($startedLog, $oldRecord, (New-Object System.Text.UTF8Encoding($false)))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $started = Wait-PerfyServiceStarted -Version '0.1.221' -Seconds 1 -Read $running -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
    $found = @(Get-PerfyServiceStartedProblem -Started $started) -join '; '
    Assert-That ((-not $started.startedRecord) -and ($sw.Elapsed.TotalSeconds -ge 1) -and ($sw.Elapsed.TotalSeconds -lt 10)) ('the wait ends at its bound: ' + $sw.Elapsed.TotalSeconds + ' s')
    Assert-That ($found.Contains('no ''host: service started'' record of version 0.1.221 within 1 s')) ('a record of the old build does not count: ' + $found)
    # R25-F03: a record of another build written after the process start (a clock set back, an old collector still
    # running) does not count; R25-F02: neither does the text anywhere but right after the record's time.
    foreach ($other in @(
            ((& $at 1) + ' INFO  host: service started version="0.1.220 (abc1230)" providers=12 series=300'),
            ((& $at 1) + ' INFO  host: service started version="0.1.2210 (abc1234)" providers=12 series=300'),
            ((& $at 1) + ' WARN  provider: remark INFO  host: service started version="0.1.221 (abc1234)"'),
            ((& $at 1) + ' INFO  host: service started'),
            ((& $at 1) + ' INFO  host: service started version=0.1.221'),
            ('x' + (& $at 1) + ' INFO  host: service started version="0.1.221 (abc1234)"'))) {
        [System.IO.File]::WriteAllText($startedLog, $other, (New-Object System.Text.UTF8Encoding($false)))
        $started = Wait-PerfyServiceStarted -Version '0.1.221' -Seconds 0 -Read $running -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
        Assert-That (-not $started.startedRecord) ('not the start record of 0.1.221: ' + $other)
    }
    Assert-That (Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221') 'the record of the staged build matches'
    Assert-That (Test-PerfyCollectorStartRecord -Line ((& $at 1) + ' INFO  host: service started version="0.1.0 (dev)"') -Version '0.1.0') 'a development build record matches its version'
    Assert-That (-not (Test-PerfyCollectorStartRecord -Line $null -Version '0.1.221')) 'no line is no record'
    $refused = $false
    try { $null = Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221 (abc' } catch { $refused = $true }
    Assert-That $refused 'a version other than digits and dots is refused'
    # R25b-F03: with the staged commit, a record of the same version but another commit (a package of the same hour)
    # does not count; the lint record's full commit names its first 7 digits.
    Assert-That (Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221' -Commit 'abc1234') 'the record of the staged commit matches'
    Assert-That (Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221' -Commit 'abc1234567890abcdef1234567890abcdef12345') 'the full commit matches by its first 7 digits'
    Assert-That (-not (Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221' -Commit 'abc1235')) 'another commit of the same version does not match'
    Assert-That (-not (Test-PerfyCollectorStartRecord -Line ((& $at 1) + ' INFO  host: service started version="0.1.221 (abc12345)"') -Version '0.1.221' -Commit 'abc1234')) 'the commit ends at its 7 digits'
    $refused = $false
    try { $null = Test-PerfyCollectorStartRecord -Line $newRecord -Version '0.1.221' -Commit 'ABC1234' } catch { $refused = $true }
    Assert-That $refused 'a commit other than lowercase hexadecimal digits is refused'
    [System.IO.File]::WriteAllText($startedLog, $newRecord, (New-Object System.Text.UTF8Encoding($false)))
    $started = Wait-PerfyServiceStarted -Version '0.1.221' -Commit 'abc1234' -Seconds 0 -Read $running -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
    Assert-That ($started.startedRecord -and ($started.version -ceq '0.1.221 (abc1234)')) ('the staged commit''s record counts: ' + $started.version)
    $started = Wait-PerfyServiceStarted -Version '0.1.221' -Commit 'abc9999' -Seconds 0 -Read $running -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
    $found = @(Get-PerfyServiceStartedProblem -Started $started) -join '; '
    Assert-That ((-not $started.startedRecord) -and $found.Contains('record of version 0.1.221 (abc9999) within 0 s')) ('a record of another commit of the same version does not count: ' + $found)
    # The judgement: each deviation is named.
    $base = { [ordered]@{ runtime = (& $running); firstProcessId = 4000; processStart = (& $at 0); version = '0.1.221'; startedRecord = $true; waitedSeconds = 0; seconds = 20 } }
    $cases = @(
        @{ why = 'stopped after RUNNING'; edit = { param($s) $s.runtime.state = 'Stopped' }; want = 'is Stopped, not Running' },
        @{ why = 'another account'; edit = { param($s) $s.runtime.startName = 'LocalSystem' }; want = 'runs as LocalSystem' },
        @{ why = 'restarted by the failure actions'; edit = { param($s) $s.runtime.processId = 4100 }; want = 'changed from PID 4000 to 4100' },
        @{ why = 'start not read'; edit = { param($s) $s.processStart = '' }; want = 'start time of the collector process was not read' },
        @{ why = 'no record'; edit = { param($s) $s.startedRecord = $false }; want = 'no ''host: service started'' record of version 0.1.221 within 20 s' },
        @{ why = 'no service'; edit = { param($s) $s.runtime = [ordered]@{ exists = $false } }; want = 'does not exist' }
    )
    foreach ($c in $cases) {
        $s = & $base
        $null = & $c.edit $s
        $found = @(Get-PerfyServiceStartedProblem -Started $s) -join '; '
        Assert-That ($found.Contains($c.want)) ($c.why + ' is reported: ' + $found)
    }
    # A service that does not exist is not waited for.
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $started = Wait-PerfyServiceStarted -Version '0.1.221' -Seconds 10 -Read { [ordered]@{ exists = $false } } -StartOf $startOf -LogFolder $startedLogs -PollMilliseconds 50
    Assert-That ((-not $started.startedRecord) -and ($sw.Elapsed.TotalSeconds -lt 5)) ('a missing service is not waited for: ' + $sw.Elapsed.TotalSeconds + ' s')

    # --- SG4 C4: the frame-timing evidence ----------------------------------------------------------------------------
    $limits = & (Get-Module PerfyAdmin) { $script:PresentMonJobLimits }
    $mitigationsOn = @(& (Get-Module PerfyAdmin) { $script:PresentMonMitigationsOn })
    # A fresh record per call: the cases below change their copy only.
    $good = {
        $mitigationsOk = [ordered]@{}
        foreach ($n in $mitigationsOn) { $mitigationsOk[$n] = 'ON' }
        $mitigationsOk['SystemCall.DisableWin32kSystemCalls'] = 'OFF'
        [ordered]@{
            etwBefore           = [ordered]@{ perfyPm = $false; rsxTraceSession = $true }
            collectorId         = 4000
            collectorStart      = '2026-10-06T09:58:00.000Z'
            waitedSeconds       = 12
            child               = [ordered]@{ id = 4100; parentId = 4000; commandLine = '"C:\Program Files\Perfy\PresentMon-2.6.0-x64.exe" --process_id 7777 --output_stdout --session_name Perfy_PM --stop_existing_session --qpc_time' }
            etwDuring           = [ordered]@{ perfyPm = $true; rsxTraceSession = $true }
            mitigations         = $mitigationsOk
            cpu                 = [ordered]@{ seconds = 75.2; collectorPercent = 1.0; presentmonPercent = 0.16; presentmonId = 4100 }
            fpsLines            = [string[]]@('2026-10-06T10:00:00.000Z INFO  presentmon: frame.fps written for PID 7777 of session 1: 60 s above 0, median 59.98, min 58.00, max 60.10')
            jobLines            = [string[]]@('2026-10-06T09:59:00.000Z INFO  presentmon: PresentMon child PID 4100 started for PID 7777 of session 1: ' + $limits)
            stopped             = $true
            etwAfter            = [ordered]@{ perfyPm = $false; rsxTraceSession = $true }
            etwChanged          = [ordered]@{ added = [string[]]@(); removed = [string[]]@() }
            presentmonAfterStop = @()
            serviceInLogUsers   = $true
            logUsersDetail      = 'cim listed, adsi listed'
            restarted           = $true
        }
    }
    # Item 361 (BC-147): the step stores the collector's records as their judged values; the fixtures give the lines.
    $judgeLines = {
        param($E)
        $copy = [ordered]@{}
        foreach ($k in @($E.Keys)) { if (@('jobLines', 'fpsLines') -cnotcontains $k) { $copy[$k] = $E[$k] } }
        $copy.presentmonRecords = [object[]]@(ConvertFrom-PerfyPresentMonRecord -Lines ([string[]]@(@($E['jobLines']) + @($E['fpsLines']) | Where-Object { $null -ne $_ })))
        Get-PerfyFrameTimingProblem -Evidence $copy
    }
    Assert-That (@(& $judgeLines (& $good)).Count -eq 0) ('complete evidence passes: ' + (@(& $judgeLines (& $good)) -join '; '))
    $cases = @(
        @{ why = 'no capture'; edit = { param($e) $e.child = $null }; want = 'no PresentMon capture started' },
        @{ why = 'another argument'; edit = { param($e) $e.child.commandLine = $e.child.commandLine + ' --process_name x.exe' }; want = 'command line' },
        @{ why = 'another session name'; edit = { param($e) $e.child.commandLine = $e.child.commandLine.Replace('Perfy_PM', 'RSXTraceSession') }; want = 'command line' },
        @{ why = 'another parent'; edit = { param($e) $e.child.parentId = 1 }; want = 'not the collector' },
        @{ why = 'Win32k disabled'; edit = { param($e) $e.mitigations['SystemCall.DisableWin32kSystemCalls'] = 'ON' }; want = 'DisableWin32kSystemCalls is ON' },
        @{ why = 'no signed-only'; edit = { param($e) $e.mitigations['BinarySignature.MicrosoftSignedOnly'] = 'OFF' }; want = 'MicrosoftSignedOnly' },
        @{ why = 'mitigations unread'; edit = { param($e) $e.mitigations = $null; $e.mitigationError = 'denied' }; want = 'not read: denied' },
        @{ why = 'other job limits'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines[0].Replace('0x2508', '0x2000')) }; want = 'job limits' },
        @{ why = 'no fps summary'; edit = { param($e) $e.fpsLines = [string[]]@() }; want = 'frame.fps summary' },
        @{ why = 'short window'; edit = { param($e) $e.cpu.seconds = 30 }; want = 'at least 60 s' },
        @{ why = 'over budget'; edit = { param($e) $e.cpu.presentmonPercent = 2.0 }; want = 'budget' },
        @{ why = 'no session'; edit = { param($e) $e.etwDuring.perfyPm = $false }; want = 'no Perfy_PM session' },
        @{ why = 'session left'; edit = { param($e) $e.etwAfter.perfyPm = $true }; want = 'still runs' },
        @{ why = 'AMD session stopped'; edit = { param($e) $e.etwAfter.rsxTraceSession = $false }; want = 'RSXTraceSession' },
        @{ why = 'AMD session stopped during the capture'; edit = { param($e) $e.etwDuring.rsxTraceSession = $false }; want = 'RSXTraceSession' },
        @{ why = 'sessions after the stop not read'; edit = { param($e) $e.etwAfter = $null }; want = 'after the stop were not read' },
        @{ why = 'child left'; edit = { param($e) $e.presentmonAfterStop = @([ordered]@{ id = 4100 }) }; want = 'remains after' },
        @{ why = 'not stopped'; edit = { param($e) $e.stopped = $false }; want = 'did not stop' },
        @{ why = 'still stopping (R6-F02)'; edit = { param($e) $e.stopped = $false; $e.stopState = 'StopPending' }; want = 'did not stop (state StopPending)' },
        @{ why = 'not restarted'; edit = { param($e) $e.restarted = $false }; want = 'did not run again' },
        @{ why = 'no 559'; edit = { param($e) $e.serviceInLogUsers = $false; $e.logUsersDetail = 'cim not listed, adsi not listed' }; want = 'not listed in S-1-5-32-559 (cim not listed' },
        # R4-F05: the evidence belongs to the new collector process and to the observed child and its target.
        @{ why = 'no collector start time'; edit = { param($e) $e.collectorStart = '' }; want = 'start time of the collector process was not read' },
        @{ why = 'job line of another child'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines[0].Replace('child PID 4100', 'child PID 4099')) }; want = 'no start of child PID 4100 for PID 7777' },
        @{ why = 'job line for another target'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines[0].Replace('for PID 7777', 'for PID 7778')) }; want = 'no start of child PID 4100 for PID 7777' },
        @{ why = 'job line of the old build'; edit = { param($e) $e.collectorStart = '2026-10-06T09:59:30.000Z' }; want = 'no start of child PID 4100' },
        @{ why = 'fps line of another target'; edit = { param($e) $e.fpsLines = [string[]]@($e.fpsLines[0].Replace('PID 7777', 'PID 7778')) }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'fps line of the old build'; edit = { param($e) $e.fpsLines = [string[]]@($e.fpsLines[0].Replace('2026-10-06T10:00:00.000Z', '2026-10-06T09:57:00.000Z')) }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'fps line without a time'; edit = { param($e) $e.fpsLines = [string[]]@($e.fpsLines[0].Substring(25)) }; want = 'no frame.fps summary' },
        # R25-F02 (BC-73): the records are matched from their start, never as text inside another record.
        @{ why = 'fps text inside another record'; edit = { param($e) $e.fpsLines = [string[]]@($e.fpsLines[0].Replace(' INFO  presentmon: ', ' WARN  ipc: client said ')) }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'fps text after another message'; edit = { param($e) $e.fpsLines = [string[]]@($e.fpsLines[0].Replace('presentmon: frame.fps', 'presentmon: x frame.fps')) }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'job text inside another record'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines[0].Replace(' INFO  presentmon: ', ' WARN  ipc: client said ')) }; want = 'no start of child PID 4100 for PID 7777' },
        @{ why = 'job limits after other text'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines[0].Replace(': job limits', ': x job limits')) }; want = 'no start of child PID 4100 for PID 7777' }
    )
    foreach ($c in $cases) {
        $e = & $good
        $null = & $c.edit $e
        $found = (@(& $judgeLines $e) -join '; ')
        Assert-That ($found.Contains($c.want)) ($c.why + ' is reported: ' + $found)
    }
    # R25b-F02 (BC-295): the job record of a child restarted for the same target carries a suffix after the limits.
    $e = & $good
    $e.jobLines = [string[]]@($e.jobLines[0] + '; restarted for the same target: the target left the foreground for 5 s')
    $found = @(& $judgeLines $e) -join '; '
    Assert-That ($found -eq '') ('the job record of a restarted child passes: ' + $found)
    $e = & $good
    $e.jobLines = [string[]]@($e.jobLines[0] + '0')
    Assert-That ((@(& $judgeLines $e) -join '; ').Contains('no start of child PID 4100')) 'other limits that only start like the designed ones fail'
    # The collector log: records at or after the start that contain the text; older records and other text are not.
    $logs = Join-Path $work 'logs'
    $null = New-Item -ItemType Directory -Path $logs
    $since = [DateTime]::UtcNow
    $old = $since.AddMinutes(-5).ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $new = $since.AddSeconds(5).ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $text = @(
        ($old + ' INFO  presentmon: PresentMon child PID 1 started (old)'),
        ($new + ' INFO  presentmon: PresentMon child PID 2 started (new)'),
        ($new + ' INFO  analytics: stopped'),
        'no time PresentMon child PID 3'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText((Join-Path $logs 'perfy-collector-20261006-00.log'), $text, (New-Object System.Text.UTF8Encoding($false)))
    [System.IO.File]::WriteAllText((Join-Path $logs 'other-20261006-00.log'), ($new + ' INFO  presentmon: PresentMon child PID 4'), (New-Object System.Text.UTF8Encoding($false)))
    $lines = @(Get-PerfyCollectorLogLine -Since $since -Text 'PresentMon child PID' -Folder $logs)
    Assert-That (($lines.Count -eq 1) -and $lines[0].Contains('PID 2')) ('only the new collector record: ' + ($lines -join ' | '))
    # R4-F01: the running collector holds today's log open for appending with read-only sharing
    # (perfy-win outfile.rs); the log is read while it is held, including a record appended meanwhile.
    $held = New-Object System.IO.FileStream((Join-Path $logs 'perfy-collector-20261006-00.log'), [System.IO.FileMode]::Append, [System.IO.FileAccess]::Write, [System.IO.FileShare]::Read)
    try {
        $more = [System.Text.Encoding]::UTF8.GetBytes("`r`n" + $new + ' INFO  presentmon: PresentMon child PID 5 started (held)')
        $held.Write($more, 0, $more.Length)
        $held.Flush()
        $read = $null
        try { $read = @(Get-PerfyCollectorLogLine -Since $since -Text 'PresentMon child PID' -Folder $logs) }
        catch { Assert-That $false ('a log held open for appending is read: ' + $_.Exception.Message) }
        if ($null -ne $read) {
            Assert-That (($read.Count -eq 2) -and $read[1].Contains('PID 5')) ('the held log is read with its new record: ' + ($read -join ' | '))
        }
        # The same class (BC-128) for the other evidence files: a writer that still holds its file open.
        $other = Join-Path $logs 'held-output.txt'
        [System.IO.File]::WriteAllText($other, 'line one', (New-Object System.Text.UTF8Encoding($false)))
        $writer = New-Object System.IO.FileStream($other, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, ([System.IO.FileShare]::Read -bor [System.IO.FileShare]::Delete))
        try {
            $shared = $null
            try { $shared = Read-PerfySharedText -Path $other }
            catch { Assert-That $false ('a file held open for writing is read: ' + $_.Exception.Message) }
            Assert-That ($shared -ceq 'line one') ('the held file reads as written: ' + $shared)
        } finally { $writer.Dispose() }
        # R474-F6: a file the service can write is read only in its last bytes (-TailBytes): the cut first line is
        # left out, a shorter file is read whole (with its byte-order mark), and the collector's log read passes the
        # bound. Before, every collector log was read whole into memory, however large.
        $long = Join-Path $logs 'tail-read.txt'
        [System.IO.File]::WriteAllText($long, "first line`nsecond line`nthird line`n", (New-Object System.Text.UTF8Encoding($false)))
        Assert-That ((Read-PerfySharedText -Path $long -TailBytes 15) -ceq "third line`n") ('the tail keeps the whole lines: ' + (Read-PerfySharedText -Path $long -TailBytes 15))
        Assert-That ((Read-PerfySharedText -Path $long -TailBytes 5) -ceq '') 'a tail inside one line holds no line'
        Assert-That ((Read-PerfySharedText -Path $long -TailBytes 100) -ceq "first line`nsecond line`nthird line`n") 'a file shorter than the tail is read whole'
        [System.IO.File]::WriteAllText($long, 'with a mark', (New-Object System.Text.UTF8Encoding($true)))
        Assert-That ((Read-PerfySharedText -Path $long -TailBytes 100) -ceq 'with a mark') 'a whole file read leaves its byte-order mark out'
        $logRead = (Get-Command Get-PerfyCollectorLogLine).ScriptBlock.ToString()
        Assert-That ($logRead.Contains('Read-PerfySharedText -Path $f.FullName -TailBytes $script:CollectorLogTailBytes') -and ((& (Get-Module PerfyAdmin) { $script:CollectorLogTailBytes }) -eq 16MB)) 'the collector log read is bounded to 16 MiB per file'
    } finally { $held.Dispose() }
    # Read-only system views, valid without elevation.
    $names = @(Get-PerfyEtwSessionName)
    Assert-That (($names -join ',') -ceq ((@($names | Sort-Object)) -join ',')) ('session names are sorted: ' + $names.Count)
    # BC-97: a standard token outside Performance Log Users (S-1-5-32-559) is shown no session at all, so a session
    # is required only when the token holds that group (the user's membership is DD2's choice, not the gate's).
    $logUser = @([System.Security.Principal.WindowsIdentity]::GetCurrent().Groups | Where-Object { $_.Value -ceq 'S-1-5-32-559' }).Count -gt 0
    Assert-That ((-not $logUser) -or ($names.Count -gt 0)) ('session names are read by a Performance Log Users token: ' + $names.Count)
    # R4-F06: a result holds the presence of the two sessions and the names added or removed, never a list.
    $presence = Get-PerfyEtwSessionPresence -Names @('EventLog-System', 'Perfy_PM')
    Assert-That (((@($presence.Keys) -join ',') -ceq 'perfyPm,rsxTraceSession') -and $presence.perfyPm -and -not $presence.rsxTraceSession) ('the presence record: ' + ($presence | ConvertTo-Json -Compress))
    Assert-That (-not (Get-PerfyEtwSessionPresence -Names @('perfy_pm', 'Perfy_PM_1234')).perfyPm) 'the names are matched exactly'
    $changed = Compare-PerfyEtwSessionName -Before @('A', 'Perfy_PM', 'B') -After @('B', 'C', 'A')
    Assert-That ((($changed.added -join ',') -ceq 'C') -and (($changed.removed -join ',') -ceq 'Perfy_PM')) ('the added and removed names: ' + ($changed | ConvertTo-Json -Compress))
    $same = Compare-PerfyEtwSessionName -Before $names -After $names
    Assert-That ((@($same.added).Count -eq 0) -and (@($same.removed).Count -eq 0)) 'no change between equal lists'
    $self = [System.IO.Path]::GetFileName([System.Diagnostics.Process]::GetCurrentProcess().MainModule.FileName)
    $own = @(Get-PerfyPresentMonProcess -Name $self | Where-Object { $_['id'] -eq $PID })
    Assert-That (($own.Count -eq 1) -and ($own[0]['commandLine'].Length -gt 0)) ('a process is found by image name with its command line: ' + $self)
    Assert-That (@(Get-PerfyPresentMonProcess -Name ('perfy-test-' + $id + '.exe')).Count -eq 0) 'no process of an unused name'
    Assert-That ((Get-PerfyProcessCpuTime -Id $PID) -gt 0) 'the CPU time of this process is read'
    # R4-F05: the start of a process, in the log's time format, from CIM.
    $startText = Get-PerfyProcessStartUtc -Id $PID
    $startAt = Get-PerfyLogLineTime -Line $startText
    $ownStart = [System.Diagnostics.Process]::GetCurrentProcess().StartTime.ToUniversalTime()
    Assert-That (($null -ne $startAt) -and ([Math]::Abs(($startAt - $ownStart).TotalSeconds) -lt 2)) ('the start of this process is read: ' + $startText + ' against ' + $ownStart.ToString('o', [System.Globalization.CultureInfo]::InvariantCulture))
    Assert-That ((Get-PerfyProcessStartUtc -Id 3) -ceq '') 'no start time for a process ID that is not used'
    Assert-That ($null -eq (Get-PerfyLogLineTime -Line 'no time PresentMon child PID 3')) 'a line without a time has none'
    # R6-F03: the broker events are bound to the new broker process's start; a start that was not read fails the
    # step (broker-start) instead of counting the events from before msiexec.
    foreach ($unread in @('', $null, 'not a time', (Get-PerfyProcessStartUtc -Id 3))) {
        Assert-That ((Get-PerfyBrokerStartProblem -Start $unread).Contains('start time of the new broker process was not read')) ('a broker start that was not read is a problem: [' + $unread + ']')
    }
    Assert-That ((Get-PerfyBrokerStartProblem -Start $startText) -ceq '') ('a read broker start is no problem: ' + $startText)
    # -WhatIf: nothing is waited for, stopped or recorded.
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Invoke-PerfyFrameTimingEvidence -Result $result -Since $since -WhatIf
    Assert-That ((-not $result.Contains('frameTiming')) -and ($result.steps.Count -eq 0) -and ($sw.Elapsed.TotalSeconds -lt 10)) '-WhatIf runs no evidence phase'
    # R4-F02: a read that fails while the service is stopped (a busy WMI service) is rethrown only after the
    # service was started again, and the restart state is in the record. The service name is one that does not
    # exist, so nothing is stopped or started here.
    $absent = 'perfytest' + $id
    $stopRecord = [ordered]@{}
    $why = ''
    try { Invoke-PerfyServiceStopWindow -Evidence $stopRecord -Name $absent -SettleSeconds 0 -Read { param($ev) $ev.read = $true; throw 'the WMI service is busy' } } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('the WMI service is busy')) ('a failed read is rethrown: ' + $why)
    Assert-That ($stopRecord.Contains('read') -and $stopRecord.Contains('restartAttempted') -and [bool]$stopRecord['restartAttempted']) ('the service is started again after a failed read: ' + ($stopRecord | ConvertTo-Json -Compress))
    Assert-That ($stopRecord.Contains('restarted') -and -not [bool]$stopRecord['restarted'] -and -not [bool]$stopRecord['stopped']) ('the stop and restart states are recorded: ' + ($stopRecord | ConvertTo-Json -Compress))
    $stopRecord = [ordered]@{}
    Invoke-PerfyServiceStopWindow -Evidence $stopRecord -Name $absent -SettleSeconds 0 -Read { param($ev) $ev.read = $true }
    Assert-That ([bool]$stopRecord['read'] -and [bool]$stopRecord['restartAttempted'] -and $stopRecord.Contains('restarted')) ('a passed read records the restart too: ' + ($stopRecord | ConvertTo-Json -Compress))
    $stopRecord = [ordered]@{}
    Invoke-PerfyServiceStopWindow -Evidence $stopRecord -Name $absent -SettleSeconds 0 -Read { param($ev) $ev.read = $true } -WhatIf
    Assert-That ($stopRecord.Count -eq 0) ('-WhatIf stops nothing and reads nothing: ' + ($stopRecord | ConvertTo-Json -Compress))
    # R6-F02: a service that stays StopPending reaches the stop limit, the read and the restart. A service cannot be
    # stopped non-elevated, so for this block the module sees the service through two stand-ins: its state read
    # reports StopPending, and Stop-Service does what the cmdlet does (without -NoWait it waits for Stopped as long
    # as the service is StopPending; here at most 20 s, and the wait is recorded). The name does not exist, so
    # nothing real is stopped, and the start through the SCM fails and is recorded.
    $scm = [ordered]@{ stopCalls = 0; waitedForStopped = $false }
    & (Get-Module PerfyAdmin) {
        param($Scm)
        $script:TestScm = $Scm
        $script:RealServiceRuntime = ${function:Get-PerfyServiceRuntime}
        Set-Item -LiteralPath 'function:script:Get-PerfyServiceRuntime' -Value { param([int]$SettleSeconds = 0, [string]$Name = 'Perfy') $null = $SettleSeconds, $Name; [ordered]@{ exists = $true; state = 'StopPending'; processId = 3 } }
        Set-Item -LiteralPath 'function:script:Stop-Service' -Value {
            [CmdletBinding()]
            param([string]$Name, [switch]$NoWait)
            $script:TestScm.stopCalls++
            if ($NoWait) { return }
            $clock = [System.Diagnostics.Stopwatch]::StartNew()
            while (([string](Get-PerfyServiceRuntime -Name $Name)['state'] -ceq 'StopPending') -and ($clock.Elapsed.TotalSeconds -lt 20)) { Start-Sleep -Milliseconds 500 }
            $script:TestScm.waitedForStopped = $true
        }
    } $scm
    $elapsed = -1
    try {
        $stopRecord = [ordered]@{}
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        Invoke-PerfyServiceStopWindow -Evidence $stopRecord -Name $absent -StopSeconds 2 -SettleSeconds 0 -Read { param($ev) $ev.read = $true }
        $elapsed = $sw.Elapsed.TotalSeconds
    }
    finally {
        & (Get-Module PerfyAdmin) {
            Set-Item -LiteralPath 'function:script:Get-PerfyServiceRuntime' -Value $script:RealServiceRuntime
            Remove-Item -LiteralPath 'function:Stop-Service'
        }
    }
    Assert-That (($scm.stopCalls -eq 1) -and -not $scm.waitedForStopped) ('the stop request does not wait for Stopped: ' + ($scm | ConvertTo-Json -Compress))
    Assert-That (($elapsed -ge 0) -and ($elapsed -lt 15)) ('a StopPending service ends the stop wait at its limit: ' + $elapsed + ' s')
    Assert-That ((-not [bool]$stopRecord['stopped']) -and $stopRecord.Contains('stopState') -and ([string]$stopRecord['stopState'] -ceq 'StopPending')) ('the record shows the service still StopPending: ' + ($stopRecord | ConvertTo-Json -Compress))
    Assert-That ([bool]$stopRecord['read'] -and [bool]$stopRecord['restartAttempted'] -and -not [bool]$stopRecord['restarted'] -and $stopRecord.Contains('restartError')) ('the read and the restart attempt follow, and the failed start is recorded: ' + ($stopRecord | ConvertTo-Json -Compress))
    Assert-That (-not [bool](Get-PerfyServiceRuntime -SettleSeconds 0 -Name $absent)['exists']) 'the real state read is back after the block'
    # R7-F01: a collector still StopPending when the read ends, which reaches Stopped 3 s later, is started once it
    # is Stopped (the SCM refuses a start while StopPending) and ends Running. Stand-ins as above: the state read
    # follows a clock, and Get-Service returns a controller whose Start throws while StopPending, as the SCM does.
    $scm = [ordered]@{ clock = [System.Diagnostics.Stopwatch]::StartNew(); started = $false; startCalls = 0; refused = 0 }
    & (Get-Module PerfyAdmin) {
        param($Scm)
        $script:TestScm = $Scm
        $script:RealServiceRuntime = ${function:Get-PerfyServiceRuntime}
        Set-Item -LiteralPath 'function:script:Get-PerfyServiceRuntime' -Value {
            param([int]$SettleSeconds = 0, [string]$Name = 'Perfy')
            $null = $SettleSeconds, $Name
            $state = if ($script:TestScm.started) { 'Running' } elseif ($script:TestScm.clock.Elapsed.TotalSeconds -lt 3) { 'StopPending' } else { 'Stopped' }
            [ordered]@{ exists = $true; state = $state; processId = 3 }
        }
        Set-Item -LiteralPath 'function:script:Stop-Service' -Value { [CmdletBinding()] param([string]$Name, [switch]$NoWait) $null = $Name, $NoWait }
        Set-Item -LiteralPath 'function:script:Get-Service' -Value {
            [CmdletBinding()]
            param([string]$Name)
            $null = $Name
            $controller = [pscustomobject]@{ scm = $script:TestScm }
            $controller | Add-Member -MemberType ScriptMethod -Name Start -Value {
                $this.scm.startCalls++
                if ($this.scm.clock.Elapsed.TotalSeconds -lt 3) { $this.scm.refused++; throw 'Cannot start service: it is stopping' }
                $this.scm.started = $true
            }
            $controller | Add-Member -MemberType ScriptMethod -Name Dispose -Value { }
            $controller
        }
    } $scm
    try {
        $stopRecord = [ordered]@{}
        Invoke-PerfyServiceStopWindow -Evidence $stopRecord -Name $absent -StopSeconds 2 -SettleSeconds 0 -Read { param($ev) $ev.read = $true }
    }
    finally {
        & (Get-Module PerfyAdmin) {
            Set-Item -LiteralPath 'function:script:Get-PerfyServiceRuntime' -Value $script:RealServiceRuntime
            Remove-Item -LiteralPath 'function:Stop-Service'
            Remove-Item -LiteralPath 'function:Get-Service'
        }
    }
    Assert-That ([bool]$stopRecord['restarted'] -and -not $stopRecord.Contains('restartError')) ('a service that stops after the read is still started again: ' + ($stopRecord | ConvertTo-Json -Compress))
    Assert-That (($scm.startCalls -eq 1) -and ($scm.refused -eq 0)) ('the start waits for Stopped and is asked once: ' + ([string]$scm.startCalls) + ' call(s), ' + ([string]$scm.refused) + ' refused')

    # --- the whole step with -WhatIf: nothing runs, the command is recorded -----------------------------------------
    $all = [string[]]@('Core', 'FrameTiming', 'Broker')
    $fx = Initialize-StagingFixture -Name 'whatif'
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    # ADM-SR-05: this call alone reads the real marks and broker events through the defaults; the other calls pass
    # -PriorMarks and -HoldEvents so that no assertion depends on this machine's state.
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up') -Products @($installedCode) -InstalledFeatures $all -WhatIf
    Assert-That ($result.Contains('priorMarks') -and ($result.priorMarks -is [System.Collections.IDictionary])) 'the default reads the marks set before the step'
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    $want = '/i ' + $fx.package + ' /qn /norestart /l*vx ' + (Join-Path $fx.results 'msi-upgrade.log') + ' READER_SID=' + $reader + ' ADDLOCAL=Core,FrameTiming,Broker RMSDK_DIR="' + $sdk + '"'
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith($want)) ('upgrade -WhatIf records the command: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That (($result.replaces -ceq $installedCode) -and ($result.rmsdkDir -ceq $sdk)) 'the replaced product and the SDK folder are recorded'
    Assert-That ($result.pawnioDir -ceq '') 'msi-upgrade passes no PAWNIO_DIR'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $fx.staging 'tmp'))) '-WhatIf creates no tmp folder'
    Assert-That ($result.Contains('before') -and -not $result.Contains('msiexec')) 'the pre-state is recorded and no outcome invented'
    # DEC-121: the routine upgrade records no SG4 C4 evidence (the frame-timing-evidence step does).
    Assert-That ((-not $result.Contains('etwBefore')) -and (-not $result.Contains('frameTiming'))) ('the routine upgrade records no frame-timing evidence: ' + (@($result.Keys) -join ','))
    # --- DEC-121: the frame-timing step with -WhatIf: the reads before the capture, no wait, no service stop -------------
    $result = Initialize-PerfyResult -Name 'frame-timing-evidence'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Invoke-PerfyFrameTimingStep -Result $result -ReaderSid $reader -Products @($installedCode) -InstalledFeatures $all -WhatIf
    $ft = @($result.steps | Where-Object { $_.name -ceq 'frame-timing' })
    Assert-That (($ft.Count -eq 1) -and $ft[0].ok -and $ft[0].detail.StartsWith('WhatIf') -and ($result.steps.Count -eq 1) -and ($sw.Elapsed.TotalSeconds -lt 10)) ('the frame-timing step -WhatIf waits for and stops nothing: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That ((-not $result.Contains('frameTiming')) -and (-not $result.Contains('agent')) -and (-not $result.Contains('service'))) ('-WhatIf records no evidence: ' + (@($result.Keys) -join ','))
    # R4-F06: the presence of Perfy_PM and RSXTraceSession is recorded, never the machine's session names.
    Assert-That (($result.etwBefore -is [System.Collections.IDictionary]) -and ((@($result.etwBefore.Keys) -join ',') -ceq 'perfyPm,rsxTraceSession')) ('SG4 C4: the ETW session presence before the capture is recorded: ' + ($result.etwBefore | ConvertTo-Json -Compress))
    $json = $result | ConvertTo-Json -Depth 8 -Compress
    $listed = @($names | Where-Object { ($_ -cne 'Perfy_PM') -and ($_ -cne 'RSXTraceSession') -and $json.Contains('"' + $_ + '"') })
    Assert-That ($listed.Count -eq 0) ('no other ETW session name is in the result: ' + ($listed -join ', '))
    $why = ''
    try { Invoke-PerfyFrameTimingStep -Result (Initialize-PerfyResult -Name 'frame-timing-evidence') -ReaderSid $reader -Products @($installedCode) -InstalledFeatures ([string[]]@('Core', 'Broker')) -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('FrameTiming feature is not installed')) ('the frame-timing step needs FrameTiming: ' + $why)
    Assert-Throw { Invoke-PerfyFrameTimingStep -Result (Initialize-PerfyResult -Name 'frame-timing-evidence') -ReaderSid $reader -Products ([string[]]@()) -InstalledFeatures $all -WhatIf } 'the frame-timing step needs an installed product'
    Assert-Throw { Invoke-PerfyFrameTimingStep -Result (Initialize-PerfyResult -Name 'frame-timing-evidence') -ReaderSid $reader -Products ([string[]]@($installedCode, $packageCode)) -InstalledFeatures $all -WhatIf } 'the frame-timing step refuses two products'
    Assert-Throw { Invoke-PerfyFrameTimingStep -Result (Initialize-PerfyResult -Name 'frame-timing-evidence') -ReaderSid 'S-1-5-18' -Products @($installedCode) -InstalledFeatures $all -WhatIf } 'the frame-timing step refuses a non-account reader SID'
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith($want + ' PAWNIO_DIR="' + $pawnio + '"')) ('upgrade -WithPawnio -WhatIf records PAWNIO_DIR: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That ($result.pawnioDir -ceq $pawnio) 'the PawnIO folder is recorded'
    # UPGRADE-PRIOR-OFF (BC-2860): with -WhatIf, a PawnioDisabled set before the step is recorded as its own passed
    # step before msiexec; no mark, no step.
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-prior') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -PriorMarks ([ordered]@{ PawnioDisabled = 'UnexpectedSideEffect: 1 side effect(s): service X changed type' }) -HoldEvents @() -WhatIf
    $order = (@($result.steps | ForEach-Object { $_.name }) -join ',')
    Assert-That (($order -ceq 'installer-policy,prior-PawnioDisabled,msiexec') -and (@($result.steps | Where-Object { -not $_.ok }).Count -eq 0)) ('upgrade -WhatIf records a prior PawnioDisabled as a passed step before msiexec: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That ($result.priorMarks.Contains('PawnioDisabled')) 'the prior marks are in the result'
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-clear') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf
    Assert-That ((@($result.steps | ForEach-Object { $_.name }) -join ',') -ceq 'installer-policy,msiexec') ('no mark before the upgrade adds no prior step: ' + ($result.steps | ConvertTo-Json -Compress))
    # ADM-SR-01: an unwritten hold stops the step before the policy read and msiexec; no step is recorded.
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    $why = ''
    try { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-hold') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -PriorMarks ([ordered]@{}) -HoldEvents @($recordedEvent, $unwrittenEvent) -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('safety stop in memory') -and ($result.steps.Count -eq 0)) ('an unwritten hold, with a forged newer recorded event and no mark, stops the upgrade before anything runs: ' + $why + ' ' + ($result.steps | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-recorded') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -PriorMarks $marked -HoldEvents @($recordedEvent, $unwrittenEvent) -WhatIf
    Assert-That ((@($result.steps | ForEach-Object { $_.name }) -join ',') -ceq 'installer-policy,prior-PawnioDisabled,msiexec') ('the mark in the key lets the upgrade run after an unwritten-hold event: ' + ($result.steps | ConvertTo-Json -Compress))    # SG4-F10, DEC-106 D3: FrameTiming is kept as installed; a switch names the change.
    $optedOut = [string[]]@('Core', 'Broker')
    $plainWant = $want.Replace('ADDLOCAL=Core,FrameTiming,Broker', 'ADDLOCAL=Core,Broker')
    foreach ($case in @(
            @{ name = 'keep-off'; installed = $optedOut; add = $false; remove = $false; want = $plainWant },
            @{ name = 'add'; installed = $optedOut; add = $true; remove = $false; want = $want },
            @{ name = 'unread-add'; installed = [string[]]@(); add = $true; remove = $false; want = $want })) {
        $result = Initialize-PerfyResult -Name 'msi-upgrade'
        Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name ('up-ft-' + $case.name)) -Products @($installedCode) -InstalledFeatures $case.installed -AddFrameTiming:$case.add -RemoveFrameTiming:$case.remove -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf
        $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
        Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith($case.want)) ('FrameTiming ' + $case.name + ': ' + ($result.steps | ConvertTo-Json -Compress))
    }
    # R4-F03: -RemoveFrameTiming over an installed FrameTiming takes the SG4-F08 path (559 kept without the
    # feature), so it is refused before msiexec, in both upgrade steps.
    foreach ($pawnioCase in $false, $true) {
        $result = Initialize-PerfyResult -Name 'msi-upgrade'
        $why = ''
        try { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name ('up-ft-remove-' + $pawnioCase)) -Products @($installedCode) -InstalledFeatures $all -RemoveFrameTiming -WithPawnio:$pawnioCase -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } catch { $why = $_.Exception.Message }
        Assert-That ($why.Contains('FrameTiming feature would be removed') -and $why.Contains('SG4-F08')) ('-RemoveFrameTiming over an installed FrameTiming is refused (pawnio ' + $pawnioCase + '): ' + $why)
        Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after the FrameTiming refusal'
    }
    # SG4-F08: with a package whose FrameTimingOff runs for a new product without FrameTiming, both upgrade steps
    # drop an installed FrameTiming on -RemoveFrameTiming (the step's machine-state check then requires 559 absent).
    $fixedFx = Initialize-StagingFixture -Name 'ft-off-fixed' -FrameTimingOff (& (Get-Module PerfyAdmin) { $script:PerfyFrameTimingOffCondition })
    foreach ($pawnioCase in $false, $true) {
        $result = Initialize-PerfyResult -Name 'msi-upgrade'
        Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fixedFx.staging -ReaderSid $reader -ResultFolder $fixedFx.results -PolicyLocation (Initialize-PolicySeam -Name ('up-ft-remove-fixed-' + $pawnioCase)) -Products @($installedCode) -InstalledFeatures $all -RemoveFrameTiming -WithPawnio:$pawnioCase -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf
        $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
        Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.Contains(' ADDLOCAL=Core,Broker ') -and $result.package.removesFrameTiming) ('-RemoveFrameTiming with a fixed package drops FrameTiming (pawnio ' + $pawnioCase + '): ' + ($result.steps | ConvertTo-Json -Compress))
    }
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-ft-remove-off') -Products @($installedCode) -InstalledFeatures $optedOut -RemoveFrameTiming -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith($plainWant)) ('-RemoveFrameTiming over an opt-out changes nothing: ' + ($result.steps | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-ft-unread') -Products @($installedCode) -InstalledFeatures ([string[]]@()) -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'unreadable installed features without a named change stop the upgrade'
    # R4-F04: over an unreadable state, -RemoveFrameTiming could drop an installed FrameTiming unseen (R4-F03).
    $why = ''
    try { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-ft-unread-remove') -Products @($installedCode) -InstalledFeatures ([string[]]@()) -RemoveFrameTiming -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('could not be read (Core is not reported)')) ('-RemoveFrameTiming over an unreadable state stops the upgrade: ' + $why)
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-ft-both') -Products @($installedCode) -InstalledFeatures $all -AddFrameTiming -RemoveFrameTiming -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'both switches are refused'
    $tampered = Initialize-StagingFixture -Name 'tampered-module'
    $record = Get-Content -LiteralPath ($tampered.package + '.lint.json') -Raw
    [System.IO.File]::WriteAllText(($tampered.package + '.lint.json'), $record.Replace($modules['LpcIO.bin'], ('9' * 64)), (New-Object System.Text.UTF8Encoding($false)))
    $staged = Get-PerfyStagedPackage -Bundle (Join-Path $tampered.staging 'bundle')
    Assert-Throw { Get-PerfyExpectedFile -Record $staged.record -Features @('FrameTiming', 'Broker') } 'a record whose module hash is not the pin is refused'
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    $why = ''
    try { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pipe') -Products @($installedCode) -InstalledFeatures $all -BrokerPipe $name -BrokerService $noBroker -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('\\.\pipe\' + $name + ' already exists')) ('a held broker pipe name stops the upgrade: ' + $why)
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after a held broker pipe name'
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up0') -Products ([string[]]@()) -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'an upgrade without an installed product is refused'
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up2') -Products ([string[]]@($installedCode, $packageCode)) -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'two installed products are refused'
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up1') -Products @($packageCode) -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'the package ProductCode installed already is refused'
    $plain = Initialize-StagingFixture -Name 'plain' -BrokerFeatures ''
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $plain.staging -ReaderSid $reader -ResultFolder $plain.results -PolicyLocation (Initialize-PolicySeam -Name 'upp') -Products @($installedCode) -InstalledFeatures $all -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'a package whose broker lacks rmsdk is refused'
    # Item 211 (D-03): PawnIO alone, without the AMD SDK: no RMSDK_DIR, and a record without broker_features rmsdk is
    # accepted; the expected RmsdkDir is the SDK folder on an AMD CPU only (the package's own default), and PawnioDir
    # is expected whenever PawnIO is found.
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $plain.staging -ReaderSid $reader -ResultFolder $plain.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-only') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -WithoutRmsdk -PriorMarks ([ordered]@{}) -HoldEvents @() -CpuVendor 'GenuineIntel' -PawnioFound $true -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    $wantOnly = ' ADDLOCAL=Core,FrameTiming,Broker PAWNIO_DIR="' + $pawnio + '"'
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith($wantOnly) -and -not $msiexec[0].detail.Contains('RMSDK_DIR')) ('PawnIO alone passes PAWNIO_DIR and no RMSDK_DIR: ' + ($result.steps | ConvertTo-Json -Compress))
    # Without RMSDK_DIR on a CPU that is not AMD's, the custom action keeps a stored RmsdkDir and sets none (BC-97: the
    # stored value is this machine's, read in the result's pre-state).
    $storedRmsdk = if (($null -ne $result.before.perfyKey) -and $result.before.perfyKey.Contains('rmsdkDir')) { [string]$result.before.perfyKey.rmsdkDir } else { '' }
    Assert-That (($result.rmsdkDir -ceq '') -and ($result.expectedRmsdkDir -ceq $storedRmsdk) -and ($result.expectedPawnioDir -ceq $pawnio)) ('on a CPU that is not AMD''s only a stored RmsdkDir is expected: ' + [string]$result.expectedRmsdkDir)
    $result = Initialize-PerfyResult -Name 'msi-upgrade-pawnio'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $plain.staging -ReaderSid $reader -ResultFolder $plain.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-only-amd') -Products @($installedCode) -InstalledFeatures $all -WithPawnio -WithoutRmsdk -PriorMarks ([ordered]@{}) -HoldEvents @() -CpuVendor 'AuthenticAMD' -PawnioFound $true -WhatIf
    Assert-That ($result.expectedRmsdkDir -ceq $sdk) ('on an AMD CPU the package configures the SDK folder: ' + [string]$result.expectedRmsdkDir)
    $why = ''
    try { Invoke-PerfyMsiUpgradeStep -Result (Initialize-PerfyResult -Name 'msi-upgrade') -Staging $plain.staging -ReaderSid $reader -ResultFolder $plain.results -PolicyLocation (Initialize-PolicySeam -Name 'up-no-rmsdk') -Products @($installedCode) -InstalledFeatures $all -WithoutRmsdk -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('-WithoutRmsdk needs -WithPawnio')) ('-WithoutRmsdk alone is refused: ' + $why)
    # Item 211: a routine upgrade (no -WithPawnio) expects the PawnIO folder when PawnIO is found (SetPerfyPawnioDefault).
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'up-pawnio-found') -Products @($installedCode) -InstalledFeatures $all -PriorMarks ([ordered]@{}) -HoldEvents @() -CpuVendor 'AuthenticAMD' -PawnioFound $true -WhatIf
    Assert-That (($result.pawnioDir -ceq '') -and ($result.expectedPawnioDir -ceq $pawnio) -and ($result.expectedRmsdkDir -ceq $sdk)) ('a routine upgrade expects the folders the package sets: ' + [string]$result.expectedPawnioDir)
    $seam = Initialize-PolicySeam -Name 'up-policy'
    $key = $hkcu.OpenSubKey($seam[0].path, $true)
    $key.SetValue('DisableRollback', 1, [Microsoft.Win32.RegistryValueKind]::DWord)
    $key.Dispose()
    $result = Initialize-PerfyResult -Name 'msi-upgrade'
    Assert-Throw { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation $seam -Products @($installedCode) -InstalledFeatures $all -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } 'a policy value stops the upgrade before msiexec'
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after a policy stop'
    # R25b-F04: a ProductVersion other than digits and dots stops the upgrade before msiexec.
    foreach ($bad in '0.1.99 beta', '0.1.99"', 'v0.1.99') {
        $badFx = Initialize-StagingFixture -Name ('bad-version-' + [array]::IndexOf(@('0.1.99 beta', '0.1.99"', 'v0.1.99'), $bad)) -ProductVersion $bad
        $result = Initialize-PerfyResult -Name 'msi-upgrade'
        $why = ''
        try { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $badFx.staging -ReaderSid $reader -ResultFolder $badFx.results -PolicyLocation (Initialize-PolicySeam -Name ('up-version-' + $badFx.staging.Length + [array]::IndexOf(@('0.1.99 beta', '0.1.99"', 'v0.1.99'), $bad))) -Products @($installedCode) -InstalledFeatures $all -PriorMarks ([ordered]@{}) -HoldEvents @() -WhatIf } catch { $why = $_.Exception.Message }
        Assert-That ($why.Contains('ProductVersion is not digits and dots') -and (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0)) ('a ProductVersion ' + $bad + ' stops the upgrade before msiexec: ' + $why)
    }
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    foreach ($pipe in $pipes) { $pipe.Dispose() }
    $hkcu.DeleteSubKeyTree($scratchKey, $false)
    $hkcu.Dispose()
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'MsiUpgrade tests passed'
exit 0
