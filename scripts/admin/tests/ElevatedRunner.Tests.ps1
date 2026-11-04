# Non-elevated behaviour tests for the elevated test runner of PerfyAdmin.psm1 (SG1-06). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Processes started here are System32
# cmd.exe with a built environment; the runner step itself runs with -WhatIf only.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Security', 'Utility', 'Host') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$cmd = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
$root = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-runner-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    # libtest --list --format terse output.
    $lines = @('tests::v9_swapped_payload_is_refused: test', 'tests::a: test', 'bench_x: benchmark', '', '2 tests, 0 benchmarks', 'evil; rm: test x')
    $names = @(Get-PerfyLibtestName -Line $lines)
    Assert-That (($names -join ',') -ceq 'tests::v9_swapped_payload_is_refused,tests::a') ('test names: ' + ($names -join ','))
    Assert-That (@(Get-PerfyLibtestName -Line @()).Count -eq 0) 'no output, no test'
    # N3F-F03 (BC-1190): the staged runner selects the v9_* tests only, by an allow-list of the name's last segment
    # (case-sensitive). The user_* tests are non-elevated by design (M0b5B-F02), the pawnio_* tests start the staged
    # broker on real hardware (N3B-F01), and a name with any other prefix, in any case or under a module named
    # pawnio, is not selected either.
    $names = @('tests::v9_a', 'v9_b', 'tests::pawnio::hw_in_a_module', 'tests::Pawnio_upper', 'tests::PAWNIO_UPPER', 'tests::V9_upper', 'v9_mod::pawnio_x', 'tests::xv9_y', 'tests::hw_starts_the_broker', 'tests::user_x', 'tests::not_user_y', 'tests::pawnio_intel_msr_is_never_loaded_without_its_pin', 'tests::v9_swapped_payload_is_refused')
    $selected = @(Select-PerfyElevatedTestName -Name $names)
    Assert-That (($selected -join ',') -ceq 'tests::v9_a,v9_b,tests::v9_swapped_payload_is_refused') ('elevated tests selected: ' + ($selected -join ','))
    Assert-That (@(Select-PerfyElevatedTestName -Name @('tests::pawnio_only', 'tests::user_only')).Count -eq 0) 'a binary without v9_ tests selects none'
    Assert-That (@(Select-PerfyElevatedTestName -Name @()).Count -eq 0) 'no test, no selection'
    # No switch widens the selection: neither an abbreviation nor a key splatted at run time binds one.
    Assert-That (Test-ErrorMessage { Select-PerfyElevatedTestName -Name @('tests::pawnio_x') -Inc } "'Inc'") 'an abbreviated switch is refused'
    $splat = @{ Name = @('tests::pawnio_x'); ('Include' + 'Pawnio') = $true }
    Assert-That (Test-ErrorMessage { Select-PerfyElevatedTestName @splat } "'IncludePawnio'") 'a splatted switch is refused'

    # N3F-F03: the step's selection, checked on the parsed module instead of its text. Invoke-PerfyElevatedTestStep
    # holds exactly one Select-Perfy*TestName command: Select-PerfyElevatedTestName with -Name as its only parameter
    # and nothing splatted; Select-PerfyElevatedTestName declares -Name only; no other function of the module and no
    # step script passes --exact.
    $tokens = $null
    $parseErrors = $null
    $modulePath = Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($modulePath, [ref]$tokens, [ref]$parseErrors)
    Assert-That (@($parseErrors).Count -eq 0) 'the module parses'
    $functions = @($ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true))
    $step = @($functions | Where-Object { $_.Name -ceq 'Invoke-PerfyElevatedTestStep' })
    Assert-That ($step.Count -eq 1) 'one Invoke-PerfyElevatedTestStep'
    $selections = @($step | ForEach-Object { $_.Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ([string]$n.GetCommandName() -like 'Select-Perfy*TestName') }, $true) })
    Assert-That ($selections.Count -eq 1) ('one selection command in the step: ' + $selections.Count)
    foreach ($call in $selections) {
        Assert-That ($call.GetCommandName() -ceq 'Select-PerfyElevatedTestName') ('the step selects with ' + $call.GetCommandName())
        $bound = @($call.CommandElements | Where-Object { $_ -is [System.Management.Automation.Language.CommandParameterAst] } | ForEach-Object { $_.ParameterName })
        Assert-That (($bound -join ',') -ceq 'Name') ('the selection binds only -Name: ' + ($bound -join ','))
        $splatted = @($call.CommandElements | Where-Object { ($_ -is [System.Management.Automation.Language.VariableExpressionAst]) -and $_.Splatted })
        Assert-That ($splatted.Count -eq 0) 'nothing is splatted into the selection'
    }
    $declared = @($functions | Where-Object { $_.Name -ceq 'Select-PerfyElevatedTestName' } | ForEach-Object { $_.Body.ParamBlock.Parameters } | ForEach-Object { $_.Name.VariablePath.UserPath })
    Assert-That (($declared -join ',') -ceq 'Name') ('Select-PerfyElevatedTestName declares: ' + ($declared -join ','))
    $passesExact = {
        param($n)
        if (($n -is [System.Management.Automation.Language.StringConstantExpressionAst]) -or ($n -is [System.Management.Automation.Language.ExpandableStringExpressionAst])) { return $n.Value.Contains('--exact') }
        return $n.Extent.Text -ceq '--exact'
    }
    $exactIn = @($functions | Where-Object { ($_.Name -cne 'Invoke-PerfyElevatedTestStep') -and (@($_.Body.FindAll($passesExact, $true)).Count -gt 0) } | ForEach-Object { $_.Name })
    Assert-That ($exactIn.Count -eq 0) ('only the elevated-test step passes --exact: ' + ($exactIn -join ', '))
    Assert-That (@($step | ForEach-Object { $_.Body.FindAll($passesExact, $true) }).Count -eq 1) 'the step passes --exact once'
    foreach ($script in @(Get-ChildItem -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'steps') -Filter '*.ps1' -File)) {
        $scriptAst = [System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$tokens, [ref]$parseErrors)
        Assert-That (@($scriptAst.FindAll($passesExact, $true)).Count -eq 0) ($script.Name + ' passes --exact')
    }

    # Processes get exactly the environment given, the working folder and the exit code.
    $env = [ordered]@{ SystemRoot = $env:SystemRoot; PERFY_X = 'value-x' }
    $run = Invoke-PerfyProcess -Exe $cmd -Arguments @('/d', '/c', 'echo %PERFY_X%-%USERNAME%-%CD%& exit 3') -WorkingDirectory $root -Environment $env -TimeoutSeconds 30
    Assert-That ($run.exitCode -eq 3) ('exit code: ' + $run.exitCode)
    Assert-That ($run.stdout.Trim() -ceq ('value-x-%USERNAME%-' + $root)) 'only the given variables reach the process, in the given folder'
    Assert-That (-not $run.timedOut) 'no timeout'
    $slow = Invoke-PerfyProcess -Exe $cmd -Arguments @('/d', '/c', 'for /l %i in (0,0,1) do rem') -WorkingDirectory $root -Environment $env -TimeoutSeconds 1
    Assert-That $slow.timedOut 'a process running past the limit is reported and killed'
    # SG1A-F08: a child the process started is ended with it at the time limit.
    $marker = 'perfymarker' + [guid]::NewGuid().ToString('N').Substring(0, 12)
    $withChild = [ordered]@{ SystemRoot = $env:SystemRoot; PATH = $env:SystemRoot + '\System32' }
    $childLine = 'start /b ' + $cmd + ' /d /c for /l %j in (0,0,1) do rem ' + $marker + '& for /l %i in (0,0,1) do rem'
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $query = "CommandLine LIKE '%" + $marker + "%' AND Name = 'cmd.exe'"
    try {
        $tree = Invoke-PerfyProcess -Exe $cmd -Arguments @('/d', '/c', $childLine) -WorkingDirectory $root -Environment $withChild -TimeoutSeconds 2
        Assert-That $tree.timedOut 'the parent ran past the limit'
        Start-Sleep -Milliseconds 500
        $left = @(Get-CimInstance -ClassName Win32_Process -Filter $query)
        Assert-That ($left.Count -eq 0) ('the child process was ended with its parent: ' + $left.Count + ' left')
    }
    finally {
        foreach ($p in @(Get-CimInstance -ClassName Win32_Process -Filter $query)) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
    }
    Assert-That (Test-ErrorMessage { Invoke-PerfyProcess -Exe $cmd -Arguments @('a"b') -WorkingDirectory $root -Environment $env } 'command-line argument') 'quotes in arguments are refused'

    # BC-62: the elevated tests' environment carries SystemDrive, from which Windows expands the ProgramData
    # known folder; in it, a module call resolves ProgramData (the staged run of 2026-10-04 failed with
    # GetFullPath on an empty default). Without SystemDrive the module fails with a clear message.
    $testEnv = Get-PerfyElevatedTestEnvironment -Staging 'C:\x' -ReaderSid $me -Tmp $root
    Assert-That ((@($testEnv.Keys) -join ',') -ceq 'SystemRoot,SystemDrive,PATH,TEMP,TMP,PERFY_STAGING,PERFY_READER_SID') ('environment keys: ' + (@($testEnv.Keys) -join ','))
    Assert-That ($testEnv.SystemDrive -ceq $env:SystemRoot.Substring(0, 2)) ('SystemDrive: ' + $testEnv.SystemDrive)
    Assert-That ((Get-PerfyKnownFolder -Name ProgramData) -eq $env:ProgramData) 'the ProgramData known folder is the session value'
    Assert-That ((Get-PerfyKnownFolder -Name ProgramFiles) -eq $env:ProgramFiles) 'the ProgramFiles known folder is the session value'
    $fake = Join-Path $root 'PerfyAdmin-20261004T093058Z-0127b927'
    $null = New-Item -ItemType Directory -Path $fake
    $ps = Join-Path ([System.Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $body = "`$ErrorActionPreference = 'Stop'; `$global:PSModuleAutoLoadingPreference = 'None'; foreach (`$m in 'Management', 'Security', 'Utility') { Import-Module (`$PSHOME + '\Modules\Microsoft.PowerShell.' + `$m) }; Import-Module `$env:PERFY_MODULE; try { Assert-PerfyStaging -Staging `$env:PERFY_FAKE -ReaderSid `$env:PERFY_READER_SID; 'OK' } catch { 'ERR ' + `$_.Exception.Message; exit 3 }"
    $encoded = [System.Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($body))
    $callEnv = Get-PerfyElevatedTestEnvironment -Staging $fake -ReaderSid $me -Tmp $root
    $callEnv['PERFY_MODULE'] = Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'
    $callEnv['PERFY_FAKE'] = $fake
    $call = Invoke-PerfyProcess -Exe $ps -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $encoded) -WorkingDirectory $root -Environment $callEnv -TimeoutSeconds 120
    Assert-That (($call.exitCode -eq 3) -and $call.stdout.Contains('not directly under ProgramData')) ('a staging check in the test environment resolves ProgramData: ' + $call.exitCode + ' ' + $call.stdout.Trim())
    $callEnv.Remove('SystemDrive')
    $call = Invoke-PerfyProcess -Exe $ps -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $encoded) -WorkingDirectory $root -Environment $callEnv -TimeoutSeconds 120
    Assert-That (($call.exitCode -eq 3) -and $call.stdout.Contains('known folder ProgramData is not available')) ('without SystemDrive the module says why: ' + $call.exitCode + ' ' + $call.stdout.Trim())

    # The step with -WhatIf runs nothing; without a test binary it stops.
    $staging = Join-Path $root 'PerfyAdmin-20261004T000000Z-0123abcd'
    $payload = Join-Path $staging 'bundle\payload'
    $null = New-Item -ItemType Directory -Path $payload
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -WhatIf } 'no perfy_elevated_tests') 'a bundle without a test binary is refused'
    [System.IO.File]::WriteAllText((Join-Path $payload 'perfy_elevated_tests-0123456789abcdef.exe'), 'not a real executable')
    [System.IO.File]::WriteAllText((Join-Path $payload 'perfy_elevated_tests-0123.exe'), 'not matched')
    $result = Initialize-PerfyResult -Name 'test'
    # N4-DSR-B-01: a file the step does not name is refused, the near-miss test binary name included.
    Assert-That (Test-ErrorMessage { Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -WhatIf } 'a file its step does not name: perfy_elevated_tests-0123.exe') 'an unnamed payload file is refused'
    Assert-That (@($result.steps).Count -eq 0) 'the refusal comes before any step'
    Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -OtherFile @('perfy_elevated_tests-0123.exe') -WhatIf
    $whatIf = @($result.steps | Where-Object { $_.name -eq 'whatif' })
    Assert-That (($whatIf.Count -eq 1) -and ($whatIf[0].detail -ceq 'perfy_elevated_tests-0123456789abcdef.exe')) 'the -WhatIf step lists the exact test binaries only'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $staging 'tmp'))) 'the -WhatIf step creates no folder'
    Assert-That (Test-ErrorMessage { Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid 'S-1-5-18' -ResultFolder $root -WhatIf } 'not a local or domain account SID') 'the reader must be an account SID'

    # N4-DSR-B-01 (BC-1190): before any test is listed, the step refuses a payload that holds the broker or the SDK
    # probe (in any case and folder, named by the step or not), a PawnIO module (a .bin file, a pawnio folder, a file
    # with a pinned module's SHA-256), an MSI package (by name or by its compound-file signature), a file the step
    # does not name (a test binary in a subfolder too), a reparse point; the names the step gives must be in the
    # form STAGE.txt lists. A named file passes in any case.
    $guard = Join-Path $root 'PerfyAdmin-20261101T000000Z-89abcdef'
    $guardPayload = Join-Path $guard 'bundle\payload'
    $testBinary = 'perfy_elevated_tests-0123456789abcdef.exe'
    $fresh = {
        param([string[]]$Files)
        if (Test-Path -LiteralPath $guard) { Remove-Item -LiteralPath $guard -Recurse -Force }
        $null = New-Item -ItemType Directory -Path $guardPayload
        foreach ($f in @($testBinary) + $Files) {
            $path = Join-Path $guardPayload $f
            $null = New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force
            [System.IO.File]::WriteAllText($path, 'payload ' + $f)
        }
    }
    $refusals = @(
        @('perfy-broker.exe', '', 'perfy-broker.exe, which a v9_ test could start as SYSTEM'),
        @('PERFY-BROKER.EXE', 'PERFY-BROKER.EXE', 'which a v9_ test could start as SYSTEM'),
        @('tools/perfy-broker.exe', 'tools/perfy-broker.exe', 'which a v9_ test could start as SYSTEM'),
        @('rm_probe.exe', 'rm_probe.exe', 'rm_probe.exe, which a v9_ test could start as SYSTEM'),
        @('LpcIO.bin', 'LpcIO.bin', 'a PawnIO module: LpcIO.bin'),
        @('IntelMSR.BIN', 'IntelMSR.BIN', 'a PawnIO module: IntelMSR.BIN'),
        @('pawnio/COPYING', 'pawnio/COPYING', 'a PawnIO module folder: pawnio'),
        @('perfy-0.1.0-x64.msi', 'perfy-0.1.0-x64.msi', 'an MSI package: perfy-0.1.0-x64.msi'),
        @('tool.exe', '', 'a file its step does not name: tool.exe'),
        @('notes.txt', '', 'a file its step does not name: notes.txt'),
        @(('sub/' + $testBinary), '', ('a file its step does not name: sub/' + $testBinary))
    )
    foreach ($case in $refusals) {
        & $fresh @($case[0])
        $result = Initialize-PerfyResult -Name 'guard'
        $named = @($case[1] | Where-Object { $_ -ne '' })
        Assert-That (Test-ErrorMessage { Invoke-PerfyElevatedTestStep -Result $result -Staging $guard -ReaderSid $me -ResultFolder $root -OtherFile $named -WhatIf } $case[2]) ('the elevated-test step refuses ' + $case[0])
        Assert-That (@($result.steps).Count -eq 0) ('nothing was listed or run with ' + $case[0])
    }
    # A PawnIO module under another name: the SHA-256 of a pinned module (here a test pin, a seam refused when elevated).
    & $fresh @('data.txt')
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $guardPayload 'data.txt')).Hash
    Assert-That (Test-ErrorMessage { Assert-PerfyElevatedTestPayload -Payload $guardPayload -OtherFile @('data.txt') -PinnedSha256 @($hash) } 'a PawnIO module under another name: data.txt') 'a pinned module under another name is refused'
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyElevatedTestPayload -Payload $guardPayload -OtherFile @('data.txt') -PinnedSha256 @('0' * 64) } 'refuse')) 'the same file with other pins passes'
    # An MSI package under another name: the compound-file signature.
    & $fresh @()
    [System.IO.File]::WriteAllBytes((Join-Path $guardPayload 'data.txt'), [byte[]]@(0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 0))
    Assert-That (Test-ErrorMessage { Assert-PerfyElevatedTestPayload -Payload $guardPayload -OtherFile @('data.txt') } 'an MSI package under another name: data.txt') 'a compound file under another name is refused'
    # A reparse point (a junction to a folder outside the payload) is refused, and its target is not walked.
    & $fresh @()
    $outside = Join-Path $root 'outside'
    $null = New-Item -ItemType Directory -Path $outside -Force
    [System.IO.File]::WriteAllText((Join-Path $outside 'perfy-broker.exe'), 'outside')
    $null = New-Item -ItemType Junction -Path (Join-Path $guardPayload 'link') -Target $outside
    Assert-That (Test-ErrorMessage { Assert-PerfyElevatedTestPayload -Payload $guardPayload -OtherFile @('link') } 'a reparse point: link') 'a junction in the payload is refused'
    [System.IO.Directory]::Delete((Join-Path $guardPayload 'link'))
    # N4-W2P-02 (BC-2711): the staged bootstrap runs a step with the call operator, so the module's functions run with
    # the session's error preference (Continue), not the step's Stop. A payload folder the guard cannot list still
    # stops it with that error: here a subfolder that denies this account listing and holds the broker, checked with
    # -ErrorAction Continue (the guard passed it before, measured by the review in both shells).
    & $fresh @('sub/perfy-broker.exe')
    $unlisted = Join-Path $guardPayload 'sub'
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $null = & $icacls $unlisted /deny ('*' + $me + ':(RD)')
    try {
        $stopped = 'passed'
        try { Assert-PerfyElevatedTestPayload -Payload $guardPayload -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
        Assert-That ($stopped -like 'DirUnauthorizedAccessError,*') ('a payload folder the guard cannot list stops it: ' + $stopped)
    }
    finally { $null = & $icacls $unlisted /remove:d ('*' + $me) }
    # Names the step gives must be STAGE.txt paths; a named file passes in any case; the names are checked first.
    & $fresh @('perfy-probe.exe', 'tools/Data.TXT')
    $result = Initialize-PerfyResult -Name 'guard'
    Invoke-PerfyElevatedTestStep -Result $result -Staging $guard -ReaderSid $me -ResultFolder $root -OtherFile @('PERFY-PROBE.EXE', 'tools/data.txt') -WhatIf
    $whatIf = @($result.steps | Where-Object { $_.name -eq 'whatif' })
    Assert-That (($whatIf.Count -eq 1) -and ($whatIf[0].detail -ceq $testBinary)) 'named payload files pass, and only the test binary is listed'
    foreach ($bad in @('..\x', 'tools\data.txt', '/abs', 'a b.exe', '')) {
        Assert-That (Test-ErrorMessage { Assert-PerfyElevatedTestPayload -Payload $guardPayload -OtherFile @($bad) } 'another form than STAGE.txt') ('the step name ' + $bad + ' is refused')
    }

    # N4-W2P-05 (BC-146): run as a batch part, the elevated-test step stops the batch on an exception, a refused
    # payload included (a payload that holds rm_probe.exe, as m0b5b's does): the next part, which m0b5b uses to start
    # rm_probe as SYSTEM, is skipped and recorded as batch-stopped (it ran before, measured by the review).
    $ran = New-Object System.Collections.ArrayList
    foreach ($case in @(
            @('rm_probe.exe', 'elevated-tests failed: the elevated tests refuse a payload that holds rm_probe.exe'),
            @('', 'elevated-tests failed: the bundle carries no perfy_elevated_tests'))) {
        & $fresh @($case[0] | Where-Object { $_ -ne '' })
        if ($case[0] -eq '') { Remove-Item -LiteralPath (Join-Path $guardPayload $testBinary) }
        $result = Initialize-PerfyResult -Name 'm0b5b-batch'
        Invoke-PerfyBatchPart -Result $result -Part @(
            @{ name = 'elevated-tests'; block = { Invoke-PerfyElevatedTestStep -Result $result -Staging $guard -ReaderSid $me -ResultFolder $root -WhatIf }.GetNewClosure() },
            @{ name = 'rm-probe'; block = { $null = $ran.Add('rm-probe') }.GetNewClosure() }
        )
        $names = @($result.steps | ForEach-Object { $_.name }) -join ','
        Assert-That (($ran.Count -eq 0) -and ($names -ceq 'elevated-tests-exception,batch-stopped') -and ([string]$result['stopBatch']).StartsWith($case[1])) ('an elevated-test exception stops the batch: ' + $names + '; ' + $result['stopBatch'])
    }
}
finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'ElevatedRunner tests passed'
exit 0
