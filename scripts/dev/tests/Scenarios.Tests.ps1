# Non-elevated behaviour tests for scripts\dev\scenarios.ps1 (M10 scenario runner). Run by `cargo xtask check` in
# Windows PowerShell 5.1 and PowerShell 7. The script runs in a child process of the same shell, on a temporary
# output folder: with -WhatIf (no mark, no workload, no wait, no export) for every scenario, and with -Unattended
# against a fake perfy.cmd that records its arguments (three short user-workload windows, one after a start delay,
# a 64 MiB S6 write to a temporary folder, a refused mark). Nothing reaches the installed service.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$inv = [System.Globalization.CultureInfo]::InvariantCulture
$dev = Split-Path -Parent $PSScriptRoot
$script = Join-Path $dev 'scenarios.ps1'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-scenarios-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $tmp

# A fake perfy.exe: records every call, answers marks, and writes the CSV header for an export.
$fake = Join-Path $tmp 'perfy.cmd'
$calls = Join-Path $tmp 'perfy-calls.log'
[System.IO.File]::WriteAllText($fake, (@(
            '@echo off',
            'echo %*>> "%~dp0perfy-calls.log"',
            'if "%1"=="export" goto export',
            'echo perfy mark: %2 stored',
            'exit /b 0',
            ':export',
            'echo utc,metric,entity,source,unit,value,text> %7',
            'exit /b 0'
        ) -join "`r`n"))
$refusing = Join-Path $tmp 'perfy-refusing.cmd'
[System.IO.File]::WriteAllText($refusing, (@('@echo off', 'echo perfy mark: the collector cannot be reached', 'exit /b 1') -join "`r`n"))

# Runs scenarios.ps1 in a child process of this shell; returns @{ code; result; output } (result: the parsed JSON
# of the run, from the single JSON file in its own output folder).
function Invoke-ScenarioScript([string[]]$Arguments) {
    $out = Join-Path $tmp ('out-' + [guid]::NewGuid().ToString('N'))
    $all = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $script) + $Arguments + @('-OutDir', $out)
    $text = & $shell @all
    $code = $LASTEXITCODE
    $parsed = $null
    if (Test-Path -LiteralPath $out) {
        $json = @(Get-ChildItem -LiteralPath $out -Filter '*.json')
        if ($json.Count -eq 1) { $parsed = [System.IO.File]::ReadAllText($json[0].FullName) | ConvertFrom-Json }
    }
    return @{ code = $code; result = $parsed; output = ($text -join "`n"); out = $out }
}

function Get-Step($Result, [string]$Name) {
    # The comma keeps a one-element array an array (Windows PowerShell 5.1 has no Count on a single object).
    return , @($Result.steps | Where-Object { $_.name -eq $Name })
}

# PowerShell 7's ConvertFrom-Json turns ISO 8601 strings into DateTime values; 5.1 keeps the string.
function ConvertTo-UtcText($Value) {
    if ($Value -is [DateTime]) { return $Value.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) }
    return [string]$Value
}

function Get-Expected($Result, [string]$Label) {
    return , @($Result.expected | Where-Object { @($_.labels) -contains $Label })
}

try {
    # -List names the nine scenarios.
    $list = Invoke-ScenarioScript @('-List')
    Assert-That ($list.code -eq 0) ('-List exits 0, not ' + $list.code)
    foreach ($id in @('S1', 'S2', 'S3a', 'S3b', 'S4', 'S4c', 'S5', 'S6', 'S7')) {
        Assert-That ($list.output -match ('(?m)^' + $id + ' ')) ('-List names ' + $id)
    }
    Assert-That ($list.output -match '(?m)^S3a .*; start delay 45 s\)') '-List names the S3a start delay'

    # -WhatIf: the plan of every scenario, with its label and expectations, and nothing done.
    $plans = @{}
    foreach ($id in @('S1', 'S2', 'S3a', 'S3b', 'S4', 'S4c', 'S5', 'S6', 'S7')) {
        $extra = @()
        if ($id -eq 'S6') { $extra = @('-CapGb', '1', '-TargetDir', (Join-Path $tmp 'never-written'), '-AssumeMediaType', 'HDD') }
        $r = Invoke-ScenarioScript (@('-Scenario', $id, '-Run', 'B', '-Perfy', $fake, '-ExportPerfy', $fake, '-WhatIf') + $extra)
        Assert-That ($r.code -eq 0) ($id + ' -WhatIf exits 0, not ' + $r.code + ': ' + $r.output)
        if ($null -eq $r.result) { $null = $failures.Add($id + ' -WhatIf wrote no result JSON'); continue }
        $plans[$id] = $r.result
        Assert-That ($r.result.whatIf -eq $true) ($id + ': the result records -WhatIf')
        Assert-That ($r.result.scenario -eq $id -and $r.result.run -eq 'B') ($id + ': scenario and run recorded')
        Assert-That ($r.result.label -cmatch ('^M10 ' + $id + ' B [0-9]{8}T[0-9]{6}$')) ($id + ': label ' + $r.result.label)
        Assert-That ($r.result.label.Length -le 64) ($id + ': the label fits a mark (64 characters)')
        Assert-That (@($r.result.preconditions).Count -ge 2) ($id + ': preconditions are listed')
        Assert-That ($null -eq $r.result.startUtc -and $null -eq $r.result.csv) ($id + ': no window and no export under -WhatIf')
        Assert-That (@(Get-ChildItem -LiteralPath $r.out -Filter '*.csv').Count -eq 0) ($id + ': no CSV under -WhatIf')
    }
    Assert-That (-not (Test-Path -LiteralPath $calls)) 'perfy is never called under -WhatIf'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $tmp 'never-written'))) 'S6 writes nothing under -WhatIf'

    # M10A-F05: in an attended run, S3a and S3b start their window 45 s after Enter, the others at once.
    foreach ($id in $plans.Keys) {
        $want = 0
        if (@('S3a', 'S3b') -contains $id) { $want = 45 }
        Assert-That ($plans[$id].startDelay -eq $want) ($id + ': start delay ' + $plans[$id].startDelay + ', not ' + $want)
    }
    foreach ($id in @('S3a', 'S3b')) {
        if (-not $plans.Contains($id)) { continue }
        $plan = [string]((Get-Step $plans[$id] 'plan')[0].detail)
        Assert-That ($plan.EndsWith('window: 180 s after a 45 s start delay')) ($id + ': the plan names the delay: ' + $plan)
        $pre = (@($plans[$id].preconditions) -join ' ')
        Assert-That ($pre.Contains('Press Enter here first') -and $pre.Contains('the window starts 45 s after Enter') -and $pre.Contains('and lasts 3 minutes.')) ($id + ': the preconditions name the delay and the length: ' + $pre)
    }

    # N4-TLS-10: the preconditions state the values of the run, with no token left.
    foreach ($id in $plans.Keys) {
        $pre = (@($plans[$id].preconditions) -join ' ')
        Assert-That (-not ($pre.Contains('{') -or $pre.Contains('}'))) ($id + ': no token is left in the preconditions: ' + $pre)
    }
    if ($plans.Contains('S1')) {
        Assert-That ((@($plans['S1'].preconditions) -join ' ').Contains('no mouse or keyboard input for 11 minutes.')) 'S1: the time away is the window and the warm-up'
    }
    if ($plans.Contains('S4')) {
        Assert-That ((@($plans['S4'].preconditions) -join ' ').Contains('(the window lasts 2 minutes).')) 'S4: the window length'
    }
    $r = Invoke-ScenarioScript @('-Scenario', 'S3a', '-Perfy', $fake, '-ExportPerfy', $fake, '-StartDelay', '0', '-Seconds', '90', '-WhatIf')
    $pre = ''
    if ($null -ne $r.result) { $pre = (@($r.result.preconditions) -join ' ') }
    Assert-That ($pre.Contains('press Enter here as soon as it runs: the window starts at Enter and lasts 90 s.') -and -not $pre.Contains('45 s')) ('S3a -StartDelay 0 -Seconds 90: the preconditions say to press Enter once the scene runs: ' + $pre)
    Assert-That ($pre.Contains('a scene that loops for at least 90 s.')) ('S3a -Seconds 90: the scene length: ' + $pre)
    Assert-That ($r.output.Contains('press Enter here as soon as it runs')) ('S3a -StartDelay 0: the printed preconditions follow the delay: ' + $r.output)
    $r = Invoke-ScenarioScript @('-Scenario', 'S3b', '-Perfy', $fake, '-ExportPerfy', $fake, '-StartDelay', '20', '-WhatIf')
    $pre = ''
    if ($null -ne $r.result) { $pre = (@($r.result.preconditions) -join ' ') }
    Assert-That ($pre.Contains('the window starts 20 s after Enter (-StartDelay changes it) and lasts 3 minutes.')) ('S3b -StartDelay 20: the preconditions name 20 s: ' + $pre)
    $r = Invoke-ScenarioScript @('-Scenario', 'S7', '-Perfy', $fake, '-ExportPerfy', $fake, '-Seconds', '45', '-WhatIf')
    $pre = ''
    if ($null -ne $r.result) { $pre = (@($r.result.preconditions) -join ' ') }
    Assert-That ($pre.Contains('(the window lasts 45 s)')) ('S7 -Seconds 45: the preconditions name 45 s: ' + $pre)

    # The expectations of docs/dev/testing.md section 12.
    if ($plans.Contains('S1')) {
        $e = Get-Expected $plans['S1'] 'IDLE'
        Assert-That ($e.Count -eq 1 -and $e[0].kind -eq 'state' -and $e[0].min -eq 0.9 -and $e[0].of -eq 'all') 'S1: IDLE in >= 90 % of seconds'
    }
    if ($plans.Contains('S2')) {
        $e = Get-Expected $plans['S2'] 'CPU_ALL'
        Assert-That ($e.Count -eq 1 -and $e[0].min -eq 0.6 -and $e[0].of -eq 'active') 'S2: CPU_ALL dominant in >= 60 % of active seconds'
        $e = Get-Expected $plans['S2'] 'DISK'
        Assert-That ($e.Count -eq 1 -and $e[0].max -eq 0.05 -and (@($e[0].labels) -join ',') -eq 'GPU,VRAM,NET,DISK') 'S2: GPU, VRAM, NET or DISK dominant in <= 5 %'
        $command = [string]$plans['S2'].workload.command
        Assert-That ($command.StartsWith('cargo build --release -j32 --offline --locked --target-dir "')) ('S2: the build command: ' + $command)
        Assert-That ($command.Contains('S2-build-B-')) 'S2: a new target folder per run'
    }
    if ($plans.Contains('S3a')) {
        $e = Get-Expected $plans['S3a'] 'GPU'
        Assert-That ($e.Count -eq 1 -and $e[0].kind -eq 'dominant' -and $e[0].min -eq 0.7) 'S3a: GPU dominant in >= 70 %'
    }
    if ($plans.Contains('S3b')) {
        $e = Get-Expected $plans['S3b'] 'CAPPED'
        Assert-That ($e.Count -eq 1 -and $e[0].kind -eq 'state' -and $e[0].min -eq 0.7) 'S3b: CAPPED in >= 70 %'
    }
    if ($plans.Contains('S4')) {
        $e = Get-Expected $plans['S4'] 'VRAM'
        Assert-That ($e.Count -eq 1 -and $e[0].min -eq 0.5) 'S4: VRAM dominant in >= 50 %'
    }
    if ($plans.Contains('S4c')) {
        $e = Get-Expected $plans['S4c'] 'VRAM'
        Assert-That ($e.Count -eq 1 -and $e[0].max -eq 0) 'S4c: never VRAM'
    }
    if ($plans.Contains('S6')) {
        Assert-That (([string]$plans['S6'].workload.command).Contains('up to 1 GB')) 'S6: the cap is in the plan'
    }
    if ($plans.Contains('S7')) {
        $e = Get-Expected $plans['S7'] 'ppt_limit'
        Assert-That ($e.Count -eq 1 -and $e[0].kind -eq 'tag' -and (@($e[0].labels) -contains 'probable_power_limit')) 'S7: a power-limit tag'
    }

    # DEC-108: S5 and S7 name stress modes without file writes; S6 states the HDD requirement.
    if ($plans.Contains('S5')) {
        $pre = (@($plans['S5'].preconditions) -join ' ')
        Assert-That ($pre.Contains('--vm-keep') -and $pre.Contains('writes no file') -and $pre.Contains('no --hdd')) ('S5: a memory-only stress mode: ' + $pre)
        Assert-That ($pre.Contains('page file')) 'S5: the page-file limit is stated'
    }
    if ($plans.Contains('S7')) {
        $pre = (@($plans['S7'].preconditions) -join ' ')
        Assert-That ($pre.Contains('writes no file') -and $pre.Contains('not GIMPS work')) ('S7: an in-memory stress mode: ' + $pre)
    }
    if ($plans.Contains('S6')) {
        Assert-That ((@($plans['S6'].preconditions) -join ' ').Contains('(HDD)')) 'S6: the HDD requirement is a precondition'
        Assert-That ($plans['S6'].targetMedia.lookup -like 'assumed*') 'S6: an assumed media type is recorded as such'
        Assert-That ((Get-Step $plans['S6'] 'target disk')[0].ok -eq $true) 'S6: an HDD target passes'
    }

    # The S6 decision on fixed disks (ScenarioDisk.psm1): only HDDs pass.
    Import-Module (Join-Path $dev 'ScenarioDisk.psm1') -Force
    $diskCases = @(
        @(@('HDD'), $true),
        @(@('HDD', 'HDD'), $true),
        @(@('SSD'), $false),
        @(@('SCM'), $false),
        @(@('Unspecified'), $false),
        @(@('HDD', 'SSD'), $false),
        @(@(), $false)
    )
    foreach ($case in $diskCases) {
        $kinds = @($case[0])
        $disks = @(for ($i = 0; $i -lt $kinds.Count; $i++) { [pscustomobject]@{ Disk = $i + 3; MediaType = $kinds[$i] } })
        $verdict = Test-HddTarget -Disk $disks
        $name = 'disks [' + ($kinds -join ', ') + ']'
        Assert-That ($verdict.Ok -eq $case[1]) ($name + ': ok is ' + $case[1] + ', not ' + $verdict.Ok)
        Assert-That (-not [string]::IsNullOrEmpty($verdict.Detail)) ($name + ': a detail')
        if (-not $case[1] -and $kinds.Count -gt 0) {
            $refused = @($kinds | Where-Object { $_ -ne 'HDD' })[0]
            Assert-That ($verdict.Detail.Contains('never to ' + $refused) -and $verdict.Detail.Contains('disk 3 ')) ($name + ': the refusal names the disk and its media type: ' + $verdict.Detail)
        }
    }

    # The real lookup, read-only and non-elevated: the system volume and a folder that does not exist on it map
    # to the same physical disks, each with a media type.
    $system = Join-Path $env:SystemDrive '\'
    $real = @(Get-TargetDisk -Path $system)
    Assert-That ($real.Count -ge 1) ('the system volume has a physical disk: ' + $real.Count)
    foreach ($d in $real) {
        Assert-That (@('HDD', 'SSD', 'SCM', 'Unspecified') -contains [string]$d.MediaType) ('disk ' + $d.Disk + ': media type ' + $d.MediaType)
    }
    $absent = @(Get-TargetDisk -Path (Join-Path $tmp 'no\such\folder'))
    $tmpVolume = @(Get-TargetDisk -Path $tmp)
    Assert-That ((@($absent | ForEach-Object { $_.Disk }) -join ',') -eq (@($tmpVolume | ForEach-Object { $_.Disk }) -join ',')) 'a missing folder maps to the disks of its nearest existing parent'

    # The runner refuses an S6 target that is not on an HDD, before any mark or write (also under -WhatIf).
    foreach ($media in @('SSD', 'SCM', 'Unspecified', 'HDD,SSD')) {
        $target = Join-Path $tmp ('refused-' + [guid]::NewGuid().ToString('N'))
        $r = Invoke-ScenarioScript @('-Scenario', 'S6', '-Perfy', $fake, '-ExportPerfy', $fake, '-CapGb', '0.0625', '-TargetDir', $target, '-Unattended', '-AssumeMediaType', $media)
        $name = 'S6 on ' + $media
        Assert-That ($r.code -eq 2) ($name + ' exits 2, not ' + $r.code + ': ' + $r.output)
        Assert-That ($null -ne $r.result -and (Get-Step $r.result 'target disk')[0].ok -eq $false) ($name + ': the target disk step fails')
        Assert-That (-not (Test-Path -LiteralPath $target)) ($name + ': nothing is written')
    }
    Assert-That (-not (Test-Path -LiteralPath $calls)) 'perfy is never called for a refused S6 target'

    # Preconditions: S6 needs the approved cap and a new folder.
    $r = Invoke-ScenarioScript @('-Scenario', 'S6', '-Perfy', $fake, '-WhatIf')
    Assert-That ($r.code -eq 2) ('S6 without -CapGb exits 2, not ' + $r.code)
    Assert-That ($null -ne $r.result -and (Get-Step $r.result 'write cap')[0].ok -eq $false) 'the write cap step fails'
    $existing = Join-Path $tmp 'existing'
    $null = New-Item -ItemType Directory -Path $existing
    $r = Invoke-ScenarioScript @('-Scenario', 'S6', '-Perfy', $fake, '-CapGb', '1', '-TargetDir', $existing, '-WhatIf')
    Assert-That ($r.code -eq 2) ('S6 into an existing folder exits 2, not ' + $r.code)
    $r = Invoke-ScenarioScript @('-Scenario', 'S1', '-Perfy', (Join-Path $tmp 'missing.exe'), '-Unattended')
    Assert-That ($r.code -eq 2) ('a missing perfy.exe exits 2, not ' + $r.code)

    # -StartDelay 0 turns the S3a delay off; a delay for S1 or S2, whose window the script starts itself, is refused
    # before any mark; 601 s is out of range and the script does not run.
    $r = Invoke-ScenarioScript @('-Scenario', 'S3a', '-Perfy', $fake, '-ExportPerfy', $fake, '-StartDelay', '0', '-WhatIf')
    Assert-That ($r.code -eq 0) ('S3a -StartDelay 0 -WhatIf exits 0, not ' + $r.code + ': ' + $r.output)
    if ($null -ne $r.result) {
        Assert-That ($r.result.startDelay -eq 0) ('S3a -StartDelay 0 records no delay: ' + $r.result.startDelay)
        Assert-That (-not ([string]((Get-Step $r.result 'plan')[0].detail)).Contains('start delay')) 'S3a -StartDelay 0: the plan names no delay'
    }
    foreach ($id in @('S1', 'S2')) {
        $r = Invoke-ScenarioScript @('-Scenario', $id, '-Perfy', $fake, '-ExportPerfy', $fake, '-StartDelay', '5', '-WhatIf')
        Assert-That ($r.code -eq 2) ($id + ' -StartDelay 5 exits 2, not ' + $r.code + ': ' + $r.output)
        Assert-That ($null -ne $r.result -and (Get-Step $r.result 'start delay')[0].ok -eq $false) ($id + ': the start delay step fails')
        Assert-That ($null -ne $r.result -and (Get-Step $r.result 'plan').Count -eq 0) ($id + ': no plan after a refused start delay')
    }
    $r = Invoke-ScenarioScript @('-Scenario', 'S3a', '-Perfy', $fake, '-ExportPerfy', $fake, '-StartDelay', '601', '-WhatIf')
    Assert-That ($r.code -ne 0) '-StartDelay 601 fails'
    Assert-That ($null -eq $r.result) '-StartDelay 601 writes no result'
    Assert-That (-not (Test-Path -LiteralPath $calls)) 'perfy is never called for a refused start delay'

    # A user-workload window: start mark, wait, stop mark, export of the whole seconds of the window.
    $r = Invoke-ScenarioScript @('-Scenario', 'S3a', '-Run', 'A', '-Perfy', $fake, '-ExportPerfy', $fake, '-Seconds', '2', '-Unattended')
    Assert-That ($r.code -eq 0) ('S3a -Unattended exits 0, not ' + $r.code + ': ' + $r.output)
    if ($null -ne $r.result) {
        $res = $r.result
        $lines = @(Get-Content -LiteralPath $calls)
        Assert-That ($lines.Count -eq 3) ('three calls: ' + ($lines -join ' | '))
        if ($lines.Count -eq 3) {
            Assert-That ($lines[0] -eq ('mark start "' + $res.label + '"')) ('first the start mark: ' + $lines[0])
            Assert-That ($lines[1] -eq ('mark stop "' + $res.label + '"')) ('then the stop mark: ' + $lines[1])
            $from = ConvertTo-UtcText $res.startUtc
            $to = ConvertTo-UtcText $res.endUtc
            Assert-That ($lines[2] -eq ('export --from ' + $from + ' --to ' + $to + ' --out ' + $res.csv)) ('then the export of the window: ' + $lines[2])
        }
        Assert-That ((ConvertTo-UtcText $res.startUtc) -match '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$') 'the window starts on a whole second, UTC'
        Assert-That ($res.seconds -ge 2 -and $res.seconds -le 6) ('the window covers the 2 s wait: ' + $res.seconds)
        Assert-That ($null -ne $res.csv -and (Test-Path -LiteralPath ([string]$res.csv))) 'the CSV is written next to the JSON'
        Assert-That (@($res.steps | Where-Object { -not $_.ok }).Count -eq 0) 'every step succeeded'
        Assert-That ((Get-Step $res 'window')[0].ok -eq $true) 'the window step is recorded'
        Assert-That ($res.startDelay -eq 0) ('-Unattended skips the S3a start delay: ' + $res.startDelay)
    }
    Remove-Item -LiteralPath $calls

    # A delayed window (N4-TLS-06): the delay comes before the start mark and not inside the window. The start mark
    # comes at least 4 s after the script's own start, the whole second in its label, whatever the load. The window
    # holds the 1 s wait and no delay: with the 4 s delay inside it, it would last at least 6 s (1 s, 4 s and the
    # rounding to whole seconds), so 5 s leaves the stop mark 3 s under load. The time left is printed, and the
    # calls are the same three.
    $r = Invoke-ScenarioScript @('-Scenario', 'S3b', '-Run', 'A', '-Perfy', $fake, '-ExportPerfy', $fake, '-Seconds', '1', '-StartDelay', '4', '-Unattended')
    Assert-That ($r.code -eq 0) ('S3b -StartDelay 4 exits 0, not ' + $r.code + ': ' + $r.output)
    if ($null -ne $r.result) {
        Assert-That ($r.result.startDelay -eq 4) ('the result records the 4 s delay: ' + $r.result.startDelay)
        $scriptStart = [DateTime]::ParseExact(([string]$r.result.label).Split(' ')[-1], 'yyyyMMddTHHmmss', $inv, [System.Globalization.DateTimeStyles]'AssumeUniversal, AdjustToUniversal')
        $earliestText = $scriptStart.AddSeconds(4).ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        $startText = ConvertTo-UtcText $r.result.startUtc
        Assert-That ([string]::CompareOrdinal($startText, $earliestText) -ge 0) ('the window starts 4 s after the script at the earliest: ' + $startText + ', not before ' + $earliestText)
        Assert-That ($r.result.seconds -ge 1 -and $r.result.seconds -le 5) ('the window holds the 1 s wait and no start delay: ' + $r.result.seconds + ' s')
        Assert-That ($r.output.Contains('the window starts in 4 s')) ('the time left is printed: ' + $r.output)
        $lines = @(Get-Content -LiteralPath $calls)
        Assert-That ($lines.Count -eq 3 -and $lines[0].StartsWith('mark start ') -and $lines[1].StartsWith('mark stop ') -and $lines[2].StartsWith('export ')) ('the delayed window is marked and exported: ' + ($lines -join ' | '))
    }
    if (Test-Path -LiteralPath $calls) { Remove-Item -LiteralPath $calls }

    # S6: the script writes up to the cap into a new folder, then deletes it.
    $s6 = Join-Path $tmp 's6-target'
    $r = Invoke-ScenarioScript @('-Scenario', 'S6', '-Perfy', $fake, '-ExportPerfy', $fake, '-CapGb', '0.0625', '-TargetDir', $s6, '-Unattended', '-AssumeMediaType', 'HDD')
    Assert-That ($r.code -eq 0) ('S6 -Unattended exits 0, not ' + $r.code + ': ' + $r.output)
    if ($null -ne $r.result) {
        Assert-That ($r.result.workload.detail.bytes -eq 67108864) ('64 MiB written: ' + $r.result.workload.detail.bytes)
        Assert-That ($r.result.workload.detail.reason -eq 'cap reached') ('stopped at the cap: ' + $r.result.workload.detail.reason)
        Assert-That ($r.result.workload.detail.deleted -eq $true) 'the folder is reported deleted'
    }
    Assert-That (-not (Test-Path -LiteralPath $s6)) 'the S6 folder is deleted'
    $lines = @(Get-Content -LiteralPath $calls)
    Assert-That ($lines.Count -eq 3 -and $lines[0].StartsWith('mark start ') -and $lines[1].StartsWith('mark stop ')) ('S6 marks the write: ' + ($lines -join ' | '))

    # A refused start mark stops the run before any workload or export.
    $r = Invoke-ScenarioScript @('-Scenario', 'S4', '-Perfy', $refusing, '-ExportPerfy', $refusing, '-Seconds', '30', '-Unattended')
    Assert-That ($r.code -eq 1) ('a refused mark exits 1, not ' + $r.code)
    if ($null -ne $r.result) {
        Assert-That ((Get-Step $r.result 'mark start')[0].ok -eq $false) 'the start mark step fails'
        Assert-That ((Get-Step $r.result 'window').Count -eq 0) 'no window after a refused mark'
        Assert-That ((Get-Step $r.result 'export').Count -eq 0) 'no export after a refused mark'
    }
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'Scenarios tests passed'
exit 0
