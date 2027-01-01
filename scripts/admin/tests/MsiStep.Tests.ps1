# Behaviour tests of the staged MSI steps (msi-install, msi-uninstall, msi-uninstall-purge; M3b.7, SG2-39,
# SG2-40, SG2-43 to SG2-53). Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7,
# non-elevated. Nothing is installed: msiexec is never started (the steps run with -WhatIf), the policy reads
# use scratch keys under HKCU, the package fixture is a database with a Property table only, and the data-tree
# fixture lives under TEMP with the current user in place of Administrators.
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
# True when the block throws an error whose message contains the expected text (a negative test cannot pass on an
# unrelated failure).
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

if (Test-PerfyElevated) { Write-Output 'MsiStep tests must run non-elevated'; exit 1 }
$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$id = [guid]::NewGuid().ToString('N')
$scratchKey = 'Software\perfy-test-' + $id
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-msistep-' + $id)
$null = New-Item -ItemType Directory -Path $work
$script:PerfyServiceDaclForTest = & (Get-Module PerfyAdmin) { $script:PerfyServiceDacl }
$hkcu = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Registry64)

# A package fixture: a database with a Property table only (msiOpenDatabaseModeCreate), never installable. Every
# Windows Installer object is released here (FinalReleaseComObject), so msi.dll closes the file before this returns;
# leaving it to the garbage collector let a read of the new file fail with a sharing violation under load (BC-87).
# -FrameTimingOff: when given, an InstallExecuteSequence table with PerfyFrameTimingOff and its rollback twin under
# that condition (SG4-F08).
function Initialize-PackageFixture([string]$Path, [string]$UpgradeCode, [string]$FrameTimingOff = '') {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $null
    try {
        $db = $installer.OpenDatabase($Path, 3)
        $statements = @('CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL LOCALIZABLE PRIMARY KEY `Property`)')
        foreach ($row in @(@('ProductCode', '{11111111-2222-4333-8444-555555555555}'), @('ProductVersion', '0.1.99'), @('UpgradeCode', $UpgradeCode))) {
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
# A staging-like folder with bundle\payload\<package> and its lint record.
function Initialize-StagingFixture([string]$Name, [string]$Lint = 'ok', [string]$FrameTimingOff = '') {
    $staging = Join-Path $work $Name
    $payload = Join-Path $staging 'bundle\payload'
    $null = New-Item -ItemType Directory -Path $payload
    $package = Join-Path $payload 'perfy-0.1.99-x64.msi'
    Initialize-PackageFixture -Path $package -UpgradeCode '{C369DA8C-23C8-403C-84DD-C049264E65D2}' -FrameTimingOff $FrameTimingOff
    $record = [ordered]@{
        package                         = 'perfy-0.1.99-x64.msi'
        sha256                          = (Get-FixtureHash -Path $package)
        commit                          = '0123456789abcdef0123456789abcdef01234567'
        tree                            = 'clean'
        lint                            = $Lint
        'payload perfy-collector.exe'   = ('A' * 64)
        'payload perfy-agent.exe'       = ('B' * 64)
        'payload perfy.exe'             = ('C' * 64)
        'payload perfy-broker.exe'      = ('D' * 64)
        'payload perfy_setup.dll'       = ('E' * 64)
        'payload PresentMon-2.6.0-x64.exe' = ('F' * 64)
        'payload PresentMon-LICENSE.txt' = ('0' * 64)
        'payload THIRD-PARTY-NOTICES.txt' = ('1' * 64)
    }
    $modules = & (Get-Module PerfyAdmin) { $script:PerfyPawnioModules }
    foreach ($m in $modules.Keys) { $record['payload ' + $m] = $modules[$m] }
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

try {
    # --- reader SID shape (SG2-40; the custom action's own rule) -------------------------------------------------
    Assert-That (Test-PerfyReaderSidShape -Sid $reader) 'a canonical account SID is accepted'
    Assert-That (Test-PerfyReaderSidShape -Sid 'S-1-5-21-0-1-2-500') 'a zero part is accepted'
    # Item 211 (D-08): a Microsoft Entra ID account (S-1-12-1 and four sub-authorities) can be the reader.
    Assert-That (Test-PerfyReaderSidShape -Sid 'S-1-12-1-1111111111-2222222222-3333333333-4294967295') 'a Microsoft Entra account SID is accepted'
    Assert-That (Test-PerfySid -Sid 'S-1-12-1-1-2-3-4') 'a Microsoft Entra account SID is an account SID'
    foreach ($bad in 'S-1-5-18', 'S-1-5-21-1-2-3', 'S-1-5-21-01-2-3-4', 'S-1-5-21-1-2-3-4294967296', 'S-1-5-21-1-2-3-4 ',
        'S-1-12-1-1-2-3', 'S-1-12-1-1-2-3-4-5', 'S-1-12-2-1-2-3-4', 'S-1-12-1-01-2-3-4', 'S-1-5-21-1-2-3-4)(A;;FA;;;WD', '') {
        Assert-That (-not (Test-PerfyReaderSidShape -Sid $bad)) ('refused reader SID: ' + $bad)
    }
    Assert-That ((Get-PerfyReaderSid) -ceq $me) 'the helper prints the non-elevated session user SID'

    # --- Windows Installer policy on the HKCU seam (SG2-39, G-11) -------------------------------------------------
    $seam = Initialize-PolicySeam -Name 'empty'
    Assert-That ((Get-PerfyInstallerPolicy -Location $seam).found.Count -eq 0) 'an empty policy key passes'
    $absent = @([pscustomobject]@{ name = 'absent'; root = $hkcu; path = ($scratchKey + '\none\Installer'); needsHive = $false })
    Assert-That ((Get-PerfyInstallerPolicy -Location $absent).found.Count -eq 0) 'an absent policy key passes'
    $usersSeam = $hkcu.CreateSubKey($scratchKey + '\users')
    $unloaded = @([pscustomobject]@{ name = 'reader'; root = $usersSeam; path = 'S-1-5-21-9-9-9-1001\Software\Policies\Microsoft\Windows\Installer'; needsHive = $true })
    $r = Get-PerfyInstallerPolicy -Location $unloaded
    Assert-That (($r.found.Count -eq 0) -and ($r.notes -join ';').Contains('hive not loaded')) 'an unloaded reader hive is noted'
    $loaded = $usersSeam.CreateSubKey('S-1-5-21-9-9-9-1001\Software\Policies\Microsoft\Windows\Installer')
    $loaded.SetValue('DisableRollback', 1, [Microsoft.Win32.RegistryValueKind]::DWord)
    $loaded.Dispose()
    Assert-That ((Get-PerfyInstallerPolicy -Location $unloaded).found -ccontains 'reader\DisableRollback') 'a policy in the reader hive is detected'
    $names = @('AlwaysInstallElevated', 'EnableUserControl', 'DisableLUAInRepair', 'SecureRepairPolicy', 'SecureRepairAllowlist',
        'SecureRepairWhitelist', 'AllowLockdownBrowse', 'AllowLockdownMedia', 'AllowLockdownPatch', 'DisableRollback', 'Logging')
    foreach ($name in $names) {
        $seam = Initialize-PolicySeam -Name ('one-' + $name)
        $key = $hkcu.OpenSubKey($seam[0].path, $true)
        # Any data counts, a zero DWORD and a string included.
        if ($name -ceq 'Logging') { $key.SetValue($name, 'voicewarmup') } else { $key.SetValue($name, 0, [Microsoft.Win32.RegistryValueKind]::DWord) }
        $key.Dispose()
        $found = (Get-PerfyInstallerPolicy -Location $seam).found
        Assert-That (($found.Count -eq 1) -and ($found[0] -ceq ('one-' + $name + '\' + $name))) ('policy value detected: ' + $name)
        $result = Initialize-PerfyResult -Name 'test'
        Assert-Throw { Assert-PerfyInstallerPolicyClear -Result $result -ReaderSid $reader -Location $seam } ('the step stops on ' + $name)
        Assert-That (-not $result.steps[0].ok) ('the policy step is recorded as failed for ' + $name)
    }
    $seam = Initialize-PolicySeam -Name 'other'
    $key = $hkcu.OpenSubKey($seam[0].path, $true)
    $key.SetValue('MaxPatchCacheSize', 0, [Microsoft.Win32.RegistryValueKind]::DWord)
    $key.Dispose()
    Assert-That ((Get-PerfyInstallerPolicy -Location $seam).found.Count -eq 0) 'a value outside the list passes'
    $locations = Get-PerfyInstallerPolicyLocation -ReaderSid $reader
    Assert-That ((($locations | ForEach-Object { $_.name }) -join ',') -ceq ('HKLM,HKCU,HKU\' + $reader)) 'HKLM, HKCU and the reader hive are read'
    $platform = Get-PerfyInstallerPlatform
    Assert-That ($platform.msiDll -cmatch '\A5\.0\.[0-9]+\.[0-9]+\z') ('msi.dll version recorded: ' + $platform.msiDll)
    Assert-That ($platform.ubr -cmatch '\A[0-9]+\z') 'UBR recorded'

    # --- msiexec command lines and exit codes (SG2-40) ------------------------------------------------------------
    $pkg = 'C:\ProgramData\PerfyAdmin-20261004T120000Z-0123abcd\bundle\payload\perfy-0.1.84-x64.msi'
    $log = 'C:\ProgramData\PerfyAdmin-20261004T120000Z-0123abcd\results\msi-install.log'
    $a = Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('FrameTiming')
    Assert-That (($a -join ' ') -ceq ('/i ' + $pkg + ' /qn /norestart /l*vx ' + $log + ' READER_SID=' + $reader + ' ADDLOCAL=Core,FrameTiming')) ('install command: ' + ($a -join ' '))
    $a = Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader
    Assert-That ($a[-1] -ceq 'ADDLOCAL=Core') 'Core is always named'
    $line = ConvertTo-PerfyCommandLine -Path 'C:\Windows\System32\msiexec.exe' -Arguments $a
    Assert-That ($line.StartsWith('C:\Windows\System32\msiexec.exe /i ')) 'the command line starts with System32 msiexec'
    $code = '{11111111-2222-4333-8444-555555555555}'
    $u = Get-PerfyMsiexecArgument -Operation Uninstall -ProductCode $code -Log $log
    Assert-That (($u -join ' ') -ceq ('/x ' + $code + ' /qn /norestart /l*vx ' + $log)) ('uninstall command: ' + ($u -join ' '))
    $u = Get-PerfyMsiexecArgument -Operation Uninstall -ProductCode $code -Log $log -Purge
    Assert-That ($u[-1] -ceq 'PERFY_PURGE=1') 'purge only on request'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid 'S-1-5-18' } 'a service SID is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid ($reader + ' ADDLOCAL=ALL') } 'an injected property is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package '\\server\share\perfy.msi' -Log $log -ReaderSid $reader } 'a UNC package is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Install -Package $pkg -Log $log -ReaderSid $reader -Features @('ALL') } 'an unknown feature is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Uninstall -ProductCode '{1111}' -Log $log } 'a malformed ProductCode is refused'
    Assert-Throw { Get-PerfyMsiexecArgument -Operation Uninstall -ProductCode $code -Log 'C:\x\"y.log' } 'a quoted log path is refused'
    foreach ($case in @(@(0, $true, $false), @(3010, $true, $true), @(1603, $false, $false), @(1618, $false, $false), @(1641, $false, $false), @(1, $false, $false))) {
        $o = Get-PerfyMsiexecOutcome -ExitCode $case[0]
        Assert-That (($o.ok -eq $case[1]) -and ($o.reboot -eq $case[2])) ('exit code ' + $case[0])
    }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $none = Invoke-PerfyMsiexec -Arguments @('/i', $pkg, '/qn') -Staging $work -Tmp $work -WhatIf
    Assert-That (($null -eq $none) -and ($sw.ElapsedMilliseconds -lt 5000)) '-WhatIf starts no msiexec'
    $envmap = Get-PerfyMsiexecEnvironment -Tmp 'C:\x\tmp'
    Assert-That (($envmap['TEMP'] -ceq 'C:\x\tmp') -and ($envmap['PATH'] -cnotmatch '(?i)users')) 'msiexec gets a System32 PATH and the staging TEMP'

    # --- product lookup by UpgradeCode (packed GUIDs) ------------------------------------------------------------
    Assert-That ((ConvertTo-PerfyPackedGuid -Guid '{C369DA8C-23C8-403C-84DD-C049264E65D2}') -ceq 'C8AD963C8C32C30448DD0C9462E4562D') 'packed UpgradeCode'
    Assert-That ((ConvertFrom-PerfyPackedGuid -Packed 'C8AD963C8C32C30448DD0C9462E4562D') -ceq '{C369DA8C-23C8-403C-84DD-C049264E65D2}') 'unpacked UpgradeCode'
    $upgrades = $hkcu.CreateSubKey($scratchKey + '\UpgradeCodes\C8AD963C8C32C30448DD0C9462E4562D')
    $upgrades.SetValue((ConvertTo-PerfyPackedGuid -Guid $code), '')
    $upgrades.Dispose()
    $products = Get-PerfyRelatedProduct -Root $hkcu -Path @(($scratchKey + '\UpgradeCodes'), ($scratchKey + '\Absent'))
    Assert-That ((@($products) -join ',') -ceq $code) ('the product is found by its UpgradeCode: ' + (@($products) -join ','))
    $wxs = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\..\installer\perfy.wxs'))
    Assert-That ($wxs.Contains('UpgradeCode="C369DA8C-23C8-403C-84DD-C049264E65D2"')) 'the module UpgradeCode is the package UpgradeCode'

    # --- the staged package and its lint record (D-F01) -----------------------------------------------------------
    $fx = Initialize-StagingFixture -Name 'ok'
    $staged = Get-PerfyStagedPackage -Bundle (Join-Path $fx.staging 'bundle')
    Assert-That ($staged.package -ceq $fx.package) 'the staged package is found'
    $props = Get-PerfyMsiProperty -Package $fx.package -Name @('ProductCode', 'UpgradeCode', 'Missing')
    Assert-That (($props['UpgradeCode'] -ceq '{C369DA8C-23C8-403C-84DD-C049264E65D2}') -and ($null -eq $props['Missing'])) 'package properties are read read-only'
    $blessed = Initialize-StagingFixture -Name 'blessed' -Lint 'blessed'
    Assert-Throw { Get-PerfyStagedPackage -Bundle (Join-Path $blessed.staging 'bundle') } 'a blessed build is refused'
    $other = Initialize-StagingFixture -Name 'other'
    [System.IO.File]::AppendAllText($other.package, 'x')
    Assert-Throw { Get-PerfyStagedPackage -Bundle (Join-Path $other.staging 'bundle') } 'a record of another file is refused'
    $two = Initialize-StagingFixture -Name 'two'
    Copy-Item -LiteralPath $two.package -Destination (Join-Path (Split-Path -Parent $two.package) 'perfy-0.1.98-x64.msi')
    Assert-Throw { Get-PerfyStagedPackage -Bundle (Join-Path $two.staging 'bundle') } 'two packages are refused'
    $norecord = Initialize-StagingFixture -Name 'norecord'
    Remove-Item -LiteralPath ($norecord.package + '.lint.json')
    Assert-Throw { Get-PerfyStagedPackage -Bundle (Join-Path $norecord.staging 'bundle') } 'a package without its record is refused'

    # --- installed files against the audited hashes ---------------------------------------------------------------
    $expected = Get-PerfyExpectedFile -Record $staged.record -Features @('FrameTiming')
    Assert-That ((@($expected.Keys) -join ',') -ceq 'perfy-collector.exe,perfy-agent.exe,perfy.exe,THIRD-PARTY-NOTICES.txt,PresentMon-2.6.0-x64.exe,PresentMon-LICENSE.txt') 'Core files and PresentMon with FrameTiming, without the broker and never the setup DLL'
    Assert-That ((@((Get-PerfyExpectedFile -Record $staged.record -Features @()).Keys) -join ',') -ceq 'perfy-collector.exe,perfy-agent.exe,perfy.exe,THIRD-PARTY-NOTICES.txt') 'the executables and the third-party notices, no PresentMon without FrameTiming'
    Assert-That (@((Get-PerfyExpectedFile -Record $staged.record -Features @('Broker')).Keys) -ccontains 'perfy-broker.exe') 'the broker only with Broker'
    $broker = Get-PerfyExpectedFile -Record $staged.record -Features @('Broker')
    Assert-That ((@($broker.Keys | Where-Object { $_.StartsWith('pawnio\') }) -join ',') -ceq 'pawnio\LpcIO.bin,pawnio\AMDFamily17.bin,pawnio\SmbusPIIX4.bin,pawnio\COPYING') 'the PawnIO modules in pawnio\ only with Broker'
    Assert-That ($broker['pawnio\COPYING'] -ceq $staged.record['payload COPYING']) 'a module hash comes from the record'
    $folder = Join-Path $work 'installed'
    $null = New-Item -ItemType Directory -Path $folder
    $hashes = [ordered]@{}
    foreach ($n in 'perfy-collector.exe', 'perfy-agent.exe', 'perfy.exe', 'THIRD-PARTY-NOTICES.txt') {
        [System.IO.File]::WriteAllText((Join-Path $folder $n), $n)
        $hashes[$n] = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $folder $n)).Hash
    }
    Assert-That (@(Get-PerfyFileProblem -Folder $folder -Expected $hashes).Count -eq 0) 'the expected files pass'
    [System.IO.File]::WriteAllText((Join-Path $folder 'perfy.exe'), 'changed')
    [System.IO.File]::WriteAllText((Join-Path $folder 'extra.dll'), 'x')
    Remove-Item -LiteralPath (Join-Path $folder 'perfy-agent.exe')
    $p = (Get-PerfyFileProblem -Folder $folder -Expected $hashes) -join '; '
    Assert-That ($p.Contains('perfy.exe has SHA-256') -and $p.Contains('unexpected extra.dll') -and $p.Contains('missing perfy-agent.exe')) ('file problems: ' + $p)
    # One expected subfolder level (the Broker feature's pawnio folder, M9.14).
    $nested = Join-Path $work 'nested'
    $null = New-Item -ItemType Directory -Path (Join-Path $nested 'pawnio')
    [System.IO.File]::WriteAllText((Join-Path $nested 'a.exe'), 'a')
    [System.IO.File]::WriteAllText((Join-Path $nested 'pawnio\m.bin'), 'm')
    $nestedHashes = [ordered]@{
        'a.exe'        = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $nested 'a.exe')).Hash
        'pawnio\m.bin' = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $nested 'pawnio\m.bin')).Hash
    }
    $p = @(Get-PerfyFileProblem -Folder $nested -Expected $nestedHashes)
    Assert-That ($p.Count -eq 0) ('an expected subfolder passes: ' + ($p -join '; '))
    $p = (Get-PerfyFileProblem -Folder $nested -Expected ([ordered]@{ 'a.exe' = $nestedHashes['a.exe'] })) -join '; '
    Assert-That ($p -ceq 'unexpected pawnio') ('an unexpected subfolder is reported, not entered: ' + $p)
    [System.IO.File]::WriteAllText((Join-Path $nested 'pawnio\m.bin'), 'changed')
    [System.IO.File]::WriteAllText((Join-Path $nested 'pawnio\x.bin'), 'x')
    $null = New-Item -ItemType Directory -Path (Join-Path $nested 'pawnio\deeper')
    $p = (Get-PerfyFileProblem -Folder $nested -Expected $nestedHashes) -join '; '
    Assert-That ($p.Contains('pawnio\m.bin has SHA-256') -and $p.Contains('unexpected pawnio\x.bin') -and $p.Contains('unexpected pawnio\deeper')) ('subfolder file problems: ' + $p)
    Remove-Item -LiteralPath (Join-Path $nested 'pawnio') -Recurse -Force
    $p = (Get-PerfyFileProblem -Folder $nested -Expected $nestedHashes) -join '; '
    Assert-That ($p -ceq 'missing pawnio\m.bin') ('a missing subfolder reports its files: ' + $p)
    # BC-2942 (item 217): the broker's helpers folder holds copies of the audited perfy-broker.exe, or nothing.
    $withHelpers = Join-Path $work 'with-helpers'
    $null = New-Item -ItemType Directory -Path (Join-Path $withHelpers 'helpers')
    [System.IO.File]::WriteAllText((Join-Path $withHelpers 'perfy-broker.exe'), 'broker image')
    $brokerHash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $withHelpers 'perfy-broker.exe')).Hash
    $brokerOnly = [ordered]@{ 'perfy-broker.exe' = $brokerHash }
    $p = @(Get-PerfyFileProblem -Folder $withHelpers -Expected $brokerOnly -HelperImageHash $brokerHash)
    Assert-That ($p.Count -eq 0) ('an empty helpers folder passes: ' + ($p -join '; '))
    Copy-Item -LiteralPath (Join-Path $withHelpers 'perfy-broker.exe') -Destination (Join-Path $withHelpers 'helpers\perfy-broker-0123456789abcdef.exe')
    $p = @(Get-PerfyFileProblem -Folder $withHelpers -Expected $brokerOnly -HelperImageHash $brokerHash)
    Assert-That ($p.Count -eq 0) ('a copy of the audited broker passes: ' + ($p -join '; '))
    $p = (Get-PerfyFileProblem -Folder $withHelpers -Expected $brokerOnly) -join '; '
    Assert-That ($p -ceq 'unexpected helpers') ('without the Broker feature the helpers folder is unexpected: ' + $p)
    [System.IO.File]::WriteAllText((Join-Path $withHelpers 'helpers\perfy-broker-fedcba9876543210.exe'), 'other image')
    [System.IO.File]::WriteAllText((Join-Path $withHelpers 'helpers\perfy-broker-AAAAAAAAAAAAAAAA.exe'), 'broker image')
    [System.IO.File]::WriteAllText((Join-Path $withHelpers 'helpers\perfy-broker-4242.tmp'), 'broker image')
    $null = New-Item -ItemType Directory -Path (Join-Path $withHelpers 'helpers\deeper')
    $p = (Get-PerfyFileProblem -Folder $withHelpers -Expected $brokerOnly -HelperImageHash $brokerHash) -join '; '
    Assert-That ($p.Contains('helpers\perfy-broker-fedcba9876543210.exe has SHA-256') -and $p.Contains('unexpected helpers\perfy-broker-AAAAAAAAAAAAAAAA.exe') -and $p.Contains('unexpected helpers\perfy-broker-4242.tmp') -and $p.Contains('unexpected helpers\deeper') -and -not $p.Contains('0123456789abcdef')) ('helper copy problems: ' + $p)
    $linked = Join-Path $work 'linked-helpers'
    $null = New-Item -ItemType Directory -Path $linked
    [System.IO.File]::WriteAllText((Join-Path $linked 'perfy-broker.exe'), 'broker image')
    $null = New-Item -ItemType Junction -Path (Join-Path $linked 'helpers') -Target (Join-Path $withHelpers 'helpers')
    $p = (Get-PerfyFileProblem -Folder $linked -Expected $brokerOnly -HelperImageHash $brokerHash) -join '; '
    Assert-That ($p -ceq 'reparse point helpers') ('a helpers junction is reported, not entered: ' + $p)
    $installed = Join-Path $work 'installed-broker'
    $null = New-Item -ItemType Directory -Path (Join-Path $installed 'helpers')
    $brokerFiles = Get-PerfyExpectedFile -Record $staged.record -Features @('Broker')
    $p = (Get-PerfyInstallFolderProblem -Record $staged.record -Features @('Broker') -Folder $installed) -join '; '
    Assert-That ((-not $p.Contains('unexpected helpers')) -and $p.Contains('missing perfy-broker.exe')) ('the files step accepts the helpers folder with the Broker feature: ' + $p)
    $p = (Get-PerfyInstallFolderProblem -Record $staged.record -Features @() -Folder $installed) -join '; '
    Assert-That ($p.Contains('unexpected helpers')) ('and refuses it without: ' + $p)
    Assert-That ($brokerFiles.Contains('perfy-broker.exe')) 'the broker hash the helpers are checked against comes from the record'

    # --- design strings (BC-72: the same literals as the Rust tests) -----------------------------------------------
    $svc = 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743'
    Assert-That ((Get-PerfyDataTreeDacl -Entry Root) -ceq ('D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;;0x001200A9;;;' + $svc + ')')) 'root DACL'
    Assert-That ((Get-PerfyDataTreeDacl -Entry Sub) -ceq ('D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;OICI;0x001301BF;;;' + $svc + ')')) 'data and logs DACL'
    Assert-That ((Get-PerfyDataTreeDacl -Entry Config) -ceq ('D:P(A;;FA;;;S-1-5-18)(A;;FA;;;S-1-5-32-544)(A;;0x00120089;;;' + $svc + ')')) 'config.toml DACL'
    Assert-That ((ConvertTo-PerfyCanonicalDacl -Sddl 'D:(A;;CCLCSWRPWPDTLOCRRC;;;S-1-5-18)') -ceq (ConvertTo-PerfyCanonicalDacl -Sddl 'D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)')) 'aliases and SIDs compare equal'
    Assert-That ((ConvertTo-PerfyCanonicalDacl -Sddl 'D:PAI(A;;FA;;;SY)') -ceq 'D:P(A;;FA;;;SY)') 'AI is ignored, P is kept'
    Assert-That ((ConvertTo-PerfyCanonicalDacl -Sddl 'D:AI(A;;FA;;;SY)') -cne 'D:P(A;;FA;;;SY)') 'an unprotected DACL differs'
    # SG2R-F01: real sc.exe sdshow output, with rights that contain S (SW, SD) and an S: section after the DACL.
    $want = ConvertTo-PerfyCanonicalDacl -Sddl $script:PerfyServiceDaclForTest
    $designed = $script:PerfyServiceDaclForTest + 'S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)'
    Assert-That ((Get-PerfySddlDacl -Sddl $designed) -ceq $want) 'the designed service DACL is read up to S:'
    Assert-That ((Get-PerfySddlDacl -Sddl ("`r`n" + $script:PerfyServiceDaclForTest + "`r`n")) -ceq $want) 'sdshow line breaks are ignored'
    $spooler = 'D:(A;;CCLCSWLOCRRC;;;AU)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPWPDTLOCRRC;;;SY)'
    Assert-That ((Get-PerfySddlDacl -Sddl $spooler) -ceq (ConvertTo-PerfyCanonicalDacl -Sddl $spooler)) 'a DACL without S: is read whole'
    Assert-That ((Get-PerfySddlDacl -Sddl $spooler) -cne $want) 'another service DACL differs'
    Assert-That ((Get-PerfySddlDacl -Sddl ('O:SYG:SY' + $spooler + 'S:(AU;FA;FA;;;WD)')) -ceq (ConvertTo-PerfyCanonicalDacl -Sddl $spooler)) 'owner and group sections before D: are skipped'
    Assert-That ((Get-PerfySddlDacl -Sddl '') -ceq '') 'no DACL gives an empty string'
    Assert-That ((Get-PerfySddlDacl -Sddl 'D:(A;;CC;;;SY') -ceq '') 'an unterminated ACE gives an empty string'
    Assert-That ((Get-PerfySddlDacl -Sddl '[SC] OpenService FAILED 1060') -ceq '') 'an sc.exe error message gives an empty string'

    # --- data tree on a TEMP fixture (the current user in place of Administrators) --------------------------------
    $root = Join-Path $work 'Perfy'
    $admins = @('S-1-5-18', $me)
    $null = New-PerfyProtectedFolder -Path $root -Sddl ('O:' + $me + (Get-PerfyDataTreeDacl -Entry Root -Admins $admins))
    foreach ($sub in 'data', 'logs') { $null = New-PerfyProtectedFolder -Path (Join-Path $root $sub) -Sddl ('O:' + $me + (Get-PerfyDataTreeDacl -Entry Sub -Admins $admins)) }
    $config = Join-Path $root 'config.toml'
    [System.IO.File]::WriteAllText($config, "config_version = 1`n")
    $fs = New-Object System.Security.AccessControl.FileSecurity
    $fs.SetSecurityDescriptorSddlForm((Get-PerfyDataTreeDacl -Entry Config -Admins $admins))
    Set-Acl -LiteralPath $config -AclObject $fs
    $tree = @(Get-PerfyDataTreeProblem -Root $root -Owners @($me) -Admins $admins)
    Assert-That ($tree.Count -eq 0) ('the designed tree passes: ' + ($tree -join '; '))
    $tree = @(Get-PerfyDataTreeProblem -Root $root -Admins $admins)
    Assert-That (($tree -join ';').Contains('is owned by')) 'an owner other than SYSTEM or Administrators is reported'
    Set-PerfyItemDacl -Path (Join-Path $root 'logs') -Sddl ((Get-PerfyDataTreeDacl -Entry Sub -Admins $admins) + '(A;;0x2;;;S-1-5-11)')
    $tree = @(Get-PerfyDataTreeProblem -Root $root -Owners @($me) -Admins $admins)
    Assert-That (($tree.Count -eq 1) -and $tree[0].Contains('logs')) ('a widened logs DACL is reported: ' + ($tree -join '; '))
    $tree = @(Get-PerfyDataTreeProblem -Root (Join-Path $work 'nothing') -Owners @($me) -Admins $admins)
    Assert-That ($tree.Count -eq 4) 'a missing tree reports every entry'

    # --- service configuration (SG2-48 to SG2-50) -----------------------------------------------------------------
    $fa = [byte[]](0x80, 0x51, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0x14, 0, 0, 0, 1, 0, 0, 0, 0x88, 0x13, 0, 0, 1, 0, 0, 0, 0x30, 0x75, 0, 0, 1, 0, 0, 0, 0x60, 0xEA, 0, 0)
    $decoded = ConvertFrom-PerfyFailureActionList -Bytes $fa
    Assert-That (($decoded.resetSeconds -eq 86400) -and ((($decoded.actions | ForEach-Object { [string]$_.delayMs }) -join ',') -ceq '5000,30000,60000')) 'failure actions decode'
    Assert-Throw { ConvertFrom-PerfyFailureActionList -Bytes ([byte[]](1, 2, 3)) } 'a short failure-actions value is refused'
    $designed = [ordered]@{
        Type = 16; Start = 2; ErrorControl = 1; ImagePath = '"C:\Program Files\Perfy\perfy-collector.exe" --service'
        ObjectName = 'NT SERVICE\Perfy'; ServiceSidType = 1; RequiredPrivileges = [string[]]@('SeChangeNotifyPrivilege')
        PreshutdownTimeout = 10000; FailureActions = $fa; FailureActionsOnNonCrashFailures = 1
        FailureCommand = $null; RebootMessage = $null; DelayedAutostart = $null
    }
    Assert-That (@(Get-PerfyServiceRegistryProblem -Values $designed).Count -eq 0) ('the designed service passes: ' + ((Get-PerfyServiceRegistryProblem -Values $designed) -join '; '))
    foreach ($change in @(
            @('ObjectName', 'LocalSystem'), @('RequiredPrivileges', [string[]]@('SeChangeNotifyPrivilege', 'SeImpersonatePrivilege')),
            @('ServiceSidType', 0), @('ImagePath', 'C:\Program Files\Perfy\perfy-collector.exe --service'), @('Start', 3),
            @('FailureCommand', 'cmd.exe'), @('DelayedAutostart', 1), @('FailureActionsOnNonCrashFailures', 0))) {
        $copy = [ordered]@{}
        foreach ($k in $designed.Keys) { $copy[$k] = $designed[$k] }
        $copy[$change[0]] = $change[1]
        Assert-That (@(Get-PerfyServiceRegistryProblem -Values $copy).Count -gt 0) ('service deviation reported: ' + $change[0])
    }
    $short = $fa.Clone()
    $short[24] = 0x10
    $copy = [ordered]@{}
    foreach ($k in $designed.Keys) { $copy[$k] = $designed[$k] }
    $copy['FailureActions'] = $short
    Assert-That (((Get-PerfyServiceRegistryProblem -Values $copy) -join ';').Contains('FailureActions')) 'a changed restart delay is reported'
    Assert-That (@(Get-PerfyServiceRegistryProblem -Values $null)[0].Contains('does not exist')) 'a missing service is reported'
    Assert-That ($null -eq (Read-PerfyServiceRegistry -Name ('perfy-test-' + $id))) 'a missing service reads as nothing'

    # --- machine states after install and uninstall (SG2-43, SG2-51, SG2-53) -------------------------------------
    $member = { param($m) [ordered]@{ member = $m; detail = '' } }
    $installed = [ordered]@{
        services    = [string[]]@('Perfy')
        memberships = [ordered]@{ 'S-1-5-32-544' = (& $member $false); 'S-1-5-32-558' = (& $member $true); 'S-1-5-32-559' = (& $member $true) }
        perfyKey    = [ordered]@{ values = [string[]]@('ReaderSid', 'StartMenuShortcut'); subkeys = [string[]]@(); reader = $reader; dacl = (ConvertTo-PerfyCanonicalDacl -Sddl 'D:P(A;CI;KA;;;S-1-5-18)(A;CI;KA;;;S-1-5-32-544)(A;CI;KR;;;S-1-5-32-545)(A;CI;KR;;;S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743)') }
        runValue    = '"C:\Program Files\Perfy\perfy-agent.exe" --supervise'
        eventSource = [ordered]@{ messageFile = '%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll'; types = 7 }
        installFolder = [string[]]@('perfy-agent.exe', 'perfy-collector.exe', 'perfy.exe', 'THIRD-PARTY-NOTICES.txt')
        installFolderExists = $true
        dataEntries = [string[]]@('Perfy')
        products    = [string[]]@($code)
    }
    $p = @(Get-PerfyInstalledStateProblem -State $installed -ReaderSid $reader -Features @('FrameTiming'))
    Assert-That ($p.Count -eq 0) ('the designed install passes: ' + ($p -join '; '))
    $p = @(Get-PerfyInstalledStateProblem -State $installed -ReaderSid $reader)
    Assert-That (($p -join ';').Contains('S-1-5-32-559')) '559 without FrameTiming is reported'
    # SG2R-F02: zero products is a problem, not one product ($null counted as 1 by @()).
    $none = [ordered]@{}; foreach ($k in $installed.Keys) { $none[$k] = $installed[$k] }
    $none.products = [string[]]@()
    $p = @(Get-PerfyInstalledStateProblem -State $none -ReaderSid $reader -Features @('FrameTiming'))
    Assert-That (($p -join ';').Contains('products for the UpgradeCode')) 'an install without a registered product is reported'
    # SG5-F14: without Broker, a stored RmsdkDir or PawnioDir is reported; RmsdkDisabled and PawnioDisabled may stay.
    $kept = [ordered]@{}; foreach ($k in $installed.Keys) { $kept[$k] = $installed[$k] }
    $keptKey = [ordered]@{}; foreach ($k in $installed.perfyKey.Keys) { $keptKey[$k] = $installed.perfyKey[$k] }
    $keptKey.values = [string[]]@('PawnioDir', 'ReaderSid', 'RmsdkDir', 'StartMenuShortcut')
    $keptKey.rmsdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
    $keptKey.pawnioDir = 'C:\Program Files\PawnIO'
    $kept.perfyKey = $keptKey
    $p = (Get-PerfyInstalledStateProblem -State $kept -ReaderSid $reader -Features @('FrameTiming')) -join ';'
    Assert-That ($p.Contains('RmsdkDir is set without the Broker feature') -and $p.Contains('PawnioDir is set without the Broker feature')) ('folders left without Broker are reported: ' + $p)
    $keptKey.values = [string[]]@('PawnioDisabled', 'ReaderSid', 'RmsdkDisabled', 'StartMenuShortcut')
    $keptKey.rmsdkDir = ''
    $keptKey.pawnioDir = ''
    $p = @(Get-PerfyInstalledStateProblem -State $kept -ReaderSid $reader -Features @('FrameTiming'))
    Assert-That ($p.Count -eq 0) ('the Disabled records may stay without Broker: ' + ($p -join '; '))
    # Item 211 (D-03): with Broker, RmsdkDir is compared with -RmsdkDir ('' = absent: PawnIO alone on a CPU that is
    # not AMD's); the default is the pinned SDK folder.
    $alone = [ordered]@{}; foreach ($k in $installed.Keys) { $alone[$k] = $installed[$k] }
    $aloneKey = [ordered]@{}; foreach ($k in $installed.perfyKey.Keys) { $aloneKey[$k] = $installed.perfyKey[$k] }
    $aloneKey.values = [string[]]@('PawnioDir', 'ReaderSid', 'StartMenuShortcut')
    $aloneKey.rmsdkDir = ''
    $aloneKey.pawnioDir = 'C:\Program Files\PawnIO'
    $alone.perfyKey = $aloneKey
    $p = (Get-PerfyInstalledStateProblem -State $alone -ReaderSid $reader -Features @('FrameTiming', 'Broker') -PawnioDir 'C:\Program Files\PawnIO') -join ';'
    Assert-That ($p.Contains('RmsdkDir is absent, not C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin')) ('a missing SDK folder is reported by default: ' + $p)
    $p = (Get-PerfyInstalledStateProblem -State $alone -ReaderSid $reader -Features @('FrameTiming', 'Broker') -RmsdkDir '' -PawnioDir 'C:\Program Files\PawnIO') -join ';'
    Assert-That (-not $p.Contains('RmsdkDir') -and -not $p.Contains('PawnioDir')) ('PawnIO alone passes with -RmsdkDir empty: ' + $p)
    $live = Get-PerfyMachineState
    Assert-That ($live.products -is [string[]]) 'the machine state keeps the product list an array, even when empty'
    $installed.memberships['S-1-5-32-544'] = & $member $true
    $installed.perfyKey.subkeys = [string[]]@('Setup')
    $p = (Get-PerfyInstalledStateProblem -State $installed -ReaderSid $reader -Features @('FrameTiming')) -join ';'
    Assert-That ($p.Contains('S-1-5-32-544') -and $p.Contains('Setup')) ('Administrators and a left journal are reported: ' + $p)
    $removed = [ordered]@{
        services = [string[]]@(); memberships = [ordered]@{ 'S-1-5-32-558' = (& $member $false) }; perfyKey = $null; runValue = $null
        eventSource = $null; installFolder = [string[]]@(); installFolderExists = $false; dataEntries = [string[]]@('Perfy'); products = [string[]]@()
    }
    Assert-That (@(Get-PerfyRemovedStateProblem -State $removed).Count -eq 0) 'an uninstall keeping data passes'
    Assert-That (@(Get-PerfyRemovedStateProblem -State $removed -Purged).Count -eq 1) 'a data root left after a purge is reported'
    # 484 (R475-F4): a key holding only the broker's safety marks is what a real uninstall leaves; anything
    # else in it is a leftover.
    $removed.perfyKey = [ordered]@{ values = [string[]]@('RmsdkDisabled', 'PawnioDisabled'); subkeys = [string[]]@() }
    Assert-That (@(Get-PerfyRemovedStateProblem -State $removed).Count -eq 0) 'a key holding only the safety marks passes'
    $removed.perfyKey = [ordered]@{ values = [string[]]@('RmsdkDisabled', 'ReaderSid'); subkeys = [string[]]@() }
    Assert-That ((@(Get-PerfyRemovedStateProblem -State $removed) -join ';') -ceq 'HKLM\SOFTWARE\Perfy remains') 'another value beside a mark is reported'
    $removed.perfyKey = [ordered]@{ values = [string[]]@('PawnioDisabled'); subkeys = [string[]]@('Setup') }
    Assert-That ((@(Get-PerfyRemovedStateProblem -State $removed) -join ';') -ceq 'HKLM\SOFTWARE\Perfy remains') 'a journal left beside a mark is reported'
    $removed.perfyKey = [ordered]@{ values = [string[]]@(); subkeys = [string[]]@() }
    Assert-That ((@(Get-PerfyRemovedStateProblem -State $removed) -join ';') -ceq 'HKLM\SOFTWARE\Perfy remains') 'an empty key is reported'
    $removed.perfyKey = $null
    $removed.memberships['S-1-5-32-558'] = & $member $true
    $removed.runValue = 'x'
    Assert-That (@(Get-PerfyRemovedStateProblem -State $removed).Count -eq 2) 'a left membership and Run value are reported'

    # --- SG6D-F06: the other objects SG6-06 names ---------------------------------------------------------------
    $now = [DateTime]::new(2026, 10, 16, 9, 0, 0, [DateTimeKind]::Utc)
    $clean = [ordered]@{
        services = [string[]]@(); memberships = [ordered]@{ 'S-1-5-32-558' = (& $member $false) }; perfyKey = $null; runValue = $null
        eventSource = $null; brokerEventSource = $null; installFolder = [string[]]@(); installFolderExists = $false; dataEntries = [string[]]@('Perfy')
        products = [string[]]@(); stagingFolders = [string[]]@('PerfyAdmin-20261016T085500Z-0123abcd', 'PerfyAdmin-20261010T120000Z-89abcdef')
        exploitProtection = [string[]]@(); pipes = [string[]]@(); etw = [ordered]@{ read = $true; perfyPm = $false; detail = '' }
        arpEntries = [string[]]@(); localPackages = [string[]]@(); knownPackagesLeft = [string[]]@()
    }
    $p = @(Get-PerfyRemovedStateProblem -State $clean -Now $now)
    Assert-That ($p.Count -eq 0) ('a clean uninstall with this run''s and a 6-day-old staging folder passes: ' + ($p -join '; '))
    $cases = @(
        @('brokerEventSource', [ordered]@{ messageFile = '%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll'; types = 7 }, 'the PerfyBroker event source remains'),
        @('exploitProtection', [string[]]@('Registry64:perfy-collector.exe'), 'Exploit-protection entries remain: Registry64:perfy-collector.exe'),
        @('pipes', [string[]]@('Perfy.Collector.v1'), 'pipes remain: Perfy.Collector.v1'),
        @('etw', [ordered]@{ read = $true; perfyPm = $true; detail = '' }, 'the Perfy_PM ETW session remains'),
        @('etw', [ordered]@{ read = $false; perfyPm = $false; detail = 'Access denied' }, 'the ETW sessions could not be read: Access denied'),
        @('arpEntries', [string[]]@('Registry64:{11111111-2222-3333-4444-555555555555}'), 'Add/Remove Programs entries remain: Registry64:{11111111-2222-3333-4444-555555555555}'),
        @('localPackages', [string[]]@('C:\Windows\Installer\1a2b3c.msi'), 'cached packages are still registered: C:\Windows\Installer\1a2b3c.msi'),
        @('knownPackagesLeft', [string[]]@('C:\Windows\Installer\1a2b3c.msi'), 'cached packages remain: C:\Windows\Installer\1a2b3c.msi'),
        @('stagingFolders', [string[]]@('PerfyAdmin-20261008T085959Z-0123abcd'), 'staging folders older than 7 days remain: PerfyAdmin-20261008T085959Z-0123abcd'),
        @('stagingFolders', [string[]]@('PerfyAdmin-not-a-stamp'), 'staging folders older than 7 days remain: PerfyAdmin-not-a-stamp')
    )
    foreach ($c in $cases) {
        $s = [ordered]@{}; foreach ($k in $clean.Keys) { $s[$k] = $clean[$k] }
        $s[$c[0]] = $c[1]
        $p = @(Get-PerfyRemovedStateProblem -State $s -Now $now)
        Assert-That (($p.Count -eq 1) -and ($p[0] -ceq $c[2])) ('a left ' + $c[0] + ' is reported as "' + $c[2] + '": ' + ($p -join '; '))
    }
    # R474-F2: the staging folders are judged by the rule of the cleanup (Remove-PerfyOldStaging): a folder with a
    # staging name that a standard user created in ProgramData is recorded, not judged, and never fails machine-state
    # (before, its name alone failed every later msi-uninstall); an owned one is judged by its creation time, as the
    # cleanup removes it. This test runs as a standard account, so its folders are "foreign" with the production
    # owners and judged with -OwnerSid set to this account.
    $stagingRoot = Join-Path $work 'staging-root'
    $planted = Join-Path $stagingRoot 'PerfyAdmin-20200101T000000Z-deadbeef'
    $young = Join-Path $stagingRoot 'PerfyAdmin-20200102T000000Z-0123abcd'
    $null = New-Item -ItemType Directory -Path $planted, $young
    (Get-Item -LiteralPath $planted).CreationTimeUtc = [DateTime]::UtcNow.AddDays(-30)
    $null = New-Item -ItemType Junction -Path (Join-Path $stagingRoot 'PerfyAdmin-20200103T000000Z-89abcdef') -Target $young
    $null = New-Item -ItemType Directory -Path (Join-Path $stagingRoot 'PerfyAdmin-not-a-staging-name')
    $foreignState = Get-PerfyStagingFolderState -Root $stagingRoot
    Assert-That ((@($foreignState.folders).Count -eq 0) -and ((@($foreignState.foreign) -join '|') -ceq 'PerfyAdmin-20200101T000000Z-deadbeef (owned by an account other than Administrators or SYSTEM)|PerfyAdmin-20200102T000000Z-0123abcd (owned by an account other than Administrators or SYSTEM)|PerfyAdmin-20200103T000000Z-89abcdef (a reparse point)')) ('folders a standard user created are foreign: ' + ($foreignState | ConvertTo-Json -Compress))
    $s = [ordered]@{}; foreach ($k in $clean.Keys) { $s[$k] = $clean[$k] }
    $s.stagingFolders = $foreignState.folders; $s.stagingCreated = $foreignState.created; $s.foreignStagingFolders = $foreignState.foreign
    $p = @(Get-PerfyRemovedStateProblem -State $s -Now $now)
    Assert-That ($p.Count -eq 0) ('a planted staging name does not fail machine-state: ' + ($p -join '; '))
    $ownState = Get-PerfyStagingFolderState -Root $stagingRoot -OwnerSid @($me)
    Assert-That (((@($ownState.folders) -join '|') -ceq 'PerfyAdmin-20200101T000000Z-deadbeef|PerfyAdmin-20200102T000000Z-0123abcd') -and (@($ownState.foreign).Count -eq 1)) ('the owned folders are the cleanup''s: ' + ($ownState | ConvertTo-Json -Compress))
    $s.stagingFolders = $ownState.folders; $s.stagingCreated = $ownState.created; $s.foreignStagingFolders = $ownState.foreign
    $p = @(Get-PerfyRemovedStateProblem -State $s)
    Assert-That (($p.Count -eq 1) -and ($p[0] -ceq 'staging folders older than 7 days remain: PerfyAdmin-20200101T000000Z-deadbeef')) ('an owned folder is judged by its creation time, not its name: ' + ($p -join '; '))
    # The cleanup removes exactly the folder the check reported; then the check passes.
    Remove-PerfyOldStaging -Root $stagingRoot -OwnerSid @($me)
    $after = Get-PerfyStagingFolderState -Root $stagingRoot -OwnerSid @($me)
    $s.stagingFolders = $after.folders; $s.stagingCreated = $after.created; $s.foreignStagingFolders = $after.foreign
    Assert-That ((-not (Test-Path -LiteralPath $planted)) -and (Test-Path -LiteralPath $young) -and (@(Get-PerfyRemovedStateProblem -State $s).Count -eq 0)) ('the cleanup removes what the check reports: ' + ($after | ConvertTo-Json -Compress))
    # R474 follow-up: the uninstall entry scripts run their own cleanup before the step judges the staging folders, so
    # an administrator's staging folder 8 days old (from a staged run 8 days ago) is removed, not reported. The two
    # calls run here in the order msi-uninstall.ps1 makes them, the cleanup and the state read on a scratch root
    # (seams; this account stands for Administrators). Before the change the step came first and machine-state
    # failed on that folder.
    $orderRoot = Join-Path $work 'order-root'
    $eightDays = Join-Path $orderRoot 'PerfyAdmin-20200101T000000Z-0badc0de'
    $thisRun = Join-Path $orderRoot 'PerfyAdmin-20200102T000000Z-c0ffee00'
    $null = New-Item -ItemType Directory -Path $eightDays, $thisRun
    (Get-Item -LiteralPath $eightDays).CreationTimeUtc = [DateTime]::UtcNow.AddDays(-8)
    $entryTokens = $null
    $entryErrors = $null
    $entryAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Split-Path -Parent $PSScriptRoot) 'steps\msi-uninstall.ps1'), [ref]$entryTokens, [ref]$entryErrors)
    $order = @($entryAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and (@('Remove-PerfyOldStaging', 'Invoke-PerfyMsiUninstallStep') -ccontains $n.GetCommandName()) }, $true) | Sort-Object { $_.Extent.StartOffset } | ForEach-Object { $_.GetCommandName() })
    $r = Initialize-PerfyResult -Name 'msi-uninstall'
    foreach ($call in $order) {
        if ($call -ceq 'Remove-PerfyOldStaging') { Remove-PerfyOldStaging -Root $orderRoot -OwnerSid @($me) -Keep $thisRun -Result $r }
        else {
            $read = Get-PerfyStagingFolderState -Root $orderRoot -OwnerSid @($me)
            $s.stagingFolders = $read.folders; $s.stagingCreated = $read.created; $s.foreignStagingFolders = $read.foreign
            $judgedState = @(Get-PerfyRemovedStateProblem -State $s)
            Add-PerfyStep -Result $r -Name 'machine-state' -Ok ($judgedState.Count -eq 0) -Detail ($judgedState -join '; ')
        }
    }
    Assert-That (($order -join ',') -ceq 'Remove-PerfyOldStaging,Invoke-PerfyMsiUninstallStep') ('msi-uninstall.ps1 cleans up before the step: ' + ($order -join ','))
    Assert-That (((@($r.steps) | ForEach-Object { [string]$_.name + ':' + [string]$_.ok }) -join ',') -ceq 'machine-state:True') ('an 8-day-old administrator staging folder is removed before machine-state: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ((-not (Test-Path -LiteralPath $eightDays)) -and (Test-Path -LiteralPath $thisRun)) 'the old folder is gone and this run''s is kept'
    # R474b-4: the check ages the staging folders from the cleanup's own time, which the cleanup records, not from its
    # own time after msiexec. A folder 1 minute short of 7 days at the cleanup is kept; judged 5 minutes later (an
    # msiexec run) from its own time it was reported, from the cleanup's time it is not. Before, the cleanup recorded no
    # time and the uninstall step aged from its own.
    $almost = Join-Path $orderRoot 'PerfyAdmin-20200103T000000Z-feedface'
    $null = New-Item -ItemType Directory -Path $almost
    (Get-Item -LiteralPath $almost).CreationTimeUtc = [DateTime]::UtcNow.AddDays(-7).AddMinutes(1)
    $r = Initialize-PerfyResult -Name 'msi-uninstall'
    Remove-PerfyOldStaging -Root $orderRoot -OwnerSid @($me) -Keep $thisRun -Result $r
    $agedAt = Get-PerfyStagingCleanupTime -Result $r
    Assert-That ((Test-Path -LiteralPath $almost) -and $r.Contains('stagingCleanupUtc') -and ([Math]::Abs(([DateTime]::UtcNow - $agedAt).TotalSeconds) -lt 60)) ('the cleanup keeps the younger folder and records its time: ' + ($r | ConvertTo-Json -Compress -Depth 3))
    $read = Get-PerfyStagingFolderState -Root $orderRoot -OwnerSid @($me)
    $s.stagingFolders = $read.folders; $s.stagingCreated = $read.created; $s.foreignStagingFolders = $read.foreign
    Assert-That (@(Get-PerfyRemovedStateProblem -State $s -Now $agedAt).Count -eq 0) 'aged from the cleanup''s time, the kept folder is not judged'
    Assert-That (@(Get-PerfyRemovedStateProblem -State $s -Now $agedAt.AddMinutes(5)).Count -eq 1) 'aged from a time 5 minutes later, it would be'
    $uninstallText = (Get-Command Invoke-PerfyMsiUninstallStep).ScriptBlock.ToString()
    Assert-That ($uninstallText.Contains('$agedAt = Get-PerfyStagingCleanupTime -Result $Result') -and $uninstallText.Contains('Get-PerfyRemovedStateProblem -State $Result.after -Purged:$Purge -Now $agedAt')) 'the uninstall step ages the staging folders from the cleanup''s time'
    $none = Initialize-PerfyResult -Name 'msi-uninstall'
    Assert-That ([Math]::Abs(([DateTime]::UtcNow - (Get-PerfyStagingCleanupTime -Result $none)).TotalSeconds) -lt 60) 'without a cleanup time, now'
    # R474-F8 (BC-2711): a listing of the machine state that failed is a problem, not an empty folder; a missing folder
    # is an empty one.
    $s.readErrors = [string[]]@('C:\ProgramData: Access is denied.')
    $p = @(Get-PerfyRemovedStateProblem -State $s)
    Assert-That (($p.Count -eq 1) -and ($p[0] -ceq 'the machine state could not be read fully: C:\ProgramData: Access is denied.')) ('a failed listing fails the removed state: ' + ($p -join '; '))
    $missing = Get-PerfyStateListing -Path (Join-Path $work 'no-such-folder')
    Assert-That ((@($missing.names).Count -eq 0) -and ($missing.error -ceq '')) ('a missing folder lists nothing and is no error: ' + ($missing | ConvertTo-Json -Compress))
    # With the session's error preference (Continue), as in the staged run (BC-2711).
    $locked = Join-Path $work 'locked-listing'
    $null = New-Item -ItemType Directory -Path (Join-Path $locked 'inside')
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $null = & $icacls $locked /deny ('*' + $me + ':(RD)')
    # PowerShell 7 reads a folder it may not list as empty, without an error, when Get-ChildItem has -Filter.
    $stagingThrew = ''
    try {
        $listed = Get-PerfyStateListing -Path $locked -Like 'in*' -ErrorAction Continue 2>$null
        try { $null = Get-PerfyStagingFolderState -Root $locked -ErrorAction Continue 2>$null } catch { $stagingThrew = [string]$_.FullyQualifiedErrorId }
    }
    finally { $null = & $icacls $locked /remove:d ('*' + $me) }
    Assert-That ((@($listed.names).Count -eq 0) -and ([string]$listed.error).StartsWith($locked + ': ', [System.StringComparison]::Ordinal)) ('a folder that cannot be listed is recorded: ' + ($listed | ConvertTo-Json -Compress))
    Assert-That ($stagingThrew -like 'DirUnauthorizedAccessError,*') ('a staging root that cannot be listed stops the staging read: ' + $stagingThrew)
    Assert-That (((Get-PerfyStateListing -Path $locked).names -join ',') -ceq 'inside') 'a folder that can be listed gives its names'
    $installed.readErrors = [string[]]@('x: denied')
    Assert-That (((Get-PerfyInstalledStateProblem -State $installed -ReaderSid $reader -Features @('FrameTiming')) -join ';').Contains('the machine state could not be read fully: x: denied')) 'a failed listing fails the installed state'
    $installed.Remove('readErrors')
    # The readers, on scratch keys and a scratch pipe (non-elevated seams).
    $ifeo = $hkcu.CreateSubKey($scratchKey + '\IFEO\perfy-agent.exe')
    $ifeo.Dispose()
    $entries = @(Get-PerfyExploitProtectionEntry -Root CurrentUser -Key ($scratchKey + '\IFEO'))
    Assert-That (($entries -ccontains 'Registry64:perfy-agent.exe') -and ($entries -notcontains 'Registry64:perfy.exe')) ('an IFEO key of a Perfy image is found, and only Perfy''s names are opened: ' + ($entries -join ','))
    Assert-That (@(Get-PerfyExploitProtectionEntry -Root CurrentUser -Key ($scratchKey + '\NoIFEO')).Count -eq 0) 'no IFEO key, no entry'
    $arpCode = '{' + [guid]::NewGuid().ToString().ToUpperInvariant() + '}'
    foreach ($e in @(@('{AAAAAAAA-0000-0000-0000-000000000001}', 'Perfy 0.1.361'), @('{BBBBBBBB-0000-0000-0000-000000000002}', 'Another product'), @($arpCode, 'Renamed product'))) {
        $k = $hkcu.CreateSubKey($scratchKey + '\Uninstall\' + $e[0])
        $k.SetValue('DisplayName', $e[1])
        $k.Dispose()
    }
    $arp = @(Get-PerfyUninstallEntry -ProductCode @($arpCode) -Root CurrentUser -Key ($scratchKey + '\Uninstall'))
    Assert-That (($arp -ccontains 'Registry64:{AAAAAAAA-0000-0000-0000-000000000001}') -and ($arp -ccontains ('Registry64:' + $arpCode)) -and -not (($arp -join ',').Contains('BBBBBBBB'))) ('the entries named Perfy and of the known product are found, no other: ' + ($arp -join ','))
    $packed = ConvertTo-PerfyPackedGuid -Guid $arpCode
    $k = $hkcu.CreateSubKey($scratchKey + '\Products\' + $packed + '\InstallProperties')
    $k.SetValue('LocalPackage', 'C:\Windows\Installer\1a2b3c.msi')
    $k.Dispose()
    $local = @(Get-PerfyLocalPackage -ProductCode @($arpCode, '{CCCCCCCC-0000-0000-0000-000000000003}') -Root $hkcu -Key ($scratchKey + '\Products'))
    Assert-That (($local.Count -eq 1) -and ($local[0] -ceq 'C:\Windows\Installer\1a2b3c.msi')) ('the cached package of a registered product is read: ' + ($local -join ','))
    $pipeName = 'perfy-test-' + $id
    $server = New-Object System.IO.Pipes.NamedPipeServerStream($pipeName, [System.IO.Pipes.PipeDirection]::In)
    try {
        $pipes = @(Get-PerfyPipeName -Prefix $pipeName)
        Assert-That (($pipes.Count -eq 1) -and ($pipes[0] -ceq $pipeName)) ('a pipe of the prefix is listed: ' + ($pipes -join ','))
    }
    finally { $server.Dispose() }
    Assert-That (@(Get-PerfyPipeName -Prefix $pipeName).Count -eq 0) 'a closed pipe is no longer listed'
    $kept = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-' + $id + '.msi')
    [System.IO.File]::WriteAllText($kept, 'x')
    try {
        $live = Get-PerfyMachineState -KnownPackage @($kept, ($kept + '.gone'))
        Assert-That ((@($live.knownPackagesLeft).Count -eq 1) -and ($live.knownPackagesLeft[0] -ceq $kept)) ('a known cached package still on disk is named, a gone one is not: ' + (@($live.knownPackagesLeft) -join ','))
        foreach ($k in 'stagingFolders', 'foreignStagingFolders', 'readErrors', 'exploitProtection', 'pipes', 'arpEntries', 'localPackages', 'knownPackagesLeft') {
            Assert-That ($live[$k] -is [string[]]) ('the machine state keeps ' + $k + ' an array, even when empty')
        }
        Assert-That ($live.etw.Contains('read') -and $live.etw.Contains('perfyPm')) 'the ETW state says whether it was read'
        Assert-That ($live.stagingCreated -is [System.Collections.IDictionary]) 'the machine state keeps the staging folders'' creation times'
    }
    finally { Remove-Item -LiteralPath $kept -Force -ErrorAction SilentlyContinue }

    # --- SG6D-F07: the temporary standard account and the Windows Sandbox feature (DEC-148 items 2 and 4) -------
    $passwords = @(1..40 | ForEach-Object { Get-PerfyRandomPassword })
    Assert-That (@($passwords | Sort-Object -Unique).Count -eq 40) 'every password is unique'
    $bad = @($passwords | Where-Object { ($_.Length -ne 24) -or ($_ -cnotmatch '[A-Z]') -or ($_ -cnotmatch '[a-z]') -or ($_ -cnotmatch '[0-9]') -or ($_ -cnotmatch '[!#%+=?@^_~-]') -or ($_ -cmatch '[^A-Za-z0-9!#%+=?@^_~-]') })
    Assert-That ($bad.Count -eq 0) ('every password has 24 characters of each class and nothing to quote: ' + $bad.Count + ' not')
    Assert-That ((Get-PerfyRandomPassword -Length 32).Length -eq 32) 'the length is the one asked'
    # N3-F07R-09, N4-PS-12: the test account's password reaches no command or function, so no module-logging event
    # records it: in the module and in the entry script it is only assigned, compared, given to the account object's
    # SetPassword method and written to the console by a method. No function of the module takes a secret to write it.
    $passwordUses = 0
    foreach ($file in @((Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'), (Join-Path (Split-Path -Parent $PSScriptRoot) 'steps\std-account-create.ps1'))) {
        $tokens = $null
        $errors = $null
        $ast = [System.Management.Automation.Language.Parser]::ParseFile($file, [ref]$tokens, [ref]$errors)
        $uses = @($ast.FindAll({ param($n) ($n -is [System.Management.Automation.Language.VariableExpressionAst]) -and ($n.VariablePath.UserPath -ieq 'password') }, $true))
        $passwordUses += $uses.Count
        $inCommand = @($uses | Where-Object {
                $p = $_.Parent
                while (($null -ne $p) -and -not ($p -is [System.Management.Automation.Language.CommandAst])) { $p = $p.Parent }
                $null -ne $p
            } | ForEach-Object { $_.Extent.StartLineNumber })
        Assert-That ($inCommand.Count -eq 0) ('no command is given the password in ' + (Split-Path -Leaf $file) + ': lines ' + ($inCommand -join ', '))
    }
    Assert-That ($passwordUses -ge 6) ('the password scan sees the password variable (' + $passwordUses + ' uses)')
    Assert-That ($null -eq (Get-Command -Module PerfyAdmin -Name 'Show-PerfySecretOnce' -ErrorAction SilentlyContinue)) 'no function of the module writes a secret given as a parameter'
    $testSid = 'S-1-5-21-1111111111-2222222222-3333333333-1099'
    Assert-That ((Get-PerfyStandardFolderSddl -AccountSid $testSid) -ceq ('O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;' + $testSid + ')')) 'the case folder gives the account read and execute'
    Assert-That ((Get-PerfyStandardFolderSddl -AccountSid $testSid -Results).Contains('(A;OICI;0x1301bf;;;' + $testSid + ')')) 'results\ gives the account modify'
    Assert-That (Test-ErrorMessage { Get-PerfyStandardFolderSddl -AccountSid 'S-1-5-18' } 'local account SID') 'only a local account SID is accepted'
    $runas = Get-PerfyStandardRunasCommand -Account 'perfytest0123abcd' -Folder 'C:\ProgramData\PerfyStd-20261016T120000Z-0123abcd' -ProductCode '{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}' -Package 'perfy-0.1.99-x64.msi'
    Assert-That ($runas.StartsWith('runas /user:perfytest0123abcd "') -and $runas.Contains('-File C:\ProgramData\PerfyStd-20261016T120000Z-0123abcd\msi-standard-user.ps1 -ProductCode {8A506C11-6ACC-43CD-8F7F-1B23D36AECD9} -Package C:\ProgramData\PerfyStd-20261016T120000Z-0123abcd\perfy-0.1.99-x64.msi"')) ('the runas command: ' + $runas)
    Assert-That (Test-ErrorMessage { Get-PerfyStandardRunasCommand -Account 'a' -Folder 'C:\Program Data\x' -ProductCode '{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}' -Package 'p.msi' } 'no space') 'a path with a space is refused'
    $seen = @(Get-PerfyStandardTestAccount -Accounts @([pscustomobject]@{ name = 'perfytest0123abcd'; sid = $testSid }, [pscustomobject]@{ name = 'perfytester'; sid = 'S-1-5-21-1-2-3-1' }, [pscustomobject]@{ name = 'Perfytest0123abcd'; sid = 'S-1-5-21-1-2-3-2' }))
    Assert-That (($seen.Count -eq 1) -and ($seen[0].name -ceq 'perfytest0123abcd')) 'only the exact account pattern is a test account'
    $fx = Initialize-StagingFixture -Name 'standard'
    $bundle = Join-Path $fx.staging 'bundle'
    $stdRoot = Join-Path $work 'std-root'
    $null = New-Item -ItemType Directory -Path $stdRoot
    $r = Initialize-PerfyResult -Name 'std-account-create'
    Assert-That (Test-ErrorMessage { New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $stdRoot -Products @('{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}') -WhatIf } 'no payload msi-standard-user.ps1') 'the case script must travel in the payload'
    [System.IO.File]::WriteAllText((Join-Path $bundle 'payload\msi-standard-user.ps1'), '# case script')
    Assert-That (Test-ErrorMessage { New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $stdRoot -Products @() -WhatIf } 'exactly one installed Perfy product') 'the cases need the installed product'
    $r = Initialize-PerfyResult -Name 'std-account-create'
    $password = New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $stdRoot -Stamp '20261016T120000Z' -Hex '0123abcd' -Products @('{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}') -WhatIf
    Assert-That ($null -eq $password) '-WhatIf returns no password'
    Assert-That (($r.standard.account -ceq 'perfytest0123abcd') -and ($r.standard.folder -ceq (Join-Path $stdRoot 'PerfyStd-20261016T120000Z-0123abcd')) -and $r.standard.runas.Contains('-ProductCode {8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}')) ('the plan names the account, the folder and the command: ' + ($r.standard | ConvertTo-Json -Compress))
    $s = @($r.steps | Where-Object { $_.name -ceq 'std-account' })
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.StartsWith('WhatIf: ')) '-WhatIf records the plan as a step'
    Assert-That (-not (($r | ConvertTo-Json -Depth 6).ToLowerInvariant().Contains('password'))) 'the result holds no password field'
    Assert-That (@(Get-ChildItem -LiteralPath $stdRoot).Count -eq 0) '-WhatIf creates no case folder'
    # N3-F07R-14: a foreign PerfyStd-* folder (owned by the current user, no protected DACL) does not block a new
    # batch; it is listed as a foreign folder.
    $planted = Join-Path $stdRoot 'PerfyStd-20200101T000000Z-cafef00d'
    $null = New-Item -ItemType Directory -Path $planted
    $r = Initialize-PerfyResult -Name 'std-account-create'
    $null = New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $stdRoot -Stamp '20261016T120000Z' -Hex '0123abcd' -Products @('{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}') -Admin $me -WhatIf
    Assert-That ((@($r.standard.foreignFolders) -join ',') -ceq 'PerfyStd-20200101T000000Z-cafef00d') ('a planted folder is ignored, not a blocker: ' + ($r.standard | ConvertTo-Json -Compress))
    # N3-F07R-02: a genuine case folder (owner Administrators, here the current user via the -Admin seam, with the
    # protected DACL) is recognised and blocks a second batch. -Admin $me also grants the test user the full control
    # the elevated Administrators token holds in production, so the real removal can read and delete the folder.
    $acct = 'S-1-5-21-1111111111-2222222222-3333333333-1099'
    function Initialize-CaseFolder([string]$Base, [string]$AccountSid, [string]$AdminSid) {
        $null = New-PerfyProtectedFolder -Path $Base -Sddl (Get-PerfyStandardFolderSddl -AccountSid $AccountSid -Admin $AdminSid)
        $null = New-PerfyProtectedFolder -Path (Join-Path $Base 'results') -Sddl (Get-PerfyStandardFolderSddl -AccountSid $AccountSid -Results -Admin $AdminSid)
    }
    $genuine = Join-Path $stdRoot 'PerfyStd-20261010T120000Z-89abcdef'
    Initialize-CaseFolder -Base $genuine -AccountSid $acct -AdminSid $me
    $check = Test-PerfyStandardFolder -Path $genuine -Admin $me
    Assert-That (($null -ne $check) -and ($check.accountSid -ceq $acct)) ('a genuine case folder is recognised and its account SID read from the DACL: ' + ($check | ConvertTo-Json -Compress))
    Assert-That ($null -eq (Test-PerfyStandardFolder -Path $genuine)) 'with the default admin (Administrators) the test-owned folder is not genuine'
    Assert-That ($null -eq (Test-PerfyStandardFolder -Path $planted -Admin $me)) 'a plain folder is not a genuine case folder'
    Assert-That (Test-ErrorMessage { New-PerfyStandardTestAccount -Result (Initialize-PerfyResult -Name 'std-account-create') -Bundle $bundle -Root $stdRoot -Products @('{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}') -Admin $me -WhatIf } 'a case folder exists already') 'a genuine case folder blocks a second batch'
    # N3-F07R-02: a standard user can forge the DACL (grant Administrators full) but not the owner. A folder owned by
    # the current user carrying the exact default (Administrators) DACL is still refused, because the owner is not
    # Administrators; this is the check a standard user cannot defeat.
    $forge = Join-Path $work 'forge'
    $null = New-Item -ItemType Directory -Path (Join-Path $forge 'results')
    Set-PerfyItemDacl -Path (Join-Path $forge 'results') -Sddl (Get-PerfySddlDacl -Sddl (Get-PerfyStandardFolderSddl -AccountSid $acct -Results))
    Set-PerfyItemDacl -Path $forge -Sddl (Get-PerfySddlDacl -Sddl (Get-PerfyStandardFolderSddl -AccountSid $acct))
    Assert-That ($null -eq (Test-PerfyStandardFolder -Path $forge)) 'a folder with the exact Administrators DACL but owned by a standard user is refused (the owner check)'
    Set-PerfyItemDacl -Path $forge -Sddl ('D:(A;OICI;FA;;;' + $me + ')')
    Set-PerfyItemDacl -Path (Join-Path $forge 'results') -Sddl ('D:(A;OICI;FA;;;' + $me + ')')
    # A results\ junction, or a tampered folder DACL, makes the folder not genuine.
    $jroot = Join-Path $work 'jcase'
    Initialize-CaseFolder -Base $jroot -AccountSid $acct -AdminSid $me
    Remove-Item -LiteralPath (Join-Path $jroot 'results') -Force
    $null = New-Item -ItemType Junction -Path (Join-Path $jroot 'results') -Target $stdRoot
    Assert-That ($null -eq (Test-PerfyStandardFolder -Path $jroot -Admin $me)) 'a results\ junction makes the folder not genuine'
    [System.IO.Directory]::Delete((Join-Path $jroot 'results'))
    $troot = Join-Path $work 'tcase'
    Initialize-CaseFolder -Base $troot -AccountSid $acct -AdminSid $me
    Set-PerfyItemDacl -Path $troot -Sddl ((Get-PerfyStandardFolderSddl -AccountSid $acct -Admin $me).Substring(('O:' + $me).Length) + '(A;;0x2;;;S-1-5-11)')
    Assert-That ($null -eq (Test-PerfyStandardFolder -Path $troot -Admin $me)) 'a widened folder DACL makes the folder not genuine'
    # N3-F07R-02: only files owned by the account are copied; a file (or a hard link) owned by someone else is not.
    $mine = Join-Path $genuine 'results\mine.log'
    [System.IO.File]::WriteAllText($mine, 'mine')
    $link = Join-Path $genuine 'results\link.log'
    $null = New-Item -ItemType HardLink -Path $link -Target $mine
    Assert-That (@(Get-PerfyStandardResultFile -Results (Join-Path $genuine 'results') -AccountSid $me).Count -eq 2) 'files owned by the account are copied'
    Assert-That (@(Get-PerfyStandardResultFile -Results (Join-Path $genuine 'results') -AccountSid $acct).Count -eq 0) 'a file or hard link owned by another account is not copied'
    # R474-F8 (BC-2711): a results\ that cannot be listed stops the copy (std-account-remove then keeps the case
    # folder), with the session's error preference (Continue); a missing one has no file. Before, the failed listing
    # read as no file, after which the case folder was deleted and the removal reported success.
    Assert-That (@(Get-PerfyStandardResultFile -Results (Join-Path $genuine 'no-results') -AccountSid $me).Count -eq 0) 'a missing results\ has no file'
    $unlisted = Join-Path $work 'results-unlisted'
    $null = New-Item -ItemType Directory -Path $unlisted
    [System.IO.File]::WriteAllText((Join-Path $unlisted 'mine.log'), 'mine')
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $null = & $icacls $unlisted /deny ('*' + $me + ':(RD)')
    $stopped = 'passed'
    try {
        try { $null = Get-PerfyStandardResultFile -Results $unlisted -AccountSid $me -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
    }
    finally { $null = & $icacls $unlisted /remove:d ('*' + $me) }
    Assert-That ($stopped -like 'DirUnauthorizedAccessError,*') ('a results\ that cannot be listed stops the copy: ' + $stopped)
    # BC-192: processes are selected by their token owner SID, not a field the owner can rewrite; each keeps the
    # creation time that binds its end (BC-148). Process IDs 3, 7 and 11 are never used (Windows process IDs are
    # multiples of 4), so no process of this machine is named here.
    $then = [DateTime]::UtcNow.AddMinutes(-5)
    $procs = @([pscustomobject]@{ processId = 3; ownerSid = $acct; created = $then }, [pscustomobject]@{ processId = 7; ownerSid = 'S-1-5-18'; created = $then }, [pscustomobject]@{ processId = 11; ownerSid = $acct; created = $then })
    $listed = @(Get-PerfyAccountProcess -Sid $acct -Processes $procs)
    Assert-That (((@($listed | ForEach-Object { $_.id }) -join ',') -ceq '3,11') -and ($listed[0].created -eq $then)) 'the account processes are the ones whose owner SID matches, each with its creation time'
    # N4-PS-04, N4-PS-11: the removal is driven through its operating-system calls (-TestSeam). A fake SAM, process
    # table and profile list stand in for this machine's and record every call, with whether the case folder still
    # exists at that moment, so the order (the account, its processes, its profile and its membership, then the copy
    # and the deletion) and the gate run on the production code path while nothing of this machine is read, changed
    # or ended through them.
    function Initialize-FakeMachine([string]$Folder) {
        return [pscustomobject]@{
            folder    = $Folder
            calls     = New-Object System.Collections.ArrayList
            accounts  = New-Object System.Collections.ArrayList
            processes = New-Object System.Collections.ArrayList
            profiles  = New-Object System.Collections.ArrayList
            member    = [pscustomobject]@{ member = $false; listed = $false; failed = $false; detail = 'fake: not listed' }
            fail      = @{}
        }
    }
    function Get-FakeSeam($Machine, [string]$Owner) {
        $m = $Machine
        $o = $Owner
        return @{
            accounts      = { $null = $m.calls.Add('accounts'); @($m.accounts | ForEach-Object { [pscustomobject]@{ name = $_.name; sid = $_.sid } }) }.GetNewClosure()
            deleteAccount = {
                param([string]$Name)
                $null = $m.calls.Add('deleteAccount ' + $Name + ' folder=' + (Test-Path -LiteralPath $m.folder))
                if ($m.fail.ContainsKey('deleteAccount')) { throw 'fake: access denied' }
                foreach ($a in @($m.accounts | Where-Object { $_.name -ceq $Name })) { $m.accounts.Remove($a) }
            }.GetNewClosure()
            processes     = {
                param([string]$Sid)
                $null = $m.calls.Add('processes')
                if ($m.fail.ContainsKey('processes')) { throw 'fake: no process list' }
                @($m.processes | Where-Object { $_.ownerSid -ceq $Sid } | ForEach-Object { [pscustomobject]@{ id = $_.id; created = $_.created } })
            }.GetNewClosure()
            stopProcess   = {
                param([int]$Id, $Created)
                $null = $m.calls.Add('stopProcess ' + $Id + ' folder=' + (Test-Path -LiteralPath $m.folder))
                $found = @($m.processes | Where-Object { ($_.id -eq $Id) -and ($_.created -eq $Created) })
                if ($found.Count -eq 0) { return 'gone' }
                if ($found[0].survives) { return 'not ended' }
                $m.processes.Remove($found[0])
                return 'ended'
            }.GetNewClosure()
            profiles      = { param([string]$Sid) $null = $m.calls.Add('profiles'); @($m.profiles | Where-Object { $_.SID -ceq $Sid }) }.GetNewClosure()
            removeProfile = { param($UserProfile) $null = $m.calls.Add('removeProfile folder=' + (Test-Path -LiteralPath $m.folder)); $m.profiles.Remove($UserProfile) }.GetNewClosure()
            member        = { param([string]$Sid) $null = $m.calls.Add('member ' + $Sid.Substring($Sid.Length - 4)); $m.member }.GetNewClosure()
            # The files of the test user stand for the account's (a test cannot own files as another SID).
            resultFiles   = { param([string]$Results, [string]$AccountSid) $null = $m.calls.Add('resultFiles ' + $AccountSid.Substring($AccountSid.Length - 4)); Get-PerfyStandardResultFile -Results $Results -AccountSid $o }.GetNewClosure()
        }
    }
    function Add-FakeAccount($Machine, [string]$Sid, [string]$Name, [int[]]$Ids = @(), [switch]$Survives, [switch]$Loaded) {
        if ($Name -ne '') { $null = $Machine.accounts.Add([pscustomobject]@{ name = $Name; sid = $Sid }) }
        foreach ($i in $Ids) { $null = $Machine.processes.Add([pscustomobject]@{ id = $i; ownerSid = $Sid; created = $then; survives = [bool]$Survives }) }
        $null = $Machine.profiles.Add([pscustomobject]@{ SID = $Sid; Loaded = [bool]$Loaded; LocalPath = ('C:\Users\' + $Name) })
    }
    # The one step of that name, or $null.
    function Get-Step($Result, [string]$Name) {
        $s = @($Result.steps | Where-Object { $_.name -ceq $Name })
        if ($s.Count -eq 1) { return $s[0] }
        return $null
    }
    function Test-StepOk($Result, [string]$Name) { $s = Get-Step $Result $Name; return (($null -ne $s) -and [bool]$s.ok) }
    function Test-StepFailed($Result, [string]$Name, [string]$Text) { $s = Get-Step $Result $Name; return (($null -ne $s) -and (-not $s.ok) -and $s.detail.Contains($Text)) }
    $caseName = 'PerfyStd-20261010T120000Z-89abcdef'
    $acctName = 'perfytest89abcdef'
    # The order: the account first (the case folder still there), then its processes, its profile and its
    # membership, and only then the copy and the deletion; the final check reads all of them back.
    $okRoot = Join-Path $work 'std-ok'
    $okCase = Join-Path $okRoot $caseName
    $null = New-Item -ItemType Directory -Path $okRoot
    Initialize-CaseFolder -Base $okCase -AccountSid $acct -AdminSid $me
    [System.IO.File]::WriteAllText((Join-Path $okCase 'results\case.json'), '{}')
    $fake = Initialize-FakeMachine -Folder $okCase
    Add-FakeAccount -Machine $fake -Sid $acct -Name $acctName -Ids 3, 7
    $okOut = Join-Path $work 'std-ok-out'
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $okOut -Root $okRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    $wanted = 'accounts|deleteAccount perfytest89abcdef folder=True|accounts|processes|stopProcess 3 folder=True|stopProcess 7 folder=True|processes|profiles|removeProfile folder=True|profiles|member 1099|resultFiles 1099|accounts|profiles|member 1099'
    Assert-That ((@($fake.calls) -join '|') -ceq $wanted) ('the account, its processes, its profile and its membership go first, the copy and the deletion last: ' + (@($fake.calls) -join '|'))
    Assert-That ((-not (Test-Path -LiteralPath $okCase)) -and (Test-Path -LiteralPath (Join-Path $okOut ('standard\' + $caseName + '\case.json')))) 'once nothing of the account is left, its results are copied and its case folder is deleted'
    Assert-That ((Test-StepOk $r 'std-removal') -and ($fake.accounts.Count -eq 0) -and ($fake.processes.Count -eq 0) -and ($fake.profiles.Count -eq 0)) ('the removal reads back nothing left: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ((Test-StepOk $r ('std-processes ' + $caseName)) -and (Get-Step $r ('std-processes ' + $caseName)).detail.StartsWith('2 listed, 2 ended, 0 still running')) ('each process is ended and counted: ' + ($r.steps | ConvertTo-Json -Compress))
    # N4-PS-01: a process of the account that survives its end, a process list that cannot be read, an account that
    # cannot be deleted or a Users membership still listed keeps the folder: nothing is copied or deleted, the step
    # fails, and a rerun once it is gone completes the removal.
    $gates = @(
        @('survivor', { param($f) Add-FakeAccount -Machine $f -Sid $acct -Name $acctName -Ids 3 -Survives }, ('std-processes ' + $caseName), '1 still running'),
        @('process-list', { param($f) Add-FakeAccount -Machine $f -Sid $acct -Name $acctName; $f.fail['processes'] = $true }, ('std-processes ' + $caseName), 'could not be read'),
        @('account', { param($f) Add-FakeAccount -Machine $f -Sid $acct -Name $acctName; $f.fail['deleteAccount'] = $true }, ('std-account-removed ' + $caseName), 'access denied'),
        @('membership', { param($f) Add-FakeAccount -Machine $f -Sid $acct -Name $acctName; $f.member = [pscustomobject]@{ member = $true; listed = $true; failed = $false; detail = 'fake: listed' } }, ('std-membership ' + $caseName), 'fake: listed')
    )
    foreach ($g in $gates) {
        $gRoot = Join-Path $work ('std-gate-' + $g[0])
        $gCase = Join-Path $gRoot $caseName
        $null = New-Item -ItemType Directory -Path $gRoot
        Initialize-CaseFolder -Base $gCase -AccountSid $acct -AdminSid $me
        [System.IO.File]::WriteAllText((Join-Path $gCase 'results\case.json'), '{}')
        $fake = Initialize-FakeMachine -Folder $gCase
        $null = & $g[1] $fake
        $r = Initialize-PerfyResult -Name 'std-account-remove'
        Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work ('std-gate-out-' + $g[0])) -Root $gRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
        Assert-That (Test-StepFailed -Result $r -Name $g[2] -Text $g[3]) ('the gate reports ' + $g[0] + ': ' + ($r.steps | ConvertTo-Json -Compress))
        Assert-That ((Test-StepFailed -Result $r -Name ('std-folder-kept ' + $caseName) -Text 'run std-account-remove again') -and (Test-Path -LiteralPath (Join-Path $gCase 'results\case.json'))) ('the case folder is kept whole (' + $g[0] + ')')
        Assert-That ((@($fake.calls | Where-Object { $_.StartsWith('resultFiles') }).Count -eq 0) -and (-not (Test-Path -LiteralPath (Join-Path $work ('std-gate-out-' + $g[0] + '\standard'))))) ('nothing is copied (' + $g[0] + ')')
        Assert-That ($null -eq (Get-Step $r ('std-folder-removed ' + $caseName))) ('nothing is deleted (' + $g[0] + ')')
        Assert-That (Test-StepFailed -Result $r -Name 'std-removal' -Text ' left') ('the removal fails (' + $g[0] + ')')
    }
    # The survivor gone, a rerun finds the kept folder (the record of the SID) and completes the removal.
    $fake = Initialize-FakeMachine -Folder (Join-Path (Join-Path $work 'std-gate-survivor') $caseName)
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-gate-rerun') -Root (Join-Path $work 'std-gate-survivor') -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    Assert-That ((Test-StepOk $r 'std-removal') -and -not (Test-Path -LiteralPath $fake.folder)) ('the rerun completes the removal: ' + ($r.steps | ConvertTo-Json -Compress))
    # N4-PS-02: a loaded profile keeps the folder, so the rerun still knows the SID: it fails while the profile is
    # loaded, and removes the profile and then the folder once it is not.
    $lRoot = Join-Path $work 'std-loaded'
    $lCase = Join-Path $lRoot $caseName
    $null = New-Item -ItemType Directory -Path $lRoot
    Initialize-CaseFolder -Base $lCase -AccountSid $acct -AdminSid $me
    $fake = Initialize-FakeMachine -Folder $lCase
    Add-FakeAccount -Machine $fake -Sid $acct -Name $acctName -Loaded
    foreach ($run in 1, 2) {
        $r = Initialize-PerfyResult -Name 'std-account-remove'
        Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work ('std-loaded-out-' + $run)) -Root $lRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
        Assert-That ((Test-StepFailed -Result $r -Name ('std-profile-removed ' + $caseName) -Text 'still loaded') -and (Test-StepFailed -Result $r -Name 'std-removal' -Text '1 profile(s)') -and (Test-Path -LiteralPath $lCase)) ('run ' + $run + ' with the profile loaded fails and keeps the folder: ' + ($r.steps | ConvertTo-Json -Compress))
    }
    $fake.profiles[0].Loaded = $false
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-loaded-out-3') -Root $lRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    Assert-That ((Test-StepOk $r 'std-removal') -and ($fake.profiles.Count -eq 0) -and -not (Test-Path -LiteralPath $lCase)) ('once the profile is no longer loaded, the rerun removes it and the folder: ' + ($r.steps | ConvertTo-Json -Compress))
    # N4-PS-06: the 64 MiB cap is per folder: the file past it is named and not copied, the other files of that folder
    # are, and that folder and the next one are both deleted.
    $cRoot = Join-Path $work 'std-cap'
    $null = New-Item -ItemType Directory -Path $cRoot
    $acct2 = 'S-1-5-21-1111111111-2222222222-3333333333-1098'
    $cCase1 = Join-Path $cRoot $caseName
    $cCase2 = Join-Path $cRoot 'PerfyStd-20261010T130000Z-89abcde0'
    Initialize-CaseFolder -Base $cCase1 -AccountSid $acct -AdminSid $me
    Initialize-CaseFolder -Base $cCase2 -AccountSid $acct2 -AdminSid $me
    $big = [System.IO.File]::Create((Join-Path $cCase1 'results\big.log'))
    try { $big.SetLength(64MB + 1) } finally { $big.Dispose() }
    [System.IO.File]::WriteAllText((Join-Path $cCase1 'results\small.json'), '{}')
    [System.IO.File]::WriteAllText((Join-Path $cCase2 'results\other.json'), '{}')
    $fake = Initialize-FakeMachine -Folder $cCase1
    $cOut = Join-Path $work 'std-cap-out'
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $cOut -Root $cRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    Assert-That (Test-StepFailed -Result $r -Name ('std-results ' + $caseName) -Text 'not copied: big.log') ('the file past the cap is named: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ((Test-Path -LiteralPath (Join-Path $cOut ('standard\' + $caseName + '\small.json'))) -and -not (Test-Path -LiteralPath (Join-Path $cOut ('standard\' + $caseName + '\big.log')))) 'the files under the cap are copied, the one past it is not'
    Assert-That ((Test-Path -LiteralPath (Join-Path $cOut 'standard\PerfyStd-20261010T130000Z-89abcde0\other.json')) -and -not (Test-Path -LiteralPath $cCase1) -and -not (Test-Path -LiteralPath $cCase2)) 'the cap of one folder neither stops the next folder nor keeps either'
    Assert-That (Test-StepOk $r 'std-removal') ('nothing is left after the capped copy: ' + ($r.steps | ConvertTo-Json -Compress))
    # N4-PS-11: the ends go through the seam too; -WhatIf ends none, and a process that survives its end is counted.
    $fake = Initialize-FakeMachine -Folder $work
    Add-FakeAccount -Machine $fake -Sid $acct -Name '' -Ids 3, 7
    $seam = Get-FakeSeam -Machine $fake -Owner $me
    $plan = Stop-PerfyAccountProcess -Sid $acct -TestSeam $seam -WhatIf
    Assert-That (($plan.still -eq 2) -and ($plan.ended -eq 0) -and (@($fake.calls | Where-Object { $_.StartsWith('stopProcess') }).Count -eq 0)) '-WhatIf ends none and counts them'
    $done = Stop-PerfyAccountProcess -Sid $acct -TestSeam $seam
    Assert-That (($done.ended -eq 2) -and ($done.still -eq 0) -and (@($fake.calls | Where-Object { $_.StartsWith('stopProcess') }).Count -eq 2)) ('each process is ended through the seam and none is listed again: ' + ($done | ConvertTo-Json -Compress))
    $null = $fake.processes.Add([pscustomobject]@{ id = 11; ownerSid = $acct; created = $then; survives = $true })
    Assert-That ((Stop-PerfyAccountProcess -Sid $acct -TestSeam $seam).still -eq 1) 'a process that survives its end is counted'
    # N4-PS-07: the production end, on a process of this test: a process whose ID holds a later process than the one
    # listed (a reused ID) is never ended; the listed one is. -WhatIf and an unknown creation time end nothing.
    # BC-2945: Windows PowerShell 5.1 gives a child's redirected standard input the console's input encoding with
    # its preamble. Under a UTF-8 console (code page 65001) the child receives a byte-order mark at its start and
    # "set /p" returns at once instead of waiting. The same encoding without a preamble sends nothing. Without a
    # console the encoding cannot be set and stays as it is.
    if (@([Console]::InputEncoding.GetPreamble()).Count -gt 0) {
        try { [Console]::InputEncoding = New-Object System.Text.UTF8Encoding $false } catch [System.IO.IOException] { $null = $_ }
    }
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
    $info.Arguments = '/d /c set /p x='
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $child = [System.Diagnostics.Process]::Start($info)
    try {
        $born = $child.StartTime.ToUniversalTime()
        $listing = @{ processes = { param([string]$Sid) $null = $Sid; @([pscustomobject]@{ id = $child.Id; created = $created }) } }
        $created = $born.AddMinutes(-5)
        $reused = Stop-PerfyAccountProcess -Sid $acct -TestSeam @{ processes = $listing.processes.GetNewClosure() }
        Assert-That (($reused.outcomes -ceq ([string]$child.Id + ' reused')) -and (-not $child.HasExited)) ('a reused process ID is not ended: ' + ($reused | ConvertTo-Json -Compress))
        Assert-That (((Stop-PerfyProcessIfSame -Id $child.Id -Created $born -WhatIf) -ceq 'kept') -and ((Stop-PerfyProcessIfSame -Id $child.Id -Created $null) -ceq 'unbound') -and (-not $child.HasExited)) '-WhatIf and an unknown creation time end nothing'
        Assert-That ((Stop-PerfyProcessIfSame -Id 3 -Created $born) -ceq 'gone') 'an ID no process holds is gone'
        $created = $born
        $ended = Stop-PerfyAccountProcess -Sid $acct -TestSeam @{ processes = $listing.processes.GetNewClosure() }
        Assert-That (($ended.outcomes -ceq ([string]$child.Id + ' ended')) -and $child.WaitForExit(10000)) ('the listed process is ended: ' + ($ended | ConvertTo-Json -Compress))
    }
    finally {
        # Kill() throws under Windows PowerShell 5.1 when the process has just exited (BC-1170).
        if (-not $child.HasExited) { try { $child.Kill() } catch [System.InvalidOperationException] { $null = $_ } }
        $child.Dispose()
    }
    # -WhatIf removal: the plan lists the genuine folder and the foreign one, and deletes nothing.
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $fx.results -Root $stdRoot -Admin $me -TestSeam @{ accounts = { @() } } -WhatIf
    Assert-That (((@($r.standardRemoval.folders) -join ',') -ceq 'PerfyStd-20261010T120000Z-89abcdef') -and ((@($r.standardRemoval.ignored) -join ',') -ceq 'PerfyStd-20200101T000000Z-cafef00d')) ('the removal plan lists the genuine folder and the foreign one: ' + ($r.standardRemoval | ConvertTo-Json -Compress))
    Assert-That (Test-Path -LiteralPath $genuine) '-WhatIf deletes nothing'
    # A real (non-WhatIf) removal whose seam lists no account and no process, so the real profile and membership reads
    # run for the fake account SID (none found) and nothing of this machine is changed: the foreign folder is left
    # untouched and the genuine folder is deleted item by item. The results file owned by $me (not the account SID)
    # is not copied, so the copy folder stays empty.
    $removed = Join-Path $work 'removed'
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $removed -Root $stdRoot -Admin $me -TestSeam @{ accounts = { @() }; processes = { param([string]$Sid) $null = $Sid; @() } }
    $final = @($r.steps | Where-Object { $_.name -ceq 'std-removal' })
    Assert-That (($final.Count -eq 1) -and $final[0].ok) ('the final check reads back accounts, folders, profiles and membership: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That (-not (Test-Path -LiteralPath $genuine)) 'the genuine case folder is deleted'
    Assert-That (Test-Path -LiteralPath $planted) 'the foreign folder is left untouched'
    Assert-That (@($r.steps | Where-Object { $_.name -ceq 'std-foreign-folder' }).Count -eq 1) 'the foreign folder is reported'
    Assert-That (@(Get-ChildItem -LiteralPath (Join-Path $removed 'standard\PerfyStd-20261010T120000Z-89abcdef') -File -ErrorAction SilentlyContinue).Count -eq 0) 'no file owned by another account is copied out'
    # N4-PS-03: a test account that no genuine case folder names is the only record of its SID: its processes and its
    # profile go first and the account last, so a profile still loaded keeps the account for a rerun.
    $oRoot = Join-Path $work 'std-orphan'
    $null = New-Item -ItemType Directory -Path $oRoot
    $fake = Initialize-FakeMachine -Folder $oRoot
    Add-FakeAccount -Machine $fake -Sid $acct -Name $acctName -Ids 3 -Loaded
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-orphan-out-1') -Root $oRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    Assert-That ((Test-StepFailed -Result $r -Name ('std-account-removed ' + $acctName) -Text 'kept') -and ($fake.accounts.Count -eq 1) -and ($fake.processes.Count -eq 0) -and (Test-StepFailed -Result $r -Name 'std-removal' -Text '1 account(s)')) ('an account without a case folder is kept while its profile is loaded: ' + ($r.steps | ConvertTo-Json -Compress))
    $fake.profiles[0].Loaded = $false
    $null = $fake.calls.Clear()
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-orphan-out-2') -Root $oRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    $wanted = 'accounts|processes|processes|profiles|removeProfile folder=True|profiles|deleteAccount perfytest89abcdef folder=True|accounts|member 1099|accounts|profiles|member 1099'
    Assert-That (((@($fake.calls) -join '|') -ceq $wanted) -and (Test-StepOk $r 'std-removal') -and ($fake.accounts.Count -eq 0)) ('the rerun removes the profile, then the account: ' + (@($fake.calls) -join '|'))
    # N4-PS-03: a case folder whose results\ is gone (moved out by the account, or a deletion that stopped part way) is
    # still the tool's, proven by its owner and DACL: it is recognised and deleted with its account.
    $nRoot = Join-Path $work 'std-noresults'
    $nCase = Join-Path $nRoot $caseName
    $null = New-Item -ItemType Directory -Path $nRoot
    Initialize-CaseFolder -Base $nCase -AccountSid $acct -AdminSid $me
    [System.IO.Directory]::Delete((Join-Path $nCase 'results'))
    Assert-That ($null -ne (Test-PerfyStandardFolder -Path $nCase -Admin $me)) 'a case folder without results\ is still a genuine case folder'
    $fake = Initialize-FakeMachine -Folder $nCase
    Add-FakeAccount -Machine $fake -Sid $acct -Name $acctName
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-noresults-out') -Root $nRoot -Admin $me -TestSeam (Get-FakeSeam -Machine $fake -Owner $me)
    Assert-That ((Test-StepOk $r 'std-removal') -and ($null -eq (Get-Step $r 'std-foreign-folder')) -and (-not (Test-Path -LiteralPath $nCase)) -and ($fake.accounts.Count -eq 0)) ('a case folder without results\ is deleted with its account: ' + ($r.steps | ConvertTo-Json -Compress))
    # W2PR-F01 (BC-2711): a root that this account cannot list stops the removal and the creation, also with the
    # session's error preference (Continue): it is never read as a root without case folders (before, the removal
    # reported std-removal ok and the creation found no prior case folder).
    $dRoot = Join-Path $work 'std-unlisted'
    $null = New-Item -ItemType Directory -Path $dRoot
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $null = & $icacls $dRoot /deny ('*' + $me + ':(RD)')
    try {
        $r = Initialize-PerfyResult -Name 'std-account-remove'
        $stopped = 'passed'
        try { Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-unlisted-out') -Root $dRoot -Admin $me -TestSeam @{ accounts = { @() } } -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
        Assert-That (($stopped -like 'DirUnauthorizedAccessError,*') -and ($null -eq (Get-Step $r 'std-removal'))) ('a root the removal cannot list stops it: ' + $stopped)
        $stopped = 'passed'
        try { $null = New-PerfyStandardTestAccount -Result (Initialize-PerfyResult -Name 'std-account-create') -Bundle $bundle -Root $dRoot -Products @('{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}') -Admin $me -WhatIf -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
        Assert-That ($stopped -like 'DirUnauthorizedAccessError,*') ('a root the creation cannot list stops it: ' + $stopped)
    }
    finally { $null = & $icacls $dRoot /remove:d ('*' + $me) }
    # W2S-F04: the same for a root whose attributes and whose parent's listing this account cannot read (Test-Path read
    # it as missing in PowerShell 7 and threw in 5.1); a root that does not exist reads as one without case folders.
    $uParent = Join-Path $work 'std-unreadable-parent'
    $uRoot = Join-Path $uParent 'root'
    $null = New-Item -ItemType Directory -Path $uRoot
    $null = & $icacls $uRoot /deny ('*' + $me + ':(RA,RD)')
    $null = & $icacls $uParent /deny ('*' + $me + ':(RD)')
    try {
        $r = Initialize-PerfyResult -Name 'std-account-remove'
        $stopped = 'passed'
        try { Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-unreadable-out') -Root $uRoot -Admin $me -TestSeam @{ accounts = { @() } } -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
        Assert-That (($stopped -cne 'passed') -and ($null -eq (Get-Step $r 'std-removal'))) ('a root whose attributes cannot be read stops the removal: ' + $stopped)
    }
    finally {
        $null = & $icacls $uParent /remove:d ('*' + $me)
        $null = & $icacls $uRoot /remove:d ('*' + $me)
    }
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder (Join-Path $work 'std-missing-out') -Root (Join-Path $work 'std-missing-root') -Admin $me -TestSeam @{ accounts = { @() } }
    Assert-That (Test-StepOk $r 'std-removal') ('a root that does not exist has no case folders: ' + ($r.steps | ConvertTo-Json -Compress))
    # N4-PS-03 (BC-145): a creation that fails once the account exists deletes again what it made, the case folder and
    # then the account, before the error goes on, so nothing is left that only std-account-remove could find. The
    # account calls go through -TestSeam: a fake account object takes the password, so nothing of this machine is
    # created; the case folder and the copies are real, under the test root.
    $makeUser = {
        param($Machine, [string]$Name, [string]$Sid)
        $u = [pscustomobject]@{ AccountExpirationDate = [pscustomobject]@{ Value = $null }; machine = $Machine; name = $Name; sid = $Sid }
        Add-Member -InputObject $u -MemberType ScriptMethod -Name SetPassword -Value { param($Secret) $null = $this.machine.calls.Add('SetPassword ' + ([string]$Secret).Length) }
        Add-Member -InputObject $u -MemberType ScriptMethod -Name Put -Value { param($Key, $Value) $null = $this.machine.calls.Add('Put ' + $Key); if ($Key -ceq 'AccountExpirationDate') { $this.AccountExpirationDate.Value = $Value } }
        Add-Member -InputObject $u -MemberType ScriptMethod -Name SetInfo -Value {
            $null = $this.machine.calls.Add('SetInfo')
            if (@($this.machine.accounts | Where-Object { $_.name -ceq $this.name }).Count -eq 0) { $null = $this.machine.accounts.Add([pscustomobject]@{ name = $this.name; sid = $this.sid }) }
        }
        return $u
    }
    function Get-FakeCreateSeam($Machine, [string]$Sid, [bool]$InAdministrators, [string]$Swap = '') {
        $m = $Machine
        $s = $Sid
        $a = $InAdministrators
        $w = $Swap
        $mk = $makeUser
        $seam = Get-FakeSeam -Machine $m -Owner $me
        $seam['newUser'] = { param([string]$Name) $null = $m.calls.Add('newUser ' + $Name); if ($w -ne '') { [System.IO.File]::AppendAllText($w, 'x') }; & $mk $m $Name $s }.GetNewClosure()
        $seam['accountSid'] = { param([string]$Name) $null = $Name; $s }.GetNewClosure()
        $seam['adminMember'] = { param([string]$Sid) $null = $Sid; [pscustomobject]@{ member = $a; listed = $a; failed = $false; detail = 'fake' } }.GetNewClosure()
        $seam['addUsers'] = { param([string]$Name) $null = $m.calls.Add('addUsers ' + $Name) }.GetNewClosure()
        return $seam
    }
    $listedUsers = [pscustomobject]@{ member = $true; listed = $true; failed = $false; detail = 'fake: listed' }
    $stdCode = '{8A506C11-6ACC-43CD-8F7F-1B23D36AECD9}'
    $create = @(
        @('admin', $true, '', '', 'Administrators True'),
        @('swap', $false, 'swap', '', 'differs from the audited one'),
        @('taken', $false, '', 'taken', 'already exists')
    )
    foreach ($c in $create) {
        $cfx = Initialize-StagingFixture -Name ('standard-' + $c[0])
        $cBundle = Join-Path $cfx.staging 'bundle'
        [System.IO.File]::WriteAllText((Join-Path $cBundle 'payload\msi-standard-user.ps1'), '# case script')
        $cRoot = Join-Path $work ('std-create-' + $c[0])
        $null = New-Item -ItemType Directory -Path $cRoot
        $cFolder = Join-Path $cRoot 'PerfyStd-20261101T010000Z-0123abcd'
        if ($c[3] -ceq 'taken') {
            $null = New-Item -ItemType Directory -Path $cFolder
            [System.IO.File]::WriteAllText((Join-Path $cFolder 'planted.txt'), 'planted')
        }
        $fake = Initialize-FakeMachine -Folder $cRoot
        $fake.member = $listedUsers
        $swap = if ($c[2] -ceq 'swap') { $cfx.package } else { '' }
        $r = Initialize-PerfyResult -Name 'std-account-create'
        $why = ''
        $returned = $null
        try { $returned = New-PerfyStandardTestAccount -Result $r -Bundle $cBundle -Root $cRoot -Stamp '20261101T010000Z' -Hex '0123abcd' -Products @($stdCode) -Admin $me -TestSeam (Get-FakeCreateSeam -Machine $fake -Sid $acct -InAdministrators $c[1] -Swap $swap) }
        catch { $why = $_.Exception.Message }
        Assert-That (($null -eq $returned) -and $why.Contains($c[4]) -and $why.Contains('nothing of it is left')) ('a failed creation (' + $c[0] + ') throws and says nothing is left: ' + $why)
        Assert-That ((Test-StepOk $r 'std-rollback') -and ($fake.accounts.Count -eq 0) -and (@($fake.calls | Where-Object { $_ -ceq ('deleteAccount perfytest0123abcd folder=True') }).Count -eq 1)) ('the account is deleted again (' + $c[0] + '): ' + (@($fake.calls) -join '|') + ' ' + ($r.steps | ConvertTo-Json -Compress))
        if ($c[3] -ceq 'taken') { Assert-That ([System.IO.File]::ReadAllText((Join-Path $cFolder 'planted.txt')) -ceq 'planted') 'a folder this call did not make is left untouched' }
        else { Assert-That (-not (Test-Path -LiteralPath $cFolder)) ('the case folder this call made is deleted again (' + $c[0] + ')') }
    }
    # A rollback whose deletion fails says so, and names std-account-remove.
    $fake = Initialize-FakeMachine -Folder $work
    $fake.member = $listedUsers
    $fake.fail['deleteAccount'] = $true
    $r = Initialize-PerfyResult -Name 'std-account-create'
    $why = ''
    try { $null = New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $stdRoot -Stamp '20261101T020000Z' -Hex '0123abce' -Products @($stdCode) -Admin $me -TestSeam (Get-FakeCreateSeam -Machine $fake -Sid $acct -InAdministrators $true) }
    catch { $why = $_.Exception.Message }
    Assert-That ((Test-StepFailed -Result $r -Name 'std-rollback' -Text 'account left') -and $why.Contains('run std-account-remove')) ('a rollback that cannot delete the account names std-account-remove: ' + $why)
    # Every check passing: the password comes back, the case folder holds the script and the package, no rollback.
    $sRoot = Join-Path $work 'std-create-ok'
    $null = New-Item -ItemType Directory -Path $sRoot
    $fake = Initialize-FakeMachine -Folder $sRoot
    $fake.member = $listedUsers
    $r = Initialize-PerfyResult -Name 'std-account-create'
    $secret = New-PerfyStandardTestAccount -Result $r -Bundle $bundle -Root $sRoot -Stamp '20261101T030000Z' -Hex '0123abcf' -Products @($stdCode) -Admin $me -TestSeam (Get-FakeCreateSeam -Machine $fake -Sid $acct -InAdministrators $false)
    $sFolder = Join-Path $sRoot 'PerfyStd-20261101T030000Z-0123abcf'
    Assert-That ((24 -eq ([string]$secret).Length) -and (Test-StepOk $r 'std-account') -and (Test-StepOk $r 'std-folder') -and ($null -eq (Get-Step $r 'std-rollback'))) ('a creation whose checks pass returns the password: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ((Test-Path -LiteralPath (Join-Path $sFolder 'msi-standard-user.ps1')) -and (Test-Path -LiteralPath (Join-Path $sFolder 'perfy-0.1.99-x64.msi')) -and ($null -ne (Test-PerfyStandardFolder -Path $sFolder -Admin $me))) 'the case folder is genuine and holds the case script and the package'
    Assert-That (@($fake.calls | Where-Object { $_ -ceq 'SetPassword 24' }).Count -eq 1) 'the password reaches the account object, only its length is recorded here'
    $secret = $null
    $null = Remove-PerfyTreeItemByItem -Path $sFolder
    # Clean up the recognition-only folders ($me owns them with full control).
    foreach ($leftover in $jroot, $troot) { Remove-Item -LiteralPath $leftover -Recurse -Force -ErrorAction SilentlyContinue }
    # The item-by-item deletion refuses a tree with a junction and leaves it and its target whole.
    $tree = Join-Path $work 'tree'
    $null = New-Item -ItemType Directory -Path (Join-Path $tree 'results\sub')
    [System.IO.File]::WriteAllText((Join-Path $tree 'results\sub\a.log'), 'a')
    [System.IO.File]::WriteAllText((Join-Path $tree 'b.txt'), 'b')
    Assert-That ((Remove-PerfyTreeItemByItem -Path $tree) -eq 5) 'a plain tree is deleted item by item'
    Assert-That (-not (Test-Path -LiteralPath $tree)) 'and is gone'
    $keep = Join-Path $work 'keep'
    $null = New-Item -ItemType Directory -Path $keep
    [System.IO.File]::WriteAllText((Join-Path $keep 'canary.txt'), 'canary')
    $null = New-Item -ItemType Directory -Path (Join-Path $tree 'results')
    $null = New-Item -ItemType Junction -Path (Join-Path $tree 'results\link') -Target $keep
    Assert-That (Test-ErrorMessage { Remove-PerfyTreeItemByItem -Path $tree } 'reparse point') 'a tree with a junction is refused'
    Assert-That ((Test-Path -LiteralPath (Join-Path $keep 'canary.txt')) -and (Test-Path -LiteralPath (Join-Path $tree 'results\link'))) 'nothing of it or behind it is deleted'
    [System.IO.Directory]::Delete((Join-Path $tree 'results\link'), $false)
    $state = Get-PerfySandboxFeatureState
    Assert-That (@('Enabled', 'Disabled', 'Absent', 'Unknown') -ccontains $state) ('the Sandbox feature state reads non-elevated: ' + $state)
    $r = Initialize-PerfyResult -Name 'sandbox-feature-enable'
    Invoke-PerfySandboxFeatureStep -Result $r -Tmp $work -WhatIf
    $s = @($r.steps | Where-Object { $_.name -ceq 'sandbox-feature' })
    $wanted = if ($state -ceq 'Enabled') { 'already enabled' } else { 'WhatIf: ' }
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.Contains($wanted) -and $r.sandbox.command.Contains('dism.exe /Online /Enable-Feature /FeatureName:Containers-DisposableClientVM /All /LimitAccess /NoRestart /Quiet')) ('-WhatIf records the dism command (with /LimitAccess) or that the feature is on: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That ((Get-PerfySandboxFeatureState) -ceq $state) '-WhatIf leaves the feature as it was'
    # BC-2620: the way back is the state found before the step, never a fixed disable: a feature enabled before has
    # nothing to undo; one the step enables is disabled again by the recorded command, which the step prints.
    Assert-That ($r.sandbox.undo -ceq (Get-PerfySandboxUndo -Before $state)) ('the step records the undo of the state it found: ' + $r.sandbox.undo)
    Assert-That ((Get-PerfySandboxUndo -Before 'Enabled') -ceq '') 'a feature enabled before the step has nothing to undo'
    foreach ($was in 'Disabled', 'Absent', 'Unknown') {
        $undo = Get-PerfySandboxUndo -Before $was
        Assert-That ($undo.EndsWith('\dism.exe /Online /Disable-Feature /FeatureName:Containers-DisposableClientVM /Quiet /NoRestart')) ('a feature ' + $was + ' before the step is disabled again: ' + $undo)
    }
    $note = Get-PerfySandboxUndoNote -Sandbox ([ordered]@{ before = 'Enabled'; undo = '' })
    Assert-That ($note.Contains('was enabled before this step') -and $note.Contains('stays enabled') -and -not $note.Contains('Disable-Feature')) ('a feature enabled before stays enabled: ' + $note)
    foreach ($dismExit in 0, 3010) {
        $note = Get-PerfySandboxUndoNote -Sandbox ([ordered]@{ before = 'Disabled'; undo = (Get-PerfySandboxUndo -Before 'Disabled'); exitCode = $dismExit })
        Assert-That ($note.Contains('was Disabled before this step') -and $note.Contains('/Disable-Feature /FeatureName:Containers-DisposableClientVM')) ('a feature the step enabled gets the recorded way back (exit ' + $dismExit + '): ' + $note)
    }
    Assert-That ((Get-PerfySandboxUndoNote -Sandbox ([ordered]@{ before = 'Disabled'; undo = 'x' })) -ceq '') 'no way back is printed when dism did not run (-WhatIf)'
    Assert-That ((Get-PerfySandboxUndoNote -Sandbox ([ordered]@{ before = 'Disabled'; undo = 'x'; exitCode = 50 })) -ceq '') 'no way back is printed when dism failed'
    Assert-That ((Get-PerfySandboxUndoNote -Sandbox $null) -ceq '') 'no record, no note'

    # --- whole steps with -WhatIf: nothing runs, the command is recorded ------------------------------------------
    $fx = Initialize-StagingFixture -Name 'whatif'
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step') -InstalledFeatures @('Core', 'FrameTiming') -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.Contains('/i ' + $fx.package + ' /qn /norestart /l*vx ' + (Join-Path $fx.results 'msi-install.log') + ' READER_SID=' + $reader + ' ADDLOCAL=Core,FrameTiming')) ('install -WhatIf records the command: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $fx.staging 'tmp'))) '-WhatIf creates no tmp folder'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $fx.results 'msi-install.log'))) '-WhatIf writes no msiexec log'
    Assert-That ($result.package.properties['UpgradeCode'] -ceq '{C369DA8C-23C8-403C-84DD-C049264E65D2}') 'the package identity is recorded'
    Assert-That ($result.Contains('before') -and -not $result.Contains('msiexec')) 'the pre-state is recorded and no outcome invented'
    $seam = Initialize-PolicySeam -Name 'step-policy'
    $key = $hkcu.OpenSubKey($seam[0].path, $true)
    $key.SetValue('AlwaysInstallElevated', 1, [Microsoft.Win32.RegistryValueKind]::DWord)
    $key.Dispose()
    $result = Initialize-PerfyResult -Name 'msi-install'
    Assert-Throw { Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation $seam -WhatIf } 'AlwaysInstallElevated stops the install before msiexec'
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after a policy stop'

    # --- SG3B-F15: an install that does not name Broker refuses to drop an installed broker -----------------------
    # SG4-F10, DEC-106 D3: FrameTiming follows the installed state unless a switch names the change.
    Assert-That (Resolve-PerfyFrameTimingFeature -Installed @()) 'a machine without Perfy gets FrameTiming (DEC-95)'
    Assert-That (Resolve-PerfyFrameTimingFeature -Installed @('Core', 'FrameTiming')) 'an installed FrameTiming is kept'
    Assert-That (-not (Resolve-PerfyFrameTimingFeature -Installed @('Core'))) 'an opt-out is kept'
    Assert-That (Resolve-PerfyFrameTimingFeature -Installed @('Core') -Add) '-Add adds it'
    Assert-That (-not (Resolve-PerfyFrameTimingFeature -Installed @('Core', 'FrameTiming') -Remove)) '-Remove removes it'
    Assert-Throw { Resolve-PerfyFrameTimingFeature -Installed @('Core') -Add -Remove } 'both switches are refused'
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-optout') -InstalledFeatures @('Core') -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith(' ADDLOCAL=Core')) ('an install over an opt-out keeps it: ' + ($result.steps | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-add') -InstalledFeatures @('Core') -AddFrameTiming -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith(' ADDLOCAL=Core,FrameTiming')) ('-AddFrameTiming adds it: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That ((Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming') -Features @('FrameTiming')) -eq '') 'no installed broker: nothing to drop'
    Assert-That ((Get-PerfyFeatureDropProblem -Installed @('Core', 'Broker') -Features @('FrameTiming', 'Broker')) -eq '') 'an install naming Broker keeps it'
    $found = Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming', 'Broker') -Features @('FrameTiming')
    Assert-That ($found.Contains('Broker feature would be removed') -and $found.Contains('ADDLOCAL=Core,FrameTiming ')) ('dropping an installed broker is refused: ' + $found)
    Assert-That ((Get-PerfyFeatureDropProblem -Installed @('Core', 'Broker') -Features @() -DropBroker) -eq '') '-DropBroker removes it on purpose'
    # R4-F03: until SG4-F08 is fixed, an install or upgrade that drops an installed FrameTiming would leave
    # NT SERVICE\Perfy in 559, so it is refused, with no override.
    $found = Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming') -Features @()
    Assert-That ($found.Contains('FrameTiming feature would be removed') -and $found.Contains('SG4-F08')) ('dropping an installed FrameTiming is refused: ' + $found)
    $found = Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming', 'Broker') -Features @('Broker')
    Assert-That ($found.Contains('FrameTiming feature would be removed') -and $found.Contains('ADDLOCAL=Core,Broker ')) ('an upgrade that drops FrameTiming is refused: ' + $found)
    Assert-That ((Get-PerfyFeatureDropProblem -Installed @('Core') -Features @()) -eq '') 'no installed FrameTiming: nothing to drop'
    $result = Initialize-PerfyResult -Name 'msi-install'
    $why = ''
    try { Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-remove-ft') -InstalledFeatures @('Core', 'FrameTiming') -RemoveFrameTiming -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('FrameTiming feature would be removed')) ('the install step refuses -RemoveFrameTiming over an installed FrameTiming: ' + $why)
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after the FrameTiming refusal'
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-remove-off') -InstalledFeatures @('Core') -RemoveFrameTiming -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith(' ADDLOCAL=Core')) ('-RemoveFrameTiming over an opt-out changes nothing: ' + ($result.steps | ConvertTo-Json -Compress))
    # SG4-F08: a package whose FrameTimingOff runs for a new product without FrameTiming removes the 559
    # membership, so dropping an installed FrameTiming is accepted with it, and only with it. The module's
    # condition is the reviewed package's (installer/expected/tables.txt).
    $fixed = & (Get-Module PerfyAdmin) { $script:PerfyFrameTimingOffCondition }
    $golden = [System.IO.File]::ReadAllLines((Join-Path $PSScriptRoot '..\..\..\installer\expected\tables.txt')) | Where-Object { $_.StartsWith('row: PerfyFrameTimingOff') -and ($_ -cmatch '\| \d+\z') }
    Assert-That (@($golden).Count -eq 2) ('two FrameTimingOff rows in the golden tables: ' + (@($golden) -join ' / '))
    foreach ($row in @($golden)) { Assert-That ($row.Contains('| ' + $fixed + ' |')) ('the module condition is the package one: ' + $row) }
    $old = '(&FrameTiming=2) AND (!FrameTiming=3) AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL"'
    $oldFx = Initialize-StagingFixture -Name 'ft-off-old' -FrameTimingOff $old
    $fixedFx = Initialize-StagingFixture -Name 'ft-off-fixed' -FrameTimingOff $fixed
    Assert-That (-not (Test-PerfyPackageRemovesFrameTiming -Package $fx.package)) 'a package without the sequence rows does not remove FrameTiming'
    Assert-That (-not (Test-PerfyPackageRemovesFrameTiming -Package $oldFx.package)) 'a package built before SG4-F08 does not remove FrameTiming'
    Assert-That (Test-PerfyPackageRemovesFrameTiming -Package $fixedFx.package) 'a package with the SG4-F08 fix removes FrameTiming'
    Assert-That ((Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming') -Features @() -PackageRemovesFrameTiming) -eq '') 'a fixed package may drop FrameTiming'
    $found = Get-PerfyFeatureDropProblem -Installed @('Core', 'FrameTiming', 'Broker') -Features @() -PackageRemovesFrameTiming
    Assert-That ($found.Contains('Broker feature would be removed')) ('the fix does not lift the Broker rule: ' + $found)
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fixedFx.staging -ReaderSid $reader -ResultFolder $fixedFx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-remove-fixed') -InstalledFeatures @('Core', 'FrameTiming') -RemoveFrameTiming -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith(' ADDLOCAL=Core') -and $result.package.removesFrameTiming) ('-RemoveFrameTiming with a fixed package drops FrameTiming: ' + ($result.steps | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'msi-install'
    $why = ''
    try { Invoke-PerfyMsiInstallStep -Result $result -Staging $oldFx.staging -ReaderSid $reader -ResultFolder $oldFx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-remove-old') -InstalledFeatures @('Core', 'FrameTiming') -RemoveFrameTiming -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('FrameTiming feature would be removed')) ('a package built before SG4-F08 is still refused: ' + $why)
    # R4-F04: the upgrade's rule in the install step. A product is installed but no feature is reported: the empty
    # list is not "a machine without Perfy", so FrameTiming is not added silently. R6-F01: the install step names no
    # Broker, so an installed Broker that cannot be seen would be dropped; it stops whatever the switches, and only a
    # step that names Broker (-BrokerNamed, the upgrade) proceeds with -AddFrameTiming.
    Assert-That ((Get-PerfyFeatureReadProblem -Products @($code) -Installed @()).Contains('could not be read')) 'an installed product without readable features is refused'
    $found = Get-PerfyFeatureReadProblem -Products @($code) -Installed @() -AddFrameTiming
    Assert-That ($found.Contains('could not be read') -and $found.Contains('use msi-upgrade')) ('-AddFrameTiming without Broker is refused: ' + $found)
    Assert-That ((Get-PerfyFeatureReadProblem -Products @($code) -Installed @() -AddFrameTiming -BrokerNamed) -eq '') '-AddFrameTiming in a step that names Broker needs no read'
    Assert-That ((Get-PerfyFeatureReadProblem -Products @($code) -Installed @() -BrokerNamed).Contains('only -AddFrameTiming')) 'a step that names Broker still needs a read or -AddFrameTiming'
    Assert-That ((Get-PerfyFeatureReadProblem -Products @() -Installed @()) -eq '') 'a machine without Perfy needs no read'
    Assert-That ((Get-PerfyFeatureReadProblem -Products @($code) -Installed @('Core')) -eq '') 'readable features need no switch'
    foreach ($unreadCase in @(@{ name = 'none'; add = $false; remove = $false }, @{ name = 'remove'; add = $false; remove = $true }, @{ name = 'add'; add = $true; remove = $false })) {
        $result = Initialize-PerfyResult -Name 'msi-install'
        $why = ''
        try { Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name ('step-unread-' + $unreadCase.name)) -Products @($code) -InstalledFeatures ([string[]]@()) -AddFrameTiming:$unreadCase.add -RemoveFrameTiming:$unreadCase.remove -WhatIf } catch { $why = $_.Exception.Message }
        Assert-That ($why.Contains('could not be read (Core is not reported)')) ('the install step stops on an unreadable feature state (' + $unreadCase.name + '): ' + $why)
        Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) ('no msiexec step on an unreadable feature state (' + $unreadCase.name + ')')
    }
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-fresh') -Products ([string[]]@()) -InstalledFeatures ([string[]]@()) -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith(' ADDLOCAL=Core,FrameTiming')) ('a machine without Perfy gets FrameTiming: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That (@(Get-PerfyInstalledFeature -Products @('{00000000-0000-4000-8000-000000000000}')).Count -eq 0) 'an unknown product has no installed feature'
    $live = @(Get-PerfyInstalledFeature)
    Assert-That (($live.Count -eq 0) -or ($live -ccontains 'Core')) ('the installed product (if any) has Core: ' + ($live -join ','))
    $result = Initialize-PerfyResult -Name 'msi-install'
    $why = ''
    try { Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-b') -InstalledFeatures @('Core', 'FrameTiming', 'Broker') -WhatIf } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains('Broker feature would be removed')) ('the install step refuses to drop the broker: ' + $why)
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 0) 'no msiexec step after the refusal'
    $result = Initialize-PerfyResult -Name 'msi-install'
    Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-d') -InstalledFeatures @('Core', 'FrameTiming', 'Broker') -DropBroker -WhatIf
    Assert-That (@($result.steps | Where-Object { $_.name -ceq 'msiexec' }).Count -eq 1) 'with -DropBroker the install proceeds'
    $result = Initialize-PerfyResult -Name 'msi-uninstall-purge'
    Invoke-PerfyMsiUninstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -Purge -PolicyLocation (Initialize-PolicySeam -Name 'step-u') -Products @($code) -WhatIf
    $msiexec = @($result.steps | Where-Object { $_.name -ceq 'msiexec' })
    Assert-That (($msiexec.Count -eq 1) -and $msiexec[0].detail.EndsWith('/x ' + $code + ' /qn /norestart /l*vx ' + (Join-Path $fx.results 'msi-uninstall-purge.log') + ' PERFY_PURGE=1')) ('uninstall -WhatIf records the command: ' + ($result.steps | ConvertTo-Json -Compress))
    $result = Initialize-PerfyResult -Name 'msi-uninstall'
    Assert-Throw { Invoke-PerfyMsiUninstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-n0') -Products ([string[]]@()) -WhatIf } 'uninstall refuses when no product is installed'
    $result = Initialize-PerfyResult -Name 'msi-uninstall'
    Assert-Throw { Invoke-PerfyMsiUninstallStep -Result $result -Staging $fx.staging -ReaderSid $reader -ResultFolder $fx.results -PolicyLocation (Initialize-PolicySeam -Name 'step-n2') -Products ([string[]]@($code, '{22222222-2222-4333-8444-555555555555}')) -WhatIf } 'uninstall refuses two products'
    $outside = Initialize-StagingFixture -Name 'outside'
    $result = Initialize-PerfyResult -Name 'msi-install'
    Assert-Throw { Invoke-PerfyMsiInstallStep -Result $result -Staging $fx.staging -ReaderSid 'S-1-5-21-1-2-3-04' -ResultFolder $outside.results -PolicyLocation (Initialize-PolicySeam -Name 'step-s') -WhatIf } 'a non-canonical reader SID stops the install'
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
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
Write-Output 'MsiStep tests passed'
exit 0
