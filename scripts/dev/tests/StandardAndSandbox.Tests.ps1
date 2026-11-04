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
# The plan JSON follows the -WhatIf lines (which name the ProductCode in braces): it starts at a line start.
function Get-PlanJson([string]$Text) {
    return $Text.Substring([regex]::Match($Text, '(?m)^\{').Index) | ConvertFrom-Json
}

$dev = Split-Path -Parent $PSScriptRoot
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-std-sandbox-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
try {
    $package = Join-Path $work 'perfy-0.1.999-x64.msi'
    $runtime = Join-Path $work 'vc_redist.x64.exe'
    [System.IO.File]::WriteAllText($package, 'placeholder')
    [System.IO.File]::WriteAllText($runtime, 'placeholder')
    $code = '{11111111-2222-4333-8444-555555555555}'
    foreach ($shell in @((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'), [System.Diagnostics.Process]::GetCurrentProcess().Path)) {
        # The standard-user cases: the plan with -WhatIf (every case, each with its log and silent options).
        $out = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package $package -Results (Join-Path $work 'r') -WhatIf 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the standard-user plan ends with 0 in ' + $shell + ': ' + $out)
        $plan = Get-PlanJson $out
        Assert-That ((@($plan.cases).Count -eq 11) -and $plan.whatIf) ('eleven cases are planned in ' + $shell + ': ' + $out)
        Assert-That (@($plan.cases | Where-Object { -not $_.arguments.Contains(' /qn /norestart /l*vx "') }).Count -eq 0) ('every case is silent with a quoted verbose log (N3-F07R-15) in ' + $shell)
        Assert-That (@($plan.cases | Where-Object { $_.name -ceq 'T6-recreated-source' -and $_.arguments.Contains('/fa ' + $code) }).Count -eq 1) ('the re-created-source case (N3-F07R-06) is planned in ' + $shell)
        Assert-That (@($plan.cases | Where-Object { $_.name -ceq 'T7-property-injection' -and $_.arguments.Contains('READER_SID=') -and $_.arguments.Contains('PERFY_RECONFIGURE=1') }).Count -eq 1) ('the injection case passes the restricted properties in ' + $shell)
        Assert-That (-not (Test-Path -LiteralPath (Join-Path $work 'r'))) ('-WhatIf writes no results folder in ' + $shell)
        $one = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package $package -Cases 'T8-uninstall' -WhatIf 2>&1 | Out-String
        Assert-That (@((Get-PlanJson $one).cases).Count -eq 1) ('-Cases selects one case in ' + $shell)
        $none = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'msi-standard-user.ps1') -ProductCode $code -Package (Join-Path $work 'absent.msi') -WhatIf 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $none.Contains('no such package')) ('a missing package exits with 2 in ' + $shell + ': ' + $none)
        # The Sandbox configuration: written from the placeholders, refused over an existing folder.
        $out = Join-Path $work ([System.IO.Path]::GetFileNameWithoutExtension($shell) + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $w = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -Runtime $runtime -Out $out 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 0) ('the Sandbox configuration is written in ' + $shell + ': ' + $w)
        $wsb = [xml][System.IO.File]::ReadAllText((Join-Path $out 'perfy-msi-tests.wsb'))
        Assert-That ($wsb.Configuration.Networking -ceq 'Disable') ('networking is off in ' + $shell)
        $maps = @($wsb.Configuration.MappedFolders.MappedFolder)
        Assert-That (($maps.Count -eq 2) -and ($maps[0].ReadOnly -ceq 'true') -and ($maps[1].ReadOnly -ceq 'false') -and ($maps[0].SandboxFolder -ceq 'C:\PerfyIn')) ('the input folder is read-only and the results writable in ' + $shell)
        Assert-That ($wsb.Configuration.LogonCommand.Command.Contains('C:\PerfyIn\sandbox-cases.ps1 -Package C:\PerfyIn\perfy-0.1.999-x64.msi -Runtime C:\PerfyIn\vc_redist.x64.exe')) ('the logon command runs the cases in ' + $shell)
        foreach ($f in 'perfy-0.1.999-x64.msi', 'vc_redist.x64.exe', 'sandbox-cases.ps1') { Assert-That (Test-Path -LiteralPath (Join-Path $out ('in\' + $f))) ('the input folder holds ' + $f + ' in ' + $shell) }
        $again = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-msi-tests.ps1') -Package $package -Runtime $runtime -Out $out 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $again.Contains('exists already')) ('an existing folder is refused in ' + $shell)
        # The cases inside the Sandbox: -WhatIf lists them and changes nothing.
        $cases = & $shell -NoProfile -NonInteractive -File (Join-Path $dev 'sandbox-cases.ps1') -Package $package -Runtime $runtime -Results (Join-Path $work 'sandbox-results') -WhatIf 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 0) -and $cases.Contains('T10-file-held-no-share-delete (user)') -and $cases.Contains('T13-purge-junction-in-data (admin)')) ('the Sandbox cases are listed in ' + $shell + ': ' + $cases)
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
}
finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'StandardAndSandbox tests passed'
exit 0
