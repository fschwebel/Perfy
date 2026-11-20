# Behaviour tests of the frame-timing evidence over several PresentMon children (item 361, BC-3068, BC-3069): the
# collector stops its PresentMon child when the 3D app leaves the foreground and starts a new one when it comes back,
# so the step measures the CPU of every child of its window, waits for the frame-rate summary of any of their
# targets, and names the foreground changes as the reason when the evidence is incomplete. Run by `cargo xtask check`
# in Windows PowerShell 5.1 and PowerShell 7, non-elevated. Nothing is started or stopped: the process listing and the
# CPU reads are test stand-ins (-List, -CpuTime), and the collector log is a test folder under TEMP.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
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

# The shape of a capture whose 3D app left the foreground (item 357 F04): the first child and two restarted ones were
# listed and measured, one more started and stopped between two listings, and no frame-rate summary came. The
# children of an earlier target (before the window) do not count. A fresh record per call.
$restarts = {
    $mitigationsOk = [ordered]@{}
    foreach ($n in $mitigationsOn) { $mitigationsOk[$n] = 'ON' }
    $mitigationsOk['SystemCall.DisableWin32kSystemCalls'] = 'OFF'
    $first = [ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777') }
    [ordered]@{
        etwBefore           = [ordered]@{ perfyPm = $false; rsxTraceSession = $false }
        collectorId         = 4000
        collectorStart      = (& $at '09:50:00.000')
        waitedSeconds       = 12
        child               = $first
        captureStart        = (& $at '10:00:01.000')
        etwDuring           = [ordered]@{ perfyPm = $true; rsxTraceSession = $false }
        mitigations         = $mitigationsOk
        cpu                 = [ordered]@{ seconds = 75.0; collectorPercent = 0.9; presentmonPercent = 0.1; presentmonId = 4100; startUtc = (& $at '10:00:03.000'); endUtc = (& $at '10:01:18.000'); polls = 75; pollErrors = 0 }
        children            = @(
            [ordered]@{ id = 4100; parentId = 4000; commandLine = (& $command '7777'); cpuSeconds = 0.004; fromStart = $false; firstSecond = 0; lastSecond = 6 },
            [ordered]@{ id = 4101; parentId = 4000; commandLine = (& $command '7777'); cpuSeconds = 0.02; fromStart = $true; firstSecond = 14; lastSecond = 26 },
            [ordered]@{ id = 4103; parentId = 4000; commandLine = (& $command '7777'); cpuSeconds = 0.05; fromStart = $true; firstSecond = 42; lastSecond = 75 }
        )
        fpsLines            = [string[]]@()
        captureEnd          = (& $at '10:02:18.000')
        jobLines            = [string[]]@(
            (& $started '09:55:00.000' 3900 '6666'),
            (& $stopped '09:56:00.000' 3900 '6666' 60 $left),
            (& $started '10:00:00.000' 4100 '7777'),
            (& $stopped '10:00:10.000' 4100 '7777' 10 $left),
            (& $started '10:00:17.000' 4101 '7777' ('; restarted for the same target: child PID 4100 stopped: ' + $left)),
            (& $stopped '10:00:30.000' 4101 '7777' 13 $left),
            (& $started '10:00:40.000' 4102 '7777' ('; restarted for the same target: child PID 4101 stopped: ' + $left)),
            (& $stopped '10:00:40.500' 4102 '7777' 0 $left),
            (& $started '10:00:44.000' 4103 '7777' ('; restarted for the same target: child PID 4102 stopped: ' + $left))
        )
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
# The same capture with everything the evidence needs: every child of the window measured and a summary written.
$complete = {
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | Where-Object { -not $_.Contains('presentmon: PresentMon child PID 4102 ') })
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { $_.Replace('child PID 4102 stopped', 'child PID 4101 stopped') })
    $e.fpsLines = [string[]]@(& $summaryOf '10:01:50.000' '7777')
    $e
}

try {
    # --- the judgement over every child of the window ---------------------------------------------------------------
    $found = @(Get-PerfyFrameTimingProblem -Evidence (& $restarts))
    $text = $found -join '; '
    Assert-That ($found.Count -eq 1) ('one problem names why the evidence is incomplete: ' + $text)
    Assert-That ($text.Contains('the evidence is incomplete because the 3D app left the foreground 3 time(s) during the capture')) ('the foreground changes are the reason: ' + $text)
    Assert-That ($text.Contains('PresentMon child PID 4100 after 10 s, PID 4101 after 13 s, PID 4102 after 0 s')) ('the stopped children are named: ' + $text)
    Assert-That ($text.Contains('the collector started 3 new child(ren) in the window')) ('the restarts are counted: ' + $text)
    Assert-That ($text.Contains('no frame.fps summary for PID 7777') -and $text.Contains('the CPU of PresentMon child PID 4102 was not measured')) ('what is missing is named: ' + $text)
    Assert-That ($text.Contains('Keep the 3D app in front, without switching to another window, for the whole capture')) ('the advice is given: ' + $text)
    Assert-That (-not $text.Contains('the new collector logged no frame.fps summary')) ('no separate missing-summary problem: ' + $text)
    Assert-That (-not $text.Contains('% of one core')) ('the CPU of the measured children is not read as -1: ' + $text)
    Assert-That (-not $text.Contains('explorer.exe') -and -not $text.Contains('3900') -and -not $text.Contains('6666')) ('no other window''s name and no child of an earlier target: ' + $text)

    $found = @(Get-PerfyFrameTimingProblem -Evidence (& $complete))
    Assert-That ($found.Count -eq 0) ('restarted children with every reading and a summary pass: ' + ($found -join '; '))

    $cases = @(
        @{ why = 'a summary of a target the window did not capture'; edit = { param($e) $e.fpsLines = [string[]]@(& $summaryOf '10:01:50.000' '6666') }; want = 'the evidence is incomplete because the 3D app left the foreground 2 time(s)' },
        @{ why = 'a summary of the old build'; edit = { param($e) $e.fpsLines = [string[]]@(& $summaryOf '09:49:00.000' '7777') }; want = 'no frame.fps summary for PID 7777' },
        @{ why = 'a listed child that was never read'; edit = { param($e) $e.children[1].cpuSeconds = -1.0 }; want = 'the CPU of PresentMon child PID 4101 was not measured' },
        @{ why = 'a restarted child with another command line'; edit = { param($e) $e.children[2].commandLine = $e.children[2].commandLine + ' --process_name x.exe' }; want = 'the command line of PresentMon child PID 4103 is' },
        @{ why = 'a restarted child of another parent'; edit = { param($e) $e.children[2].parentId = 1 }; want = 'the parent of PresentMon child PID 4103 is 1, not the collector 4000' },
        @{ why = 'a restarted child without its start record'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines | Where-Object { -not $_.Contains('child PID 4103 started') }) }; want = 'no start of child PID 4103 for PID 7777' },
        @{ why = 'a restarted child with other job limits'; edit = { param($e) $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4101 started')) { $_.Replace('0x2508', '0x2000') } else { $_ } }) }; want = 'no start of child PID 4101 for PID 7777' },
        @{ why = 'all children over the budget'; edit = { param($e) $e.cpu.presentmonPercent = 1.6 }; want = 'PresentMon used 1.600 % of one core, budget 1.5' },
        @{ why = 'the summary wait could not read the log'; edit = { param($e) $e.fpsLines = [string[]]@(); $e.fpsReadError = 'the file is locked' }; want = 'the log read failed: the file is locked' },
        @{ why = 'the log was not read'; edit = { param($e) $e.logError = 'the file is locked' }; want = 'the collector log was not read: the file is locked' }
    )
    foreach ($c in $cases) {
        $e = & $complete
        $null = & $c.edit $e
        $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
        Assert-That ($found.Contains($c.want)) ($c.why + ' is reported: ' + $found)
    }
    # A child that started after the CPU window needs no CPU reading, but its job record is checked.
    $e = & $complete
    $e.jobLines = [string[]]@($e.jobLines) + [string[]]@((& $stopped '10:01:30.000' 4103 '7777' 46 $left), (& $started '10:01:40.000' 4104 '7777' ('; restarted for the same target: child PID 4103 stopped: ' + $left)))
    $found = @(Get-PerfyFrameTimingProblem -Evidence $e)
    Assert-That ($found.Count -eq 0) ('a child started after the CPU window needs no reading: ' + ($found -join '; '))
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4104 started')) { $_.Replace('rate 100', 'rate 1000') } else { $_ } })
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('no start of child PID 4104 for PID 7777')) ('its job limits are checked: ' + $found)
    # A stop after the end of the capture (the service stop) is not a reason.
    $e = & $complete
    $e.fpsLines = [string[]]@()
    $e.jobLines = [string[]]@($e.jobLines | Where-Object { -not $_.Contains('stopped after') }) + [string[]]@(& $stopped '10:02:30.000' 4103 '7777' 106 'the capture stops')
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('the new collector logged no frame.fps summary for PID 7777 (60 s of frames above 0)') -and -not $found.Contains('incomplete because')) ('without a stop in the window the missing summary is named as before: ' + $found)
    # The app that ended, another target in front, and a PresentMon failure are named with the collector's reason.
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4101 for PID 7777')) { $_.Replace($left, 'no target is named: the target check found it gone') } elseif ($_.Contains('child PID 4102 for PID 7777')) { $_.Replace(' INFO  ', ' WARN  ').Replace($left, 'PresentMon ended (exit code 1)') } else { $_ } })
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('the 3D app left the foreground 1 time(s)') -and $found.Contains('the 3D app ended during the capture (the collector stopped PresentMon child PID 4101 after 13 s)') -and $found.Contains('PresentMon child PID 4102 stopped after 0 s: PresentMon ended (exit code 1)')) ('each kind of stop is named: ' + $found)
    $e = & $restarts
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('stopped after')) { $_.Replace($left, 'no target is named: the target check found it gone') } else { $_ } })
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('the 3D app ended during the capture') -and -not $found.Contains('Keep the 3D app in front')) ('an app that ended gets no advice to keep it in front: ' + $found)
    $e = & $complete
    $e.children[2].commandLine = & $command '8888'
    $e.jobLines = [string[]]@($e.jobLines | ForEach-Object { if ($_.Contains('child PID 4103 started')) { (& $started '10:00:44.000' 4103 '8888') } elseif ($_.Contains('child PID 4101 for PID 7777')) { $_.Replace($left, 'the target changed to PID 8888: the classifier rule named PID 8888 for 3 s') } else { $_ } })
    $e.fpsLines = [string[]]@(& $summaryOf '10:01:55.000' '8888')
    $found = @(Get-PerfyFrameTimingProblem -Evidence $e)
    Assert-That ($found.Count -eq 0) ('the summary of the new target counts: ' + ($found -join '; '))
    $e.fpsLines = [string[]]@()
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('the 3D app left the foreground 2 time(s)') -and $found.Contains('no frame.fps summary for PID 7777 or 8888')) ('a target change is a foreground change: ' + $found)
    # BC-3069: a missing record of the processes after the stop is a missing read, not one process.
    $e = & $complete
    $e.Remove('presentmonAfterStop')
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $e) -join '; ')
    Assert-That ($found.Contains('the PresentMon processes after the service stop were not read') -and -not $found.Contains('remains')) ('a missing record is not one process: ' + $found)
    # A capture whose processes could not be listed says so.
    $found = (@(Get-PerfyFrameTimingProblem -Evidence ([ordered]@{ child = $null; waitedSeconds = 180; listError = 'the WMI service is busy' })) -join '; ')
    Assert-That ($found.Contains('the PresentMon processes were not listed (the WMI service is busy)')) ('a failed listing is named: ' + $found)

    # --- the collector's PresentMon records ------------------------------------------------------------------------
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

    # --- the CPU of every child (Measure-PerfyPresentMonChild) -------------------------------------------------------
    # By listing: 4100 (the first child) for three listings, then nothing, then 4101, then a failed listing, then 4102,
    # then 4102 with 4103 whose CPU cannot be read; a PresentMon of another parent is listed throughout.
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
    }
    $s = [double]$m.cpu.seconds
    Assert-That (($s -ge 2) -and ([Math]::Abs($m.cpu.presentmonPercent - (0.10 / $s * 100.0)) -lt 1e-9)) ('the PresentMon CPU is the sum over every child: ' + $m.cpu.presentmonPercent + ' over ' + $s + ' s')
    Assert-That ([Math]::Abs($m.cpu.collectorPercent - (0.5 / $s * 100.0)) -lt 1e-9) ('the collector CPU over the window: ' + $m.cpu.collectorPercent)
    Assert-That (($m.cpu.presentmonId -eq 4100) -and ($m.cpu.pollErrors -eq 1) -and $m.cpu.pollError.Contains('busy') -and ($m.cpu.polls -ge 10)) ('the failed listing is counted and the next one taken: ' + ($m.cpu | ConvertTo-Json -Compress))
    Assert-That (($null -ne (Get-PerfyLogLineTime -Line $m.cpu.startUtc)) -and ((Get-PerfyLogLineTime -Line $m.cpu.endUtc) -ge (Get-PerfyLogLineTime -Line $m.cpu.startUtc))) ('the window is recorded in log time: ' + $m.cpu.startUtc + ' to ' + $m.cpu.endUtc)
    # The first child ended before the first listing: it is kept, unmeasured, and nothing is read as -1 overall.
    $sim = @{ poll = 99; collectorReads = 0 }
    $gone = [ordered]@{ id = 4099; parentId = 4000; commandLine = (& $command '7777') }
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $gone -Seconds 1 -List { @([ordered]@{ id = 4102; parentId = 4000; commandLine = (& $command '7777') }) } -CpuTime $cpuTime -PollMilliseconds 10
    $kids = @($m.children)
    Assert-That (($kids.Count -eq 2) -and ($kids[0]['id'] -eq 4099) -and ($kids[0]['cpuSeconds'] -eq -1.0) -and ($m.cpu.presentmonPercent -eq 0.0)) ('a first child gone before the first listing is kept unmeasured, the other one is read: ' + ($m | ConvertTo-Json -Compress -Depth 4))
    Assert-That (($kids.Count -eq 2) -and -not $kids[1]['fromStart']) 'a child of the first listing counts from its first reading'
    # No child read at all: -1, which the judgement names per child.
    $m = Measure-PerfyPresentMonChild -CollectorId 4000 -First $gone -Seconds 1 -List { @() } -CpuTime { param($Id) $null = $Id; [long]-1 } -PollMilliseconds 10
    Assert-That (($m.cpu.presentmonPercent -eq -1.0) -and ($m.cpu.collectorPercent -eq -1.0)) ('nothing read is -1: ' + ($m.cpu | ConvertTo-Json -Compress))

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

    # --- the request printed before the capture ---------------------------------------------------------------------
    $request = Get-PerfyFrameTimingRequest -WaitSeconds 180 -CpuSeconds 75 -SummarySeconds 60
    foreach ($want in 'keep it in front, without switching to another window, until this window says the capture is done', 'up to 180 s for the capture to start', 'the capture then takes 75 s', 'up to 60 s more', 'at most 135 s, about 3 minutes', 'Switching away for a few seconds makes the collector stop PresentMon') {
        Assert-That ($request.Contains($want)) ('the request says ' + $want + ': ' + $request)
    }
    Assert-That (-not ($request -cmatch '[^\x20-\x7E]')) 'the request is printable ASCII'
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
