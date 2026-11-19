# Behaviour tests of the agent checks (BC-185, DEC-111, DEC-121, MSI-T14): which agent processes count as the reader's
# supervisor and worker, the problems when the agent is missing, runs as another account or is not connected, the
# routine upgrade's single read (never a wait), the frame-timing step's check (running, the user after the one printed
# request, or not at all), and the frame timing that is skipped without the agent or names it instead of the user's 3D
# app. Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7, non-elevated. Nothing is started: the
# process read is a test list (-Read) or this shell by its own image name, and the collector log is a test folder.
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

if (Test-PerfyElevated) { Write-Output 'AgentRestart tests must run non-elevated'; exit 1 }
$reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$admin = 'S-1-5-21-1111111111-2222222222-3333333333-1003'
$exe = 'C:\Program Files\Perfy\perfy-agent.exe'
$id = [guid]::NewGuid().ToString('N')
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-agentrestart-' + $id)
$null = New-Item -ItemType Directory -Path $work
try {
    # --- the arguments of an agent command line ---------------------------------------------------------------------
    Assert-That ((Get-PerfyAgentArgument -CommandLine ('"' + $exe + '" --supervise') -Path $exe) -ceq '--supervise') 'the Run value is a supervisor'
    Assert-That ((Get-PerfyAgentArgument -CommandLine ($exe + ' --worker') -Path $exe) -ceq '--worker') 'an unquoted image is removed too'
    Assert-That ((Get-PerfyAgentArgument -CommandLine ('"' + $exe.ToUpperInvariant() + '"  --supervise ') -Path $exe) -ceq '--supervise') 'the image compares without case, spaces are trimmed'
    Assert-That ($null -eq (Get-PerfyAgentArgument -CommandLine '"C:\Users\x\perfy-agent.exe" --supervise' -Path $exe)) 'another image has no arguments'
    Assert-That ($null -eq (Get-PerfyAgentArgument -CommandLine ('"' + $exe + '"x --supervise') -Path $exe)) 'a longer image name is not the image'

    # --- which processes are the reader's agent ---------------------------------------------------------------------
    $proc = { param($processId, $parent, $line, $sid, $path = $exe) [ordered]@{ id = $processId; parentId = $parent; sessionId = 1; path = $path; commandLine = $line; ownerSid = $sid } }
    $supervisor = & $proc 100 50 ('"' + $exe + '" --supervise') $reader
    $supervisor['parentName'] = 'msiexec.exe'
    $worker = & $proc 101 100 ('"' + $exe + '" --worker') $reader
    $summary = Get-PerfyAgentSummary -Processes @($supervisor, $worker) -ReaderSid $reader
    Assert-That ((@($summary.supervisors).Count -eq 1) -and (@($summary.workers).Count -eq 1) -and (@($summary.foreign).Count -eq 0)) 'a supervisor of the reader and its worker'
    $connected = [string[]]@('2026-10-06T06:00:01.000Z INFO  agent: agent connected: session 1, PID 101, image \Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe')
    $found = @(Get-PerfyAgentProblem -Summary $summary -Lines $connected)
    Assert-That ($found.Count -eq 0) ('a running, connected agent passes: ' + ($found -join '; '))
    Assert-That (@(Get-PerfyAgentProblem -Summary $summary).Count -eq 0) 'without log lines only the processes are judged'
    # Item 360: an agent the window started (--supervise --replace: Start Perfy agent, or opening Perfy, DEC-180) is
    # the reader's agent too; the frame-timing step asks the user to open Perfy and must then see it.
    $windowSupervisor = & $proc 110 60 ('"' + $exe + '" --supervise --replace') $reader
    $windowSupervisor['parentName'] = 'perfy.exe'
    $windowWorker = & $proc 111 110 ('"' + $exe + '" --worker') $reader
    $summary = Get-PerfyAgentSummary -Processes @($windowSupervisor, $windowWorker) -ReaderSid $reader
    Assert-That ((@($summary.supervisors).Count -eq 1) -and (@($summary.workers).Count -eq 1) -and (@($summary.foreign).Count -eq 0)) ('a supervisor the window started and its worker: ' + ($summary | ConvertTo-Json -Compress -Depth 4))
    $windowConnected = [string[]]@($connected[0].Replace('PID 101', 'PID 111'))
    $found = @(Get-PerfyAgentProblem -Summary $summary -Lines $windowConnected)
    Assert-That ($found.Count -eq 0) ('a connected agent the window started passes: ' + ($found -join '; '))
    $dev = & $proc 200 50 '"C:\src\target\debug\perfy-agent.exe" --supervise' $admin 'C:\src\target\debug\perfy-agent.exe'
    $summary = Get-PerfyAgentSummary -Processes @($supervisor, $worker, $dev) -ReaderSid $reader
    Assert-That (@($summary.foreign).Count -eq 0) 'an agent outside the install folder is ignored'
    # R9-F03: a second configured reader's agent (fast user switching) is neither foreign nor the reader's.
    $second = 'S-1-5-21-1111111111-2222222222-3333333333-1002'
    $theirs = @((& $proc 400 60 ('"' + $exe + '" --supervise') $second), (& $proc 401 400 ('"' + $exe + '" --worker') $second))
    $summary = Get-PerfyAgentSummary -Processes (@($supervisor, $worker) + $theirs) -ReaderSid $reader -Readers @($reader, $second.ToLowerInvariant())
    Assert-That ((@($summary.foreign).Count -eq 0) -and (@($summary.supervisors).Count -eq 1) -and (@($summary.workers).Count -eq 1)) ('a second reader''s agent is not foreign when listed: ' + ($summary | ConvertTo-Json -Compress -Depth 4))
    $summary = Get-PerfyAgentSummary -Processes (@($supervisor, $worker) + $theirs) -ReaderSid $reader -Readers @($reader)
    Assert-That ((@($summary.foreign | ForEach-Object { $_['id'] }) -join ',') -eq '400,401') 'an unlisted account''s agent is foreign'
    $summary = Get-PerfyAgentSummary -Processes @($supervisor, $worker, (& $proc 402 60 ('"' + $exe + '" --supervise') '')) -ReaderSid $reader -Readers @($reader, '')
    Assert-That ((@($summary.foreign | ForEach-Object { $_['id'] }) -join ',') -eq '402') 'an unreadable owner stays foreign when the list holds an empty entry'
    $gone = '2026-10-06T06:00:05.000Z INFO  agent: agent of session 1 (PID 101) disconnected: closed; values rejected 0, dropped by the rate limit 0, unknown GPUs 0'
    $cases = @(
        @{ why = 'no agent (the 0.1.123 upgrade)'; list = @(); lines = $connected; want = 'the agent is not running: no perfy-agent.exe --supervise of the reader' },
        @{ why = 'a worker only'; list = @($worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'restarted as another account (MSI-T14)'; list = @($supervisor, $worker, (& $proc 300 50 ('"' + $exe + '" --supervise') $admin)); lines = $connected; want = ('perfy-agent.exe PID 300 runs as ' + $admin + ', not as the reader') },
        @{ why = 'owner unreadable'; list = @($supervisor, $worker, (& $proc 301 50 ('"' + $exe + '" --supervise') '')); lines = $connected; want = 'PID 301 runs as an unreadable account' },
        @{ why = 'a supervisor without a worker'; list = @($supervisor); lines = $connected; want = 'the agent supervisor PID 100 runs without a worker' },
        @{ why = 'a worker of another parent'; list = @($supervisor, (& $proc 102 99 ('"' + $exe + '" --worker') $reader)); lines = $connected; want = 'runs without a worker' },
        @{ why = 'another argument'; list = @((& $proc 100 50 ('"' + $exe + '" --supervise --pipe x') $reader), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'the window''s arguments with another one'; list = @((& $proc 100 50 ('"' + $exe + '" --supervise --replace --pipe x') $reader), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'the window''s arguments in another order'; list = @((& $proc 100 50 ('"' + $exe + '" --replace --supervise') $reader), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'the window''s arguments in another case'; list = @((& $proc 100 50 ('"' + $exe + '" --SUPERVISE --replace') $reader), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'the window''s arguments with a doubled space'; list = @((& $proc 100 50 ('"' + $exe + '" --supervise  --replace') $reader), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'the window''s arguments on a developer build'; list = @((& $proc 100 50 '"C:\src\target\debug\perfy-agent.exe" --supervise --replace' $reader 'C:\src\target\debug\perfy-agent.exe'), $worker); lines = $connected; want = 'the agent is not running' },
        @{ why = 'not connected'; list = @($supervisor, $worker); lines = [string[]]@(); want = 'the collector logged no connected agent for worker PID 101 since its start' },
        @{ why = 'connected, then gone'; list = @($supervisor, $worker); lines = [string[]]@($connected[0], $gone); want = 'no connected agent' },
        @{ why = 'another worker connected'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Replace('PID 101', 'PID 1010')); want = 'no connected agent' },
        @{ why = 'connected in another session'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Replace('session 1', 'session 2')); want = 'no connected agent' },
        # R9-F02: the record's image is the kernel's path of the connected process; only the installed one counts.
        @{ why = 'connected from another image is not the agent'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Replace('\Program Files\Perfy\', '\Users\x\')); want = 'a connection from another image than C:\Program Files\Perfy\perfy-agent.exe: PID 101 from image \Device\HarddiskVolume3\Users\x\perfy-agent.exe' },
        @{ why = 'an install folder below another folder is not the agent'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Replace('HarddiskVolume3\', 'HarddiskVolume3\Users\x\')); want = 'a connection from another image' },
        @{ why = 'an unknown image is not the agent'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Substring(0, $connected[0].IndexOf(' image ')) + ' image unknown (access denied)'); want = 'no connected agent' },
        @{ why = 'a record without an image is not the agent'; list = @($supervisor, $worker); lines = [string[]]@($connected[0].Substring(0, $connected[0].IndexOf(' image '))); want = 'no connected agent' }
    )
    foreach ($c in $cases) {
        $found = (@(Get-PerfyAgentProblem -Summary (Get-PerfyAgentSummary -Processes @($c.list) -ReaderSid $reader) -Lines $c.lines) -join '; ')
        Assert-That ($found.Contains($c.want)) ($c.why + ' is reported: ' + $found)
    }
    # R25-F02 (BC-73): a record is matched from its start (level, key, message), never as text inside another record.
    foreach ($inner in @(
            $connected[0].Replace(' INFO  agent: ', ' WARN  provider: remark agent: '),
            $connected[0].Insert(24, ' INFO  ipc: client said'),
            $connected[0].Substring(24))) {
        $found = (@(Get-PerfyAgentProblem -Summary (Get-PerfyAgentSummary -Processes @($supervisor, $worker) -ReaderSid $reader) -Lines ([string[]]@($inner))) -join '; ')
        Assert-That ($found.Contains('no connected agent')) ('the connection text outside an agent record is not a connection: ' + $inner)
    }
    $innerGone = [string[]]@($connected[0], $gone.Replace(' INFO  agent: ', ' INFO  ipc: text '))
    Assert-That (@(Get-PerfyAgentProblem -Summary (Get-PerfyAgentSummary -Processes @($supervisor, $worker) -ReaderSid $reader) -Lines $innerGone).Count -eq 0) 'a disconnection text outside an agent record does not end the connection'
    $back = [string[]]@($connected[0], $gone, '2026-10-06T06:00:07.000Z INFO  agent: agent connected: session 1, PID 101, image \Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe')
    Assert-That (@(Get-PerfyAgentProblem -Summary (Get-PerfyAgentSummary -Processes @($supervisor, $worker) -ReaderSid $reader) -Lines $back).Count -eq 0) 'a reconnection after a disconnection counts'
    $upper = [string[]]@($connected[0].Replace('\Program Files\Perfy\perfy-agent.exe', '\PROGRAM FILES\perfy\Perfy-Agent.EXE') + ' ')
    Assert-That (@(Get-PerfyAgentProblem -Summary (Get-PerfyAgentSummary -Processes @($supervisor, $worker) -ReaderSid $reader) -Lines $upper).Count -eq 0) 'the image compares without case, trailing spaces ignored'
    Assert-That ((Test-PerfyAgentImage -Image '\Device\HarddiskVolume12\Program Files\Perfy\perfy-agent.exe') -and -not (Test-PerfyAgentImage -Image 'C:\Program Files\Perfy\perfy-agent.exe') -and -not (Test-PerfyAgentImage -Image '\Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe.bak') -and -not (Test-PerfyAgentImage -Image '')) 'only the NT path of the installed image is the agent'

    # --- the process read: this shell, by its own image name, with its owner, session and path -----------------------
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $self = [System.Diagnostics.Process]::GetCurrentProcess()
    $mine = @(Get-PerfyAgentProcess -Name ($self.ProcessName + '.exe') | Where-Object { $_['id'] -eq $self.Id })
    Assert-That (($mine.Count -eq 1) -and ($mine[0]['ownerSid'] -ceq $me) -and ($mine[0]['sessionId'] -eq $self.SessionId) -and ($mine[0]['path'] -ieq $self.MainModule.FileName)) ('this shell is read with its owner, session and path: ' + ($mine | ConvertTo-Json -Compress))
    # R9-F04: the parent's image name (the test runner that started this shell, still running).
    $parent = [System.Diagnostics.Process]::GetProcessById([int]$mine[0]['parentId'])
    Assert-That (($mine[0]['parentName'] -ne '') -and ($mine[0]['parentName'] -ieq ($parent.ProcessName + '.exe'))) ('this shell''s parent is named: ' + ($mine | ConvertTo-Json -Compress))

    # --- the lines printed about the agent (DEC-111, DEC-121) -----------------------------------------------------------
    # Item 360: the request says what to do in the user's own session and that the elevated window needs nothing.
    Assert-That ((Get-PerfyAgentRequest -Seconds 300) -ceq 'The Perfy agent is not running. In your normal session (not this administrator window), open Perfy from the Start menu, which starts the agent; if Perfy is already open, click Start Perfy agent on its Now page. Nothing to do here: this step continues by itself once the agent runs (waiting up to 5 minutes).') ('the request: ' + (Get-PerfyAgentRequest -Seconds 300))
    Assert-That ((Get-PerfyAgentRequest -Seconds 7).EndsWith('(waiting up to 7 s).')) 'a test limit is written in seconds'
    Assert-That ((Get-PerfyAgentUpgradeNote -Running $true -ByRestartManager $true) -ceq 'Perfy agent: restarted by Restart Manager.') 'the note of a restarted agent'
    Assert-That ((Get-PerfyAgentUpgradeNote -Running $true -ByRestartManager $false) -ceq 'Perfy agent: running, started by the Perfy window.') 'the note of an agent a window started'
    $note = Get-PerfyAgentUpgradeNote -Running $false -ByRestartManager $false
    Assert-That ($note.Contains('Open Perfy from the Start menu, which starts it') -and $note.Contains('click Start Perfy agent on its Now page') -and $note.Contains('sign in again') -and -not $note.Contains('waiting')) ('the note of an agent not restarted says that opening Perfy starts it (DEC-180) and waits for nothing: ' + $note)

    # --- the routine upgrade reads the agent once and never waits (DEC-121) ------------------------------------------------
    $logs = Join-Path $work 'logs'
    $null = New-Item -ItemType Directory -Path $logs
    $now = [DateTime]::UtcNow
    $since = $now.AddMinutes(-1)
    $stamp = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $log = Join-Path $logs 'perfy-collector-20261006-00.log'
    $both = { @($supervisor, $worker) }
    $nothing = { @() }
    $steps = { param($r) $o = [ordered]@{}; foreach ($s in $r.steps) { $o[$s.name] = $s }; $o }
    $reads = @{ n = 0 }
    $counted = { $reads.n++; @() }
    $result = Initialize-PerfyResult -Name 'agent'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $out = @(Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read $counted -Readers @($reader))
    $s = & $steps $result
    Assert-That (($reads.n -eq 1) -and ($sw.Elapsed.TotalSeconds -lt 5)) ('an agent that is not running is read once, not waited for: ' + $reads.n + ' read(s), ' + $sw.Elapsed.TotalSeconds + ' s')
    Assert-That (($out.Count -eq 1) -and ([string]$out[0]).Contains('Start Perfy agent')) ('one line tells where to start it: ' + ($out -join ' | '))
    Assert-That ((-not $result.agent.byRestartManager) -and $result.agent.detail.Contains('the agent is not running')) ('the record says it was not restarted: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ($s['agent-account'].ok -and -not $s.Contains('agent-restart') -and -not $s.Contains('agent-connected')) ('an agent that is not running fails nothing: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read $both -Readers @($reader))
    $s = & $steps $result
    Assert-That ($result.agent.byRestartManager -and ((@($result.agent.parents) -join ',') -ceq 'msiexec.exe') -and ([string]$out[0]).Contains('restarted by Restart Manager')) ('a restart by Restart Manager is recorded with the parent: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ($s['agent-account'].ok) 'the reader''s own agent passes'
    # Item 360: an agent a window started after msiexec runs, but Restart Manager did not restart it.
    $windowed = { @($windowSupervisor, $windowWorker) }
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read $windowed -Readers @($reader))
    Assert-That ((-not $result.agent.byRestartManager) -and ($result.agent.detail -ceq '') -and ((@($result.agent.parents) -join ',') -ceq 'perfy.exe') -and ($out.Count -eq 1) -and (([string]$out[0]) -ceq 'Perfy agent: running, started by the Perfy window.')) ('an agent the window started is running, not restarted: ' + ($out -join ' | ') + ' ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    # MSI-T14: an installed agent of another account fails; another installed reader's agent does not (R9-F03).
    $foreign = { @($supervisor, $worker, (& $proc 300 50 ('"' + $exe + '" --supervise') $admin)) }
    $result = Initialize-PerfyResult -Name 'agent'
    $null = Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read $foreign -Readers @($reader)
    $s = & $steps $result
    Assert-That ((-not $s['agent-account'].ok) -and $s['agent-account'].detail.Contains('PID 300 runs as ' + $admin)) ('an agent of another account fails: ' + $s['agent-account'].detail)
    $result = Initialize-PerfyResult -Name 'agent'
    $null = Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read $foreign -Readers @($reader, $admin)
    $s = & $steps $result
    Assert-That ($s['agent-account'].ok -and ((@($result.agent.readers) -join ',') -ceq ($reader + ',' + $admin))) ('another reader''s agent passes: ' + $s['agent-account'].detail)
    $refused = $false
    try { $null = Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid 'S-1-5-18' -Read $both -Readers @($reader) } catch { $refused = $true }
    Assert-That $refused 'a non-account reader SID is refused by the upgrade read'

    # --- the frame-timing step's agent check, with a test process list and a test log folder --------------------------------
    # A running agent that the collector logged connected: no request, the check passes at once.
    [System.IO.File]::WriteAllText($log, ($stamp + ' INFO  agent: agent connected: session 1, PID 101, image \Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe'), (New-Object System.Text.UTF8Encoding($false)))
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 0 -ConnectSeconds 0 -Read $both -LogFolder $logs -PollMilliseconds 10)
    $s = & $steps $result
    Assert-That (($out.Count -eq 0) -and ($result.agent.how -ceq 'running') -and $result.agent.connected) ('a running agent asks nothing: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ((@($result.agent.parents) -join ',') -ceq 'msiexec.exe') ('the supervisor''s parent is recorded: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ($s['agent-connected'].ok -and $s['agent-connected'].detail.StartsWith('running')) ('the check passes: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    # The user starts it after the request: printed once, how 'user', the wait recorded.
    $calls = @{ n = 0 }
    $later = { $calls.n++; if ($calls.n -lt 4) { @() } else { @($supervisor, $worker) } }
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 30 -ConnectSeconds 0 -Read $later -LogFolder $logs -PollMilliseconds 10)
    $s = & $steps $result
    Assert-That (($out.Count -eq 1) -and ([string]$out[0]).StartsWith('The Perfy agent is not running.')) ('one request is printed: ' + ($out -join ' | '))
    Assert-That (($result.agent.how -ceq 'user') -and $result.agent.connected -and ($result.agent.waitedSeconds -lt 30)) ('the user started it: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ($s['agent-connected'].ok -and $s['agent-connected'].detail.Contains('started in the user''s session after')) ('the start by the user passes: ' + $s['agent-connected'].detail)
    # Item 360 (seen 2026-11-19 on 0.2.938): the user follows the request and opens Perfy, whose window starts the agent
    # with --replace; the check passes as soon as that agent is connected (before: it waited 300 s and failed).
    [System.IO.File]::WriteAllText($log, ($stamp + ' INFO  agent: agent connected: session 1, PID 111, image \Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe'), (New-Object System.Text.UTF8Encoding($false)))
    $calls = @{ n = 0 }
    $byWindow = { $calls.n++; if ($calls.n -lt 4) { @() } else { @($windowSupervisor, $windowWorker) } }
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 30 -ConnectSeconds 0 -Read $byWindow -LogFolder $logs -PollMilliseconds 10)
    $s = & $steps $result
    Assert-That (($out.Count -eq 1) -and ($result.agent.how -ceq 'user') -and $result.agent.connected -and ($result.agent.waitedSeconds -lt 30) -and $s['agent-connected'].ok) ('an agent the window started after the request passes: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    # Nobody starts it: how 'none', the check fails with the reason.
    $result = Initialize-PerfyResult -Name 'agent'
    $out = @(Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 1 -ConnectSeconds 0 -Read $nothing -LogFolder $logs -PollMilliseconds 10)
    $s = & $steps $result
    Assert-That (($out.Count -eq 1) -and ($result.agent.how -ceq 'none') -and (-not $result.agent.connected)) ('no agent: ' + ($result.agent | ConvertTo-Json -Compress -Depth 5))
    Assert-That ((-not $s['agent-connected'].ok) -and $s['agent-connected'].detail.Contains('not started by the user within 1 s') -and $s['agent-connected'].detail.Contains('the agent is not running')) ('agent-connected fails: ' + $s['agent-connected'].detail)
    # Running but never connected: the check fails with the missing record.
    [System.IO.File]::WriteAllText($log, '', (New-Object System.Text.UTF8Encoding($false)))
    $result = Initialize-PerfyResult -Name 'agent'
    $null = Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 0 -ConnectSeconds 0 -Read $both -LogFolder $logs -PollMilliseconds 10
    $s = & $steps $result
    Assert-That ((-not $s['agent-connected'].ok) -and $s['agent-connected'].detail.Contains('no connected agent for worker PID 101')) ('an unconnected agent fails: ' + ($s | ConvertTo-Json -Compress -Depth 3))
    # An installed agent of another account fails the check; another installed reader's agent does not (R9-F03).
    $result = Initialize-PerfyResult -Name 'agent'
    $null = Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 0 -ConnectSeconds 0 -Read $foreign -LogFolder $logs -PollMilliseconds 10 -Readers @($reader)
    $s = & $steps $result
    Assert-That ((-not $s['agent-connected'].ok) -and $s['agent-connected'].detail.Contains('PID 300 runs as ' + $admin)) ('an agent of another account fails: ' + $s['agent-connected'].detail)
    # Without -Readers the steps read the installed list (any machine: strings, possibly none, never an error).
    # R12-F01: an empty list is emitted as nothing, so the check must not depend on the machine having the value.
    $installed = @(Get-PerfyInstalledReaderSid)
    Assert-That (@($installed | Where-Object { -not ($_ -is [string]) }).Count -eq 0) 'the installed reader list reads'
    # R12-F01: the ReaderSid value as GetValue returns it, without the registry.
    $one = 'S-1-5-21-1-2-3-1001'
    $two = 'S-1-5-21-1-2-3-1002'
    $r = @(ConvertTo-PerfyReaderList -Value (' ' + $one + ' '))
    Assert-That (($r.Count -eq 1) -and ($r[0] -ceq $one)) ('a REG_SZ gives one trimmed reader: ' + ($r -join ','))
    $r = @(ConvertTo-PerfyReaderList -Value ([string[]]@((' ' + $one + ' '), '', '  ', $two)))
    Assert-That (($r.Count -eq 2) -and (($r -join ',') -ceq ($one + ',' + $two))) ('a REG_MULTI_SZ gives its readers, trimmed, blank entries dropped: ' + ($r -join ','))
    $r = @(ConvertTo-PerfyReaderList -Value $null)
    Assert-That ($r.Count -eq 0) 'a missing key or value gives none'
    $r = @(ConvertTo-PerfyReaderList -Value '   ')
    Assert-That ($r.Count -eq 0) 'a blank REG_SZ gives none'
    $r = @(ConvertTo-PerfyReaderList -Value ([string[]]@()))
    Assert-That ($r.Count -eq 0) 'an empty REG_MULTI_SZ gives none'
    $refused = $false
    try { $null = Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid 'S-1-5-18' -Since $since -UserSeconds 0 -ConnectSeconds 0 -Read $both -LogFolder $logs } catch { $refused = $true }
    Assert-That $refused 'a non-account reader SID is refused'

    # --- DEC-111: without a connected agent the frame timing is skipped, not waited for -------------------------------
    Assert-That ((Get-PerfyFrameTimingSkip -Agent ([ordered]@{ connected = $true; detail = '' })) -ceq '') 'a connected agent runs the frame timing'
    $skip = Get-PerfyFrameTimingSkip -Agent ([ordered]@{ connected = $false; detail = 'the agent is not running: x' })
    Assert-That ($skip.Contains('skipped: the agent is not running') -and $skip.Contains('x')) ('an absent agent skips it: ' + $skip)
    Assert-That ((Get-PerfyFrameTimingSkip -Agent $null).Contains('no agent record')) 'no record skips it'

    # --- SG4 C4: a capture that never starts names the missing agent (the 0.1.123 upgrade blamed the 3D app) -----------
    $none = [ordered]@{ child = $null; waitedSeconds = 180; agent = [ordered]@{ connected = $false; detail = 'the agent is not running: no perfy-agent.exe --supervise of the reader' } }
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $none) -join '; ')
    Assert-That ($found.Contains('the agent is not running or not connected in the reader session') -and $found.Contains('no perfy-agent.exe --supervise') -and -not $found.Contains('3D app')) ('a missing agent is named, not the 3D app: ' + $found)
    $none.agent.connected = $true
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $none) -join '; ')
    Assert-That ($found.Contains('no 3D app of the reader session was in front')) ('with the agent connected the 3D app is named: ' + $found)
    $none.Remove('agent')
    $found = (@(Get-PerfyFrameTimingProblem -Evidence $none) -join '; ')
    Assert-That ($found.Contains('no 3D app of the reader session was in front')) ('a record without the agent keeps the old text: ' + $found)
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
Write-Output 'AgentRestart tests passed'
exit 0
