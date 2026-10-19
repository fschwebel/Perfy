# Non-elevated behaviour tests for scripts\dev\soak-monitor.ps1 (M10 soak). Run by `cargo xtask check` in Windows
# PowerShell 5.1 and PowerShell 7. The monitor samples only processes this test starts (-ParentProcessId: hidden
# shells that sleep), so the installed service is never involved: the samples, a process that ends ('gone') and one
# that appears ('start'), -WhatIf writing nothing, and the summary of a synthetic three-day CSV (a leak, a restart,
# flat handles, the CPU budget).
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$inv = [System.Globalization.CultureInfo]::InvariantCulture
$dev = Split-Path -Parent $PSScriptRoot
$script = Join-Path $dev 'soak-monitor.ps1'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$shellName = [System.IO.Path]::GetFileNameWithoutExtension($shell)
$pattern = '^' + [regex]::Escape($shellName) + '(#[0-9]+)?$'
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-soak-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $tmp
$children = New-Object System.Collections.ArrayList

function Invoke-SleeperProcess {
    $p = Start-Process -FilePath $shell -ArgumentList @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 120') -WindowStyle Hidden -PassThru
    $null = $children.Add($p)
    return $p
}

function Read-Csv([string]$Path) {
    $lines = @(Get-Content -LiteralPath $Path)
    $rows = @()
    foreach ($l in $lines[1..($lines.Count - 1)]) {
        if ($l -eq '' -or $null -eq $l) { continue }
        $f = $l.Split(',')
        $rows += , ([ordered]@{ utc = $f[0]; name = $f[1]; pid = [int]$f[2]; created = $f[3]; session = $f[4]; cpu = $f[5]; private = $f[6]; handles = $f[8]; event = $f[10] })
    }
    return , $rows
}

try {
    # Samples of one sleeping child: header, a 'first' row without CPU, then rows with CPU in invariant notation.
    $a = Invoke-SleeperProcess
    Start-Sleep -Milliseconds 500
    $csv = Join-Path $tmp 'one.csv'
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -OutCsv $csv -IntervalSeconds 1 -Samples 3 -NamePattern $pattern -ParentProcessId $PID
    Assert-That ($LASTEXITCODE -eq 0) ('sampling exits 0, not ' + $LASTEXITCODE)
    $lines = @(Get-Content -LiteralPath $csv)
    Assert-That ($lines[0] -eq 'utc,name,pid,created_utc,session,cpu_ms_per_s,private_mb,working_set_mb,handles,threads,event') ('the header: ' + $lines[0])
    $rows = Read-Csv $csv
    $mine = @($rows | Where-Object { $_.pid -eq $a.Id })
    Assert-That ($mine.Count -eq 3) ('three samples of the child: ' + $mine.Count + ' of ' + $rows.Count)
    Assert-That (@($rows | Where-Object { $_.pid -ne $a.Id }).Count -eq 0) 'only the child is sampled (never the monitor itself)'
    if ($mine.Count -eq 3) {
        Assert-That ($mine[0].event -eq 'first' -and $mine[0].cpu -eq '') 'the first sample has no CPU yet'
        Assert-That ($mine[1].event -eq '' -and $mine[1].cpu -match '^[0-9]+\.[0-9]{3}$') ('CPU in ms/s with a point: ' + $mine[1].cpu)
        Assert-That ([double]::Parse($mine[1].private, $inv) -gt 1) ('private MB: ' + $mine[1].private)
        Assert-That ($mine[1].session -eq [string]$a.SessionId) ('the session: ' + $mine[1].session)
        Assert-That ($mine[0].name -eq $shellName) ('the name without its instance suffix: ' + $mine[0].name)
        $created = [DateTime]::ParseExact($mine[0].created, 'yyyy-MM-ddTHH:mm:ssZ', $inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal)
        Assert-That ([Math]::Abs(($created - $a.StartTime.ToUniversalTime()).TotalSeconds) -lt 2) ('the creation time: ' + $mine[0].created)
        Assert-That ($mine[0].utc -match '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$') 'UTC times'
    }

    # A child that ends and another that starts: 'gone' then 'start'. The monitor runs in the background; the
    # switch happens once two samples are written, so load cannot reorder it.
    $csv2 = Join-Path $tmp 'restart.csv'
    $monitor = Start-Process -FilePath $shell -ArgumentList @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', ('"' + $script + '"'), '-OutCsv', ('"' + $csv2 + '"'), '-IntervalSeconds', '1', '-Samples', '8', '-NamePattern', ('"' + $pattern + '"'), '-ParentProcessId', [string]$PID) -WindowStyle Hidden -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ((Test-Path -LiteralPath $csv2) -and @(Get-Content -LiteralPath $csv2).Count -ge 3) { break }
        Start-Sleep -Milliseconds 200
    }
    Stop-Process -Id $a.Id -Force
    $b = Invoke-SleeperProcess
    if (-not $monitor.WaitForExit(60000)) { Stop-Process -Id $monitor.Id -Force; $null = $failures.Add('the background monitor did not finish') }
    $rows = Read-Csv $csv2
    Assert-That (@($rows | Where-Object { $_.pid -eq $a.Id -and $_.event -eq 'gone' }).Count -eq 1) 'the ended child is reported gone once'
    Assert-That (@($rows | Where-Object { $_.pid -eq $b.Id -and $_.event -eq 'start' }).Count -eq 1) 'the new child is reported as a start'
    Assert-That (@($rows | Where-Object { $_.pid -eq $b.Id }).Count -ge 2) 'the new child is sampled from then on'

    # -WhatIf: one sample printed, nothing written.
    $csv3 = Join-Path $tmp 'never.csv'
    $out = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -OutCsv $csv3 -NamePattern $pattern -ParentProcessId $PID -WhatIf
    Assert-That ($LASTEXITCODE -eq 0) ('-WhatIf exits 0, not ' + $LASTEXITCODE)
    Assert-That (-not (Test-Path -LiteralPath $csv3)) '-WhatIf writes no file'
    Assert-That (($out -join "`n").Contains('utc,name,pid')) '-WhatIf prints the sample'

    # Summary of a synthetic run: 72 h of one sample per 10 min. The collector leaks 12 MB/day after the warm-up;
    # the broker is flat and restarts once; the agent is flat. CPU together: 9 ms/s.
    $synthetic = Join-Path $tmp 'synthetic.csv'
    $sb = New-Object System.Text.StringBuilder
    $null = $sb.AppendLine('utc,name,pid,created_utc,session,cpu_ms_per_s,private_mb,working_set_mb,handles,threads,event')
    $t0 = [DateTime]::new(2026, 10, 6, 0, 0, 0, [DateTimeKind]::Utc)
    for ($i = 0; $i -le 432; $i++) {
        $t = $t0.AddMinutes(10 * $i)
        $u = $t.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        $days = ($t - $t0).TotalDays
        $first = ''; if ($i -eq 0) { $first = 'first' }
        $cpu = ''; if ($i -gt 0) { $cpu = '6.000' }
        $private = (20 + 12 * $days).ToString('0.000', $inv)
        $null = $sb.AppendLine(($u, 'perfy-collector', '100', '2026-10-05T23:00:00Z', '0', $cpu, $private, '40.000', '300', '20', $first) -join ',')
        $brokerPid = '200'; $brokerCreated = '2026-10-05T23:00:00Z'; $rowEvent = $first
        if ($i -ge 300) { $brokerPid = '201'; $brokerCreated = '2026-10-08T02:00:00Z' }
        if ($i -eq 300) { $rowEvent = 'start'; $null = $sb.AppendLine(($u, 'perfy-broker', '200', '2026-10-05T23:00:00Z', '', '', '', '', '', '', 'gone') -join ',') }
        $bcpu = ''; if ($i -gt 0 -and $i -ne 300) { $bcpu = '1.000' }
        $null = $sb.AppendLine(($u, 'perfy-broker', $brokerPid, $brokerCreated, '0', $bcpu, '3.000', '8.000', '90', '6', $rowEvent) -join ',')
        $null = $sb.AppendLine(($u, 'perfy-agent', '300', '2026-10-05T23:00:00Z', '1', ($(if ($i -gt 0) { '2.000' } else { '' })), '9.000', '20.000', '400', '10', $first) -join ',')
        # A game on day 3: PresentMon runs for an hour (its start and end are no restart).
        if ($i -ge 350 -and $i -lt 356) {
            $pmEvent = ''; if ($i -eq 350) { $pmEvent = 'start' }
            $null = $sb.AppendLine(($u, 'PresentMon-2.5.1-x64', '400', '2026-10-08T10:20:00Z', '0', '', '6.000', '15.000', '120', '5', $pmEvent) -join ',')
        }
        if ($i -eq 356) { $null = $sb.AppendLine(($u, 'PresentMon-2.5.1-x64', '400', '2026-10-08T10:20:00Z', '', '', '', '', '', '', 'gone') -join ',') }
    }
    [System.IO.File]::WriteAllText($synthetic, $sb.ToString())
    $out = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Summarize $synthetic
    Assert-That ($LASTEXITCODE -eq 1) ('a leak and a restart fail the summary: exit ' + $LASTEXITCODE)
    $summary = [System.IO.File]::ReadAllText($synthetic + '.summary.json') | ConvertFrom-Json
    Assert-That ($summary.hours -eq 72) ('72 h: ' + $summary.hours)
    $collector = @($summary.components | Where-Object { $_.name -eq 'perfy-collector' })[0]
    Assert-That ([Math]::Abs($collector.privateMbPerDay - 12) -lt 0.01) ('the leak is 12 MB/day: ' + $collector.privateMbPerDay)
    $broker = @($summary.components | Where-Object { $_.name -eq 'perfy-broker' })[0]
    Assert-That ($broker.starts -eq 1 -and $broker.gone -eq 1) 'the broker restart is counted'
    $failed = @($summary.criteria | Where-Object { -not $_.ok } | ForEach-Object { $_.name })
    Assert-That ($failed -contains 'perfy-collector: private bytes grow < 5 MB/day') ('the leak fails: ' + ($failed -join '; '))
    Assert-That ($failed -contains 'perfy-broker: no restart') 'the restart fails'
    Assert-That (-not ($failed -contains 'perfy-agent: handles flat')) 'flat handles pass'
    Assert-That (@($failed | Where-Object { $_ -like 'PresentMon*' }).Count -eq 0) ('a PresentMon session is no failure: ' + ($failed -join '; '))
    Assert-That (-not ($failed -contains 'perfy-agent: private bytes grow < 5 MB/day')) 'a flat agent passes'
    Assert-That ([Math]::Abs($summary.totalCpu.meanMsPerS - 9) -lt 0.01) ('CPU together: ' + $summary.totalCpu.meanMsPerS)
    Assert-That (($out -join "`n").Contains('[FAILED] perfy-broker: no restart')) 'the text summary names the failure'

    # Not a soak CSV.
    $bad = Join-Path $tmp 'bad.csv'
    [System.IO.File]::WriteAllText($bad, "a,b`r`n")
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script -Summarize $bad
    Assert-That ($LASTEXITCODE -eq 2) ('a foreign CSV exits 2, not ' + $LASTEXITCODE)
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    foreach ($c in $children) {
        if (-not $c.HasExited) { Stop-Process -Id $c.Id -Force -ErrorAction SilentlyContinue }
    }
    Remove-Item -LiteralPath $tmp -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'SoakMonitor tests passed'
exit 0
