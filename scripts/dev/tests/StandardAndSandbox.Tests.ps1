# Non-elevated behaviour tests for the SG6D-F07 case scripts (DEC-148 items 2 and 4): scripts\dev\msi-standard-user.ps1
# (the standard-user cases), scripts\dev\sandbox-msi-tests.ps1 (the Windows Sandbox configuration) and
# scripts\dev\sandbox-cases.ps1 (the cases inside the Sandbox). Run by `cargo xtask check` in Windows PowerShell 5.1 and
# PowerShell 7. Nothing is installed: the case scripts run with -WhatIf, the configuration is written into a temporary
# folder from placeholder files, and no Sandbox is opened.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
# R474-F9: a generator that returns the given 32-bit values in turn, for the password draw of sandbox-cases.ps1.
class SequenceRng : System.Security.Cryptography.RandomNumberGenerator {
    [System.Collections.Queue]$Values
    [int]$Calls = 0
    SequenceRng([uint32[]]$Values) { $this.Values = [System.Collections.Queue]::new([object[]]$Values) }
    [void] GetBytes([byte[]]$Data) {
        $this.Calls++
        [System.BitConverter]::GetBytes([uint32]$this.Values.Dequeue()).CopyTo($Data, 0)
    }
}
# The plan JSON follows the -WhatIf lines (which name the ProductCode in braces): it starts at a line start.
function Get-PlanJson([string]$Text) {
    return $Text.Substring([regex]::Match($Text, '(?m)^\{').Index) | ConvertFrom-Json
}

$dev = Split-Path -Parent $PSScriptRoot
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-std-sandbox-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
try {
    $package = Join-Path $work 'perfy-0.1.999-x64.msi'
    [System.IO.File]::WriteAllText($package, 'placeholder')
    $older = Join-Path $work 'perfy-0.1.998-x64.msi'
    [System.IO.File]::WriteAllText($older, 'older placeholder')
    $failing = Join-Path $work 'perfy-0.1.999-x64-test-injected-failure.msi'
    [System.IO.File]::WriteAllText($failing, 'failing placeholder')
    $code = '{11111111-2222-4333-8444-555555555555}'
    foreach ($shell in @((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'), [System.Diagnostics.Process]::GetCurrentProcess().Path)) {
        # The standard-user cases: the plan with -WhatIf (every case, each with its log and silent options).
        $out = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package $package -Results (Join-Path $work 'r') -WhatIf 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the standard-user plan ends with 0 in ' + $shell + ': ' + $out)
        $plan = Get-PlanJson $out
        # Item 211: T8-uninstall-purge and the two T9 cases with PERFY_RECONFIGURE (MSI-T25, DEC-194).
        Assert-That ((@($plan.cases).Count -eq 14) -and $plan.whatIf) ('fourteen cases are planned in ' + $shell + ': ' + $out)
        Assert-That (@($plan.cases | Where-Object { ($_.name -ceq 'T9-addlocal-broker-reconfigure') -and $_.arguments.Contains('ADDLOCAL=Broker PERFY_RECONFIGURE=1') }).Count -eq 1) ('the secure maintenance properties are tried as a standard user (MSI-T25) in ' + $shell)
        Assert-That (@($plan.cases | Where-Object { -not $_.arguments.Contains(' /qn /norestart /l*vx "') }).Count -eq 0) ('every case is silent with a quoted verbose log (N3-F07R-15) in ' + $shell)
        Assert-That (@($plan.cases | Where-Object { $_.name -ceq 'T6-recreated-source' -and $_.arguments.Contains('/fa ' + $code) }).Count -eq 1) ('the re-created-source case (N3-F07R-06) is planned in ' + $shell)
        Assert-That (@($plan.cases | Where-Object { $_.name -ceq 'T7-property-injection' -and $_.arguments.Contains('READER_SID=') -and $_.arguments.Contains('PERFY_RECONFIGURE=1') }).Count -eq 1) ('the injection case passes the restricted properties in ' + $shell)
        Assert-That (-not (Test-Path -LiteralPath (Join-Path $work 'r'))) ('-WhatIf writes no results folder in ' + $shell)
        $one = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package $package -Cases 'T8-uninstall' -WhatIf 2>&1 | Out-String
        Assert-That (@((Get-PlanJson $one).cases).Count -eq 1) ('-Cases selects one case in ' + $shell)
        # Item 727: two names in one argument, as -File passes a list; and msiexec ignores properties after /f.
        $two = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package $package -Cases 'T8-uninstall,T6-recreated-source' -WhatIf 2>&1 | Out-String
        Assert-That (@((Get-PlanJson $two).cases).Count -eq 2) ('-Cases takes a comma-separated list in ' + $shell + ': ' + $two)
        Assert-That (@($plan.cases | Where-Object { ($_.arguments -cmatch '\A/f') -and ($_.arguments -cmatch ' [A-Z_]+=') }).Count -eq 0) ('no case passes a property with /f, which ignores it, in ' + $shell)
        $none = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package (Join-Path $work 'absent.msi') -WhatIf 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $none.Contains('no such package')) ('a missing package exits with 2 in ' + $shell + ': ' + $none)
        # The Sandbox configuration: written from the placeholders, refused over an existing folder.
        $out = Join-Path $work ([System.IO.Path]::GetFileNameWithoutExtension($shell) + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $w = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -Out $out 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the Sandbox configuration is written in ' + $shell + ': ' + $w)
        $wsb = [xml][System.IO.File]::ReadAllText((Join-Path $out 'perfy-msi-tests.wsb'))
        Assert-That (($wsb.Configuration.Networking -ceq 'Disable') -and ($wsb.Configuration.vGPU -ceq 'Disable')) ('networking and the virtual GPU are off in ' + $shell)
        $maps = @($wsb.Configuration.MappedFolders.MappedFolder)
        Assert-That (($maps.Count -eq 2) -and ($maps[0].ReadOnly -ceq 'true') -and ($maps[1].ReadOnly -ceq 'false') -and ($maps[0].SandboxFolder -ceq 'C:\PerfyIn')) ('the input folder is read-only and the results writable in ' + $shell)
        Assert-That ($wsb.Configuration.LogonCommand.Command.Contains('C:\PerfyIn\sandbox-cases.ps1 -Package C:\PerfyIn\perfy-0.1.999-x64.msi -Results C:\PerfyResults')) ('the logon command runs the cases in ' + $shell)
        Assert-That (@(Get-ChildItem -LiteralPath (Join-Path $out 'in')).Count -eq 7) ('the input folder holds the package, the scripts of the cases and the run marker only (no runtime installer, DEC-186) in ' + $shell)
        foreach ($f in 'perfy-0.1.999-x64.msi', 'sandbox-cases.ps1', 'sandbox-installer-cases.ps1', 'sandbox-probe.ps1', 'msi-standard-user.ps1', 'PerfyAdmin.psm1', 'perfy-sandbox-run.txt') { Assert-That (Test-Path -LiteralPath (Join-Path $out ('in\' + $f))) ('the input folder holds ' + $f + ' in ' + $shell) }
        # 211b L3: outside the Sandbox (another account, no marker in C:\PerfyIn) the cases refuse to run and change
        # nothing, not even the results folder.
        $refused = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-cases.ps1') -Package $package -Results (Join-Path $work 'refused-results') 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $refused.Contains('run only inside the Windows Sandbox') -and -not (Test-Path -LiteralPath (Join-Path $work 'refused-results'))) ('the cases refuse to run outside the Sandbox in ' + $shell + ': ' + $refused)
        $again = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -Out $out 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $again.Contains('exists already')) ('an existing folder is refused in ' + $shell)
        Assert-That (-not $wsb.Configuration.LogonCommand.Command.Contains('-UserAccountControl')) ('User Account Control stays as the Sandbox has it without the switch in ' + $shell)
        # Item 716: -UserAccountControl reaches the cases, which restart the Sandbox with User Account Control on.
        $uac = $out + '-uac'
        $w = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -Out $uac -UserAccountControl 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the configuration with User Account Control on is written in ' + $shell + ': ' + $w)
        $wsb = [xml][System.IO.File]::ReadAllText((Join-Path $uac 'perfy-msi-tests.wsb'))
        Assert-That ($wsb.Configuration.LogonCommand.Command.EndsWith(' -UserAccountControl', [System.StringComparison]::Ordinal)) ('the logon command passes -UserAccountControl in ' + $shell)
        # Item 207: -UpgradeFrom copies the older package and passes it to the cases; the same file name is refused.
        $up = $out + '-upgrade'
        $w = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -UpgradeFrom $older -Out $up 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the upgrade configuration is written in ' + $shell + ': ' + $w)
        $wsb = [xml][System.IO.File]::ReadAllText((Join-Path $up 'perfy-msi-tests.wsb'))
        Assert-That ($wsb.Configuration.LogonCommand.Command.Contains('-Results C:\PerfyResults -UpgradeFrom C:\PerfyIn\perfy-0.1.998-x64.msi')) ('the logon command passes the older package in ' + $shell)
        Assert-That ((@(Get-ChildItem -LiteralPath (Join-Path $up 'in')).Count -eq 8) -and (Test-Path -LiteralPath (Join-Path $up 'in\perfy-0.1.998-x64.msi'))) ('the input folder holds the older package too in ' + $shell)
        $same = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -UpgradeFrom $package -Out ($out + '-same') 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $same.Contains('another file name') -and -not (Test-Path -LiteralPath ($out + '-same'))) ('the same package as both is refused in ' + $shell + ': ' + $same)
        # Item 727: -FailingPackage likewise, under its own file name.
        $w = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -UpgradeFrom $older -FailingPackage $failing -VirtualGpu -Out ($out + '-failing') 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the configuration with a failing package is written in ' + $shell + ': ' + $w)
        Assert-That ([System.IO.File]::ReadAllText(($out + '-failing\perfy-msi-tests.wsb')).Contains('<vGPU>Enable</vGPU>')) ('-VirtualGpu turns the virtual GPU on in ' + $shell)
        Assert-That (Test-Path -LiteralPath ($out + '-failing\in\perfy-0.1.999-x64-test-injected-failure.msi')) ('the input folder holds the failing package in ' + $shell)
        $same = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -FailingPackage $package -Out ($out + '-same') 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $same.Contains('-FailingPackage needs another file name')) ('the package as the failing one is refused in ' + $shell + ': ' + $same)
        # The cases inside the Sandbox: -WhatIf lists them and changes nothing.
        $cases = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-cases.ps1') -Package $package -Results (Join-Path $work 'sandbox-results') -WhatIf 2>&1 | Out-String
        Assert-That ($cases.Contains('setup: Smart App Control off in this Sandbox')) ('-WhatIf names the Smart App Control setup in ' + $shell)
        Assert-That (($LASTEXITCODE -eq 0) -and $cases.Contains('T10-file-held-no-share-delete (user)') -and $cases.Contains('T13-purge-junction-in-data (admin)') -and $cases.Contains('T17-upgrade-closes-agent (none)') -and $cases.Contains('T17b-upgrade-other-account-agent (user)') -and $cases.Contains('T18-double-click-first-install (none)') -and $cases.Contains('T25-standard-user-maintenance (user)') -and $cases.Contains('T29-upgrade-by-account (none)')) ('the Sandbox cases are listed in ' + $shell + ': ' + $cases)
        $one = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-cases.ps1') -Package $package -UpgradeFrom $older -Results (Join-Path $work 'sandbox-results') -Cases 'T17-upgrade-closes-agent' -WhatIf 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 0) -and (@($one.Trim() -split [char]10)[-1].Trim().StartsWith('T17-upgrade-closes-agent (none)')) -and -not $one.Contains('T10')) ('-Cases selects the upgrade case in ' + $shell + ': ' + $one)
        Assert-That (-not (Test-Path -LiteralPath (Join-Path $work 'sandbox-results'))) ('-WhatIf writes no Sandbox results in ' + $shell)
    }
    # N4-PS-09: the re-created-source case creates the registered source folder and any missing folder above it, and
    # its cleanup removes the topmost folder it created, so the machine is left as found. The function is taken from
    # the script itself (its definition only; the script's cases do not run).
    $tokens = $null
    $errors = $null
    $caseAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $dev 'msi-standard-user.ps1'), [ref]$tokens, [ref]$errors)
    $definition = @($caseAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.FunctionDefinitionAst]) -and ($n.Name -ceq 'Initialize-SourceFolder') }, $true))
    Assert-That ($definition.Count -eq 1) 'msi-standard-user.ps1 defines Initialize-SourceFolder'
    if ($definition.Count -eq 1) {
        . ([scriptblock]::Create($definition[0].Extent.Text))
        $kept = Join-Path $work 'kept'
        $null = New-Item -ItemType Directory -Path $kept
        $deep = Join-Path $kept 'PerfyAdmin-20261101T000000Z-0123abcd\bundle\payload\'
        $top = Initialize-SourceFolder $deep
        Assert-That (($top -ceq (Join-Path $kept 'PerfyAdmin-20261101T000000Z-0123abcd')) -and (Test-Path -LiteralPath $deep -PathType Container)) ('the source and its missing parents are created, and the topmost is returned: ' + $top)
        Remove-Item -LiteralPath $top -Recurse -Force
        Assert-That ((Test-Path -LiteralPath $kept) -and (@(Get-ChildItem -LiteralPath $kept -Force).Count -eq 0)) 'removing the returned folder leaves what was there before, and nothing else'
        $null = New-Item -ItemType Directory -Path (Join-Path $kept 'bundle')
        $leaf = Join-Path $kept 'bundle\payload'
        Assert-That ((Initialize-SourceFolder $leaf) -ceq $leaf) 'with every parent there, only the source folder is created and returned'
    }
    # 211c (the Sandbox run of 0.1.981): the T25 exit codes read empty without the process handle opened at the start;
    # the Restart Manager dialog was pressed nineteen times with a BM_CLICK that never ran; runas /trustlevel started
    # no agent. The cases' functions keep the fixes.
    $tokens = $null; $errors = $null
    $sandboxAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $dev 'sandbox-cases.ps1'), [ref]$tokens, [ref]$errors)
    $functionText = @{}
    foreach ($f in @($sandboxAst.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true))) { $functionText[$f.Name] = $f.Extent.Text }
    Assert-That ($functionText.ContainsKey('Invoke-AsStandardUser') -and $functionText['Invoke-AsStandardUser'].Contains('$null = $p.Handle')) 'Invoke-AsStandardUser opens the process handle before waiting (its exit code)'
    $press = if ($functionText.ContainsKey('Invoke-SetupButton')) { $functionText['Invoke-SetupButton'] } else { '' }
    Assert-That ($press.Contains('PostMessageW($dialog, 0x0111') -and $press.Contains('IsWindow($dialog)')) 'Invoke-SetupButton posts WM_COMMAND to the dialog and waits until the dialog is gone'
    $agent = if ($functionText.ContainsKey('Invoke-AgentProcess')) { $functionText['Invoke-AgentProcess'] } else { '' }
    Assert-That ($agent.Contains('-LogonType Interactive -RunLevel Limited') -and -not $agent.Contains('runas')) 'the same-account agent starts through an interactive, limited scheduled task'
    # Item 716: a run is judged from the action that refused it or the engine's error 1730, whose exit code is 1603
    # (with User Account Control on, the attempts on 0.3.485 that the engine refused had no name in the result).
    Assert-That ($functionText.ContainsKey('Add-StandardUserRun') -and $functionText.ContainsKey('Get-ProductState')) 'sandbox-cases.ps1 defines Add-StandardUserRun'
    if ($functionText.ContainsKey('Add-StandardUserRun')) {
        . ([scriptblock]::Create($functionText['Add-StandardUserRun']))
        # The product's state never changes here, and a run only writes the log it is given.
        function Get-ProductState { return [ordered]@{ products = [string[]]@('{11111111-2222-4333-8444-555555555555}') } }
        $script:fakeExit = '1603'; $script:fakeLog = ''
        function Invoke-AsStandardUser([string]$Arguments, [int]$Seconds) {
            $null = $Seconds
            [System.IO.File]::WriteAllText($Arguments.Substring($Arguments.LastIndexOf('/l*vx ', [System.StringComparison]::Ordinal) + 6), $script:fakeLog)
            return $script:fakeExit
        }
        $judge = {
            param([string]$Exit, [string]$Log)
            $script:fakeExit = $Exit; $script:fakeLog = $Log
            $runs = New-Object System.Collections.ArrayList
            Set-Variable -Name 'logs' -Value $work
            Add-StandardUserRun -Runs $runs -Name 'judged' -Arguments '/x {c}' -ZeroAccepted $false
            return $runs[0]
        }
        $engine = & $judge '1603' "MSI (s) (C8:A4) [11:22:40:035]: Note: 1: 1730 `r`n"
        Assert-That (($engine.refusedBy -ceq 'engine 1730') -and (@($engine.problems).Count -eq 0)) ('the engine''s error 1730 is a refusal: ' + $engine.refusedBy)
        $mixed = & $judge '1603' "Action ended 11:22:40: PerfyRefuseMixedRemoval. Return value 3.`r`n"
        Assert-That (($mixed.refusedBy -ceq 'PerfyRefuseMixedRemoval') -and (@($mixed.problems).Count -eq 0)) ('the mixed removal''s guard is a refusal: ' + $mixed.refusedBy)
        $silent = & $judge '1603' 'no refusal'
        Assert-That (@($silent.problems).Count -eq 1) 'exit code 1603 without a refusal in the log is a failure'
        $done = & $judge '0' ''
        Assert-That ((@($done.problems).Count -eq 1) -and ([string]$done.problems[0]).Contains('not refused')) 'exit code 0 is a failure'
    }
    # R474-F9: the planting account's password draws each character by rejection sampling, not a byte modulo the 68
    # characters (which drew the first 52 a third more often). The functions are taken from the script and run here:
    # a draw at or above the largest multiple of 68 below 2^32 is refused and drawn again.
    Assert-That ($functionText.ContainsKey('Get-RandomIndex') -and $functionText.ContainsKey('Get-RandomPassword')) 'the password is drawn through Get-RandomIndex'
    if ($functionText.ContainsKey('Get-RandomIndex') -and $functionText.ContainsKey('Get-RandomPassword')) {
        . ([scriptblock]::Create($functionText['Get-RandomIndex'] + "`n" + $functionText['Get-RandomPassword']))
        $rng = [SequenceRng]::new(@([uint32]4294967244, [uint32]4294967243))
        Assert-That (((Get-RandomIndex -Generator $rng -Count 68) -eq 67) -and ($rng.Calls -eq 2)) ('a draw at the limit is refused and the next one used: ' + $rng.Calls + ' draws')
        $rng = [SequenceRng]::new(@([uint32]69))
        Assert-That (((Get-RandomIndex -Generator $rng -Count 68) -eq 1) -and ($rng.Calls -eq 1)) 'a draw below the limit is used at once'
        $set = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!#%+-=?@^_~'
        $drawn = @(1..20 | ForEach-Object { Get-RandomPassword })
        $bad = @($drawn | Where-Object { ($_.Length -ne 36) -or -not $_.StartsWith('Aa1!', [System.StringComparison]::Ordinal) -or (@($_.Substring(4).ToCharArray() | Where-Object { $set.IndexOf($_) -lt 0 }).Count -gt 0) })
        Assert-That (($bad.Count -eq 0) -and (@($drawn | Sort-Object -Unique).Count -eq 20)) ('every password has 36 characters of the set and is unique: ' + $bad.Count + ' not')
    }
}
finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'StandardAndSandbox tests passed'
exit 0
