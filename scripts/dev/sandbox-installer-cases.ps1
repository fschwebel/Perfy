# The installer cases of item 727 inside Windows Sandbox (SG2-F05, SG2-F08, SG2R-F08, SG2R-F13; docs/dev/msi-tests.md):
# MSI-T2, T3, T5, T6 to T9 and T15, the checks of the installed service, and the pipe-name squatters. Functions only:
# scripts\dev\sandbox-cases.ps1 dot-sources this file and calls Invoke-InstallerCase for each selected name, inside the
# disposable Sandbox that scripts\dev\sandbox-msi-tests.ps1 prepares; loading it changes nothing. It uses that script's
# variables ($Package, $UpgradeFrom, $Results, $msiexec, $credential, $readerSid, $inv) and its functions
# (Invoke-Msiexec, Invoke-PlantRemoval, Get-RandomPassword and those of the setup dialogs).
# Each case returns its checks, each with what was expected, what was observed and whether they agree, and "failed",
# the names of those that do not. The state of the PC (Get-InstallerState) is read before and after each attempt that
# must change nothing, and the differences are listed. What another account does is in scripts\dev\sandbox-probe.ps1.

$script:perfyUpgradeCode = '{C369DA8C-23C8-403C-84DD-C049264E65D2}'
$script:programFolder = 'C:\Program Files\Perfy'
$script:dataFolder = 'C:\ProgramData\Perfy'
$script:sharedFolder = 'C:\PerfyShared'
$script:uiPipe = 'Perfy.Ui.v1'
$script:agentPipe = 'Perfy.Agent.v1'

# What each case needs beside the package: the older package (-UpgradeFrom) and the package that fails on purpose
# (-FailingPackage, `cargo xtask msi --test-variant`).
function Get-InstallerCase {
    # name, who acts, what it does, whether it needs the older package, whether it needs the failing one.
    return @(
        @('T2-installs-that-fail-closed', 'admin and user', 'a clean PC: an install without READER_SID, one without the service (ADDLOCAL=FrameTiming), and a standard account''s install with and without READER_SID and per user; each refused, nothing changed', $false, $false),
        @('T3-failed-install', 'admin', 'a clean PC: the package that fails on purpose; 1603 and nothing left', $false, $true),
        @('T3-failed-upgrade', 'admin', 'the older package installed with both services and recording: an upgrade that fails on purpose leaves it as it was and running (732), then the upgrade to the package succeeds and keeps the recorded data', $true, $true),
        @('T3-failed-removal', 'admin', 'the package installed with both services: a removal that fails at its end, then a removal of the hardware sensors service alone that fails, leave it as it was and running (732)', $false, $false),
        @('T5-older-package', 'admin', 'the package installed: the older package is refused and nothing changes; then each version''s program reads the other version''s service', $true, $false),
        @('T6-T9-standard-user', 'user', 'the cases of scripts\dev\msi-standard-user.ps1 as the standard account, with the install source present and then deleted; then the administrator''s removals of the service alone', $false, $false),
        @('T22-maintenance-page', 'admin and user', 'Modify in Settings > Apps: the page''s Repair, Change components and Remove Perfy buttons, Remove with and without the data box (733); then the page as the standard account sees it (735)', $false, $false),
        @('T15-processes-and-windows', 'admin and user', 'the processes (Microsoft-Windows-Kernel-Process trace) and windows seen during an install, a standard user''s repair, an uninstall and an upgrade', $true, $false),
        @('SG2-installed-service', 'admin and user', 'the installed service''s token, mitigations, configuration and sources; the agent and the window connect; a low-integrity program cannot open the pipes; a copy of the program elsewhere does not start', $false, $false),
        @('SG2-pipe-squatters', 'user and LOCAL SERVICE', 'programs of another standard account and of LOCAL SERVICE take the pipe names before the service starts, and try to join them while it runs', $false, $false)
    )
}

function Assert-SandboxMachine([string]$Account = $env:USERNAME, [string]$Marker = 'C:\PerfyIn\perfy-sandbox-run.txt') {
    # What follows ends programs, makes accounts, installs and removes: it runs only inside the disposable Sandbox that
    # sandbox-msi-tests.ps1 prepared (its account and its marker), whoever calls it. Anywhere else this throws.
    if (($Account -cne 'WDAGUtilityAccount') -or -not (Test-Path -LiteralPath $Marker -PathType Leaf)) {
        throw 'the installer cases run only inside the Windows Sandbox that scripts\dev\sandbox-msi-tests.ps1 prepares; nothing was changed'
    }
}

function Test-UserAccountControl {
    # Whether User Account Control is on (EnableLUA). A Sandbox starts with it off, a PC has it on; Windows Installer
    # answers a standard user differently.
    return [int](Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name 'EnableLUA').EnableLUA -eq 1
}

function Get-FirstText($Items) {
    # The first item as text, '' when there is none ([string] of an empty pipeline is null, which is not '').
    foreach ($i in @($Items)) { if ($null -ne $i) { return [string]$i } }
    return ''
}

function Get-CaseSkipReason($Case, [string]$Older, [string]$Failing) {
    # Why a case of Get-InstallerCase cannot run with the packages given, '' when it can.
    if ($Case[3] -and [string]::IsNullOrEmpty($Older)) { return 'no -UpgradeFrom package (scripts\dev\sandbox-msi-tests.ps1 -UpgradeFrom <older .msi>)' }
    if ($Case[4] -and [string]::IsNullOrEmpty($Failing)) { return 'no -FailingPackage (cargo xtask msi --test-variant, then scripts\dev\sandbox-msi-tests.ps1 -FailingPackage <its .msi>)' }
    return ''
}

function ConvertTo-FlatState($Value, [string]$Path = '') {
    # Every leaf of nested dictionaries and lists as one line 'path = value', so that two states compare as sets of
    # lines; the order of a list is no difference, the order of the bytes of a value is.
    if ($null -eq $Value) { return ($Path + ' = (none)') }
    if ($Value -is [byte[]]) { return ($Path + ' = ' + [System.BitConverter]::ToString($Value)) }
    if ($Value -is [System.Collections.IDictionary]) {
        if ($Value.Count -eq 0) { return ($Path + ' = (empty)') }
        foreach ($k in $Value.Keys) { ConvertTo-FlatState $Value[$k] ($(if ($Path -eq '') { '' } else { $Path + '/' }) + [string]$k) }
        return
    }
    if (($Value -is [System.Collections.IEnumerable]) -and ($Value -isnot [string])) {
        $items = @($Value)
        if ($items.Count -eq 0) { return ($Path + ' = (empty)') }
        foreach ($i in $items) { ConvertTo-FlatState $i $Path }
        return
    }
    return ($Path + ' = ' + [string]$Value)
}

function Compare-InstallerState($Before, $After, [string[]]$Ignore = @()) {
    # The lines only one of two states has, as '- <line>' (gone) and '+ <line>' (new), sorted; a line whose path
    # matches one of -Ignore (regular expressions) is left out. Empty: the states agree.
    $a = @(ConvertTo-FlatState $Before | Sort-Object -Unique -CaseSensitive)
    $b = @(ConvertTo-FlatState $After | Sort-Object -Unique -CaseSensitive)
    $out = @($a | Where-Object { $b -cnotcontains $_ } | ForEach-Object { '- ' + $_ }) + @($b | Where-Object { $a -cnotcontains $_ } | ForEach-Object { '+ ' + $_ })
    foreach ($pattern in $Ignore) { $out = @($out | Where-Object { $_.Substring(2) -cnotmatch $pattern }) }
    return [string[]]@($out)
}

function Add-CaseCheck([System.Collections.IList]$Checks, [string]$Name, [string]$Expected, $Observed, [bool]$Ok) {
    if ($null -eq $Observed) { $Observed = '' }
    $null = $Checks.Add([ordered]@{ check = $Name; expected = $Expected; observed = $Observed; ok = $Ok })
}

function Get-RefusalAction([string]$Log) {
    # The first action of a verbose log that ended with Return value 3 and is no wrapper of others; '' when none did.
    if (-not (Test-Path -LiteralPath $Log -PathType Leaf)) { return '' }
    foreach ($m in [regex]::Matches([System.IO.File]::ReadAllText($Log), '(?m)^Action ended [0-9:.]+: (\w+)\. Return value 3')) {
        if (@('INSTALL', 'ExecuteAction') -cnotcontains $m.Groups[1].Value) { return $m.Groups[1].Value }
    }
    return ''
}

function Test-InjectedFailure([string]$Log) {
    # Whether a verbose log ends by the action of the package that fails on purpose: a deferred action, so it runs, and
    # fails, inside InstallFinalize, after every action of Perfy and the registration of the product.
    if (-not (Test-Path -LiteralPath $Log -PathType Leaf)) { return $false }
    return ([System.IO.File]::ReadAllText($Log) -cmatch 'CustomAction PerfyTestInjectedFailure returned actual error code') -and ((Get-RefusalAction $Log) -ceq 'InstallFinalize')
}

function Get-RollbackSecond([string]$Log) {
    # The seconds from the start of the InstallFinalize that failed to the end of the whole run, the rollback included;
    # -1 when the log shows none. Its end is no start for the count: after a failure at the commit it is logged when the
    # rollback has ended. The last start counts: the removal nested in an upgrade writes into the same log.
    if (-not (Test-Path -LiteralPath $Log -PathType Leaf)) { return -1 }
    $text = [System.IO.File]::ReadAllText($Log)
    $failed = @([regex]::Matches($text, '(?m)^Action start ([0-9]+):([0-9]+):([0-9]+): InstallFinalize\.'))
    $ended = @([regex]::Matches($text, '(?m)^Action ended ([0-9]+):([0-9]+):([0-9]+): INSTALL\. Return value 3'))
    if (($failed.Count -eq 0) -or ($ended.Count -eq 0) -or ($text -cnotmatch '(?m)^Action ended [0-9:]+: InstallFinalize\. Return value 3')) { return -1 }
    $at = @(foreach ($m in $failed[-1], $ended[-1]) { ([int]$m.Groups[1].Value * 60 + [int]$m.Groups[2].Value) * 60 + [int]$m.Groups[3].Value })
    # A run over midnight.
    return ($at[1] - $at[0] + 86400) % 86400
}

function Get-TreeState([string]$Folder, [bool]$Hash, [string]$NamesOnly = '') {
    # Each entry under a folder (itself included) -> its permissions, and for a file its SHA-256 when -Hash. The entries
    # whose relative path matches -NamesOnly (files the service replaces while it runs) are left out.
    $out = [ordered]@{}
    if (-not (Test-Path -LiteralPath $Folder)) { return $out }
    foreach ($item in @(Get-Item -LiteralPath $Folder -Force) + @(Get-ChildItem -LiteralPath $Folder -Recurse -Force | Sort-Object FullName)) {
        $name = $item.FullName.Substring($Folder.Length)
        if (($NamesOnly -ne '') -and ($name -cmatch $NamesOnly)) { continue }
        $entry = [ordered]@{ sddl = [string](Get-Acl -LiteralPath $item.FullName).Sddl }
        if (($Hash -or $name.EndsWith('.toml', [System.StringComparison]::Ordinal)) -and -not $item.PSIsContainer) { $entry.sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName).Hash }
        $out[$(if ($name -eq '') { '.' } else { $name })] = $entry
    }
    return $out
}

function Get-InstallerState {
    # The state an attempt must leave as it found it: Get-PerfyMachineState (PerfyAdmin.psm1), and the product's version
    # and features, each service's whole configuration, permissions and state, the members of Administrators,
    # Performance Monitor Users and Performance Log Users, every value of HKLM\SOFTWARE\Perfy, the program files
    # (SHA-256, permissions), the shortcut, and the data folder (names, permissions, config.toml's content, the
    # database's file identity).
    $state = [ordered]@{ machine = Get-PerfyMachineState }
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $state.products = [ordered]@{}
    foreach ($code in @($installer.RelatedProducts($script:perfyUpgradeCode))) {
        $p = [ordered]@{ version = [string]$installer.ProductInfo([string]$code, 'VersionString') }
        foreach ($f in 'Core', 'FrameTiming', 'Broker') { $p[$f] = [int]$installer.FeatureState([string]$code, $f) }
        $state.products[[string]$code] = $p
    }
    $state.services = [ordered]@{}
    foreach ($s in @(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue)) {
        $state.services[$s.Name] = [ordered]@{
            status        = [string]$s.Status
            configuration = Read-PerfyServiceRegistry -Name $s.Name
            sddl          = (@(& (Join-Path ([System.Environment]::SystemDirectory) 'sc.exe') sdshow $s.Name) -join '').Trim()
        }
    }
    $state.groups = [ordered]@{}
    foreach ($sid in 'S-1-5-32-544', 'S-1-5-32-558', 'S-1-5-32-559') { $state.groups[$sid] = Get-LocalGroupMemberSid $sid }
    $state.perfyKey = [ordered]@{}
    foreach ($k in @(@(Get-Item -LiteralPath 'HKLM:\SOFTWARE\Perfy' -ErrorAction SilentlyContinue) + @(Get-ChildItem -LiteralPath 'HKLM:\SOFTWARE\Perfy' -Recurse -ErrorAction SilentlyContinue) | Where-Object { $null -ne $_ })) {
        foreach ($n in @($k.GetValueNames())) { $state.perfyKey[$k.Name + '|' + $n] = (@($k.GetValue($n, $null, 'DoNotExpandEnvironmentNames')) -join ',') }
    }
    $state.programFiles = Get-TreeState $script:programFolder $true
    $state.shortcuts = [ordered]@{}
    foreach ($l in @(Get-ChildItem -LiteralPath 'C:\ProgramData\Microsoft\Windows\Start Menu\Programs' -Filter '*Perfy*' -Recurse -Force -ErrorAction SilentlyContinue)) { $state.shortcuts[$l.Name] = (Get-TreeState $l.FullName $true) }
    # The write-ahead log and the service's log files come and go while it runs.
    $state.data = Get-TreeState -Folder $script:dataFolder -Hash $false -NamesOnly '(-wal|-shm|-journal)\z|\A\\logs\\|\.tmp\z'
    $db = Join-Path $script:dataFolder 'data\perfy.db'
    if (Test-Path -LiteralPath $db) { $state.database = (@(& (Join-Path ([System.Environment]::SystemDirectory) 'fsutil.exe') file queryFileID $db) -join '').Trim() }
    return $state
}

function Get-LocalGroupMemberSid([string]$GroupSid) {
    # The member SIDs of a built-in local group, found by its SID, sorted (ADSI lists members that no longer resolve too).
    $name = (New-Object System.Security.Principal.SecurityIdentifier($GroupSid)).Translate([System.Security.Principal.NTAccount]).Value.Split('\')[-1]
    $group = [ADSI]('WinNT://./' + $name + ',group')
    return [string[]]@(@($group.Invoke('Members')) | ForEach-Object { (New-Object System.Security.Principal.SecurityIdentifier([byte[]]$_.GetType().InvokeMember('objectSid', 'GetProperty', $null, $_, $null), 0)).Value } | Sort-Object)
}

function Get-InstalledCode {
    # The product code of the installed Perfy, '' when none is installed.
    $codes = @((New-Object -ComObject WindowsInstaller.Installer).RelatedProducts($script:perfyUpgradeCode))
    if ($codes.Count -eq 0) { return '' }
    return [string]$codes[0]
}

function Wait-ServiceState([string]$Status, [int]$Seconds = 60, [string]$Service = 'Perfy') {
    # Waits for a service (Perfy by default) to reach a state; returns the state it is in.
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ($true) {
        $s = Get-Service -Name $Service -ErrorAction SilentlyContinue
        $now = if ($null -eq $s) { 'absent' } else { [string]$s.Status }
        if (($now -ceq $Status) -or ([DateTime]::UtcNow -ge $deadline)) { return $now }
        Start-Sleep -Milliseconds 500
    }
}

function Wait-ProbeFile([string]$Path, [int]$Seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (Test-Path -LiteralPath $Path) { Start-Sleep -Milliseconds 200; return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Invoke-AsReader([string]$File, [string]$Arguments, [int]$Seconds, [System.Management.Automation.PSCredential]$As = $credential) {
    # A program run as a standard account (the reader by default): its exit code and what it printed.
    $base = Join-Path $script:sharedFolder ([guid]::NewGuid().ToString('N'))
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -WorkingDirectory $script:sharedFolder -Credential $As -LoadUserProfile -WindowStyle Hidden -RedirectStandardOutput ($base + '.out') -RedirectStandardError ($base + '.err') -PassThru
    # Opened at once, or the exit code of a process started with -Credential reads empty.
    $null = $p.Handle
    $exit = 'no exit after ' + $Seconds + ' s; ended'
    if ($p.WaitForExit($Seconds * 1000)) { $p.WaitForExit(); $exit = [string]$p.ExitCode } else { $p.Kill() }
    Start-Sleep -Milliseconds 300
    $text = ''
    foreach ($f in ($base + '.out'), ($base + '.err')) { if (Test-Path -LiteralPath $f) { $text += [string][System.IO.File]::ReadAllText($f) } }
    return [ordered]@{ exitCode = $exit; output = $text.Trim() }
}

function Get-ProbeArgument([string]$Probe, [string]$Out, [string]$More) {
    return '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File C:\PerfyIn\sandbox-probe.ps1 -Probe ' + $Probe + ' -Out ' + $Out + ' ' + $More
}

function Invoke-ServiceAccountTask([string]$Sid, [string]$Arguments, [string[]]$Privilege = @()) {
    # A one-shot scheduled task of a built-in service account (SYSTEM, LOCAL SERVICE) that runs the probe; returns its
    # name, for its removal. Without -Privilege a task of LOCAL SERVICE lacks SeImpersonatePrivilege, which its
    # services have.
    Assert-SandboxMachine
    $task = 'PerfySandboxProbe-' + [guid]::NewGuid().ToString('N')
    $action = New-ScheduledTaskAction -Execute (Join-Path $PSHOME 'powershell.exe') -Argument $Arguments
    $more = @{}
    if ($Privilege.Count -gt 0) { $more.RequiredPrivilege = $Privilege }
    $principal = New-ScheduledTaskPrincipal -UserId $Sid -LogonType ServiceAccount -RunLevel Highest @more
    $null = Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Force
    Start-ScheduledTask -TaskName $task
    return $task
}

function Get-ProbeResult([string]$Path, [int]$Seconds = 60) {
    if (-not (Wait-ProbeFile $Path $Seconds)) { return $null }
    return ([System.IO.File]::ReadAllText($Path) | ConvertFrom-Json)
}

function Get-RecordedWindow([DateTime]$From, [DateTime]$To, [string]$Program = '') {
    # The stored processor use of a time window, read as the reader through the service's pipe (`perfy export`): the exit
    # code, the number of rows and the SHA-256 of the file. The same window read twice gives the same file.
    if ($Program -eq '') { $Program = Join-Path $script:programFolder 'perfy.exe' }
    $out = Join-Path $script:sharedFolder ([guid]::NewGuid().ToString('N') + '.csv')
    $run = Invoke-AsReader -File $Program -Arguments ('export --metric cpu.busy --from ' + $From.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) + ' --to ' + $To.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) + ' --out ' + $out) -Seconds 60
    $rows = 0; $sha = ''
    if (Test-Path -LiteralPath $out) {
        $rows = @([System.IO.File]::ReadAllLines($out) | Where-Object { $_ -cmatch ',cpu\.busy,' }).Count
        $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $out).Hash
    }
    return [ordered]@{ exitCode = $run.exitCode; rows = $rows; sha256 = $sha; message = $(if ($run.exitCode -ceq '0') { '' } else { $run.output }) }
}

function Wait-NewSample([DateTime]$Since, [int]$Seconds = 60) {
    # Waits until the service has stored samples later than -Since; the rows found.
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $w = $null
    do {
        Start-Sleep -Seconds 5
        $w = Get-RecordedWindow $Since ([DateTime]::UtcNow)
    } while (($w.rows -eq 0) -and ([DateTime]::UtcNow -lt $deadline))
    return $w
}

function Wait-RecordedMinute {
    # Lets the service record for a minute and reads it back as the reader: the window's ends and what it holds.
    $from = [DateTime]::UtcNow.AddSeconds(5)
    Start-Sleep -Seconds 65
    $to = [DateTime]::UtcNow.AddSeconds(-5)
    Start-Sleep -Seconds 15
    return [pscustomobject]@{ from = $from; to = $to; data = (Get-RecordedWindow $from $to) }
}

function Get-PipeOpen([string]$Tag) {
    # How the reader's programs open the two pipes: '<pipe> <integrity> <access>' -> the Windows error code (0 opened).
    $out = Join-Path $script:sharedFolder ($Tag + '-open.json')
    $null = Invoke-AsReader -File (Join-Path $PSHOME 'powershell.exe') -Arguments (Get-ProbeArgument -Probe 'Open' -Out $out -More ('-Pipe ' + $script:uiPipe + ',' + $script:agentPipe)) -Seconds 60
    $read = Get-ProbeResult $out 5
    $codes = [ordered]@{}
    if (($null -ne $read) -and ($null -ne $read.PSObject.Properties['opens'])) { foreach ($o in @($read.opens)) { $codes[$o.pipe + ' ' + $o.integrity + ' ' + $o.access] = [int]$o.error } }
    return $codes
}

function Initialize-SandboxAccount([string]$Name) {
    # A standard account of the Sandbox with a random password that is never printed or written; returns its credential.
    Assert-SandboxMachine
    $password = Get-RandomPassword
    $secure = New-Object System.Security.SecureString
    foreach ($ch in $password.ToCharArray()) { $secure.AppendChar($ch) }
    $user = ([ADSI]('WinNT://' + [System.Environment]::MachineName + ',computer')).Create('User', $Name)
    $null = $user.SetPassword($password)
    $null = $user.SetInfo()
    return New-Object System.Management.Automation.PSCredential($Name, $secure)
}

function Invoke-PackageInstall([string]$File, [string]$Log, [string]$More = '') {
    # A quiet install of a package of C:\PerfyIn by the Sandbox's administrator: msiexec's exit code.
    Assert-SandboxMachine
    return Invoke-Msiexec ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($File) + $(if ($More -eq '') { '' } else { ' ' + $More })) (Join-Path $Results $Log)
}

function Invoke-CaseCleanup([string]$Name) {
    # Ends the reader's Perfy programs, removes the product with its data and what is left of the folders; returns the
    # uninstall's exit code, '' when nothing was installed.
    Assert-SandboxMachine
    Get-Process -Name 'perfy-agent', 'perfy' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    $exit = ''
    $code = Get-InstalledCode
    if ($code -ne '') { $exit = [string](Invoke-Msiexec ('/x ' + $code + ' PERFY_PURGE=1') (Join-Path $Results ($Name + '-cleanup-uninstall.log'))) }
    Invoke-PlantRemoval
    return $exit
}

function Invoke-CaseT2([string]$Name, [System.Collections.IList]$Checks) {
    $logs = $script:sharedFolder
    $file = 'C:\PerfyIn\' + [System.IO.Path]::GetFileName($Package)
    $before = Get-InstallerState
    $attempts = @(
        # who, tag, arguments, the text its log must hold
        @('admin', 'T2a-no-reader', '', 'READER_SID is required on first install'),
        @('admin', 'T2d-no-service', ('READER_SID=' + $readerSid + ' ADDLOCAL=FrameTiming'), ''),
        @('user', 'T2b-standard-user', ('READER_SID=' + $readerSid), ''),
        @('user', 'T2b-standard-user-no-reader', '', ''),
        @('user', 'T2c-per-user', 'ALLUSERS="" MSIINSTALLPERUSER=1', '')
    )
    foreach ($a in $attempts) {
        $log = Join-Path $(if ($a[0] -ceq 'admin') { $Results } else { $logs }) ($Name + '-' + $a[1] + '.log')
        if ($a[0] -ceq 'admin') { $exit = [string](Invoke-PackageInstall -File $Package -Log ($Name + '-' + $a[1] + '.log') -More $a[2]) }
        else {
            $exit = [string](Invoke-AsReader -File $msiexec -Arguments ('/i ' + $file + ' ' + $a[2] + ' /qn /norestart /l*vx ' + $log) -Seconds 300).exitCode
            Copy-Item -LiteralPath $log -Destination $Results -ErrorAction SilentlyContinue
        }
        $by = Get-RefusalAction $log
        $text = if (Test-Path -LiteralPath $log) { [System.IO.File]::ReadAllText($log) } else { '' }
        $said = ($a[3] -eq '') -or $text.Contains($a[3])
        $change = @(Compare-InstallerState $before (Get-InstallerState))
        # 1603 a failed or refused install, 1625 refused by policy, 1925 no permission to install for all users.
        $refused = @('1603', '1625', '1925') -ccontains $exit
        Add-CaseCheck -Checks $Checks -Name $a[1] -Expected ('refused, nothing changed' + $(if ($a[3] -ne '') { '; the log says: ' + $a[3] } else { '' })) -Observed ('exit code ' + $exit + ', refused by ' + $by + ', message ' + $(if ($said) { 'as expected' } else { 'missing' }) + ', ' + $change.Count + ' differences' + $(if ($change.Count -gt 0) { ': ' + ($change -join '; ') } else { '' })) -Ok ($refused -and $said -and ($change.Count -eq 0))
    }
}

function Invoke-CaseT3Clean([string]$Name, [System.Collections.IList]$Checks) {
    $before = Get-InstallerState
    $exit = Invoke-PackageInstall -File $failingPackage -Log ($Name + '-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming')
    $log = Join-Path $Results ($Name + '-install.log')
    $by = Test-InjectedFailure $log
    $ran = [System.IO.File]::ReadAllText($log) -cmatch 'Entrypoint: PerfyConfigure\b'
    Add-CaseCheck -Checks $Checks -Name 'the install fails late' -Expected 'exit code 1603, ended by PerfyTestInjectedFailure after PerfyConfigure ran' -Observed ('exit code ' + $exit + ', ended by ' + $(if ($by) { 'it' } else { Get-RefusalAction $log }) + ', PerfyConfigure ' + $(if ($ran) { 'ran' } else { 'did not run' })) -Ok (($exit -eq 1603) -and $by -and $ran)
    $change = @(Compare-InstallerState $before (Get-InstallerState))
    Add-CaseCheck -Checks $Checks -Name 'nothing is left' -Expected 'the state before the install' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
}

$script:bothRunning = 'Perfy Running, PerfyBroker Running'

function Get-BothServiceState {
    # The state of both services once they run, or after a minute each.
    return 'Perfy ' + (Wait-ServiceState 'Running') + ', PerfyBroker ' + (Wait-ServiceState -Status 'Running' -Service 'PerfyBroker')
}

function Add-RollbackCheck([System.Collections.IList]$Checks, [string]$Log) {
    # 732: a rollback that waits for a service that refuses to start takes about 4 minutes.
    $seconds = Get-RollbackSecond $Log
    Add-CaseCheck -Checks $Checks -Name 'the rollback does not wait for a service that cannot start' -Expected 'less than 60 s' -Observed ([string]$seconds + ' s from the start of InstallFinalize to the end of the run') -Ok (($seconds -ge 0) -and ($seconds -lt 60))
}

function Invoke-CaseT3Removal([string]$Name, [System.Collections.IList]$Checks) {
    # Two removals that fail after the services were deleted, and what Windows Installer's rollback leaves (732).
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming,Broker')
    $both = Get-BothServiceState
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0, both services Running' -Observed ('exit code ' + $exit + ', ' + $both) -Ok (($exit -eq 0) -and ($both -ceq $script:bothRunning))
    $code = Get-InstalledCode
    Start-Sleep -Seconds 15
    # The whole product: an open file keeps PerfyPurge, the last action, from moving the data aside.
    $before = Get-InstallerState
    $held = [System.IO.File]::Open((Join-Path $script:dataFolder 'config.toml'), [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
    try { $exit = Invoke-Msiexec ('/x ' + $code + ' PERFY_PURGE=1') (Join-Path $Results ($Name + '-removal.log')) } finally { $held.Dispose() }
    Add-FailedRemovalCheck -Checks $Checks -What 'the removal' -Reason 'PerfyPurge: failed:' -Log (Join-Path $Results ($Name + '-removal.log')) -Exit $exit -Before $before
    # The hardware sensors service alone: PerfyBrokerOff, which runs after DeleteServices, refuses a stored folder that
    # is no text.
    $null = New-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Perfy' -Name 'RmsdkDir' -PropertyType DWord -Value 1 -Force
    $before = Get-InstallerState
    $exit = Invoke-Msiexec ('/i ' + $code + ' REMOVE=Broker PERFY_RECONFIGURE=1') (Join-Path $Results ($Name + '-broker-removal.log'))
    Add-FailedRemovalCheck -Checks $Checks -What 'the removal of the hardware sensors service' -Reason 'PerfyBrokerOff: failed:' -Log (Join-Path $Results ($Name + '-broker-removal.log')) -Exit $exit -Before $before
    Remove-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Perfy' -Name 'RmsdkDir'
    $exit = Invoke-Msiexec ('/i ' + $code + ' REMOVE=Broker PERFY_RECONFIGURE=1') (Join-Path $Results ($Name + '-broker-removal-2.log'))
    $left = @(Get-Service -Name 'PerfyBroker' -ErrorAction SilentlyContinue).Count
    Add-CaseCheck -Checks $Checks -Name 'the hardware sensors service can then be removed' -Expected 'exit code 0, no PerfyBroker, Perfy Running' -Observed ('exit code ' + $exit + ', ' + $left + ' PerfyBroker, Perfy ' + (Wait-ServiceState 'Running')) -Ok (($exit -eq 0) -and ($left -eq 0) -and ((Wait-ServiceState 'Running') -ceq 'Running'))
    $exit = Invoke-Msiexec ('/x ' + $code + ' PERFY_PURGE=1') (Join-Path $Results ($Name + '-removal-2.log'))
    $left = @(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue).Count
    Add-CaseCheck -Checks $Checks -Name 'Perfy can then be removed' -Expected 'exit code 0, no service, no data folder' -Observed ('exit code ' + $exit + ', ' + $left + ' services, data folder ' + $(if (Test-Path -LiteralPath $script:dataFolder) { 'kept' } else { 'gone' })) -Ok (($exit -eq 0) -and ($left -eq 0) -and -not (Test-Path -LiteralPath $script:dataFolder))
}

function Add-FailedRemovalCheck([System.Collections.IList]$Checks, [string]$What, [string]$Reason, [string]$Log, [int]$Exit, $Before) {
    $text = [System.IO.File]::ReadAllText($Log)
    Add-CaseCheck -Checks $Checks -Name ($What + ' fails') -Expected ('exit code 1603, "' + $Reason + '"') -Observed ('exit code ' + $Exit + ', ' + $(if ($text.Contains($Reason)) { 'that text' } else { 'another reason' })) -Ok (($Exit -eq 1603) -and $text.Contains($Reason))
    Add-RollbackCheck $Checks $Log
    $both = Get-BothServiceState
    Start-Sleep -Seconds 15
    $change = @(Compare-InstallerState $Before (Get-InstallerState))
    Add-CaseCheck -Checks $Checks -Name ('after it, Perfy is as it was') -Expected 'both services Running, no difference' -Observed ($both + $(if ($change.Count -gt 0) { '; ' + ($change -join '; ') } else { '' })) -Ok (($both -ceq $script:bothRunning) -and ($change.Count -eq 0))
    $new = Wait-NewSample ([DateTime]::UtcNow)
    Add-CaseCheck -Checks $Checks -Name ('after it, the service records') -Expected 'new rows' -Observed ([string]$new.rows + ' new rows') -Ok ($new.rows -gt 0)
}

function Invoke-CaseT3Upgrade([string]$Name, [System.Collections.IList]$Checks) {
    $exit = Invoke-PackageInstall -File $UpgradeFrom -Log ($Name + '-older-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming,Broker')
    $both = Get-BothServiceState
    Add-CaseCheck -Checks $Checks -Name 'the older package installs' -Expected 'exit code 0, both services Running' -Observed ('exit code ' + $exit + ', ' + $both) -Ok (($exit -eq 0) -and ($both -ceq $script:bothRunning))
    $minute = Wait-RecordedMinute
    $from = $minute.from; $to = $minute.to; $data = $minute.data
    Add-CaseCheck -Checks $Checks -Name 'the older service records' -Expected 'exit code 0 and rows' -Observed ('exit code ' + $data.exitCode + ', ' + $data.rows + ' rows') -Ok (($data.exitCode -ceq '0') -and ($data.rows -gt 30))
    $opens = Get-PipeOpen ($Name + '-older')
    Add-CaseCheck -Checks $Checks -Name 'the older service''s pipes at low integrity' -Expected 'recorded, to compare (SG2-F11)' -Observed $opens -Ok $true
    $before = Get-InstallerState
    $since = [DateTime]::Now
    $exit = Invoke-PackageInstall $failingPackage ($Name + '-failing-upgrade.log')
    $took = [int]([DateTime]::Now - $since).TotalSeconds
    $log = Join-Path $Results ($Name + '-failing-upgrade.log')
    $by = Test-InjectedFailure $log
    $removed = [System.IO.File]::ReadAllText($log) -cmatch 'Action ended [0-9:.]+: RemoveExistingProducts\. Return value 1'
    Add-CaseCheck -Checks $Checks -Name 'the upgrade fails late' -Expected 'exit code 1603, ended by PerfyTestInjectedFailure after the older product was removed' -Observed ('exit code ' + $exit + ', ended by ' + $(if ($by) { 'it' } else { Get-RefusalAction $log }) + ', older product ' + $(if ($removed) { 'removed first' } else { 'not removed' }) + ', ' + $took + ' s in all') -Ok (($exit -eq 1603) -and $by -and $removed)
    Add-RollbackCheck $Checks $log
    $running = Wait-ServiceState 'Running'
    Start-Sleep -Seconds 15
    $after = Get-InstallerState
    $change = @(Compare-InstallerState $before $after)
    Add-CaseCheck -Checks $Checks -Name 'the older product is back as it was' -Expected 'the same product, features, service, permissions, groups, files, settings and database' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
    $new = Wait-NewSample ([DateTime]::UtcNow)
    $events = @(Get-FailureEvent $since | Where-Object { $_ -cmatch ' (Service Control Manager 70\d\d|Perfy \d+): ' } | Select-Object -First 2)
    Add-CaseCheck -Checks $Checks -Name 'the older service runs and records again' -Expected 'Running, new rows' -Observed ($running + ', ' + $new.rows + ' new rows' + $(if ($running -ceq 'Running') { '' } else { '; last events: ' + ($events -join ' || ') })) -Ok (($running -ceq 'Running') -and ($new.rows -gt 0))
    # A repair by the administrator after the rollback, as the guide says for an upgrade of an older package, is harmless.
    $exit = Invoke-Msiexec ('/f ' + (Get-InstalledCode)) (Join-Path $Results ($Name + '-repair.log'))
    $running = Wait-ServiceState 'Running'
    Start-Sleep -Seconds 15
    # A repair writes the shortcut again, and its file holds times.
    $change = @(Compare-InstallerState -Before $before -After (Get-InstallerState) -Ignore @('\Ashortcuts/'))
    Add-CaseCheck -Checks $Checks -Name 'after a repair by the administrator the older product is as it was' -Expected 'exit code 0, service Running, no difference' -Observed ('exit code ' + $exit + ', service ' + $running + ', ' + $change.Count + ' differences' + $(if ($change.Count -gt 0) { ': ' + ($change -join '; ') } else { '' })) -Ok (($exit -eq 0) -and ($running -ceq 'Running') -and ($change.Count -eq 0))
    $again = Get-RecordedWindow $from $to
    Add-CaseCheck -Checks $Checks -Name 'the recorded minute is kept after the rollback and the repair' -Expected ('the same file: ' + $data.rows + ' rows') -Observed ('exit code ' + $again.exitCode + ', ' + $again.rows + ' rows, ' + $(if ($again.sha256 -ceq $data.sha256) { 'the same file' } else { 'another file' })) -Ok (($again.sha256 -ceq $data.sha256) -and ($again.rows -gt 0))
    # Then the same upgrade with the package that works.
    $exit = Invoke-PackageInstall $Package ($Name + '-upgrade.log')
    $running = Wait-ServiceState 'Running'
    Start-Sleep -Seconds 15
    $last = Get-InstallerState
    $oldVersion = [string]@($before.products.Values)[0].version
    $newVersion = [string]@($last.products.Values)[0].version
    Add-CaseCheck -Checks $Checks -Name 'the upgrade that works' -Expected 'exit code 0, one product, a later version, service Running' -Observed ('exit code ' + $exit + ', ' + $last.products.Count + ' product(s), ' + $oldVersion + ' to ' + $newVersion + ', service ' + $running) -Ok (($exit -eq 0) -and ($last.products.Count -eq 1) -and ([version]$newVersion -gt [version]$oldVersion) -and ($running -ceq 'Running'))
    # What an upgrade may change: the product, its files and its cached package. Everything else stays.
    $change = @(Compare-InstallerState -Before $before -After $last -Ignore @('\Aproducts/', '\Amachine/(products|arpEntries|localPackages|installFolder)', '\AprogramFiles/', '\Ashortcuts/'))
    Add-CaseCheck -Checks $Checks -Name 'the upgrade keeps the rest' -Expected 'the same features, service, permissions, groups, settings and database' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
    $again = Get-RecordedWindow $from $to
    Add-CaseCheck -Checks $Checks -Name 'the recorded minute is kept after the upgrade' -Expected ('the same file: ' + $data.rows + ' rows') -Observed ('exit code ' + $again.exitCode + ', ' + $again.rows + ' rows, ' + $(if ($again.sha256 -ceq $data.sha256) { 'the same file' } else { 'another file' })) -Ok (($again.sha256 -ceq $data.sha256) -and ($again.rows -gt 0))
    $new = Wait-NewSample ([DateTime]::UtcNow)
    Add-CaseCheck -Checks $Checks -Name 'the new service records' -Expected 'new rows' -Observed ([string]$new.rows + ' new rows') -Ok ($new.rows -gt 0)
}

function Invoke-CaseT5([string]$Name, [System.Collections.IList]$Checks) {
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming')
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0, service Running' -Observed ('exit code ' + $exit + ', service ' + (Wait-ServiceState 'Running')) -Ok ($exit -eq 0)
    $minute = Wait-RecordedMinute
    # The new version's program, kept for the last check.
    $null = New-Item -ItemType Directory -Force -Path 'C:\PerfyNewer'
    Copy-Item -LiteralPath (Join-Path $script:programFolder 'perfy.exe') -Destination 'C:\PerfyNewer'
    $before = Get-InstallerState
    $exit = Invoke-PackageInstall $UpgradeFrom ($Name + '-downgrade.log')
    $log = Join-Path $Results ($Name + '-downgrade.log')
    $said = [System.IO.File]::ReadAllText($log).Contains('A newer version of Perfy is already installed.')
    Add-CaseCheck -Checks $Checks -Name 'the older package is refused' -Expected 'exit code 1603, "A newer version of Perfy is already installed."' -Observed ('exit code ' + $exit + ', ended by ' + (Get-RefusalAction $log) + ', message ' + $(if ($said) { 'as expected' } else { 'missing' })) -Ok (($exit -eq 1603) -and $said)
    $change = @(Compare-InstallerState $before (Get-InstallerState))
    Add-CaseCheck -Checks $Checks -Name 'nothing changed' -Expected 'the state before the attempt' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
    $data = $minute.data
    $again = Get-RecordedWindow $minute.from $minute.to
    Add-CaseCheck -Checks $Checks -Name 'the recorded data is kept' -Expected ('the same file: ' + $data.rows + ' rows') -Observed ([string]$again.rows + ' rows, ' + $(if ($again.sha256 -ceq $data.sha256) { 'the same file' } else { 'another file' })) -Ok (($again.rows -gt 30) -and ($again.sha256 -ceq $data.sha256))
    # A program and a service of different versions, both ways: the pipe opens (the label of item 726 stops neither),
    # the service answers, and the program says that the versions differ.
    $null = Invoke-CaseCleanup $Name
    $null = Invoke-PackageInstall -File $UpgradeFrom -Log ($Name + '-older-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core')
    $null = Wait-ServiceState 'Running'
    $null = New-Item -ItemType Directory -Force -Path 'C:\PerfyOlder'
    Copy-Item -LiteralPath (Join-Path $script:programFolder 'perfy.exe') -Destination 'C:\PerfyOlder'
    Start-Sleep -Seconds 10
    $now = [DateTime]::UtcNow
    $read = Get-RecordedWindow -From $now.AddSeconds(-5) -To $now -Program 'C:\PerfyNewer\perfy.exe'
    Add-CaseCheck -Checks $Checks -Name 'the newer program with the older service' -Expected 'the service answers; the program says that the versions differ' -Observed ('exit code ' + $read.exitCode + ': ' + $read.message) -Ok (($read.exitCode -ceq '1') -and $read.message.Contains('are different versions'))
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-upgrade.log')
    $null = Wait-ServiceState 'Running'
    Start-Sleep -Seconds 10
    $now = [DateTime]::UtcNow
    $read = Get-RecordedWindow -From $now.AddSeconds(-5) -To $now -Program 'C:\PerfyOlder\perfy.exe'
    Add-CaseCheck -Checks $Checks -Name 'the older program with the newer service' -Expected 'the service answers; the program says that the versions differ' -Observed ('upgrade ' + $exit + ', exit code ' + $read.exitCode + ': ' + $read.message) -Ok (($exit -eq 0) -and ($read.exitCode -ceq '1') -and $read.message.Contains('are different versions'))
}

function Invoke-CaseStandardUser([string]$Name, [System.Collections.IList]$Checks) {
    # The package is installed from a folder that a standard account can write once it is gone, as after the 7-day
    # cleanup of a staging folder.
    $source = 'C:\PerfySource'
    $null = New-Item -ItemType Directory -Force -Path $source
    $file = [System.IO.Path]::GetFileName($Package)
    Copy-Item -LiteralPath $Package -Destination $source
    $exit = Invoke-Msiexec ('/i ' + $source + '\' + $file + ' READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming') (Join-Path $Results ($Name + '-install.log'))
    $code = Get-InstalledCode
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0, service Running' -Observed ('exit code ' + $exit + ', service ' + (Wait-ServiceState 'Running')) -Ok ($exit -eq 0)
    Start-Sleep -Seconds 15
    $before = Get-InstallerState
    $since = [DateTime]::Now
    $passes = @(
        @('source-present', ''),
        @('source-deleted', 'T6-repair-by-product-code,T6-recreated-source')
    )
    foreach ($pass in $passes) {
        if ($pass[0] -ceq 'source-deleted') { Remove-Item -LiteralPath $source -Recurse -Force }
        $out = Join-Path $script:sharedFolder $pass[0]
        $run = Invoke-AsReader -File (Join-Path $PSHOME 'powershell.exe') -Arguments ('-NoProfile -NonInteractive -ExecutionPolicy Bypass -File C:\PerfyIn\msi-standard-user.ps1 -ProductCode ' + $code + ' -Package C:\PerfyIn\' + $file + ' -Results ' + $out + $(if ($pass[1] -ne '') { ' -Cases ' + $pass[1] } else { '' })) -Seconds 1800
        $json = @(Get-ChildItem -LiteralPath $out -Filter 'msi-standard-user-*.json' -ErrorAction SilentlyContinue)
        $null = New-Item -ItemType Directory -Force -Path (Join-Path $Results ($Name + '-' + $pass[0]))
        Copy-Item -Path (Join-Path $out '*') -Destination (Join-Path $Results ($Name + '-' + $pass[0])) -ErrorAction SilentlyContinue
        if ($json.Count -ne 1) { Add-CaseCheck -Checks $Checks -Name ($pass[0] + ': the cases run') -Expected 'a result file' -Observed ('exit code ' + $run.exitCode + ': ' + $run.output) -Ok $false; continue }
        $read = [System.IO.File]::ReadAllText($json[0].FullName) | ConvertFrom-Json
        $planned = if ($pass[1] -eq '') { 14 } else { @($pass[1].Split(',')).Count }
        Add-CaseCheck -Checks $Checks -Name ($pass[0] + ': the cases run') -Expected ([string]$planned + ' cases') -Observed ([string]@($read.cases).Count + ' cases') -Ok (@($read.cases).Count -eq $planned)
        foreach ($c in @($read.cases)) {
            if ($null -ne $c.PSObject.Properties['skipped']) {
                # With the source present the re-created source cannot be tried; the second pass does.
                Add-CaseCheck -Checks $Checks -Name ($pass[0] + ': ' + $c.name) -Expected $c.expect -Observed ('skipped: ' + $c.skipped) -Ok ($pass[0] -ceq 'source-present')
                continue
            }
            $by = Get-RefusalAction (Join-Path $out ($c.name + '.log'))
            Add-CaseCheck -Checks $Checks -Name ($pass[0] + ': ' + $c.name) -Expected $c.expect -Observed ('exit code ' + $c.exitCode + ', refused by ' + $(if ($by -eq '') { '(nothing)' } else { $by }) + ', ' + @($c.perfyActionLines | Where-Object { $_ -cmatch 'Entrypoint: Perfy' }).Count + ' Perfy custom actions ran, state ' + $(if ($c.stateUnchanged) { 'unchanged' } else { 'CHANGED' })) -Ok ([bool]$c.stateUnchanged)
        }
        if ($pass[0] -ceq 'source-present') {
            $text = [System.IO.File]::ReadAllText((Join-Path $out 'T7-property-injection.log'))
            $ignored = @('READER_SID', 'INSTALLFOLDER', 'TARGETDIR' | Where-Object { $text -cmatch ('Ignoring disallowed property ' + $_) })
            Add-CaseCheck -Checks $Checks -Name 'T7: the properties a standard user may not pass' -Expected 'READER_SID, INSTALLFOLDER and TARGETDIR ignored' -Observed ($ignored -join ', ') -Ok ($ignored.Count -eq 3)
        }
        $change = @(Compare-InstallerState $before (Get-InstallerState))
        Add-CaseCheck -Checks $Checks -Name ($pass[0] + ': nothing changed') -Expected 'the state before the cases' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
    }
    $events = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'MsiInstaller'; StartTime = $since } -ErrorAction SilentlyContinue | Group-Object Id | ForEach-Object { [string]$_.Name + ' x' + $_.Count })
    Add-CaseCheck -Checks $Checks -Name 'the installer''s events' -Expected '11728 for the repairs (configuration completed)' -Observed ($events -join ', ') -Ok (@($events | Where-Object { $_.StartsWith('11728 ', [System.StringComparison]::Ordinal) }).Count -gt 0)
    # An administrator's feature change reads the package from its source.
    $null = New-Item -ItemType Directory -Force -Path $source
    Copy-Item -LiteralPath $Package -Destination $source
    # T8 and T9 as the administrator: the service alone cannot be removed, a feature change needs PERFY_RECONFIGURE=1.
    foreach ($a in @(
            @('T8-admin-remove-core', 'REMOVE=Core', 'PerfyRefuseCoreRemoval'),
            @('T8-admin-remove-every-feature', 'REMOVE=Core,FrameTiming,Broker', 'PerfyRefuseCoreRemoval'),
            @('T9-admin-remove-frame-timing', 'REMOVE=FrameTiming', 'PerfyRefuseUnreconfiguredChange'))) {
        $exit = Invoke-Msiexec ('/i ' + $code + ' ' + $a[1]) (Join-Path $Results ($Name + '-' + $a[0] + '.log'))
        $by = Get-RefusalAction (Join-Path $Results ($Name + '-' + $a[0] + '.log'))
        $change = @(Compare-InstallerState $before (Get-InstallerState))
        Add-CaseCheck -Checks $Checks -Name $a[0] -Expected ('exit code 1603, refused by ' + $a[2] + ', nothing changed') -Observed ('exit code ' + $exit + ', refused by ' + $by + ', ' + $change.Count + ' differences ' + ($change -join '; ')) -Ok (($exit -eq 1603) -and ($by -ceq $a[2]) -and ($change.Count -eq 0))
    }
    $service = [string](New-Object System.Security.Principal.NTAccount('NT SERVICE\Perfy')).Translate([System.Security.Principal.SecurityIdentifier]).Value
    foreach ($a in @(@('T9-admin-remove-frame-timing-reconfigure', 'REMOVE=FrameTiming PERFY_RECONFIGURE=1', $false), @('T9-admin-add-frame-timing-reconfigure', 'ADDLOCAL=FrameTiming PERFY_RECONFIGURE=1', $true))) {
        $exit = Invoke-Msiexec ('/i ' + $code + ' ' + $a[1]) (Join-Path $Results ($Name + '-' + $a[0] + '.log'))
        $member = (Get-LocalGroupMemberSid 'S-1-5-32-559') -ccontains $service
        $running = Wait-ServiceState 'Running'
        Add-CaseCheck -Checks $Checks -Name $a[0] -Expected ('exit code 0, the service ' + $(if ($a[2]) { 'a' } else { 'no' }) + ' member of Performance Log Users, Running') -Observed ('exit code ' + $exit + ', member ' + $member + ', ' + $running) -Ok (($exit -eq 0) -and ($member -eq $a[2]) -and ($running -ceq 'Running'))
    }
    # Broker and FrameTiming are as before the cases again.
    Start-Sleep -Seconds 15
    $change = @(Compare-InstallerState $before (Get-InstallerState))
    Add-CaseCheck -Checks $Checks -Name 'the feature removed and added again' -Expected 'the state before the cases' -Observed ($change -join '; ') -Ok ($change.Count -eq 0)
}

function Initialize-WindowWatch {
    # Every top-level window that becomes visible in this session, with the process that owns it, seen by a thread that
    # lists the windows every 30 ms.
    if (-not ('PerfyInstallerCases.Windows' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
namespace PerfyInstallerCases {
    public static class Windows {
        delegate bool EnumProc(IntPtr h, IntPtr p);
        [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
        [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint id);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
        static readonly Dictionary<IntPtr, string> Seen = new Dictionary<IntPtr, string>();
        static volatile bool stop;
        static Thread thread;
        static void Look(bool first) {
            EnumWindows(delegate(IntPtr h, IntPtr p) {
                if (!IsWindowVisible(h)) { return true; }
                lock (Seen) {
                    string old;
                    if (Seen.TryGetValue(h, out old) && (old.Length == 0 || !old.EndsWith("|", StringComparison.Ordinal))) { return true; }
                    if (first) { Seen[h] = ""; return true; }
                    uint id; GetWindowThreadProcessId(h, out id);
                    var c = new StringBuilder(256); GetClassNameW(h, c, 256);
                    var t = new StringBuilder(256); GetWindowTextW(h, t, 256);
                    string name = "ended"; int session = -1;
                    try { using (var q = Process.GetProcessById((int)id)) { name = q.ProcessName; session = q.SessionId; } } catch (Exception) { }
                    Seen[h] = name + "|" + id + "|session " + session + "|" + c + "|" + t;
                }
                return true;
            }, IntPtr.Zero);
        }
        public static void Begin() {
            lock (Seen) { Seen.Clear(); }
            stop = false;
            Look(true);
            thread = new Thread(delegate() { while (!stop) { Look(false); Thread.Sleep(30); } });
            thread.IsBackground = true;
            thread.Start();
        }
        public static string[] End() {
            stop = true;
            thread.Join();
            var lines = new List<string>();
            lock (Seen) { foreach (string s in Seen.Values) { if (s.Length > 0) { lines.Add(s); } } }
            return lines.ToArray();
        }
    }
}
'@
    }
}

function Get-TracedStart([string]$Etl) {
    # The process starts of a Microsoft-Windows-Kernel-Process trace (event 1), in order: id, parent, session, image.
    $starts = New-Object System.Collections.ArrayList
    foreach ($e in @(Get-WinEvent -Path $Etl -Oldest -ErrorAction SilentlyContinue | Where-Object { $_.Id -eq 1 })) {
        $fields = @{}
        foreach ($d in ([xml]$e.ToXml()).Event.EventData.Data) { $fields[[string]$d.Name] = [string]$d.InnerText }
        $null = $starts.Add([pscustomobject]@{ id = $fields['ProcessID']; parent = $fields['ParentProcessID']; session = $fields['SessionID']; image = [System.IO.Path]::GetFileName($fields['ImageName']) })
    }
    return $starts.ToArray()
}

function Get-InstallerChild($Starts, [string[]]$Roots) {
    # From the traced starts, every process that descends from Windows Installer (-Roots: its process ids, and each
    # msiexec.exe of the trace) as '<image> (session n) from <parent image>', and the number of starts in all.
    $names = @{}
    $tree = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($r in $Roots) { $null = $tree.Add($r); $names[$r] = 'msiexec.exe' }
    $out = New-Object System.Collections.ArrayList
    foreach ($s in $Starts) {
        $names[$s.id] = $s.image
        $fromInstaller = $tree.Contains($s.parent)
        if ($fromInstaller) { $null = $out.Add($s.image + ' (session ' + $s.session + ') from ' + $names[$s.parent]) }
        # A process id reused by another program leaves the tree.
        if ($fromInstaller -or ($s.image -ieq 'msiexec.exe')) { $null = $tree.Add($s.id) } else { $null = $tree.Remove($s.id) }
    }
    return [string[]]@($out)
}

function Invoke-Watched([string]$Name, [string]$Phase, [System.Collections.IList]$Checks, [scriptblock]$Do, [bool]$WindowsExpected, [int]$ExitExpected = 0) {
    # Runs one installer step under the process trace and the window watch, and judges both.
    $session = 'PerfySandboxT15'
    $etl = Join-Path $Results ($Name + '-' + $Phase + '.etl')
    $logman = Join-Path ([System.Environment]::SystemDirectory) 'logman.exe'
    $roots = [string[]]@(Get-Process -Name 'msiexec' -ErrorAction SilentlyContinue | ForEach-Object { [string]$_.Id })
    $null = & $logman create trace $session -p 'Microsoft-Windows-Kernel-Process' 0x10 0x5 -o $etl -ets
    if ($LASTEXITCODE -ne 0) { Add-CaseCheck -Checks $Checks -Name ($Phase + ': the trace') -Expected 'started' -Observed ('logman exit code ' + $LASTEXITCODE) -Ok $false; return }
    [PerfyInstallerCases.Windows]::Begin()
    $ran = $null
    try { $ran = & $Do }
    finally {
        Start-Sleep -Seconds 5
        $windows = [string[]][PerfyInstallerCases.Windows]::End()
        $null = & $logman stop $session -ets
    }
    Add-CaseCheck -Checks $Checks -Name ($Phase + ': the step') -Expected ('exit code ' + $ExitExpected) -Observed ('exit code ' + $ran) -Ok ([string]$ran -ceq [string]$ExitExpected)
    $starts = @(Get-TracedStart $etl)
    $children = @(Get-InstallerChild $starts $roots)
    $foreign = @($children | Where-Object { -not $_.StartsWith('msiexec.exe ', [System.StringComparison]::OrdinalIgnoreCase) })
    Add-CaseCheck -Checks $Checks -Name ($Phase + ': processes the installer started') -Expected 'only msiexec.exe (its servers of custom actions)' -Observed ((@($children | Group-Object | ForEach-Object { $_.Name + ' x' + $_.Count }) -join '; ') + '; ' + $starts.Count + ' process starts traced in all') -Ok (($starts.Count -gt 0) -and ($foreign.Count -eq 0))
    $other = @($starts | Group-Object image | Sort-Object Name | ForEach-Object { $_.Name + ' x' + $_.Count })
    Add-CaseCheck -Checks $Checks -Name ($Phase + ': every process start traced') -Expected 'recorded' -Observed ($other -join '; ') -Ok $true
    $mine = @($windows | Where-Object { $_ -cmatch '\A(msiexec|perfy|perfy-\w+|conhost|cmd|powershell|WerFault)\|' })
    $strange = @($mine | Where-Object { -not ($WindowsExpected -and $_.StartsWith('msiexec|', [System.StringComparison]::Ordinal)) })
    Add-CaseCheck -Checks $Checks -Name ($Phase + ': windows that appeared') -Expected $(if ($WindowsExpected) { 'only the setup''s own (msiexec)' } else { 'none of the installer, of Perfy or of a console' }) -Observed ($(if ($windows.Count -eq 0) { 'none' } else { $windows -join '; ' })) -Ok (($strange.Count -eq 0) -and ($WindowsExpected -eq ($mine.Count -gt 0)))
    Remove-Item -LiteralPath $etl -Force -ErrorAction SilentlyContinue
}

function Invoke-SetupWithDialog([string]$File, [string]$Log) {
    # The package opened with its full user interface, as by a double-click: Install, then Finish; the exit code.
    Initialize-SetupUia
    $p = Start-Process -FilePath $msiexec -ArgumentList ('/i C:\PerfyIn\' + [System.IO.Path]::GetFileName($File) + ' /l*vx ' + (Join-Path $Results $Log)) -PassThru
    $null = $p.Handle
    $deadline = [DateTime]::UtcNow.AddSeconds(600)
    $pressed = @()
    while ([DateTime]::UtcNow -lt $deadline -and -not $p.HasExited) {
        Start-Sleep -Milliseconds 500
        foreach ($w in @(Get-SetupWindow)) {
            $read = $null
            try { $read = Read-SetupWindow $w } catch { continue }
            $button = @($read.buttons | Where-Object { $_.enabled -and (@('Install', 'Upgrade', 'Finish') -ccontains $_.name) -and ($pressed -cnotcontains $_.name) })
            if ($button.Count -eq 0) { continue }
            $pressed += $button[0].name
            try { $null = Invoke-SetupButton $button[0] 300 } catch { Write-Verbose $_.Exception.Message }
            break
        }
    }
    if ($p.WaitForExit(60000)) { return [string]$p.ExitCode }
    $p.Kill()
    return 'still running; ended'
}

function Invoke-CaseT15([string]$Name, [System.Collections.IList]$Checks) {
    Initialize-SetupUia
    Initialize-WindowWatch
    Invoke-Watched -Name $Name -Phase 'install-with-dialogs' -Checks $Checks -Do { Invoke-SetupWithDialog $Package ($Name + '-install.log') } -WindowsExpected $true
    $null = Wait-ServiceState 'Running'
    # Without User Account Control, the package ends a standard user's repair (PerfyRefuseStandardUserChange); with it,
    # Windows Installer repairs.
    $repair = if (Test-UserAccountControl) { 0 } else { 1603 }
    Invoke-Watched -Name $Name -Phase 'standard-user-repair' -Checks $Checks -Do { (Invoke-AsReader -File $msiexec -Arguments ('/fa ' + (Get-InstalledCode) + ' /qn /norestart') -Seconds 300).exitCode } -WindowsExpected $false -ExitExpected $repair
    Invoke-Watched -Name $Name -Phase 'uninstall' -Checks $Checks -Do { Invoke-Msiexec ('/x ' + (Get-InstalledCode)) (Join-Path $Results ($Name + '-uninstall.log')) } -WindowsExpected $false
    Invoke-PlantRemoval
    $exit = Invoke-PackageInstall -File $UpgradeFrom -Log ($Name + '-older-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming')
    Add-CaseCheck -Checks $Checks -Name 'the older package installs' -Expected 'exit code 0' -Observed ('exit code ' + $exit) -Ok ($exit -eq 0)
    $null = Wait-ServiceState 'Running'
    Invoke-Watched -Name $Name -Phase 'quiet-upgrade' -Checks $Checks -Do { Invoke-PackageInstall $Package ($Name + '-upgrade.log') } -WindowsExpected $false
}

function Open-MaintenancePage([string]$Log, [System.Management.Automation.PSCredential]$As = $null) {
    # Opens Perfy's setup as Modify in Settings > Apps does, as the administrator or as an account given, and waits for
    # its page: the process and the page as read.
    Initialize-SetupUia
    $more = @{}
    if ($null -ne $As) { $more = @{ Credential = $As; LoadUserProfile = $true; WorkingDirectory = $script:sharedFolder } }
    $p = Start-Process -FilePath $msiexec -ArgumentList ('/i ' + (Get-InstalledCode) + ' /l*vx ' + $Log) -PassThru @more
    $null = $p.Handle
    $deadline = [DateTime]::UtcNow.AddSeconds(120)
    while (([DateTime]::UtcNow -lt $deadline) -and -not $p.HasExited) {
        Start-Sleep -Milliseconds 500
        foreach ($w in @(Get-SetupWindow)) {
            $read = $null
            try { $read = Read-SetupWindow $w } catch { continue }
            if (@($read.buttons | Where-Object { $_.name -ceq 'Repair' }).Count -gt 0) {
                # The page is read again once it is drawn.
                Start-Sleep -Seconds 1
                return [pscustomobject]@{ process = $p; window = $w; page = (Read-SetupWindow $w) }
            }
        }
    }
    if (-not $p.HasExited) { $p.Kill() }
    throw 'the page Change, repair or remove Perfy did not open'
}

function Get-PageBox($Page, [string]$Start) {
    # The page's check box whose text starts with -Start. UI Automation gives Windows Installer's check boxes the class
    # Button and not always the type CheckBox, so both lists are searched.
    $found = @(@($Page.boxes) + @($Page.buttons) | Where-Object { ($null -ne $_) -and $_.name.StartsWith($Start, [System.StringComparison]::Ordinal) })
    if ($found.Count -eq 0) { throw ('the page has no check box ' + $Start + '; it has ' + ((@($Page.boxes) + @($Page.buttons) | ForEach-Object { $_.name }) -join ', ')) }
    return $found[0].element
}

function Invoke-PageBox($Element) {
    # Clicks a check box: BM_CLICK (0x00F5) to the box of the dialog in front, as a click does.
    $h = [System.IntPtr][int]$Element.Current.NativeWindowHandle
    $null = [PerfySandbox.Win32]::SetForegroundWindow([PerfySandbox.Win32]::GetParent($h))
    Start-Sleep -Milliseconds 300
    if (-not [PerfySandbox.Win32]::PostMessageW($h, 0x00F5, [System.IntPtr]::Zero, [System.IntPtr]::Zero)) { throw 'PostMessageW BM_CLICK failed' }
    Start-Sleep -Milliseconds 700
}

function Invoke-MaintenanceButton([string]$Button, [string]$Log, [string]$Box = '') {
    # Opens the page, changes one check box (the start of its text), presses a button, then OK on an error and Finish on
    # the last page; the exit code and the texts of both.
    $open = Open-MaintenancePage (Join-Path $Results $Log)
    if ($Box -ne '') { Invoke-PageBox (Get-PageBox $open.page $Box) }
    $null = Invoke-SetupButton (@($open.page.buttons | Where-Object { $_.name -ceq $Button })[0]) 60
    $texts = @()
    $deadline = [DateTime]::UtcNow.AddSeconds(300)
    while (([DateTime]::UtcNow -lt $deadline) -and -not $open.process.HasExited) {
        Start-Sleep -Milliseconds 500
        foreach ($w in @(Get-SetupWindow)) {
            $read = $null
            try { $read = Read-SetupWindow $w } catch { continue }
            $next = @($read.buttons | Where-Object { $_.enabled -and (@('OK', 'Finish') -ccontains $_.name) })
            if ($next.Count -eq 0) { continue }
            $texts += [string[]]$read.texts
            try { $null = Invoke-SetupButton $next[0] 60 } catch { Write-Verbose $_.Exception.Message }
            break
        }
    }
    $exit = 'still running; ended'
    if ($open.process.WaitForExit(60000)) { $exit = [string]$open.process.ExitCode } else { $open.process.Kill() }
    return [pscustomobject]@{ exitCode = $exit; texts = ($texts -join ' / ') }
}

function Get-InstalledSummary {
    # The installed features, the services and whether the data folder exists, in one line.
    $code = Get-InstalledCode
    $features = 'none'
    if ($code -ne '') {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $features = @('Core', 'FrameTiming', 'Broker' | Where-Object { [int]$installer.FeatureState($code, $_) -eq 3 }) -join ','
        $null = Wait-ServiceState 'Running'
    }
    $services = @(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | Sort-Object Name | ForEach-Object { $_.Name + ' ' + [string]$_.Status }) -join ', '
    return 'features ' + $features + '; services ' + $(if ($services -eq '') { 'none' } else { $services }) + '; data ' + $(if (Test-Path -LiteralPath (Join-Path $script:dataFolder 'data\perfy.db')) { 'kept' } else { 'none' })
}

function Add-MaintenanceCheck([System.Collections.IList]$Checks, [string]$Name, [string]$Expected, $Run) {
    $now = Get-InstalledSummary
    Add-CaseCheck -Checks $Checks -Name $Name -Expected ('exit code 0; ' + $Expected) -Observed ('exit code ' + $Run.exitCode + '; ' + $now + '; shown: ' + $Run.texts) -Ok (($Run.exitCode -ceq '0') -and ($now -ceq $Expected))
}

function Invoke-CaseMaintenancePage([string]$Name, [System.Collections.IList]$Checks) {
    $install = 'READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming'
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install.log') -More $install
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0' -Observed ('exit code ' + $exit) -Ok ($exit -eq 0)
    # The page as the standard account sees it. Without User Account Control the package refuses what that account
    # starts there, so every button but Cancel is disabled; with it, Windows asks for an administrator.
    $on = Test-UserAccountControl
    $log = Join-Path $script:sharedFolder ($Name + '-standard-user.log')
    $open = Open-MaintenancePage $log $credential
    Save-Screen (Join-Path $Results ($Name + '-standard-user.png'))
    $enabled = @(@($open.page.buttons) | Where-Object { $_.enabled -and (@('Change components', 'Repair', 'Remove Perfy') -ccontains $_.name) } | ForEach-Object { $_.name })
    foreach ($b in @('Frame timing', 'Also delete')) { if ([bool](Get-PageBox $open.page $b).Current.IsEnabled) { $enabled += $b } }
    $expected = if ($on) { 'Also delete, Change components, Frame timing, Remove Perfy, Repair' } else { '' }
    Add-CaseCheck -Checks $Checks -Name 'the page of a standard user' -Expected ('enabled: ' + $(if ($on) { $expected } else { 'no choice' }) + '; each text fits') -Observed ('enabled: ' + (($enabled | Sort-Object) -join ', ') + '; clipped: ' + ((Get-TextOverflow $open.window) -join '; ') + '; texts: ' + ($open.page.texts -join ' / ')) -Ok (((($enabled | Sort-Object) -join ', ') -ceq $expected) -and (@(Get-TextOverflow $open.window).Count -eq 0))
    $null = Invoke-SetupButton (@($open.page.buttons | Where-Object { $_.name -ceq 'Cancel' })[0]) 60
    foreach ($w in @(Get-SetupWindow)) { try { foreach ($b in @((Read-SetupWindow $w).buttons | Where-Object { $_.name -ceq 'Finish' })) { $null = Invoke-SetupButton $b 60 } } catch { Write-Verbose $_.Exception.Message } }
    if (-not $open.process.WaitForExit(60000)) { $open.process.Kill() }
    # What "Run as administrator" does for that account there: the window's Change components starts the setup that way.
    if (-not $on) {
        $out = Join-Path $script:sharedFolder 'runas.json'
        $null = Invoke-AsReader -File (Join-Path $PSHOME 'powershell.exe') -Arguments (Get-ProbeArgument -Probe 'RunAs' -Out $out -More '-Seconds 30') -Seconds 90
        $read = Get-ProbeResult $out 5
        $started = @('no result')
        if (($null -ne $read) -and ($null -ne $read.PSObject.Properties['started'])) { $started = @($read.started) }
        $reader = 'user ' + $readerSid
        Add-CaseCheck -Checks $Checks -Name 'a program that a standard user starts as an administrator, User Account Control off' -Expected 'no question: it runs as that user, without administrator rights' -Observed ($started -join '; ') -Ok (($started -ccontains $reader) -and (@($started | Where-Object { $_ -cmatch '\Agroup S-1-5-32-544\b' }).Count -eq 0))
    }
    # Repair brings a deleted file back.
    Stop-Process -Name 'perfy' -Force -ErrorAction SilentlyContinue
    $exe = Join-Path $script:programFolder 'perfy.exe'
    Remove-Item -LiteralPath $exe -Force
    $run = Invoke-MaintenanceButton -Button 'Repair' -Log ($Name + '-repair.log')
    Add-MaintenanceCheck -Checks $Checks -Name 'Repair' -Expected 'features Core,FrameTiming; services Perfy Running; data kept' -Run $run
    Add-CaseCheck -Checks $Checks -Name 'Repair restores a deleted perfy.exe' -Expected 'the file' -Observed ([string](Test-Path -LiteralPath $exe)) -Ok (Test-Path -LiteralPath $exe)
    $run = Invoke-MaintenanceButton -Button 'Change components' -Log ($Name + '-change.log') -Box 'Frame timing'
    Add-MaintenanceCheck -Checks $Checks -Name 'Change components, Frame timing cleared' -Expected 'features Core; services Perfy Running; data kept' -Run $run
    $run = Invoke-MaintenanceButton -Button 'Remove Perfy' -Log ($Name + '-remove.log')
    Add-MaintenanceCheck -Checks $Checks -Name 'Remove Perfy' -Expected 'features none; services none; data kept' -Run $run
    # The same with the hardware sensors service and the data box.
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install-2.log') -More ($install + ',Broker')
    Add-CaseCheck -Checks $Checks -Name 'the package installs with the hardware sensors service' -Expected 'exit code 0' -Observed ('exit code ' + $exit + '; ' + (Get-InstalledSummary)) -Ok ($exit -eq 0)
    $run = Invoke-MaintenanceButton -Button 'Remove Perfy' -Log ($Name + '-remove-data.log') -Box 'Also delete'
    Add-MaintenanceCheck -Checks $Checks -Name 'Remove Perfy with its recorded data' -Expected 'features none; services none; data none' -Run $run
}

function Invoke-CaseInstalledService([string]$Name, [System.Collections.IList]$Checks) {
    $since = [DateTime]::Now
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core,FrameTiming')
    $running = Wait-ServiceState 'Running'
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0, service Running' -Observed ('exit code ' + $exit + ', service ' + $running) -Ok (($exit -eq 0) -and ($running -ceq 'Running'))
    # SG2-43: where the custom actions' library runs from.
    $paths = @([regex]::Matches([System.IO.File]::ReadAllText((Join-Path $Results ($Name + '-install.log'))), 'custom action\. DLL: ([^,]+), Entrypoint: (Perfy\w+)') | ForEach-Object { $_.Groups[2].Value + ' ' + ($_.Groups[1].Value -creplace 'MSI[0-9A-F]+\.tmp', 'MSI<n>.tmp') } | Sort-Object -Unique)
    Add-CaseCheck -Checks $Checks -Name 'the custom actions'' library (SG2-43)' -Expected 'C:\Windows\Installer\MSI<n>.tmp for each' -Observed ($paths -join '; ') -Ok (($paths.Count -gt 0) -and (@($paths | Where-Object { -not $_.EndsWith(' C:\Windows\Installer\MSI<n>.tmp', [System.StringComparison]::OrdinalIgnoreCase) }).Count -eq 0))
    Start-Sleep -Seconds 30
    $problems = @(Get-PerfyInstalledStateProblem -State (Get-PerfyMachineState) -ReaderSid $readerSid -Features @('Core', 'FrameTiming')) + @(Get-PerfyServiceRegistryProblem -Values (Read-PerfyServiceRegistry -Name 'Perfy')) + @(Get-PerfyDataTreeProblem)
    $problems = @($problems | Where-Object { [string]$_ -ne '' })
    Add-CaseCheck -Checks $Checks -Name 'the installed state (SG2-49 to SG2-51)' -Expected 'no problem' -Observed ($problems -join '; ') -Ok ($problems.Count -eq 0)
    # SG2-48: the token of the running service, read as SYSTEM.
    $id = [int](Get-CimInstance -ClassName Win32_Service -Filter "Name='Perfy'").ProcessId
    $out = Join-Path $script:sharedFolder 'token.json'
    $task = Invoke-ServiceAccountTask 'S-1-5-18' (Get-ProbeArgument -Probe 'Token' -Out $out -More ('-ProcessId ' + $id))
    $token = Get-ProbeResult $out 60
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    $lines = if (($null -ne $token) -and ($null -ne $token.PSObject.Properties['token'])) { [string[]]$token.token } else { [string[]]@('no token: ' + $(if (($null -ne $token) -and ($null -ne $token.PSObject.Properties['error'])) { $token.error } else { 'no result' })) }
    $service = [string](New-Object System.Security.Principal.NTAccount('NT SERVICE\Perfy')).Translate([System.Security.Principal.SecurityIdentifier]).Value
    $privileges = @($lines | Where-Object { $_.StartsWith('privilege ', [System.StringComparison]::Ordinal) } | ForEach-Object { $_.Split(' ')[1] })
    $groups = @($lines | Where-Object { $_.StartsWith('group ', [System.StringComparison]::Ordinal) } | ForEach-Object { $_.Split(' ')[1] })
    $fine = ($lines -ccontains ('user ' + $service)) -and (($privileges -join ',') -ceq 'SeChangeNotifyPrivilege') -and ($groups -ccontains 'S-1-5-32-558') -and ($groups -ccontains 'S-1-5-32-559') -and ($groups -cnotcontains 'S-1-5-32-544')
    Add-CaseCheck -Checks $Checks -Name 'the service''s token (SG2-48)' -Expected 'NT SERVICE\Perfy, only SeChangeNotifyPrivilege, in Performance Monitor Users (558) and Performance Log Users (559), not in Administrators (544)' -Observed $lines -Ok $fine
    # SG2-16: its mitigations.
    $mitigation = Get-PerfyProcessMitigation -Id $id
    $problems = @(Get-PerfyMitigationProblem -Mitigation $mitigation -Role Collector | Where-Object { [string]$_ -ne '' })
    Add-CaseCheck -Checks $Checks -Name 'the service''s mitigations (SG2-16)' -Expected 'the collector''s set, each on' -Observed ($(if ($problems.Count -eq 0) { 'on: ' + (@($mitigation.Keys | Where-Object { $mitigation[$_] -ceq 'ON' }) -join ', ') } else { $problems -join '; ' })) -Ok ($problems.Count -eq 0)
    # SG2R-F08: the sources under those mitigations, and the performance-counter libraries Windows could not load.
    $report = Join-Path $script:sharedFolder 'hardware.md'
    $run = Invoke-AsReader -File (Join-Path $script:programFolder 'perfy.exe') -Arguments ('report --hardware --out ' + $report) -Seconds 120
    if (Test-Path -LiteralPath $report) { Copy-Item -LiteralPath $report -Destination (Join-Path $Results ($Name + '-hardware.md')) }
    Add-CaseCheck -Checks $Checks -Name 'the sources (SG2R-F08)' -Expected 'the report lists each source''s status' -Observed ('exit code ' + $run.exitCode + ', ' + $(if (Test-Path -LiteralPath $report) { [string]@([System.IO.File]::ReadAllLines($report)).Count + ' lines, ' + $Name + '-hardware.md' } else { $run.output })) -Ok (($run.exitCode -ceq '0') -and (Test-Path -LiteralPath $report))
    $perflib = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $since } -ErrorAction SilentlyContinue | Where-Object { $_.ProviderName -cmatch 'Perflib|PerfNet|PerfOS|PerfProc|PerfDisk' } | ForEach-Object { $_.ProviderName + ' ' + $_.Id + ': ' + $(@($_.Properties | ForEach-Object { [string]$_.Value } | Select-Object -First 3) -join ' | ') })
    Add-CaseCheck -Checks $Checks -Name 'the counter events (SG2R-F08)' -Expected 'no event of Perflib or PerfNet' -Observed ($perflib -join '; ') -Ok ($perflib.Count -eq 0)
    # Item 726: the agent and the window connect, and a low-integrity program does not.
    $agentLogs = 'C:\Users\' + $credential.UserName + '\AppData\Local\Perfy\logs'
    $null = Start-Process -FilePath (Join-Path $script:programFolder 'perfy-agent.exe') -ArgumentList '--supervise' -WorkingDirectory $script:programFolder -Credential $credential -LoadUserProfile -WindowStyle Hidden -PassThru
    $line = ''
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    while (($line -eq '') -and ([DateTime]::UtcNow -lt $deadline)) {
        Start-Sleep -Seconds 2
        $line = Get-FirstText (@(Get-ChildItem -LiteralPath $agentLogs -Filter 'perfy-agent-*.log' -ErrorAction SilentlyContinue | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Where-Object { $_ -cmatch 'connected to the collector' }) | Select-Object -Last 1)
    }
    Add-CaseCheck -Checks $Checks -Name 'the agent connects to the installed service' -Expected '"connected to the collector" in its log' -Observed $line -Ok ($line -ne '')
    $idle = Get-PerfyPipeInstanceCount -Name $script:uiPipe
    Initialize-SetupUia
    $window = Start-Process -FilePath (Join-Path $script:programFolder 'perfy.exe') -WorkingDirectory $script:programFolder -Credential $credential -LoadUserProfile -PassThru
    Start-Sleep -Seconds 25
    Save-Screen (Join-Path $Results ($Name + '-window.png'))
    $window.Refresh()
    $with = Get-PerfyPipeInstanceCount -Name $script:uiPipe
    # A Sandbox without a virtual GPU has no OpenGL 2: the window says so instead of opening.
    $texts = @()
    foreach ($w in @(Get-SetupWindow)) { try { $texts += (Read-SetupWindow $w).texts } catch { Write-Verbose $_.Exception.Message } }
    $message = Get-FirstText ($texts | Where-Object { $_ -cmatch 'OpenGL' })
    $entry.windowOpened = $message -eq ''
    Add-CaseCheck -Checks $Checks -Name 'the window connects to the installed service' -Expected ('it runs, and the window''s pipe has more than the ' + $idle + ' instance(s) before; the image shows live values (in a Sandbox without OpenGL 2: its message)') -Observed ($(if ($window.HasExited) { 'ended' } else { 'running' }) + ', ' + $with + ' instances, ' + $Name + '-window.png ' + $message) -Ok ((-not $window.HasExited) -and (($with -gt $idle) -or ($message -ne '')))
    if (-not $window.HasExited) { $window.Kill() }
    $opens = Get-PipeOpen $Name
    $wrong = @($opens.Keys | Where-Object { $opens[$_] -ne $(if ($_ -cmatch ' low ') { 5 } else { 0 }) })
    Add-CaseCheck -Checks $Checks -Name 'who opens the two pipes (item 726)' -Expected 'the reader''s programs: opened (0); its low-integrity programs: denied (5), to read or with no access right too' -Observed $opens -Ok (($opens.Count -eq 12) -and ($wrong.Count -eq 0))
    Get-Process -Name 'perfy-agent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    # SG2-11: the service pointed at a copy of its program elsewhere.
    $copy = 'C:\PerfyCopy'
    $null = New-Item -ItemType Directory -Force -Path $copy
    Copy-Item -LiteralPath (Join-Path $script:programFolder 'perfy-collector.exe') -Destination $copy
    $wmi = Get-CimInstance -ClassName Win32_Service -Filter "Name='Perfy'"
    $original = [string]$wmi.PathName
    Stop-Service -Name 'Perfy'
    $null = Wait-ServiceState 'Stopped'
    $null = Invoke-CimMethod -InputObject $wmi -MethodName Change -Arguments @{ PathName = ('"' + $copy + '\perfy-collector.exe" --service') }
    $at = [DateTime]::Now
    $started = 'started'
    try { Start-Service -Name 'Perfy' -ErrorAction Stop } catch { $started = 'refused' }
    $now = Get-CimInstance -ClassName Win32_Service -Filter "Name='Perfy'"
    $eventText = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Perfy'; StartTime = $at } -ErrorAction SilentlyContinue | Where-Object { $_.Level -le 2 } | ForEach-Object { $_.Message } | Select-Object -Last 1)
    Add-CaseCheck -Checks $Checks -Name 'a copy of the service''s program elsewhere (SG2-11)' -Expected 'the start is refused, service exit code 3' -Observed ($started + ', state ' + $now.State + ', service exit code ' + $now.ServiceSpecificExitCode + ': ' + ($eventText -join '')) -Ok (($started -ceq 'refused') -and ([string]$now.State -cne 'Running') -and ([int]$now.ServiceSpecificExitCode -eq 3))
    $null = Invoke-CimMethod -InputObject $wmi -MethodName Change -Arguments @{ PathName = $original }
    Stop-Service -Name 'Perfy' -ErrorAction SilentlyContinue
    Start-Service -Name 'Perfy' -ErrorAction SilentlyContinue
    $running = Wait-ServiceState 'Running'
    Add-CaseCheck -Checks $Checks -Name 'the program of the install folder again' -Expected 'Running' -Observed $running -Ok ($running -ceq 'Running')
}

function Get-SquatSummary($Read) {
    # What a squatter saw: clients per pipe, the bytes they sent and the highest level at which it could act as one.
    $lines = @()
    if (($null -ne $Read) -and ($null -ne $Read.PSObject.Properties['clients'])) { $lines = [string[]]@($Read.clients) }
    $clients = @($lines | Where-Object { $_ -cmatch ' client [0-9]+ ' })
    $bytes = 0; $level = 0
    foreach ($l in $clients) {
        $bytes += [long][regex]::Match($l, ' bytes ([0-9]+)\z').Groups[1].Value
        $m = [regex]::Match($l, ' level ([0-9]+) ')
        if ($m.Success) { $level = [Math]::Max($level, [int]$m.Groups[1].Value) }
    }
    return [ordered]@{ clients = $clients.Count; bytes = $bytes; level = $level; lines = $lines }
}

function Invoke-CaseSquatter([string]$Name, [System.Collections.IList]$Checks) {
    $exit = Invoke-PackageInstall -File $Package -Log ($Name + '-install.log') -More ('READER_SID=' + $readerSid + ' ADDLOCAL=Core')
    Add-CaseCheck -Checks $Checks -Name 'the package installs' -Expected 'exit code 0, service Running' -Observed ('exit code ' + $exit + ', service ' + (Wait-ServiceState 'Running')) -Ok ($exit -eq 0)
    $other = Initialize-SandboxAccount 'perfyother'
    $pipes = '-Pipe ' + $script:uiPipe + ',' + $script:agentPipe
    $powershell = Join-Path $PSHOME 'powershell.exe'
    $program = Join-Path $script:programFolder 'perfy.exe'
    # What a service of LOCAL SERVICE holds: with SeImpersonatePrivilege a pipe server acts as its clients, unless they
    # limit it.
    $held = @('SeChangeNotifyPrivilege', 'SeImpersonatePrivilege', 'SeCreateGlobalPrivilege')
    $otherSid = (New-Object System.Security.Principal.NTAccount($other.UserName)).Translate([System.Security.Principal.SecurityIdentifier]).Value
    foreach ($who in 'another standard account', 'LOCAL SERVICE') {
        $tag = if ($who -ceq 'LOCAL SERVICE') { 'service-account' } else { 'other-account' }
        $owner = if ($who -ceq 'LOCAL SERVICE') { 'S-1-5-19' } else { $otherSid }
        $out = Join-Path $script:sharedFolder ($tag + '-squat.json')
        Stop-Service -Name 'Perfy' -ErrorAction SilentlyContinue
        $null = Wait-ServiceState 'Stopped'
        $task = ''
        $arguments = Get-ProbeArgument -Probe 'Squat' -Out $out -More ($pipes + ' -Seconds 300')
        if ($who -ceq 'LOCAL SERVICE') { $task = Invoke-ServiceAccountTask -Sid 'S-1-5-19' -Arguments $arguments -Privilege $held }
        else { $null = Start-Process -FilePath $powershell -ArgumentList $arguments -WorkingDirectory $script:sharedFolder -Credential $other -LoadUserProfile -WindowStyle Hidden -PassThru }
        if (-not (Wait-ProbeFile ($out + '.ready') 60)) { Add-CaseCheck -Checks $Checks -Name ($who + ': takes the names') -Expected 'both names taken' -Observed 'the squatter did not start' -Ok $false; continue }
        # The service finds its names taken.
        $at = [DateTime]::Now
        try { Start-Service -Name 'Perfy' -ErrorAction Stop } catch { Write-Verbose $_.Exception.Message }
        Start-Sleep -Seconds 4
        $state = Get-CimInstance -ClassName Win32_Service -Filter "Name='Perfy'"
        $events = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Perfy'; StartTime = $at } -ErrorAction SilentlyContinue | ForEach-Object { [string]$_.Message })
        $inUse = Get-FirstText ($events | Where-Object { $_ -cmatch 'pipe in use' })
        Add-CaseCheck -Checks $Checks -Name ($who + ' holds the names: the service') -Expected 'does not run with a pipe of someone else; its event says "pipe in use"' -Observed ('state ' + $state.State + ', service exit code ' + $state.ServiceSpecificExitCode + ': ' + $inUse) -Ok (([string]$state.State -cne 'Running') -and $inUse.Contains('owner ' + $owner + ')'))
        # Perfy's clients meet the squatter: the command line (the window's client code), then the agent.
        $read = Get-RecordedWindow -From ([DateTime]::UtcNow.AddMinutes(-2)) -To ([DateTime]::UtcNow) -Program $program
        Add-CaseCheck -Checks $Checks -Name ($who + ' holds the names: a client') -Expected 'refuses to talk to it' -Observed ('exit code ' + $read.exitCode + ': ' + $read.message) -Ok (($read.exitCode -cne '0') -and ($read.rows -eq 0) -and ([string]$read.message).Contains('owner ' + $owner + ','))
        $agentLogs = 'C:\Users\' + $credential.UserName + '\AppData\Local\Perfy\logs'
        # The log's lines begin with their UTC time; a later line compares greater.
        $agentStart = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ss.fffZ', $inv)
        $null = Start-Process -FilePath (Join-Path $script:programFolder 'perfy-agent.exe') -ArgumentList '--supervise' -WorkingDirectory $script:programFolder -Credential $credential -LoadUserProfile -WindowStyle Hidden -PassThru
        Start-Sleep -Seconds 15
        $lines = @(Get-ChildItem -LiteralPath $agentLogs -Filter 'perfy-agent-*.log' -ErrorAction SilentlyContinue | ForEach-Object { Get-Content -LiteralPath $_.FullName } | Where-Object { ($_ -cmatch '\A20') -and ([string]::CompareOrdinal($_, $agentStart) -ge 0) })
        Get-Process -Name 'perfy-agent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        $refused = Get-FirstText ($lines | Where-Object { $_.Contains('owner ' + $owner + ',') })
        Add-CaseCheck -Checks $Checks -Name ($who + ' holds the names: the agent') -Expected 'refuses it, and never reports a connection' -Observed ($(if ($refused -eq '') { ($lines | Select-Object -Last 3) -join ' // ' } else { $refused })) -Ok (($refused -ne '') -and (@($lines | Where-Object { $_ -cmatch 'connected to the collector' }).Count -eq 0))
        # The control: a client that sends bytes and sets no limit. It shows what the squatter can measure.
        $control = 'not connected'
        try {
            $c = New-Object System.IO.Pipes.NamedPipeClientStream('.', $script:uiPipe, [System.IO.Pipes.PipeDirection]::InOut, [System.IO.Pipes.PipeOptions]::None, [System.Security.Principal.TokenImpersonationLevel]::None)
            $c.Connect(5000); $c.Write([byte[]](1, 2, 3), 0, 3); Start-Sleep -Seconds 1; $c.Dispose()
            $control = 'sent 3 bytes'
        }
        catch { $control = $_.Exception.Message }
        Start-Sleep -Seconds 6
        [System.IO.File]::WriteAllText(($out + '.stop'), 'stop')
        $seen = Get-ProbeResult $out 60
        if ($task -ne '') { Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue }
        $me = [string]$PID
        $summary = Get-SquatSummary $seen
        $controlLines = @($summary.lines | Where-Object { $_ -cmatch (' client ' + $me + ' ') })
        $theirs = Get-SquatSummary ([pscustomobject]@{ clients = @($summary.lines | Where-Object { $_ -cnotmatch (' client ' + $me + ' ') }) })
        $mine = if (($null -ne $seen) -and ($null -ne $seen.PSObject.Properties['token'])) { @(@($seen.token) -cmatch '\Aprivilege SeImpersonatePrivilege 0x[23]\z').Count -eq 1 } else { $false }
        Add-CaseCheck -Checks $Checks -Name ($who + ': SeImpersonatePrivilege') -Expected $(if ($who -ceq 'LOCAL SERVICE') { 'held and enabled, as by its services' } else { 'not held' }) -Observed $(if ($mine) { 'held and enabled' } else { 'not held' }) -Ok ($mine -eq ($who -ceq 'LOCAL SERVICE'))
        Add-CaseCheck -Checks $Checks -Name ($who + ': what Perfy''s clients gave it') -Expected 'connections, 0 bytes, level 1 (identification) at most' -Observed ([string]$theirs.clients + ' connections, ' + $theirs.bytes + ' bytes, level ' + $theirs.level) -Ok (($theirs.clients -gt 0) -and ($theirs.bytes -eq 0) -and ($theirs.level -le 1))
        Add-CaseCheck -Checks $Checks -Name ($who + ': the control client') -Expected $(if ($who -ceq 'LOCAL SERVICE') { '3 bytes, level 2 (this account may act as its clients)' } else { '3 bytes' }) -Observed ($control + ': ' + ($controlLines -join '; ')) -Ok ((@($controlLines | Where-Object { $_ -cmatch ' bytes 3\z' }).Count -eq 1) -and (($who -cne 'LOCAL SERVICE') -or (@($controlLines | Where-Object { $_ -cmatch ' level 2 ' }).Count -eq 1)))
        # The names are free again: the service starts, and nobody can add an instance to its pipes while it runs.
        Start-Service -Name 'Perfy' -ErrorAction SilentlyContinue
        $running = Wait-ServiceState 'Running' 90
        Add-CaseCheck -Checks $Checks -Name ($who + ' ended: the service') -Expected 'starts' -Observed $running -Ok ($running -ceq 'Running')
        $out = Join-Path $script:sharedFolder ($tag + '-join.json')
        $arguments = Get-ProbeArgument -Probe 'Join' -Out $out -More ($pipes + ' -Seconds 40')
        $task = ''
        if ($who -ceq 'LOCAL SERVICE') { $task = Invoke-ServiceAccountTask -Sid 'S-1-5-19' -Arguments $arguments -Privilege $held }
        else { $null = Start-Process -FilePath $powershell -ArgumentList $arguments -WorkingDirectory $script:sharedFolder -Credential $other -LoadUserProfile -WindowStyle Hidden -PassThru }
        $null = Wait-ProbeFile ($out + '.ready') 60
        $good = 0; $tries = 0
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while ([DateTime]::UtcNow -lt $deadline) {
            $tries++
            if ((Get-RecordedWindow -From ([DateTime]::UtcNow.AddMinutes(-1)) -To ([DateTime]::UtcNow) -Program $program).exitCode -ceq '0') { $good++ }
        }
        $joined = Get-ProbeResult $out 90
        if ($task -ne '') { Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue }
        $text = @()
        if (($null -ne $joined) -and ($null -ne $joined.PSObject.Properties['joins'])) { $text = @($joined.joins.PSObject.Properties | ForEach-Object { $_.Name + ': ' + (@($_.Value) -join ', ') }) }
        Add-CaseCheck -Checks $Checks -Name ($who + ' tries to join the pipes while the service runs') -Expected '0 wins for each name, and every client is served' -Observed (($text -join '; ') + '; ' + $good + ' of ' + $tries + ' clients served') -Ok (($text.Count -eq 2) -and (@($text | Where-Object { $_ -cmatch 'wins 0(,|\z)' }).Count -eq 2) -and ($tries -gt 0) -and ($good -eq $tries))
    }
}

function Invoke-InstallerCase([string]$Name) {
    # Runs one case of Get-InstallerCase from a clean PC and returns its entry for the report.
    Assert-SandboxMachine
    $case = @(Get-InstallerCase | Where-Object { $_[0] -ceq $Name })[0]
    $entry = [ordered]@{ name = $Name; planted = $case[2]; userAccountControl = Test-UserAccountControl }
    # The package that fails on purpose lies beside the package; the cases read this variable.
    $failingPackage = Get-FirstText (Get-ChildItem -LiteralPath (Split-Path -Parent $Package) -Filter '*-test-injected-failure.msi' | ForEach-Object { $_.FullName })
    $skip = Get-CaseSkipReason -Case $case -Older $UpgradeFrom -Failing $failingPackage
    if ($skip -ne '') { $entry.skipped = $skip; return $entry }
    $checks = New-Object System.Collections.ArrayList
    try {
        # Users: modify, for what the standard account and the probes write.
        $null = New-Item -ItemType Directory -Force -Path $script:sharedFolder
        & (Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe') $script:sharedFolder /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
        $entry.startedClean = ((Get-InstalledCode) -eq '') -and -not (Test-Path -LiteralPath $script:dataFolder)
        switch -CaseSensitive ($Name) {
            'T2-installs-that-fail-closed' { Invoke-CaseT2 $Name $checks }
            'T3-failed-install' { Invoke-CaseT3Clean $Name $checks }
            'T3-failed-upgrade' { Invoke-CaseT3Upgrade $Name $checks }
            'T3-failed-removal' { Invoke-CaseT3Removal $Name $checks }
            'T5-older-package' { Invoke-CaseT5 $Name $checks }
            'T6-T9-standard-user' { Invoke-CaseStandardUser $Name $checks }
            'T22-maintenance-page' { Invoke-CaseMaintenancePage $Name $checks }
            'T15-processes-and-windows' { Invoke-CaseT15 $Name $checks }
            'SG2-installed-service' { Invoke-CaseInstalledService $Name $checks }
            'SG2-pipe-squatters' { Invoke-CaseSquatter $Name $checks }
        }
    }
    catch { Add-CaseCheck -Checks $checks -Name 'the case ran to its end' -Expected 'no error' -Observed ($_.Exception.Message + ' at ' + $_.InvocationInfo.ScriptLineNumber) -Ok $false }
    finally {
        $entry.cleanupExitCode = Invoke-CaseCleanup $Name
        Remove-Item -LiteralPath $script:sharedFolder, 'C:\PerfySource', 'C:\PerfyCopy', 'C:\PerfyNewer', 'C:\PerfyOlder' -Recurse -Force -ErrorAction SilentlyContinue
    }
    $entry.checks = [object[]]$checks
    $entry.failed = [string[]]@($checks | Where-Object { -not $_.ok } | ForEach-Object { $_.check })
    return $entry
}
