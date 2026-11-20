# Behaviour tests of the frame-timing evidence over several PresentMon children (item 361, BC-3068, BC-3069, BC-2863):
# the collector stops its PresentMon child when the 3D app leaves the foreground and starts a new one when it comes
# back, so the step measures the CPU of every child of its window (each child known by its process ID and creation
# time, read on when a listing fails), judges it over the time PresentMon ran, waits for the frame-rate summary of any
# of their targets, and names the foreground changes as the reason when the evidence is incomplete, apart from read
# failures and children the stops do not explain. Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell
# 7, non-elevated. Nothing is started or stopped: the process listing and the CPU reads are test stand-ins (-List,
# -CpuTime), and the collector log is a test folder under TEMP.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
$modulePath = Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'
Import-Module $modulePath -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
# Each section runs on its own: an exception fails that section and the next one still runs.
function Invoke-Section([string]$Name, [scriptblock]$Body) {
    try { $null = & $Body }
    catch { $null = $failures.Add($Name + ': exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage) }
}

if (Test-PerfyElevated) { Write-Output 'FrameTiming tests must run non-elevated'; exit 1 }
$id = [guid]::NewGuid().ToString('N')
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-frametiming-' + $id)
$null = New-Item -ItemType Directory -Path $work
$limits = & (Get-Module PerfyAdmin) { $script:PresentMonJobLimits }
$mitigationsOn = @(& (Get-Module PerfyAdmin) { $script:PresentMonMitigationsOn })
$command = { param([string]$Target) '"C:\Program Files\Perfy\PresentMon-2.6.0-x64.exe" --process_id ' + $Target + ' --output_stdout --session_name Perfy_PM --stop_existing_session --qpc_time' }
$at = { param([string]$Time) '2026-10-06T' + $Time + 'Z' }
$started = { param([string]$Time, [int]$Child, [string]$Target, [string]$Suffix = '') (& $at $Time) + ' INFO  presentmon: PresentMon child PID ' + $Child + ' started for PID ' + $Target + ' of session 1: ' + $limits + $Suffix }
$stopped = { param([string]$Time, [int]$Child, [string]$Target, [int]$Ran, [string]$Why, [string]$Level = 'INFO') (& $at $Time) + ' ' + $Level + '  presentmon: PresentMon child PID ' + $Child + ' for PID ' + $Target + ' of session 1 stopped after ' + $Ran + ' s: ' + $Why }
$left = 'no target is named: it left the foreground for 5 s: no foreground process (2 s); the foreground is explorer.exe (PID 100) (3 s)'
$summaryOf = { param([string]$Time, [string]$Target) (& $at $Time) + ' INFO  presentmon: frame.fps written for PID ' + $Target + ' of session 1: 60 s above 0, median 59.98, min 58.00, max 60.10' }
# A CPU read that finds no process.
$noLookup = { param($Id, $CreatedTicks) $null = $Id; $null = $CreatedTicks; [long]-1 }
# A listed child as Measure-PerfyPresentMonChild records it; the seconds count from the CPU window's start (10:00:03).
$kid = { param([int]$Child, [string]$Created, [double]$Cpu, [bool]$FromStart, [double]$From, [double]$To, [bool]$Running) [ordered]@{ id = $Child; parentId = 4000; commandLine = (& $command '7777'); startUtc = (& $at $Created); cpuSeconds = $Cpu; fromStart = $FromStart; firstSecond = $From; startSecond = $From; lastSecond = $To; running = $Running } }
# The evidence record around the children, the collector's records and the summaries. A fresh record per call.
$record = {
    param([object[]]$Children, [string[]]$JobLines, [string[]]$FpsLines)
    $mitigationsOk = [ordered]@{}
    foreach ($n in $mitigationsOn) { $mitigationsOk[$n] = 'ON' }
    $mitigationsOk['SystemCall.DisableWin32kSystemCalls'] = 'OFF'
    # The record's own coverage fields, as the measurement writes them (the union of the children's counted times).
    $cpuTotal = 0.0
    $covered = 0.0
    $end = -1.0
    foreach ($c in @($Children | Sort-Object -Property { $_['startSecond'] })) {
        $cpuTotal += [double]$c['cpuSeconds']
        if ($c['lastSecond'] -gt $end) { $covered += $c['lastSecond'] - [Math]::Max($c['startSecond'], $end); $end = $c['lastSecond'] }
    }
    $coverage = @{ coveredSeconds = [Math]::Round($covered, 3); percent = ($cpuTotal / $covered * 100.0); cpuSeconds = $cpuTotal }
    [ordered]@{
        etwBefore           = [ordered]@{ perfyPm = $false; rsxTraceSession = $false }
        collectorId         = 4000
        collectorStart      = (& $at '09:50:00.000')
        waitedSeconds       = 12
        child               = [ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777') }
        captureStart        = (& $at '10:00:01.000')
        etwDuring           = [ordered]@{ perfyPm = $true; rsxTraceSession = $false }
        mitigations         = $mitigationsOk
        cpu                 = [ordered]@{ seconds = 75.0; collectorPercent = 0.9; coveredSeconds = $coverage.coveredSeconds; presentmonPercent = $coverage.percent; windowPercent = ($coverage.cpuSeconds / 75.0 * 100.0); presentmonId = 4100; startUtc = (& $at '10:00:03.000'); endUtc = (& $at '10:01:18.000'); polls = 75; pollErrors = 0 }
        children            = $Children
        fpsLines            = $FpsLines
        captureEnd          = (& $at '10:02:18.000')
        jobLines            = $JobLines
        problemLines        = [string[]]@()
        stopped             = $true
        stopState           = 'Stopped'
        etwAfter            = [ordered]@{ perfyPm = $false; rsxTraceSession = $false }
        etwChanged          = [ordered]@{ added = [string[]]@(); removed = [string[]]@() }
        presentmonAfterStop = @()
        serviceInLogUsers   = $true
        logUsersDetail      = 'cim listed, adsi listed'
        restarted           = $true
    }
}
# The step stores the collector's records as their judged values (ConvertFrom-PerfyPresentMonRecord, item 361,
# BC-147); the fixtures give the lines (jobLines, fpsLines, extraLines), which this turns into that record.
$judge = {
    param($E)
    $copy = [ordered]@{}
    foreach ($k in @($E.Keys)) { if (@('jobLines', 'fpsLines', 'extraLines') -cnotcontains $k) { $copy[$k] = $E[$k] } }
    $copy.presentmonRecords = [object[]]@(ConvertFrom-PerfyPresentMonRecord -Lines ([string[]]@(@($E['jobLines']) + @($E['fpsLines']) + @($E['extraLines']) | Where-Object { $null -ne $_ })))
    Get-PerfyFrameTimingProblem -Evidence $copy
}
# The shape of a capture whose 3D app left the foreground (item 357 F04): the first child and two restarted ones were
# listed and measured, one more started and stopped between two listings, PresentMon ran for 53.3 s of the 75 s CPU
# window, and no frame-rate summary came. The children of an earlier target (before the window) do not count.
$restarts = {
    & $record @(
        (& $kid 4100 '09:59:59.500' 0.004 $false 0 6.5 $false),
        (& $kid 4101 '10:00:16.800' 0.02 $true 13.8 26.5 $false),
        (& $kid 4103 '10:00:43.900' 0.05 $true 40.9 75 $true)
    ) ([string[]]@(
            (& $started '09:55:00.000' 3900 '6666'),
            (& $stopped '09:56:00.000' 3900 '6666' 60 $left),
            (& $started '10:00:00.000' 4100 '7777'),
            (& $stopped '10:00:10.000' 4100 '7777' 10 $left),
            (& $started '10:00:17.000' 4101 '7777' ('; restarted for the same target: child PID 4100 stopped: ' + $left)),
            (& $stopped '10:00:30.000' 4101 '7777' 13 $left),
            (& $started '10:00:40.000' 4102 '7777' ('; restarted for the same target: child PID 4101 stopped: ' + $left)),
            (& $stopped '10:00:40.500' 4102 '7777' 0 $left),
            (& $started '10:00:44.000' 4103 '7777' ('; restarted for the same target: child PID 4102 stopped: ' + $left))
        )) ([string[]]@())
}
# A capture with one switch that the evidence still covers: the app left the foreground once for about 8 s, the
# children ran for 67.1 s of the window at 0.21 % of one core, and the summary came.
$complete = {
    & $record @(
        (& $kid 4100 '09:59:59.500' 0.04 $false 0 20 $false),
        (& $kid 4101 '10:00:30.900' 0.1 $true 27.9 75 $true)
    ) ([string[]]@(
            (& $started '09:55:00.000' 3900 '6666'),
            (& $stopped '09:56:00.000' 3900 '6666' 60 $left),
            (& $started '10:00:00.000' 4100 '7777'),
            (& $stopped '10:00:23.500' 4100 '7777' 23 $left),
            (& $started '10:00:31.000' 4101 '7777' ('; restarted for the same target: child PID 4100 stopped: ' + $left))
        )) ([string[]]@(& $summaryOf '10:01:50.000' '7777'))
}

try {
    Invoke-Section 'judgement' {
    # --- the judgement over every child of the window ---------------------------------------------------------------
    $found = @(& $judge (& $restarts))
    $text = $found -join '; '
    Assert-That ($found.Count -eq 1) ('one problem names why the evidence is incomplete: ' + $text)
    Assert-That ($text.Contains('the evidence is incomplete because the 3D app left the foreground 3 time(s) during the capture')) ('the foreground changes are the reason: ' + $text)
    Assert-That ($text.Contains('PresentMon child PID 4100 after 10 s, PID 4101 after 13 s, PID 4102 after 0 s')) ('the stopped children are named: ' + $text)
    Assert-That ($text.Contains('the collector started 3 new child(ren) in the window')) ('the restarts are counted: ' + $text)
    Assert-That ($text.Contains('no frame.fps summary for PID 7777') -and $text.Contains('the CPU of PresentMon child PID 4102 was not measured')) ('what is missing is named: ' + $text)
    Assert-That ($text.Contains('PresentMon ran for 53.3 s of the 75.0 s CPU window (at least 60 s are needed)')) ('Review M2: the time PresentMon ran is named: ' + $text)
    Assert-That ($text.Contains('Keep the 3D app in front, without switching to another window, for the whole capture')) ('the advice is given: ' + $text)
    Assert-That (-not $text.Contains('the new collector logged no frame.fps summary')) ('no separate missing-summary problem: ' + $text)
    Assert-That (-not $text.Contains('explorer.exe') -and -not $text.Contains('3900') -and -not $text.Contains('6666')) ('no other window''s name and no child of an earlier target: ' + $text)

    $found = @(& $judge (& $complete))
    Assert-That ($found.Count -eq 0) ('a switch the evidence still covers passes: ' + ($found -join '; '))

    $cases = @(
        @{ why = 'a summary of a target the window did not capture'; edit = { param($e) $e.fpsLines = [string[]]@(& $summaryOf '10:01:50.000' '6666') }; want = 'the evidence is incomplete because the 3D app left the foreground 1 time(s)' },
        @{ why = 'a summary of the old build'; edit = { param($e) $e.fpsLines = [string[]]@(& $summaryOf '09:49:00.000' '7777') }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'a restarted child with another command line'; edit = { param($e) $e.children[1].commandLine = $e.children[1].commandLine + ' --process_name x.exe' }; want = 'the command line of PresentMon child PID 4101 is' },
        @{ why = 'a restarted child of another parent'; edit = { param($e) $e.children[1].parentId = 1 }; want = 'the parent of PresentMon child PID 4101 is 1, not the collector 4000' },
        @{ why = 'a restarted child without its start record'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines | Where-Object { -not $_.Contains('child PID 4101 started') }) }; want = 'no start of child PID 4101 for PID 7777' },
        @{ why = 'a restarted child with other job limits'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4101 started')) { $_.Replace('0x2508', '0x2000') } else { $_ } }) }; want = 'no start of child PID 4101 for PID 7777' },
        @{ why = 'the log was not read'; edit = { param($e) $e.logError = 'the file is locked' }; want = 'the collector log was not read: the file is locked' },
        # Review M2: over the time PresentMon ran, not over the window: 1.04 s of CPU is 1.39 % of the window but 1.55 % of 67.1 s.
        @{ why = 'Review M2: a budget kept over the window only'; edit = { param($e) $e.children[1].cpuSeconds = 1.0; $e.cpu.presentmonPercent = 1.04 / 75.0 * 100.0 }; want = 'PresentMon used 1.550 % of one core over the 67.1 s it ran, budget 1.5' },
        @{ why = 'Review M2: a capture that ran for too little of the window'; edit = { param($e) $e.children[1].startSecond = 50.0; $e.children[1].firstSecond = 50.0 }; want = 'PresentMon ran for 45.0 s of the 75.0 s CPU window (at least 60 s are needed)' },
        # Review M1: listings that failed leave the measurement incomplete, whatever the CPU read.
        @{ why = 'Review M1: failed listings'; edit = { param($e) $e.cpu.pollErrors = 70; $e.cpu.pollError = 'the WMI service is busy' }; want = 'the PresentMon children were not listed 70 time(s) during the CPU window (the WMI service is busy)' },
        # Review L2 (b): a read that failed is its own problem.
        @{ why = 'Review L2: the summary wait could not read the log'; edit = { param($e) $e.fpsLines = [string[]]@(); $e.fpsReadError = 'the file is locked' }; want = 'the collector log was not read while waiting for the frame-rate summary: the file is locked' },
        # Review L5: the ETW read during the capture failed.
        @{ why = 'Review L5: the ETW sessions during the capture not read'; edit = { param($e) $e.etwDuring = $null; $e.etwDuringError = 'the WMI service is busy' }; want = 'the ETW sessions during the capture were not read: the WMI service is busy' }
    )
    foreach ($c in $cases) {
        $e = & $complete
        $null = & $c.edit $e
        $found = (@(& $judge $e) -join '; ')
        Assert-That ($found.Contains($c.want)) ($c.why + ' is reported: ' + $found)
    }
    # Review L2 (b): a child that was not read and did not stop is not put down to the switches.
    $e = & $complete
    $e.children[1].cpuSeconds = -1.0
    $found = @(& $judge $e)
    $alone = @($found | Where-Object { $_.Contains('the CPU of PresentMon child PID 4101 was not read, and it did not stop during the capture') })
    $blamed = @($found | Where-Object { $_.Contains('incomplete because') -and $_.Contains('4101 was not') })
    Assert-That (($alone.Count -eq 1) -and ($blamed.Count -eq 0) -and -not $alone[0].Contains('incomplete because')) ('Review L2: a child that did not stop is reported on its own: ' + ($found -join '; '))
    $e = & $complete
    $e.fpsLines = [string[]]@()
    $e.fpsReadError = 'the file is locked'
    $found = @(& $judge $e)
    Assert-That (@($found | Where-Object { $_.Contains('incomplete because') -and $_.Contains('locked') }).Count -eq 0) ('Review L2: a failed read is not put down to the switches: ' + ($found -join '; '))
    # A child that started after the CPU window needs no CPU reading, but its job record is checked.
    $e = & $complete
    $e.jobLines = [string[]]@($e.jobLines) + [string[]]@((& $stopped '10:01:30.000' 4101 '7777' 59 $left), (& $started '10:01:40.000' 4104 '7777' ('; restarted for the same target: child PID 4101 stopped: ' + $left)))
    $found = @(& $judge $e)
    Assert-That ($found.Count -eq 0) ('a child started after the CPU window needs no reading: ' + ($found -join '; '))
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4104 started')) { $_.Replace('rate 100', 'rate 1000') } else { $_ } })
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('no start of child PID 4104 for PID 7777')) ('its job limits are checked: ' + $found)
    # A stop after the end of the capture (the service stop) is not a reason.
    $e = & $complete
    $e.fpsLines = [string[]]@()
    $e.jobLines = [string[]]@($e.jobLines | Where-Object { -not $_.Contains('stopped after') }) + [string[]]@(& $stopped '10:02:30.000' 4101 '7777' 119 'the capture stops')
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the new collector logged no frame.fps summary for PID 7777 (60 s of frames above 0)') -and -not $found.Contains('incomplete because')) ('without a stop in the window the missing summary is named as before: ' + $found)
    # The app that ended, another target in front, and a PresentMon failure are named with the collector's reason.
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4101 for PID 7777')) { $_.Replace($left, 'no target is named: the target check found it gone') } elseif ($_.Contains('child PID 4102 for PID 7777')) { $_.Replace(' INFO  ', ' WARN  ').Replace($left, 'PresentMon ended (exit code 1)') } else { $_ } })
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the 3D app left the foreground 1 time(s)') -and $found.Contains('the 3D app ended during the capture (the collector stopped PresentMon child PID 4101 after 13 s)') -and $found.Contains('PresentMon child PID 4102 stopped after 0 s: PresentMon ended (exit code 1)')) ('each kind of stop is named: ' + $found)
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('stopped after')) { $_.Replace($left, 'no target is named: the target check found it gone') } else { $_ } })
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the 3D app ended during the capture') -and -not $found.Contains('Keep the 3D app in front')) ('an app that ended gets no advice to keep it in front: ' + $found)
    # Review L2 (a): a target change names the collector's reason for dropping the target, here the app's end.
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4100 for PID 7777')) { $_.Replace($left, 'the target changed to PID 8888: the target check found it gone (its process exited, or its PID or session changed)') } else { $_ } })
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the 3D app left the foreground 2 time(s)') -and $found.Contains('the 3D app ended during the capture (the collector stopped PresentMon child PID 4100 after 10 s)')) ('Review L2: a target change after the app ended is its end: ' + $found)
    $e = & $complete
    $e.children[1].commandLine = & $command '8888'
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4101 started')) { (& $started '10:00:31.000' 4101 '8888') } elseif ($_.Contains('child PID 4100 for PID 7777')) { $_.Replace($left, 'the target changed to PID 8888: the classifier rule named PID 8888 for 3 s') } else { $_ } })
    $e.fpsLines = [string[]]@(& $summaryOf '10:01:55.000' '8888')
    $found = @(& $judge $e)
    Assert-That ($found.Count -eq 0) ('the summary of the new target counts: ' + ($found -join '; '))
    $e.fpsLines = [string[]]@()
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the 3D app left the foreground 1 time(s)') -and $found.Contains('no frame.fps summary for PID 7777 or 8888')) ('another app named by the rule is a foreground change: ' + $found)
    # Review M3: a start record with a listed child's PID long after that child's creation is another child (a reused PID).
    $e = & $complete
    $e.children[1].lastSecond = 42.0
    $e.children[1].running = $false
    $e.jobLines = [string[]]@($e.jobLines) + [string[]]@((& $stopped '10:00:45.500' 4101 '7777' 14 $left), (& $started '10:00:50.000' 4100 '7777' ('; restarted for the same target: child PID 4101 stopped: ' + $left)), (& $stopped '10:00:50.800' 4100 '7777' 0 $left))
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the CPU of PresentMon child PID 4100 was not measured') -and $found.Contains('the collector started 2 new child(ren) in the window')) ('Review M3: a reused PID in the log is another child: ' + $found)
    # Review L3: a stop of a child whose start the log lacks is an unmeasured child; a log that left records out says so.
    $e = & $complete
    $e.jobLines = [string[]]@($e.jobLines) + [string[]]@(& $stopped '10:00:27.000' 4150 '7777' 2 $left)
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the CPU of PresentMon child PID 4150 was not measured') -and $found.Contains('no start of child PID 4150')) ('Review L3: a stop without its start is a child: ' + $found)
    $e = & $complete
    $e.extraLines = [string[]]@((& $started '10:00:31.000' 4101 '7777') + ' suppressed=3')
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the collector left 3 PresentMon record(s) out of its log')) ('Review L3: a suppressed= field is reported: ' + $found)
    $burst = [string[]]@(for ($i = 0; $i -lt 20; $i++) { (& $at ('10:00:' + (10 + 2 * $i).ToString('00', [System.Globalization.CultureInfo]::InvariantCulture) + '.000')) + ' INFO  presentmon: frame target PID 1 of session 1 is gone' })
    Assert-That ((Get-PerfyPresentMonLogGap -Records (ConvertFrom-PerfyPresentMonRecord -Lines $burst) -From ([DateTime]'2026-10-06T10:00:01Z').ToUniversalTime() -To ([DateTime]'2026-10-06T10:02:18Z').ToUniversalTime()).Contains('20 PresentMon records within one minute')) 'Review L3: 20 records within one minute are a reason'
    Assert-That ((Get-PerfyPresentMonLogGap -Records (ConvertFrom-PerfyPresentMonRecord -Lines ([string[]]@($burst | Select-Object -Skip 1))) -From ([DateTime]'2026-10-06T10:00:01Z').ToUniversalTime()) -ceq '') 'Review L3: 19 records within one minute are none'
    $spread = [string[]]@(for ($i = 0; $i -lt 20; $i++) { (& $at ('10:0' + [string][int][Math]::Floor($i / 10) + ':' + (5 * ($i % 10) + 5).ToString('00', [System.Globalization.CultureInfo]::InvariantCulture) + '.000')) + ' INFO  presentmon: frame target PID 1 of session 1 is gone' })
    Assert-That ((Get-PerfyPresentMonLogGap -Records (ConvertFrom-PerfyPresentMonRecord -Lines $spread) -From ([DateTime]'2026-10-06T10:00:01Z').ToUniversalTime()) -ceq '') 'Review L3: 20 records over more than a minute are none'
    $keyed = @(ConvertFrom-PerfyPresentMonRecord -Lines ([string[]]@(((& $at '10:00:05.000') + ' INFO  presentmon: frame target PID 1 of session 1 is gone'), ((& $at '10:00:06.000') + ' WARN  ipc: presentmon: z'), ((& $at '10:00:07.000') + ' INFO  presentmon: frame.fps written for PID 7777 of session 1: 60 s above 0, median 59.98, min 58.00, max 60.10'))))
    Assert-That (($keyed.Count -eq 2) -and ($keyed[0]['kind'] -ceq 'other') -and ($keyed[1]['kind'] -ceq 'summary') -and ($keyed[1]['target'] -ceq '7777') -and ($keyed[1]['median'] -eq 59.98)) ('Review L3: every record of the key presentmon is kept, as its values: ' + ($keyed | ConvertTo-Json -Compress))
    # BC-3069: a missing record of the processes after the stop is a missing read, not one process.
    $e = & $complete
    $e.Remove('presentmonAfterStop')
    $found = (@(& $judge $e) -join '; ')
    Assert-That ($found.Contains('the PresentMon processes after the service stop were not read') -and -not $found.Contains('remains')) ('a missing record is not one process: ' + $found)
    # A capture whose processes could not be listed says so.
    $found = (@(& $judge ([ordered]@{ child = $null; waitedSeconds = 180; listError = 'the WMI service is busy' })) -join '; ')
    Assert-That ($found.Contains('the PresentMon processes were not listed (the WMI service is busy)')) ('a failed listing is named: ' + $found)

    }
    Invoke-Section 'records' {
    # --- the collector's PresentMon records and their causes -------------------------------------------------------
    $records = @(ConvertFrom-PerfyPresentMonRecord -Lines (& $restarts).jobLines)
    Assert-That ($records.Count -eq 9) ('every start and stop is read: ' + $records.Count)
    Assert-That ((@($records | ForEach-Object { $_['kind'] }) -join ',') -ceq 'start,stop,start,stop,start,stop,start,stop,start') 'the records keep their order'
    Assert-That ((@($records | Where-Object { $_['kind'] -ceq 'stop' } | ForEach-Object { $_['cause'] }) -join ',') -ceq 'foreground,foreground,foreground,foreground') 'a foreground stop is recognised'
    Assert-That (@($records | Where-Object { ($_['kind'] -ceq 'start') -and -not $_['limits'] }).Count -eq 0) 'the designed limits are recognised, also before a restart suffix'
    $odd = @(
        ((& $at '10:00:00.000') + ' WARN  presentmon: PresentMon child PID 4200 started; its job limits could not be read: access denied'),
        ((& $at '10:00:01.000') + ' WARN  ipc: client said PresentMon child PID 4201 started for PID 7777 of session 1: ' + $limits),
        ((& $at '10:00:02.000') + ' INFO  presentmon: PresentMon child PID 9999999999 for PID 9999999999 of session 1 stopped after 9999999999 s: x'),
        'PresentMon child PID 4202 started for PID 7777 of session 1: no time',
        (& $stopped '10:00:03.000' 4203 '7777' 1 'the target changed to PID 8888: the classifier rule named PID 8888 for 3 s'),
        (& $stopped '10:00:04.000' 4204 '7777' 1 'no target is named: its PID belongs to another process in this second''s rows'),
        (& $stopped '10:00:05.000' 4205 '7777' 1 'PresentMon ended (exit code 1)' 'WARN')
    )
    $records = @(ConvertFrom-PerfyPresentMonRecord -Lines $odd)
    Assert-That ($records.Count -eq 5) ('a start record inside another record and a line without a time are skipped: ' + $records.Count)
    Assert-That (($records[0]['kind'] -ceq 'start') -and ($records[0]['target'] -ceq '') -and -not $records[0]['limits']) 'a start without limits has no target'
    Assert-That (($records[1]['child'] -eq 9999999999) -and ($records[1]['ran'] -eq 9999999999)) 'a ten-digit number is read without an overflow'
    Assert-That ((@($records[2..4] | ForEach-Object { $_['cause'] }) -join ',') -ceq 'foreground,gone,other') 'a target change, a reused PID and a PresentMon failure are told apart'
    # Review L2 (a): the reason after a target change decides, not the change itself.
    $causes = [ordered]@{
        'no target is named: it left the foreground for 5 s: no foreground process (5 s)'                                                         = 'foreground'
        'the target changed to PID 8888: the classifier rule named PID 8888 for 3 s'                                                              = 'foreground'
        'the target changed to PID 8888'                                                                                                          = 'foreground'
        'the target changed to PID 8888: the target check found it gone (its process exited, or its PID or session changed)'                       = 'gone'
        'the target changed to PID 8888: its PID belongs to another process in this second''s rows'                                               = 'gone'
        'the target changed to PID 8888: the session check failed (the agent''s session changed, or the process is outside it)'                     = 'other'
        'no target is named: the target check found it gone (its process exited, or its PID or session changed) suppressed=2'                      = 'gone'
        'no target is named: the online classifier stops'                                                                                         = 'other'
        'PresentMon ended (exit code 1)'                                                                                                          = 'other'
        ''                                                                                                                                        = 'other'
    }
    foreach ($why in $causes.Keys) {
        $cause = Get-PerfyPresentMonStopCause -Why $why
        Assert-That ($cause -ceq $causes[$why]) ('Review L2: the cause of [' + $why + '] is ' + $causes[$why] + ', not ' + $cause)
    }

    }
    Invoke-Section 'coverage' {
    # --- the time PresentMon ran (review M2) ---------------------------------------------------------------------------------
    $cov = Get-PerfyPresentMonCoverage -Children @(
        [ordered]@{ cpuSeconds = 0.1; startSecond = 0.0; lastSecond = 20.0 },
        [ordered]@{ cpuSeconds = 0.2; startSecond = 15.0; lastSecond = 30.0 },
        [ordered]@{ cpuSeconds = 0.3; startSecond = 40.0; lastSecond = 50.0 },
        [ordered]@{ cpuSeconds = -1.0; startSecond = 50.0; lastSecond = 75.0 },
        [ordered]@{ cpuSeconds = 0.0; firstSecond = 60.0; lastSecond = 60.0 }
    )
    Assert-That (($cov.coveredSeconds -eq 40.0) -and ([Math]::Abs($cov.cpuSeconds - 0.6) -lt 1e-9) -and ([Math]::Abs($cov.percent - 1.5) -lt 1e-9)) ('Review M2: overlapping times count once, an unread child not at all: ' + ($cov | ConvertTo-Json -Compress))
    Assert-That ((Get-PerfyPresentMonCoverage -Children @()).percent -eq -1.0) 'Review M2: nothing read is -1'

    }
    Invoke-Section 'measurement' {
    # --- the CPU of every child (Measure-PerfyPresentMonChild) -------------------------------------------------------
    # By listing: 4100 (the first child) for three listings, then nothing, then 4101, then a failed listing, then 4102,
    # then 4102 with 4103 whose CPU cannot be read; a PresentMon of another parent is listed throughout. The listing
    # gives no creation or CPU time here, so the CPU is read by ID (-CpuTime).
    $sim = @{ poll = -1; collectorReads = 0 }
    $list = {
        $sim.poll++
        $k = $sim.poll
        if ($k -eq 6) { throw 'the WMI service is busy' }
        $mine = @()
        if ($k -le 2) { $mine = @(4100) } elseif ($k -eq 3) { $mine = @() } elseif ($k -le 5) { $mine = @(4101) } elseif ($k -le 8) { $mine = @(4102) } else { $mine = @(4102, 4103) }
        $out = @([ordered]@{ id = 1; parentId = 1; commandLine = (& $command '1') })
        foreach ($c in $mine) { $out += [ordered]@{ id = $c; parentId = 4000; commandLine = (& $command '7777') } }
        $out
    }
    $cpuTime = {
        param($Id)
        switch ([long]$Id) {
            4000 { $sim.collectorReads++; if ($sim.collectorReads -eq 1) { return [long]10000000 } else { return [long]15000000 } }
            4100 { if ($sim.poll -eq 0) { return [long]1000000 } else { return [long]1200000 } }
            4101 { return [long]300000 }
            4102 { return [long]500000 }
            1 { return [long]999999999 }
            default { return [long]-1 }
        }
    }
    $firstChild = [ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777') }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $firstChild -Seconds 2 -List $list -CpuTime $cpuTime -PollMilliseconds 10
    $kids = @($m.children)
    Assert-That ((@($kids | ForEach-Object { $_['id'] }) -join ',') -ceq '4100,4101,4102,4103') ('every child of the collector is followed, in order: ' + (@($kids | ForEach-Object { $_['id'] }) -join ','))
    if ($kids.Count -eq 4) {
        Assert-That (([Math]::Abs($kids[0]['cpuSeconds'] - 0.02) -lt 1e-9) -and -not $kids[0]['fromStart']) ('the first child counts from its first reading: ' + $kids[0]['cpuSeconds'])
        Assert-That (([Math]::Abs($kids[1]['cpuSeconds'] - 0.03) -lt 1e-9) -and $kids[1]['fromStart']) ('a restarted child counts from its start: ' + $kids[1]['cpuSeconds'])
        Assert-That ([Math]::Abs($kids[2]['cpuSeconds'] - 0.05) -lt 1e-9) ('a child after a failed listing counts from its start: ' + $kids[2]['cpuSeconds'])
        Assert-That ($kids[3]['cpuSeconds'] -eq -1.0) ('a child whose CPU was never read is marked: ' + $kids[3]['cpuSeconds'])
        Assert-That (($kids[1]['commandLine'] -ceq (& $command '7777')) -and ($kids[1]['parentId'] -eq 4000)) 'a restarted child keeps its command line and parent for the judgement'
        Assert-That ((-not $kids[0]['running']) -and $kids[2]['running']) 'the child read at the last poll is marked running'
    }
    $s = $m.cpu.seconds
    $covered = [double]$m.cpu.coveredSeconds
    Assert-That (($s -is [double]) -and ($s -ge 2)) ('Review L1: the window length is a double, not the [int] parameter -Seconds: ' + $s.GetType().Name)
    Assert-That (([Math]::Abs($m.cpu.windowPercent - (0.10 / $s * 100.0)) -lt 1e-9) -and ($covered -gt 0) -and ($covered -lt $s) -and ([Math]::Abs($m.cpu.presentmonPercent - (0.10 / $covered * 100.0)) -lt 1e-9)) ('Review M2: the CPU of every child over the time they were read: ' + ($m.cpu | ConvertTo-Json -Compress))
    Assert-That ([Math]::Abs($m.cpu.collectorPercent - (0.5 / $s * 100.0)) -lt 1e-9) ('the collector CPU over the window: ' + $m.cpu.collectorPercent)
    Assert-That (($m.cpu.presentmonId -eq 4100) -and ($m.cpu.pollErrors -eq 1) -and $m.cpu.pollError.Contains('busy') -and ($m.cpu.polls -ge 10)) ('the failed listing is counted and the next one taken: ' + ($m.cpu | ConvertTo-Json -Compress))
    Assert-That (($null -ne (Get-PerfyLogLineTime -Line $m.cpu.startUtc)) -and ((Get-PerfyLogLineTime -Line $m.cpu.endUtc) -ge (Get-PerfyLogLineTime -Line $m.cpu.startUtc))) ('the window is recorded in log time: ' + $m.cpu.startUtc + ' to ' + $m.cpu.endUtc)
    # The first child ended before the first listing: it is kept, unmeasured; the other one is read.
    $sim = @{ poll = 99; collectorReads = 0 }
    $gone = [ordered]@{ id = 4099; parentId = 4000; commandLine = (& $command '7777') }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $gone -Seconds 1 -List { @([ordered]@{ id = 4102; parentId = 4000; commandLine = (& $command '7777') }) } -CpuTime $cpuTime -PollMilliseconds 10
    $kids = @($m.children)
    Assert-That (($kids.Count -eq 2) -and ($kids[0]['id'] -eq 4099) -and ($kids[0]['cpuSeconds'] -eq -1.0) -and ($m.cpu.presentmonPercent -eq 0.0)) ('a first child gone before the first listing is kept unmeasured, the other one is read: ' + ($m | ConvertTo-Json -Compress -Depth 4))
    Assert-That (($kids.Count -eq 2) -and -not $kids[1]['fromStart']) 'a child of the first listing counts from its first reading'
    # No child read at all: -1, which the judgement names per child.
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $gone -Seconds 1 -List { @() } -CpuTime { param($Id) $null = $Id; [long]-1 } -PollMilliseconds 10
    Assert-That (($m.cpu.presentmonPercent -eq -1.0) -and ($m.cpu.collectorPercent -eq -1.0)) ('nothing read is -1: ' + ($m.cpu | ConvertTo-Json -Compress))

    }
    Invoke-Section 'measurement review M1' {
    # Review M1: listings that fail after the second one; the child is read on by its ID and creation time.
    $created = [DateTime]::UtcNow.AddSeconds(-30).Ticks
    $sim = @{ poll = -1; asked = New-Object System.Collections.ArrayList }
    $failing = {
        $sim.poll++
        if ($sim.poll -ge 2) { throw 'the WMI service is busy' }
        @([ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $created; cpuTicks = [long](1000000 + 100000 * $sim.poll) })
    }
    $byIdentity = {
        param($Id, $CreatedTicks)
        if ([long]$Id -eq 4000) { return [long]-1 }
        $null = $sim.asked.Add([string]$Id + '/' + [string]$CreatedTicks)
        [long](1000000 + 100000 * $sim.poll)
    }
    $first = [ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $created; cpuTicks = [long]1000000 }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $first -Seconds 1 -List $failing -CpuTime $byIdentity -PollMilliseconds 10
    $kids = @($m.children)
    $want = [double](100000 * $sim.poll) / 1e7
    Assert-That (($kids.Count -eq 1) -and ([Math]::Abs($kids[0]['cpuSeconds'] - $want) -lt 1e-9) -and $kids[0]['running']) ('Review M1: a child is read on while the listings fail: ' + ($m | ConvertTo-Json -Compress -Depth 4) + ', want ' + $want)
    Assert-That ((@($sim.asked | Select-Object -Unique) -join ',') -ceq ('4100/' + [string]$created)) ('Review M1: the read names the child''s ID and creation time: ' + (@($sim.asked | Select-Object -Unique) -join ','))
    Assert-That (($m.cpu.pollErrors -eq ($sim.poll - 1)) -and $m.cpu.pollError.Contains('busy')) ('Review M1: every failed listing is counted: ' + ($m.cpu | ConvertTo-Json -Compress))

    }
    Invoke-Section 'measurement review M3' {
    # Review M3: the next child takes the PID of the one that ended; a lower reading of the same child is ignored.
    $old = [DateTime]::UtcNow.AddSeconds(-10).Ticks
    $new = [DateTime]::UtcNow.AddSeconds(1).Ticks
    $sim = @{ poll = -1 }
    $reused = {
        $sim.poll++
        $k = $sim.poll
        if ($k -le 2) {
            $ticks = if ($k -eq 1) { [long]100000 } else { [long](200000 + 200000 * $k) }
            @([ordered]@{ id = 4200; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $old; cpuTicks = $ticks })
        }
        else { @([ordered]@{ id = 4200; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $new; cpuTicks = [long](100000 * ($k - 2)) }) }
    }
    $first = [ordered]@{ id = 4200; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $old; cpuTicks = [long]200000 }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $first -Seconds 1 -List $reused -CpuTime $noLookup -PollMilliseconds 10
    $kids = @($m.children)
    $last = $sim.poll
    Assert-That ($kids.Count -eq 2) ('Review M3: a reused PID is another child: ' + ($m | ConvertTo-Json -Compress -Depth 4))
    if ($kids.Count -eq 2) {
        Assert-That ([Math]::Abs($kids[0]['cpuSeconds'] - 0.04) -lt 1e-9) ('Review M3: the first child keeps its own CPU, a lower reading ignored: ' + $kids[0]['cpuSeconds'])
        Assert-That (([Math]::Abs($kids[1]['cpuSeconds'] - ([double](100000 * ($last - 2)) / 1e7)) -lt 1e-9) -and $kids[1]['fromStart']) ('Review M3: the child with the reused PID counts from its creation: ' + $kids[1]['cpuSeconds'])
        Assert-That (($kids[1]['startUtc'] -ceq (Get-PerfyLogTimeText -At (New-Object DateTime($new, ([System.DateTimeKind]::Utc))))) -and ($kids[1]['startSecond'] -gt 0.5)) ('Review M3: its creation is recorded: ' + $kids[1]['startUtc'] + ' at ' + $kids[1]['startSecond'])
    }

    }
    Invoke-Section 'measurement review L4' {
    # Review L4: the first listing fails; a child created in the window counts from its creation, not from its first reading.
    $inWindow = [DateTime]::UtcNow.AddSeconds(1).Ticks
    $sim = @{ poll = -1 }
    $late = {
        $sim.poll++
        if ($sim.poll -eq 0) { throw 'the WMI service is busy' }
        @([ordered]@{ id = 4300; parentId = 4000; commandLine = (& $command '7777'); createdTicks = $inWindow; cpuTicks = [long]250000 })
    }
    $gone = [ordered]@{ id = 4099; parentId = 4000; commandLine = (& $command '7777'); createdTicks = [DateTime]::UtcNow.AddSeconds(-20).Ticks }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $gone -Seconds 1 -List $late -CpuTime $noLookup -PollMilliseconds 10
    $kids = @($m.children | Where-Object { $_['id'] -eq 4300 })
    Assert-That (($kids.Count -eq 1) -and $kids[0]['fromStart'] -and ([Math]::Abs($kids[0]['cpuSeconds'] - 0.025) -lt 1e-9)) ('Review L4: a child created in the window counts from its creation: ' + ($m | ConvertTo-Json -Compress -Depth 4))

    }
    Invoke-Section 'measurement review M2' {
    # Review M2: a child that ran for part of the window at 3 % of one core reads 3 %, not its share of the window.
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $part = { if ($clock.Elapsed.TotalSeconds -lt 1.2) { @([ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777') }) } else { @() } }
    $rate = { param($Id) $null = $Id; [long](1e9 + [Math]::Min($clock.Elapsed.TotalSeconds, 1.2) * 0.03 * 1e7) }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First ([ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777') }) -Seconds 3 -List $part -CpuTime $rate -PollMilliseconds 50
    Assert-That (([Math]::Abs($m.cpu.presentmonPercent - 3.0) -lt 0.3) -and ($m.cpu.coveredSeconds -lt 1.5) -and ($m.cpu.windowPercent -lt 1.5)) ('Review M2: the rate while PresentMon ran: ' + ($m.cpu | ConvertTo-Json -Compress))

    }
    Invoke-Section 'process reads' {
    # --- the real process reads (review M3) ----------------------------------------------------------------------------------
    $self = [System.IO.Path]::GetFileName([System.Diagnostics.Process]::GetCurrentProcess().MainModule.FileName)
    $own = @(Get-PerfyPresentMonProcess -Name $self | Where-Object { $_['id'] -eq $PID })
    $ownStart = [System.Diagnostics.Process]::GetCurrentProcess().StartTime.ToUniversalTime().Ticks
    Assert-That (($own.Count -eq 1) -and ([Math]::Abs([long]$own[0]['createdTicks'] - $ownStart) -lt [TimeSpan]::TicksPerMillisecond) -and ([long]$own[0]['cpuTicks'] -gt 0)) ('Review M3: the listing gives the creation and CPU time of a process: ' + ($own | ConvertTo-Json -Compress))
    Assert-That ((Get-PerfyProcessCpuTime -Id $PID -CreatedTicks $ownStart) -gt 0) 'Review M3: a process read by its ID and creation time'
    Assert-That ((Get-PerfyProcessCpuTime -Id $PID -CreatedTicks ($ownStart - [TimeSpan]::TicksPerHour)) -eq -1) 'Review M3: a process created at another time is not read'

    }
    Invoke-Section 'code' {
    # --- review L1 (BC-2863) and review L5: the item's functions, read as code ------------------------------------------------------
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($modulePath, [ref]$tokens, [ref]$errors)
    $functions = @{}
    foreach ($f in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) { $functions[$f.Name] = $f }
    $item = @('Get-PerfyPresentMonProcess', 'Get-PerfyProcessCpuTime', 'Get-PerfyLogTimeText', 'Measure-PerfyPresentMonChild', 'Get-PerfyPresentMonCoverage', 'Select-PerfyFpsSummary', 'Wait-PerfyFpsSummary', 'Get-PerfyPresentMonStopCause', 'ConvertFrom-PerfyPresentMonRecord', 'Get-PerfyPresentMonStopDetail', 'Get-PerfyPresentMonAfterStop', 'Get-PerfyPresentMonLogGap', 'Get-PerfyFrameTimingGapProblem', 'Get-PerfyFrameTimingProblem', 'Get-PerfyFrameTimingRequest', 'Invoke-PerfyFrameTimingEvidence')
    foreach ($name in $item) {
        Assert-That ($functions.ContainsKey($name)) ('the module defines ' + $name)
        if (-not $functions.ContainsKey($name)) { continue }
        $fn = $functions[$name]
        $typed = @(if ($null -ne $fn.Body.ParamBlock) { $fn.Body.ParamBlock.Parameters | ForEach-Object { $_.Name.VariablePath.UserPath } })
        $assigned = @($fn.Body.FindAll({ param($n) (($n -is [System.Management.Automation.Language.AssignmentStatementAst]) -and ($n.Left -is [System.Management.Automation.Language.VariableExpressionAst])) -or ($n -is [System.Management.Automation.Language.ForEachStatementAst]) }, $true) | ForEach-Object { if ($_ -is [System.Management.Automation.Language.ForEachStatementAst]) { $_.Variable.VariablePath.UserPath } else { $_.Left.VariablePath.UserPath } })
        $taken = @($assigned | Where-Object { $v = $_; @($typed | Where-Object { ($_ -ieq $v) -and ($_ -cne $v) }).Count -gt 0 })
        Assert-That ($taken.Count -eq 0) ('Review L1: ' + $name + ' assigns a parameter under another case: ' + ($taken -join ', '))
    }
    if ($functions.ContainsKey('Invoke-PerfyFrameTimingEvidence')) {
        # BC-147: the evidence stores no line of the collector's log, only ConvertFrom-PerfyPresentMonRecord's values.
        $stored = @($functions['Invoke-PerfyFrameTimingEvidence'].Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.AssignmentStatementAst]) -and ($n.Left -is [System.Management.Automation.Language.MemberExpressionAst]) }, $true) | ForEach-Object { [string]$_.Left.Member } | Where-Object { $_ -cmatch 'Lines\z' })
        Assert-That ($stored.Count -eq 0) ('BC-147: the evidence stores no log lines: ' + ($stored -join ', '))
    }
    if ($functions.ContainsKey('Read-PerfyStoppedServiceEvidence')) {
        $reads = @($functions['Read-PerfyStoppedServiceEvidence'].Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Get-PerfyPresentMonAfterStop') }, $true))
        Assert-That ($reads.Count -eq 1) 'BC-147: the processes after the stop are kept as IDs (Get-PerfyPresentMonAfterStop)'
    }
    if ($functions.ContainsKey('Invoke-PerfyFrameTimingEvidence')) {
        $evidence = $functions['Invoke-PerfyFrameTimingEvidence']
        foreach ($call in 'Get-PerfyServiceRuntime', 'Get-PerfyEtwSessionName', 'Get-PerfyProcessMitigation', 'Get-PerfyPresentMonProcess', 'Get-PerfyCollectorLogLine') {
            $calls = @($evidence.Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq $call) }, $true))
            $bare = @($calls | Where-Object { $p = $_.Parent; while (($null -ne $p) -and -not ($p -is [System.Management.Automation.Language.TryStatementAst])) { $p = $p.Parent }; $null -eq $p })
            Assert-That (($calls.Count -gt 0) -and ($bare.Count -eq 0)) ('Review L5: every ' + $call + ' read of the evidence is guarded: ' + $calls.Count + ' call(s), ' + $bare.Count + ' outside a try')
        }
    }

    }
    Invoke-Section 'summary wait' {
    # --- the wait for the frame-rate summary (BC-3069) --------------------------------------------------------------
    $logs = Join-Path $work 'logs'
    $null = New-Item -ItemType Directory -Path $logs
    $since = [DateTime]::UtcNow.AddSeconds(-30)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyFpsSummary -Since $since -Targets @('7777') -Seconds 2 -LogFolder $logs -PollMilliseconds 100
    Assert-That ($sw.Elapsed.TotalSeconds -ge 1.9) ('an empty log is waited for to the end of the wait: ' + $sw.Elapsed.TotalSeconds + ' s')
    Assert-That (($null -ne $w.lines) -and (@($w.lines).Count -eq 0) -and ($w.readError -ceq '')) ('an empty read is an empty list: ' + ($w | ConvertTo-Json -Compress))
    $now = Get-PerfyLogTimeText
    $before = Get-PerfyLogTimeText -At $since.AddSeconds(-60)
    $other = $now + ' INFO  presentmon: frame.fps written for PID 6666 of session 1: 60 s above 0, median 60.00, min 59.00, max 61.00'
    $old = $before + ' INFO  presentmon: frame.fps written for PID 7777 of session 1: 60 s above 0, median 60.00, min 59.00, max 61.00'
    [System.IO.File]::WriteAllText((Join-Path $logs 'perfy-collector-20261006-00.log'), ($old + "`r`n" + $other), (New-Object System.Text.UTF8Encoding($false)))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyFpsSummary -Since $since -Targets @('7777') -Seconds 2 -LogFolder $logs -PollMilliseconds 100
    Assert-That (($sw.Elapsed.TotalSeconds -ge 1.9) -and (@($w.lines).Count -eq 1)) ('a summary of another target or of before the start does not end the wait: ' + $sw.Elapsed.TotalSeconds + ' s, ' + @($w.lines).Count)
    $ours = $now + ' INFO  presentmon: frame.fps written for PID 7777 of session 1: 60 s above 0, median 60.00, min 59.00, max 61.00'
    [System.IO.File]::AppendAllText((Join-Path $logs 'perfy-collector-20261006-00.log'), ("`r`n" + $ours), (New-Object System.Text.UTF8Encoding($false)))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $w = Wait-PerfyFpsSummary -Since $since -Targets @('6666', '7777') -Seconds 30 -LogFolder $logs -PollMilliseconds 100
    Assert-That (($sw.Elapsed.TotalSeconds -lt 10) -and (@(Select-PerfyFpsSummary -Lines $w.lines -Targets @('7777') -Since $since).Count -eq 1)) ('the summary of a target ends the wait: ' + $sw.Elapsed.TotalSeconds + ' s')
    $w = Wait-PerfyFpsSummary -Since $since -Targets @('7777') -Seconds 0 -LogFolder (Join-Path $work 'absent')
    Assert-That ((@($w.lines).Count -eq 0) -and ($w.readError -ceq '')) ('a missing log folder is no summary: ' + ($w | ConvertTo-Json -Compress))

    }
    Invoke-Section 'privacy' {
    # --- BC-147: the result keeps the judged values of the collector's records, never a program's name ---------------
    $name = 'game.exe'
    $leftFor = 'no target is named: it left the foreground for 5 s: the foreground is ' + $name + ' (PID 100) (5 s)'
    $lines = [string[]]@(
        (& $started '10:00:00.000' 4100 '7777'),
        (& $stopped '10:00:23.500' 4100 '7777' 23 $leftFor),
        (& $started '10:00:31.000' 4101 '7777' ('; restarted for the same target: child PID 4100 stopped: ' + $leftFor)),
        (& $stopped '10:00:40.000' 4101 '7777' 9 ('no target is named: the app map names ' + $name + ' a launcher')),
        (& $started '10:00:41.000' 4102 '7777'),
        (& $stopped '10:00:42.000' 4102 '7777' 1 ('the target changed to PID 8888: the target check found it gone; ' + $name)),
        ((& $at '10:00:43.000') + ' INFO  presentmon: frame target PID 7777 of session 1 is gone (' + $name + ')'),
        (& $summaryOf '10:01:50.000' '7777')
    )
    $e = & $complete
    $e.Remove('jobLines')
    $e.Remove('fpsLines')
    $e.presentmonRecords = [object[]]@(ConvertFrom-PerfyPresentMonRecord -Lines $lines)
    $foreign = [ordered]@{ id = 5000; parentId = 6000; commandLine = ('"C:\Tools\PresentMon-2.6.0-x64.exe" --process_name ' + $name); createdTicks = [long]1; cpuTicks = [long]1 }
    $e.presentmonAfterStop = @(Get-PerfyPresentMonAfterStop -Processes @($foreign))
    $problems = @(Get-PerfyFrameTimingProblem -Evidence $e)
    $result = [ordered]@{ frameTiming = $e; steps = @([ordered]@{ name = 'frame-timing'; ok = ($problems.Count -eq 0); detail = ($problems -join '; ') }) }
    $json = $result | ConvertTo-Json -Depth 10
    Assert-That (-not $json.ToLowerInvariant().Contains($name)) ('BC-147: no other program''s name in the serialized result: ' + $json)
    Assert-That (($problems -join '; ').Contains('PresentMon child PID 4101 stopped after 9 s: another reason (see the collector log)')) ('a stop for another reason is named by a fixed text: ' + ($problems -join '; '))
    Assert-That ((@($e.presentmonRecords | Where-Object { $_['kind'] -ceq 'stop' } | ForEach-Object { $_['cause'] }) -join ',') -ceq 'foreground,other,gone') ('the causes are kept: ' + ($e.presentmonRecords | ConvertTo-Json -Compress))
    Assert-That ((@($e.presentmonRecords | ForEach-Object { $_['kind'] }) -join ',') -ceq 'start,stop,start,stop,start,stop,other,summary') ('every record of the key is kept, as its values: ' + ($e.presentmonRecords | ConvertTo-Json -Compress))
    Assert-That ((@($e.presentmonAfterStop).Count -eq 1) -and ((@($e.presentmonAfterStop[0].Keys) -join ',') -ceq 'id,parentId')) ('the processes after the stop keep their IDs only: ' + ($e.presentmonAfterStop | ConvertTo-Json -Compress))
    $details = [ordered]@{
        'PresentMon ended (exit code 3221225781)'                                                                 = 'PresentMon ended (exit code 3221225781)'
        'PresentMon ended (its output closed)'                                                                    = 'PresentMon ended (its output closed)'
        'PresentMon output flood (over 1048576 B/s for 3 s)'                                                      = 'PresentMon output flood (over 1048576 B/s for 3 s)'
        'no target is named: the session check failed (the agent''s session changed, or the process is outside it)' = 'the session check failed'
        'the capture stops'                                                                                       = 'the capture stops'
        'no target is named: the online classifier stops'                                                         = 'the online classifier stops'
        ('no target is named: the app map names ' + $name + ' a launcher')                                        = 'another reason (see the collector log)'
        ('PresentMon ended (exit code 1) ' + $name)                                                               = 'PresentMon ended (exit code 1)'
    }
    foreach ($why in @($details.Keys)) {
        $detail = Get-PerfyPresentMonStopDetail -Why $why
        Assert-That ($detail -ceq $details[$why]) ('the detail of [' + $why + '] is [' + $details[$why] + '], not [' + $detail + ']')
    }
    }
    Invoke-Section 'request' {
    # --- the request printed before the capture ---------------------------------------------------------------------
    $request = Get-PerfyFrameTimingRequest -WaitSeconds 180 -CpuSeconds 75 -SummarySeconds 60
    foreach ($want in 'keep it in front, without switching to another window, until this window says the capture is done', 'up to 180 s for the capture to start', 'the capture then takes 75 s', 'up to 60 s more', 'at most 135 s, about 3 minutes', 'Switching away for a few seconds makes the collector stop PresentMon', 'PresentMon must run for at least 60 s of the 75 s') {
        Assert-That ($request.Contains($want)) ('the request says ' + $want + ': ' + $request)
    }
    Assert-That (-not ($request -cmatch '[^\x20-\x7E]')) 'the request is printable ASCII'
    }
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'FrameTiming tests passed'
exit 0
