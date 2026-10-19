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
        'payload PresentMon-2.5.1-x64.exe' = ('F' * 64)
        'payload PresentMon-LICENSE.txt' = ('0' * 64)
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
    foreach ($bad in 'S-1-5-18', 'S-1-5-21-1-2-3', 'S-1-5-21-01-2-3-4', 'S-1-5-21-1-2-3-4294967296', 'S-1-5-21-1-2-3-4 ',
        'S-1-12-1-1-2-3-4', 'S-1-5-21-1-2-3-4)(A;;FA;;;WD', '') {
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
    Assert-That ((@($expected.Keys) -join ',') -ceq 'perfy-collector.exe,perfy-agent.exe,perfy.exe,PresentMon-2.5.1-x64.exe,PresentMon-LICENSE.txt') 'Core files and PresentMon with FrameTiming, without the broker and never the setup DLL'
    Assert-That ((@((Get-PerfyExpectedFile -Record $staged.record -Features @()).Keys) -join ',') -ceq 'perfy-collector.exe,perfy-agent.exe,perfy.exe') 'no PresentMon without FrameTiming'
    Assert-That (@((Get-PerfyExpectedFile -Record $staged.record -Features @('Broker')).Keys) -ccontains 'perfy-broker.exe') 'the broker only with Broker'
    $broker = Get-PerfyExpectedFile -Record $staged.record -Features @('Broker')
    Assert-That ((@($broker.Keys | Where-Object { $_.StartsWith('pawnio\') }) -join ',') -ceq 'pawnio\LpcIO.bin,pawnio\AMDFamily17.bin,pawnio\SmbusPIIX4.bin,pawnio\COPYING') 'the PawnIO modules in pawnio\ only with Broker'
    Assert-That ($broker['pawnio\COPYING'] -ceq $staged.record['payload COPYING']) 'a module hash comes from the record'
    $folder = Join-Path $work 'installed'
    $null = New-Item -ItemType Directory -Path $folder
    $hashes = [ordered]@{}
    foreach ($n in 'perfy-collector.exe', 'perfy-agent.exe', 'perfy.exe') {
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
        eventSource = [ordered]@{ messageFile = 'C:\Program Files\Perfy\perfy-collector.exe'; types = 7 }
        installFolder = [string[]]@('perfy-agent.exe', 'perfy-collector.exe', 'perfy.exe')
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
        @('brokerEventSource', [ordered]@{ messageFile = 'C:\Program Files\Perfy\perfy-broker.exe'; types = 7 }, 'the PerfyBroker event source remains'),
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
        foreach ($k in 'stagingFolders', 'exploitProtection', 'pipes', 'arpEntries', 'localPackages', 'knownPackagesLeft') {
            Assert-That ($live[$k] -is [string[]]) ('the machine state keeps ' + $k + ' an array, even when empty')
        }
        Assert-That ($live.etw.Contains('read') -and $live.etw.Contains('perfyPm')) 'the ETW state says whether it was read'
    }
    finally { Remove-Item -LiteralPath $kept -Force -ErrorAction SilentlyContinue }

    # --- SG6D-F07: the temporary standard account and the Windows Sandbox feature (DEC-148 items 2 and 4) -------
    $passwords = @(1..40 | ForEach-Object { Get-PerfyRandomPassword })
    Assert-That (@($passwords | Sort-Object -Unique).Count -eq 40) 'every password is unique'
    $bad = @($passwords | Where-Object { ($_.Length -ne 24) -or ($_ -cnotmatch '[A-Z]') -or ($_ -cnotmatch '[a-z]') -or ($_ -cnotmatch '[0-9]') -or ($_ -cnotmatch '[!#%+=?@^_~-]') -or ($_ -cmatch '[^A-Za-z0-9!#%+=?@^_~-]') })
    Assert-That ($bad.Count -eq 0) ('every password has 24 characters of each class and nothing to quote: ' + $bad.Count + ' not')
    Assert-That ((Get-PerfyRandomPassword -Length 32).Length -eq 32) 'the length is the one asked'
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
    # BC-192: processes are selected by their token owner SID, not a field the owner can rewrite.
    $procs = @([pscustomobject]@{ processId = 10; ownerSid = $acct }, [pscustomobject]@{ processId = 11; ownerSid = 'S-1-5-18' }, [pscustomobject]@{ processId = 12; ownerSid = $acct })
    Assert-That ((@(Get-PerfyAccountProcessId -Sid $acct -Processes $procs) -join ',') -ceq '10,12') 'the account processes are the ones whose owner SID matches'
    Assert-That ((Stop-PerfyAccountProcess -Sid $acct -Processes $procs -WhatIf) -eq 2) '-WhatIf ends none and counts them'
    Assert-That ((Stop-PerfyAccountProcess -Sid $acct -Processes $procs) -eq 0) 'after ending them none of the account remains'
    # -WhatIf removal: the plan lists the genuine folder and the foreign one, and deletes nothing.
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $fx.results -Root $stdRoot -Accounts @() -Processes @() -Admin $me -WhatIf
    Assert-That (((@($r.standardRemoval.folders) -join ',') -ceq 'PerfyStd-20261010T120000Z-89abcdef') -and ((@($r.standardRemoval.ignored) -join ',') -ceq 'PerfyStd-20200101T000000Z-cafef00d')) ('the removal plan lists the genuine folder and the foreign one: ' + ($r.standardRemoval | ConvertTo-Json -Compress))
    Assert-That (Test-Path -LiteralPath $genuine) '-WhatIf deletes nothing'
    # A real (non-WhatIf) removal, with a fake account SID so no real account, process or profile is touched: the
    # account is "already gone", the fake SID has no process (seam) or profile, the foreign folder is left untouched,
    # and the genuine folder is deleted item by item. The results file owned by $me (not the account SID) is not
    # copied, so the copy folder stays empty.
    $removed = Join-Path $work 'removed'
    $r = Initialize-PerfyResult -Name 'std-account-remove'
    Remove-PerfyStandardTestAccount -Result $r -ResultFolder $removed -Root $stdRoot -Accounts @() -Processes @() -Admin $me
    $final = @($r.steps | Where-Object { $_.name -ceq 'std-removal' })
    Assert-That (($final.Count -eq 1) -and $final[0].ok) ('the final check reads back accounts, folders, profiles and membership: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That (-not (Test-Path -LiteralPath $genuine)) 'the genuine case folder is deleted'
    Assert-That (Test-Path -LiteralPath $planted) 'the foreign folder is left untouched'
    Assert-That (@($r.steps | Where-Object { $_.name -ceq 'std-foreign-folder' }).Count -eq 1) 'the foreign folder is reported'
    Assert-That (@(Get-ChildItem -LiteralPath (Join-Path $removed 'standard\PerfyStd-20261010T120000Z-89abcdef') -File -ErrorAction SilentlyContinue).Count -eq 0) 'no file owned by another account is copied out'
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
