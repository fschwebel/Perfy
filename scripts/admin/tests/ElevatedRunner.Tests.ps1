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
    # M0b5B-F02: the staged runner skips the non-elevated user_* tests.
    $selected = @(Select-PerfyElevatedTestName -Name @('tests::v9_swapped_payload_is_refused', 'tests::user_module_paths', 'user_x', 'tests::not_user_y'))
    Assert-That (($selected -join ',') -ceq 'tests::v9_swapped_payload_is_refused,tests::not_user_y') ('elevated tests selected: ' + ($selected -join ','))
    # N3B-F01: the pawnio_* tests start the staged broker on real hardware; only an explicit -IncludePawnio keeps them.
    $hardware = @('tests::v9_staging_folder_is_admin_only', 'tests::pawnio_intel_msr_is_never_loaded_without_its_pin', 'pawnio_x', 'tests::user_y', 'tests::not_pawnio_z')
    $selected = @(Select-PerfyElevatedTestName -Name $hardware)
    Assert-That (($selected -join ',') -ceq 'tests::v9_staging_folder_is_admin_only,tests::not_pawnio_z') ('pawnio tests are skipped by default: ' + ($selected -join ','))
    $selected = @(Select-PerfyElevatedTestName -Name $hardware -IncludePawnio)
    Assert-That (($selected -join ',') -ceq 'tests::v9_staging_folder_is_admin_only,tests::pawnio_intel_msr_is_never_loaded_without_its_pin,pawnio_x,tests::not_pawnio_z') ('-IncludePawnio keeps them, never user_*: ' + ($selected -join ','))
    Assert-That (@(Select-PerfyElevatedTestName -Name @('tests::pawnio_only')).Count -eq 0) 'a binary with only pawnio tests selects none'
    # The runner step passes no -IncludePawnio: its selection is the default one.
    $runner = (Get-Command -Name Invoke-PerfyElevatedTestStep).Definition
    Assert-That (-not $runner.Contains('IncludePawnio')) 'the elevated-test step never includes the pawnio tests'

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
    Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -WhatIf
    $whatIf = @($result.steps | Where-Object { $_.name -eq 'whatif' })
    Assert-That (($whatIf.Count -eq 1) -and ($whatIf[0].detail -ceq 'perfy_elevated_tests-0123456789abcdef.exe')) 'the -WhatIf step lists the exact test binaries only'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $staging 'tmp'))) 'the -WhatIf step creates no folder'
    Assert-That (Test-ErrorMessage { Invoke-PerfyElevatedTestStep -Result $result -Staging $staging -ReaderSid 'S-1-5-18' -ResultFolder $root -WhatIf } 'not a local or domain account SID') 'the reader must be an account SID'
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
