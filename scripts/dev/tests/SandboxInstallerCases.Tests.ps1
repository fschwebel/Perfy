# Non-elevated behaviour tests for the installer cases of item 727: what scripts\dev\sandbox-installer-cases.ps1 judges
# with (the comparison of two states, the refusing action of a log, the processes that descend from the installer, what
# a squatter saw) and the probes of scripts\dev\sandbox-probe.ps1, run here against pipes of this test only
# (perfy-test-<uuid>). Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Nothing is installed.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$dev = Split-Path -Parent $PSScriptRoot
$probe = Join-Path $dev 'sandbox-probe.ps1'
. (Join-Path $dev 'sandbox-installer-cases.ps1')
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-installer-cases-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path

function Invoke-Probe([string]$Name, [string]$Out, [string[]]$More) {
    $text = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $probe -Probe $Name -Out $Out @More 2>&1 | Out-String
    if (-not (Test-Path -LiteralPath $Out)) { throw ('the probe ' + $Name + ' wrote nothing: ' + $text) }
    return ([System.IO.File]::ReadAllText($Out) | ConvertFrom-Json)
}

$squatter = $null
try {
    # The comparison: equal states agree, and a change of any leaf is named with its path.
    $before = [ordered]@{ products = [ordered]@{ '{A}' = [ordered]@{ version = '0.1.998'; Core = 3 } }; groups = @('S-1', 'S-2'); empty = @(); none = $null; files = [ordered]@{ '\perfy.exe' = [ordered]@{ sha256 = 'AA' } } }
    $same = [ordered]@{ groups = @('S-2', 'S-1'); products = [ordered]@{ '{A}' = [ordered]@{ Core = 3; version = '0.1.998' } }; empty = @(); none = $null; files = [ordered]@{ '\perfy.exe' = [ordered]@{ sha256 = 'AA' } } }
    Assert-That (@(Compare-InstallerState $before $same).Count -eq 0) ('the order of keys and members is no change: ' + (@(Compare-InstallerState $before $same) -join '; '))
    $after = [ordered]@{ products = [ordered]@{ '{A}' = [ordered]@{ version = '0.1.999'; Core = 3 } }; groups = @('S-1'); empty = @('x'); none = $null; files = [ordered]@{} }
    $expected = @('- products/{A}/version = 0.1.998', '- groups = S-2', '- empty = (empty)', '- files/\perfy.exe/sha256 = AA', '+ products/{A}/version = 0.1.999', '+ empty = x', '+ files = (empty)')
    $change = @(Compare-InstallerState $before $after)
    Assert-That ((@($expected | Where-Object { $change -cnotcontains $_ }).Count -eq 0) -and ($change.Count -eq $expected.Count)) ('each changed leaf is named once: ' + ($change -join '; '))
    $kept = @(Compare-InstallerState -Before $before -After $after -Ignore @('\Aproducts/', '\Afiles'))
    Assert-That (@(Compare-InstallerState -Before ([ordered]@{ v = [byte[]](1, 2) }) -After ([ordered]@{ v = [byte[]](2, 1) })).Count -eq 2) 'a value with its bytes in another order is a change'
    Assert-That ((@($kept | Where-Object { $_.Contains('products/') -or $_.Contains('files') }).Count -eq 0) -and ($kept.Count -eq 3)) ('an ignored path is left out, the others are not: ' + ($kept -join '; '))

    # The refusing action: the innermost action that failed, not the sequence around it.
    $log = Join-Path $work 'msi.log'
    [System.IO.File]::WriteAllText($log, "Action ended 10:11:12: AppSearch. Return value 1.`r`nAction ended 10:11:13: PerfyRefuseCoreRemoval. Return value 3.`r`nAction ended 10:11:13: INSTALL. Return value 3.`r`n", [System.Text.Encoding]::Unicode)
    Assert-That ((Get-RefusalAction $log) -ceq 'PerfyRefuseCoreRemoval') ('the refusing action is found in a UTF-16 log: ' + (Get-RefusalAction $log))
    [System.IO.File]::WriteAllText($log, "Action ended 10:11:13: INSTALL. Return value 1.`r`n")
    Assert-That ((Get-RefusalAction $log) -ceq '') 'a log without a failure names no action'
    Assert-That ((Get-RefusalAction (Join-Path $work 'absent.log')) -ceq '') 'an absent log names no action'
    Assert-That (-not (Test-InjectedFailure (Join-Path $work 'absent.log'))) 'an absent log shows no failure on purpose'
    $lines = @('Action ended 1:02:03: PerfyTestInjectedFailure. Return value 1.', 'CustomAction PerfyTestInjectedFailure returned actual error code 1154 (note)', 'Action ended 1:02:04: InstallFinalize. Return value 3.', 'Action ended 1:02:05: INSTALL. Return value 3.')
    [System.IO.File]::WriteAllText($log, ($lines -join "`r`n"), [System.Text.Encoding]::Unicode)
    Assert-That (Test-InjectedFailure $log) 'the failure on purpose is found although its own action ended with 1 when it was scheduled'
    [System.IO.File]::WriteAllText($log, (@($lines[0], $lines[2], $lines[3]) -join "`r`n"), [System.Text.Encoding]::Unicode)
    Assert-That (-not (Test-InjectedFailure $log)) 'another failure of InstallFinalize is not taken for it'

    # The rollback's time: from the start of the last InstallFinalize, which failed, to the end of the run, over
    # midnight too; the nested removal of an upgrade comes before it in the same log and is not taken for it.
    $nested = @('Action start 9:59:55: InstallFinalize.', 'Action ended 9:59:58: InstallFinalize. Return value 1.', 'Action ended 9:59:59: INSTALL. Return value 1.')
    foreach ($t in @(@('12:33:11', '12:37:18', 247), @('23:59:50', '0:00:05', 15))) {
        [System.IO.File]::WriteAllText($log, (($nested + @(('Action start ' + $t[0] + ': InstallFinalize.'), ('Action ended ' + $t[1] + ': InstallFinalize. Return value 3.'), ('Action ended ' + $t[1] + ': INSTALL. Return value 3.'))) -join "`r`n"), [System.Text.Encoding]::Unicode)
        Assert-That ((Get-RollbackSecond $log) -eq $t[2]) ('the rollback from ' + $t[0] + ' to ' + $t[1] + ' took ' + $t[2] + ' s: ' + (Get-RollbackSecond $log))
    }
    [System.IO.File]::WriteAllText($log, ($nested -join "`r`n"), [System.Text.Encoding]::Unicode)
    Assert-That ((Get-RollbackSecond $log) -eq -1) 'a run that succeeded has no rollback'

    # The processes that descend from Windows Installer: a console started by a custom action's server is seen, a
    # program started by someone else is not, and an id that another program reuses leaves the tree.
    $starts = @(
        [pscustomobject]@{ id = '10'; parent = '4'; session = '0'; image = 'msiexec.exe' },
        [pscustomobject]@{ id = '11'; parent = '10'; session = '0'; image = 'msiexec.exe' },
        [pscustomobject]@{ id = '12'; parent = '11'; session = '0'; image = 'cmd.exe' },
        [pscustomobject]@{ id = '13'; parent = '12'; session = '0'; image = 'conhost.exe' },
        [pscustomobject]@{ id = '20'; parent = '5'; session = '1'; image = 'notepad.exe' },
        [pscustomobject]@{ id = '11'; parent = '5'; session = '1'; image = 'explorer.exe' },
        [pscustomobject]@{ id = '21'; parent = '11'; session = '1'; image = 'calc.exe' },
        [pscustomobject]@{ id = '22'; parent = '99'; session = '0'; image = 'msiexec.exe' })
    $children = @(Get-InstallerChild $starts @('99'))
    $expected = 'msiexec.exe (session 0) from msiexec.exe|cmd.exe (session 0) from msiexec.exe|conhost.exe (session 0) from cmd.exe|msiexec.exe (session 0) from msiexec.exe'
    Assert-That (($children -join '|') -ceq $expected) ('the descendants of the installer are named with their parent: ' + ($children -join '|'))

    # What a squatter saw: the highest level and every byte count.
    $summary = Get-SquatSummary ([pscustomobject]@{ clients = @('Perfy.Ui.v1 client 7 level 1 bytes 0', 'Perfy.Ui.v1 client 8 level error 1368 bytes 0', 'Perfy.Agent.v1 client 9 level 2 bytes 30', 'Perfy.Agent.v1 stopped: error 5') })
    Assert-That (($summary.clients -eq 3) -and ($summary.bytes -eq 30) -and ($summary.level -eq 2)) ('clients, bytes and level are summed up: ' + $summary.clients + ', ' + $summary.bytes + ', ' + $summary.level)
    Assert-That ((Get-SquatSummary $null).clients -eq 0) 'no result means no client'

    # A case without the package it needs is skipped; no package is an empty text or none at all.
    foreach ($case in Get-InstallerCase) {
        foreach ($none in '', $null) {
            $reason = Get-CaseSkipReason -Case $case -Older $none -Failing $none
            Assert-That (($reason -ne '') -eq ($case[3] -or $case[4])) ($case[0] + ' is skipped only when it needs a package that is missing: ' + $reason)
        }
        Assert-That ((Get-CaseSkipReason -Case $case -Older 'a.msi' -Failing 'b.msi') -ceq '') ($case[0] + ' runs with both packages')
    }
    $first = Get-FirstText (@('a', 'b') | Where-Object { $_ -ceq 'c' })
    Assert-That (($null -ne $first) -and ($first -ceq '') -and ((Get-FirstText @('a', 'b')) -ceq 'a')) 'the first text of an empty list is an empty text, not null'

    # The cases never run on a PC: the guard refuses this account, and the Sandbox's account without the marker; each
    # function that ends programs, installs or removes begins with it. They are never called here, so that a mistake in
    # them cannot touch this PC.
    foreach ($try in @(@{ Account = $env:USERNAME; Marker = $log }, @{ Account = 'WDAGUtilityAccount'; Marker = (Join-Path $work 'absent.txt') })) {
        $refused = ''
        try { Assert-SandboxMachine @try } catch { $refused = $_.Exception.Message }
        Assert-That ($refused.Contains('only inside the Windows Sandbox')) ('the guard refuses ' + $try.Account)
    }
    Assert-SandboxMachine -Account 'WDAGUtilityAccount' -Marker $log
    foreach ($name in 'Invoke-InstallerCase', 'Invoke-CaseCleanup', 'Invoke-PackageInstall', 'Initialize-SandboxAccount', 'Invoke-ServiceAccountTask') {
        $statement = (Get-Command $name).ScriptBlock.Ast.Body.EndBlock.Statements[0].Extent.Text
        Assert-That ($statement -ceq 'Assert-SandboxMachine') ($name + ' begins with the guard: ' + $statement)
    }

    # Every case has a branch in Invoke-InstallerCase.
    $branch = (Get-Command Invoke-InstallerCase).Definition
    foreach ($case in Get-InstallerCase) { Assert-That ($branch.Contains("'" + $case[0] + "' {")) ($case[0] + ' has a branch') }

    # The window watch sees no window of a step that opens none, and compiles in this PowerShell.
    Initialize-WindowWatch
    [PerfyInstallerCases.Windows]::Begin()
    Start-Sleep -Milliseconds 200
    $windows = [PerfyInstallerCases.Windows]::End()
    Assert-That (@($windows | Where-Object { $_ -cmatch ('\|' + $PID + '\|') }).Count -eq 0) 'this test opens no window'

    # The probes. Squat holds a name: this account's programs reach it, and it reports the bytes and the level of each
    # client. A client that sends 3 bytes and sets no limit is seen with both.
    $pipe = 'perfy-test-' + [guid]::NewGuid().ToString()
    $out = Join-Path $work 'squat.json'
    $squatter = Start-Process -FilePath $shell -ArgumentList ('-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + $probe + '" -Probe Squat -Pipe ' + $pipe + ' -Seconds 120 -Out "' + $out + '"') -WindowStyle Hidden -PassThru
    Assert-That (Wait-ProbeFile ($out + '.ready') 60) 'the squatter takes its name'
    $opens = Invoke-Probe -Name 'Open' -Out (Join-Path $work 'open.json') -More @('-Pipe', $pipe)
    Assert-That ((@($opens.opens).Count -eq 6) -and (@($opens.opens | Where-Object { $_.error -ne 0 }).Count -eq 0)) ('a pipe that admits everyone opens at both integrity levels: ' + ($opens | ConvertTo-Json -Depth 4 -Compress))
    $client = New-Object System.IO.Pipes.NamedPipeClientStream('.', $pipe, [System.IO.Pipes.PipeDirection]::InOut, [System.IO.Pipes.PipeOptions]::None, [System.Security.Principal.TokenImpersonationLevel]::None)
    $client.Connect(20000)
    $client.Write([byte[]](1, 2, 3), 0, 3)
    Start-Sleep -Milliseconds 300
    $client.Dispose()
    Start-Sleep -Milliseconds 500
    [System.IO.File]::WriteAllText(($out + '.stop'), 'stop')
    Assert-That (Wait-ProbeFile $out 30) 'the squatter writes its result when it is told to stop'
    $seen = Get-SquatSummary ([System.IO.File]::ReadAllText($out) | ConvertFrom-Json)
    $mine = @($seen.lines | Where-Object { $_ -cmatch (' client ' + $PID + ' level [0-9] bytes 3\z') })
    Assert-That (($seen.clients -eq 7) -and ($seen.bytes -eq 3) -and ($mine.Count -eq 1)) ('the squatter counts each client and its bytes: ' + ($seen.lines -join '; '))

    # Open tells a labelled pipe (no read, no write and no execute from below, SG2-F11) from an open one, and Join
    # fails where the descriptor does not let this account create an instance, on a pipe of this test.
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PerfyTestPipe {
    [StructLayout(LayoutKind.Sequential)] struct Sa { public int Size; public IntPtr Descriptor; public int Inherit; }
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string s, uint r, out IntPtr d, IntPtr n);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateNamedPipeW(string n, uint o, uint m, uint i, uint a, uint b, uint t, ref Sa s);
    public static long Create(string name, string sddl) {
        var s = new Sa(); s.Size = Marshal.SizeOf(typeof(Sa));
        if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, out s.Descriptor, IntPtr.Zero)) { return -1; }
        return CreateNamedPipeW("\\\\.\\pipe\\" + name, 3, 0, 255, 4096, 4096, 0, ref s).ToInt64();
    }
}
'@
    $labelled = 'perfy-test-' + [guid]::NewGuid().ToString()
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    # 0x12019b: read, write and synchronize without FILE_CREATE_PIPE_INSTANCE, as a reader gets on Perfy's pipes.
    foreach ($i in 1..6) { Assert-That ([PerfyTestPipe]::Create($labelled, ('D:P(A;;0x12019b;;;' + $me + ')S:(ML;;NRNW;;;S-1-16-8192)')) -gt 0 -or $i -gt 1) 'the labelled pipe of this test is created' }
    $opens = Invoke-Probe -Name 'Open' -Out (Join-Path $work 'labelled.json') -More @('-Pipe', $labelled)
    $own = @($opens.opens | Where-Object { $_.integrity -ceq 'own' } | ForEach-Object { $_.error })
    $low = @($opens.opens | Where-Object { $_.integrity -ceq 'low' } | ForEach-Object { $_.error })
    Assert-That (($own.Count -eq 3) -and ($low.Count -eq 3) -and (@($low | Where-Object { $_ -ne 5 }).Count -eq 0)) ('a labelled pipe refuses every low-integrity open with error 5: ' + ($low -join ', '))
    Assert-That ($own[0] -eq 0) ('and admits this account''s own programs: ' + ($own -join ', '))
    $joins = Invoke-Probe -Name 'Join' -Out (Join-Path $work 'join.json') -More @('-Pipe', $labelled, '-Seconds', '1')
    $lines = @($joins.joins.PSObject.Properties[$labelled].Value)
    Assert-That (($lines -ccontains 'wins 0') -and (@($lines | Where-Object { $_.StartsWith('error 5 x', [System.StringComparison]::Ordinal) }).Count -eq 1)) ('an account without the right to create an instance never wins one: ' + ($lines -join ', '))

    # Token: this process has its own account, one integrity level and at least one privilege.
    $token = Invoke-Probe -Name 'Token' -Out (Join-Path $work 'token.json') -More @('-ProcessId', [string]$PID)
    Assert-That ((@($token.token) -ccontains ('user ' + $me)) -and (@($token.token | Where-Object { $_ -cmatch '\Aintegrity S-1-16-[0-9]+\z' }).Count -eq 1) -and (@($token.token | Where-Object { $_ -cmatch '\Aprivilege SeChangeNotifyPrivilege 0x' }).Count -eq 1)) 'the token of a process is read: account, integrity, privileges'
    $self = Invoke-Probe -Name 'Self' -Out (Join-Path $work 'self.json') -More @()
    Assert-That (@($self.token) -ccontains ('user ' + $me)) 'the Self probe reads its own token'
    # RunAs would ask for an administrator here, so it is never called: its guard comes before the start.
    $text = [System.IO.File]::ReadAllText($probe)
    $guard = $text.IndexOf("if (($" + "Probe -ceq 'RunAs') -and -not (Test-Path -LiteralPath 'C:\PerfyIn\perfy-sandbox-run.txt' -PathType Leaf)) {", [System.StringComparison]::Ordinal)
    Assert-That (($guard -gt 0) -and ($guard -lt $text.IndexOf('-Verb RunAs', [System.StringComparison]::Ordinal))) 'the RunAs probe refuses to run outside the Sandbox'
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $probe -Probe Token -Out (Join-Path $work 'none.json') 2>&1
    Assert-That (($LASTEXITCODE -eq 2) -and -not (Test-Path -LiteralPath (Join-Path $work 'none.json'))) 'a probe without its parameter ends with 2 and writes nothing'
}
finally {
    if (($null -ne $squatter) -and -not $squatter.HasExited) { $squatter.Kill() }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'SandboxInstallerCases tests passed'
exit 0
