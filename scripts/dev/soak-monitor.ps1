# Samples the installed Perfy processes once a minute during the M10 72 h soak (docs/dev/runs/M10-soak.md) and
# summarises the samples against the soak criteria (docs/dev/testing.md section 14). Non-elevated: the Windows
# process counters (Win32_PerfRawData_PerfProc_Process, read through CIM) are readable by any user, also for the
# service processes in session 0. Nothing of Perfy is opened, changed or stopped.
#
# Sample (runs until -DurationHours, -Samples or Ctrl+C; the CSV is appended and flushed after every sample):
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\soak-monitor.ps1 [-OutCsv <file>]
#       [-IntervalSeconds 60] [-DurationHours 72]
# Summarise (after the run, or at any time on the file so far):
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\soak-monitor.ps1 -Summarize <file>
#       [-WarmupHours 24]
#
# CSV columns (invariant culture, UTC): utc, name, pid, created_utc, session, cpu_ms_per_s, private_mb,
# working_set_mb, handles, threads, event. cpu_ms_per_s is the CPU time of the process over the interval (the
# counter is charged in 15.625 ms clock ticks, about 0.3 ms/s of resolution over 60 s). event: `first` (seen in
# the first sample), `start` (a new process of that name later: a restart or a new helper), `gone` (no longer
# there; no values), empty otherwise.
# Processes: perfy-collector, perfy-broker and perfy-agent instances and the PresentMon child (-NamePattern);
# the UI (perfy) and the M2c capture copy (perfy-collector-<hex>) are not part of the soak.
# -ParentProcessId keeps only the processes that one process started (behaviour tests); the monitor never samples
# itself. -WhatIf takes one sample and prints it without writing. Result of -Summarize: <csv>.summary.json and a text
# summary. Exit code: 0 done (summary: every criterion met); 1 a criterion failed; 2 a precondition failed.
[CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Sample')]
param(
    [Parameter(ParameterSetName = 'Sample')][string]$OutCsv = '',
    [Parameter(ParameterSetName = 'Sample')][ValidateRange(1, 3600)][int]$IntervalSeconds = 60,
    [Parameter(ParameterSetName = 'Sample')][ValidateRange(0, 1000)][double]$DurationHours = 72,
    [Parameter(ParameterSetName = 'Sample')][ValidateRange(0, 1000000)][int]$Samples = 0,
    [Parameter(ParameterSetName = 'Sample')][string]$NamePattern = '^(perfy-collector|perfy-broker|perfy-agent|PresentMon-[0-9.]+-x64)(#[0-9]+)?$',
    [Parameter(ParameterSetName = 'Sample')][int]$ParentProcessId = 0,
    [Parameter(ParameterSetName = 'Summarize', Mandatory)][string]$Summarize,
    [Parameter(ParameterSetName = 'Summarize')][ValidateRange(0, 1000)][double]$WarmupHours = 24
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
# Loaded here, outside -WhatIf: auto-loading would run the module's alias definitions under -WhatIf.
$whatIf = $WhatIfPreference
$WhatIfPreference = $false
Import-Module -Name CimCmdlets
$WhatIfPreference = $whatIf
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$header = 'utc,name,pid,created_utc,session,cpu_ms_per_s,private_mb,working_set_mb,handles,threads,event'

function Format-Number([double]$Value, [string]$Format) {
    return $Value.ToString($Format, $inv)
}

function Get-UtcText([DateTime]$Time) {
    return $Time.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
}

# One reading of the matching processes: key "<name>|<pid>|<created ticks>" -> values.
function Get-Reading([string]$Pattern, [int]$Parent) {
    $rows = @{}
    $all = @(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "Name LIKE 'perfy%' OR Name LIKE 'PresentMon%' OR Name LIKE 'pwsh%' OR Name LIKE 'powershell%'")
    foreach ($p in $all) {
        if ($p.Name -notmatch $Pattern) { continue }
        $id = [int]$p.IDProcess
        if ($id -eq $PID) { continue }
        if ($Parent -ne 0 -and [int]$p.CreatingProcessID -ne $Parent) { continue }
        $base = $p.Name -replace '#[0-9]+$', ''
        # ElapsedTime's raw value is the process creation time (FILETIME, UTC) for this counter type.
        $created = [DateTime]::FromFileTimeUtc([long]$p.ElapsedTime)
        $session = $null
        try { $session = (Get-Process -Id $id -ErrorAction Stop).SessionId } catch { $session = $null }
        $key = $base + '|' + $id + '|' + $created.Ticks
        $rows[$key] = [ordered]@{
            name     = $base
            pid      = $id
            created  = $created
            session  = $session
            cpu100ns = [double]$p.PercentProcessorTime
            stamp    = [double]$p.Timestamp_Sys100NS
            private  = [double]$p.PrivateBytes
            working  = [double]$p.WorkingSet
            handles  = [int]$p.HandleCount
            threads  = [int]$p.ThreadCount
        }
    }
    return $rows
}

function Format-Row([DateTime]$Utc, $Row, $Previous, [string]$Kind) {
    $cpu = ''
    if ($null -ne $Previous) {
        $dt = $Row.stamp - $Previous.stamp
        if ($dt -gt 0) { $cpu = Format-Number (1000.0 * ($Row.cpu100ns - $Previous.cpu100ns) / $dt) '0.000' }
    }
    $session = ''
    if ($null -ne $Row.session) { $session = [string]$Row.session }
    return @(
        (Get-UtcText $Utc), $Row.name, $Row.pid, (Get-UtcText $Row.created), $session, $cpu,
        (Format-Number ($Row.private / 1MB) '0.000'), (Format-Number ($Row.working / 1MB) '0.000'),
        $Row.handles, $Row.threads, $Kind
    ) -join ','
}

# --- Summary --------------------------------------------------------------------------------------------------
function Get-Quantile([double[]]$Values, [double]$Q) {
    if ($Values.Count -eq 0) { return [double]::NaN }
    $sorted = @($Values | Sort-Object)
    $pos = $Q * ($sorted.Count - 1)
    $lo = [Math]::Floor($pos); $hi = [Math]::Ceiling($pos)
    return $sorted[$lo] + ($sorted[$hi] - $sorted[$lo]) * ($pos - $lo)
}

# Least-squares slope of y over x.
function Get-Slope([double[]]$X, [double[]]$Y) {
    $n = $X.Count
    if ($n -lt 2) { return [double]::NaN }
    $mx = ($X | Measure-Object -Average).Average
    $my = ($Y | Measure-Object -Average).Average
    $num = 0.0; $den = 0.0
    for ($i = 0; $i -lt $n; $i++) {
        $num += ($X[$i] - $mx) * ($Y[$i] - $my)
        $den += ($X[$i] - $mx) * ($X[$i] - $mx)
    }
    if ($den -eq 0) { return [double]::NaN }
    return $num / $den
}

function Invoke-Summary([string]$Path, [double]$Warmup) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        Write-Output ('no such file: ' + $Path)
        exit 2
    }
    $lines = @(Get-Content -LiteralPath $Path)
    if ($lines.Count -lt 1 -or $lines[0] -ne $header) {
        Write-Output ('not a soak-monitor CSV (header ' + $header + ')')
        exit 2
    }
    if ($lines.Count -lt 2) {
        Write-Output 'the CSV has no sample'
        exit 2
    }
    $records = New-Object System.Collections.ArrayList
    foreach ($line in $lines[1..($lines.Count - 1)]) {
        if ($line -eq '' -or $null -eq $line) { continue }
        $f = $line.Split(',')
        $null = $records.Add([ordered]@{
                utc = [DateTime]::ParseExact($f[0], 'yyyy-MM-ddTHH:mm:ssZ', $inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal)
                name = $f[1]; pid = [int]$f[2]; created = $f[3]
                cpu = $(if ($f[5] -eq '') { $null } else { [double]::Parse($f[5], $inv) })
                private = $(if ($f[6] -eq '') { $null } else { [double]::Parse($f[6], $inv) })
                handles = $(if ($f[8] -eq '') { $null } else { [int]$f[8] })
                threads = $(if ($f[9] -eq '') { $null } else { [int]$f[9] })
                event = $f[10]
            })
    }
    if ($records.Count -eq 0) {
        Write-Output 'the CSV has no sample'
        exit 2
    }
    # (Measure-Object compares numbers only in Windows PowerShell 5.1: times are sorted instead.)
    $times = @($records | ForEach-Object { $_.utc } | Sort-Object)
    $first = $times[0]
    $last = $times[$times.Count - 1]
    $warmEnd = $first.AddHours($Warmup)
    $summary = [ordered]@{
        csv          = $Path
        firstUtc     = Get-UtcText $first
        lastUtc      = Get-UtcText $last
        hours        = [Math]::Round(($last - $first).TotalHours, 2)
        warmupHours  = $Warmup
        components   = New-Object System.Collections.ArrayList
        totalCpu     = $null
        criteria     = New-Object System.Collections.ArrayList
        pass         = $true
    }
    function Add-Criterion([string]$Name, [bool]$Ok, [string]$Detail) {
        $null = $summary.criteria.Add([ordered]@{ name = $Name; ok = $Ok; detail = $Detail })
        if (-not $Ok) { $summary.pass = $false }
    }
    $names = @($records | ForEach-Object { $_.name } | Sort-Object -Unique)
    foreach ($name in $names) {
        $mine = @($records | Where-Object { $_.name -eq $name })
        $starts = @($mine | Where-Object { $_.event -eq 'start' }).Count
        $gone = @($mine | Where-Object { $_.event -eq 'gone' }).Count
        $after = @($mine | Where-Object { $_.utc -ge $warmEnd -and $null -ne $_.private })
        $growth = [double]::NaN
        $maxPrivate = [double]::NaN
        if ($after.Count -gt 0) {
            $maxPrivate = ($after | ForEach-Object { $_.private } | Measure-Object -Maximum).Maximum
            # The largest growth of one process (a restart starts a new line).
            foreach ($pidGroup in @($after | Group-Object -Property { [string]$_.pid + '|' + $_.created })) {
                $x = [double[]]@($pidGroup.Group | ForEach-Object { ($_.utc - $first).TotalDays })
                $y = [double[]]@($pidGroup.Group | ForEach-Object { $_.private })
                $s = Get-Slope $x $y
                if (-not [double]::IsNaN($s) -and ([double]::IsNaN($growth) -or $s -gt $growth)) { $growth = $s }
            }
        }
        $handles = @($after | ForEach-Object { $_.handles })
        $threads = @($after | ForEach-Object { $_.threads })
        $component = [ordered]@{
            name             = $name
            samples          = $mine.Count
            starts           = $starts
            gone             = $gone
            privateMbMax     = $(if ([double]::IsNaN($maxPrivate)) { $null } else { [Math]::Round($maxPrivate, 1) })
            privateMbPerDay  = $(if ([double]::IsNaN($growth)) { $null } else { [Math]::Round($growth, 3) })
            handlesMin       = $(if ($handles.Count) { ($handles | Measure-Object -Minimum).Minimum } else { $null })
            handlesMax       = $(if ($handles.Count) { ($handles | Measure-Object -Maximum).Maximum } else { $null })
            threadsMin       = $(if ($threads.Count) { ($threads | Measure-Object -Minimum).Minimum } else { $null })
            threadsMax       = $(if ($threads.Count) { ($threads | Measure-Object -Maximum).Maximum } else { $null })
        }
        $null = $summary.components.Add($component)
        # The PresentMon child starts and stops with the frame target (a game): its events are not restarts.
        if ($name -notlike 'PresentMon*') {
            Add-Criterion -Name ($name + ': no restart') -Ok ($starts -eq 0 -and $gone -eq 0) -Detail ('starts ' + $starts + ', gone ' + $gone)
        }
        if ($null -ne $component.privateMbPerDay) {
            Add-Criterion -Name ($name + ': private bytes grow < 5 MB/day') -Ok ($component.privateMbPerDay -lt 5) -Detail (Format-Number $component.privateMbPerDay '0.000')
            Add-Criterion -Name ($name + ': private bytes < 100 MB (V5)') -Ok ($component.privateMbMax -lt 100) -Detail (Format-Number $component.privateMbMax '0.0')
        }
        if ($handles.Count -gt 0) {
            # Flat: the last hour's mean within 10 % (and 50 handles, 5 threads) of the first hour after warm-up.
            $h1 = @($after | Where-Object { $_.utc -lt $warmEnd.AddHours(1) } | ForEach-Object { $_.handles })
            $h2 = @($after | Where-Object { $_.utc -ge $last.AddHours(-1) } | ForEach-Object { $_.handles })
            $t1 = @($after | Where-Object { $_.utc -lt $warmEnd.AddHours(1) } | ForEach-Object { $_.threads })
            $t2 = @($after | Where-Object { $_.utc -ge $last.AddHours(-1) } | ForEach-Object { $_.threads })
            $mh1 = ($h1 | Measure-Object -Average).Average; $mh2 = ($h2 | Measure-Object -Average).Average
            $mt1 = ($t1 | Measure-Object -Average).Average; $mt2 = ($t2 | Measure-Object -Average).Average
            # Both hours must have samples (a process that ran only for a while, such as PresentMon, is not compared).
            if ($h1.Count -gt 0 -and $h2.Count -gt 0) {
                $flatH = [Math]::Abs($mh2 - $mh1) -le [Math]::Max(50, 0.1 * $mh1)
                $flatT = [Math]::Abs($mt2 - $mt1) -le [Math]::Max(5, 0.1 * $mt1)
                Add-Criterion -Name ($name + ': handles flat') -Ok $flatH -Detail ((Format-Number $mh1 '0') + ' -> ' + (Format-Number $mh2 '0'))
                Add-Criterion -Name ($name + ': threads flat') -Ok $flatT -Detail ((Format-Number $mt1 '0') + ' -> ' + (Format-Number $mt2 '0'))
            }
        }
    }
    # V5: the CPU of every Perfy process together, per sample, over the whole run after warm-up.
    $perSample = @($records | Where-Object { $_.utc -ge $warmEnd -and $null -ne $_.cpu } | Group-Object -Property { $_.utc.Ticks } | ForEach-Object {
            ($_.Group | ForEach-Object { $_.cpu } | Measure-Object -Sum).Sum
        })
    if ($perSample.Count -gt 0) {
        $mean = ($perSample | Measure-Object -Average).Average
        $p95 = Get-Quantile -Values ([double[]]$perSample) -Q 0.95
        $summary.totalCpu = [ordered]@{ samples = $perSample.Count; meanMsPerS = [Math]::Round($mean, 3); p95MsPerS = [Math]::Round($p95, 3) }
        Add-Criterion -Name 'all Perfy processes: mean CPU <= 15 ms/s (DEC-81)' -Ok ($mean -le 15) -Detail (Format-Number $mean '0.00')
        Add-Criterion -Name 'all Perfy processes: p95 CPU <= 20 ms/s (per-minute means)' -Ok ($p95 -le 20) -Detail (Format-Number $p95 '0.00')
    } else {
        Add-Criterion -Name 'samples after the warm-up' -Ok $false -Detail 'none: the run is shorter than the warm-up'
    }
    $out = $Path + '.summary.json'
    [System.IO.File]::WriteAllText($out, ($summary | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding $false))
    Write-Output ('soak summary: ' + $summary.firstUtc + ' to ' + $summary.lastUtc + ' (' + (Format-Number $summary.hours '0.0') + ' h, warm-up ' + $Warmup + ' h)')
    foreach ($c in $summary.criteria) {
        $mark = 'ok'
        if (-not $c.ok) { $mark = 'FAILED' }
        Write-Output ('  [' + $mark + '] ' + $c.name + ': ' + $c.detail)
    }
    Write-Output ('summary: ' + $out)
    if ($summary.pass) { exit 0 } else { exit 1 }
}

if ($PSCmdlet.ParameterSetName -eq 'Summarize') {
    Invoke-Summary -Path $Summarize -Warmup $WarmupHours
}

# --- Sampling -------------------------------------------------------------------------------------------------
if ($OutCsv -eq '') {
    $OutCsv = Join-Path $repo ('target\soak\soak-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.csv')
}
$writing = $PSCmdlet.ShouldProcess($OutCsv, 'append a sample of the Perfy processes every ' + $IntervalSeconds + ' s')
$writer = $null
if ($writing) {
    $dir = Split-Path -Parent $OutCsv
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir }
    $new = -not (Test-Path -LiteralPath $OutCsv)
    $writer = New-Object System.IO.StreamWriter ($OutCsv, $true, (New-Object System.Text.UTF8Encoding $false))
    $writer.NewLine = "`r`n"
    if ($new) { $writer.WriteLine($header); $writer.Flush() }
    Write-Output ('soak monitor: appending to ' + $OutCsv + ' every ' + $IntervalSeconds + ' s; stop with Ctrl+C')
}

$end = [DateTime]::UtcNow.AddHours($DurationHours)
$previous = @{}
$count = 0
try {
    while ($true) {
        $now = [DateTime]::UtcNow
        $reading = Get-Reading -Pattern $NamePattern -Parent $ParentProcessId
        $lines = New-Object System.Collections.ArrayList
        foreach ($key in @($reading.Keys | Sort-Object)) {
            $kind = ''
            if (-not $previous.ContainsKey($key)) {
                if ($count -eq 0) { $kind = 'first' } else { $kind = 'start' }
            }
            $prior = $null
            if ($previous.ContainsKey($key)) { $prior = $previous[$key] }
            $null = $lines.Add((Format-Row -Utc $now -Row $reading[$key] -Previous $prior -Kind $kind))
        }
        foreach ($key in @($previous.Keys | Sort-Object)) {
            if (-not $reading.ContainsKey($key)) {
                $p = $previous[$key]
                $null = $lines.Add(((Get-UtcText $now), $p.name, $p.pid, (Get-UtcText $p.created), '', '', '', '', '', '', 'gone') -join ',')
            }
        }
        if ($null -ne $writer) {
            foreach ($l in $lines) { $writer.WriteLine($l) }
            $writer.Flush()
        } else {
            Write-Output $header
            foreach ($l in $lines) { Write-Output $l }
        }
        $previous = $reading
        $count++
        if (-not $writing) { break }
        if ($Samples -gt 0 -and $count -ge $Samples) { break }
        if ([DateTime]::UtcNow -ge $end) { break }
        $wait = $now.AddSeconds($IntervalSeconds) - [DateTime]::UtcNow
        if ($wait.TotalMilliseconds -gt 0) { Start-Sleep -Milliseconds ([int]$wait.TotalMilliseconds) }
    }
} finally {
    if ($null -ne $writer) { $writer.Dispose() }
}
Write-Output ('soak monitor: ' + $count + ' sample(s)')
exit 0
