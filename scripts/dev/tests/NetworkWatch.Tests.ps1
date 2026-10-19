# Non-elevated behaviour tests for scripts\dev\network-watch.ps1 and NetworkWatch.psm1 (SG6D-F08). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. The watch reads the endpoints of the processes given
# with its -ProcessId test seam: this test's own process holds a UDP socket bound to the loopback address (nothing is
# sent), a child shell holds none. -DnsLog names a log that does not exist, so the DNS criteria read as not met
# whatever this machine's DNS Client log does. The decisions (the owner of a DNS event, lost events, failed endpoint
# reads, the summary and its coverage) are tested on fixed processes, events and hand-written CSV rows.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Import-Module (Join-Path ([System.Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\Modules\NetTCPIP\NetTCPIP.psd1')
$dev = Split-Path -Parent $PSScriptRoot
Import-Module (Join-Path $dev 'NetworkWatch.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

$script = Join-Path $dev 'network-watch.ps1'
$self = [System.Diagnostics.Process]::GetCurrentProcess().Path
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-network-watch-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$udp = New-Object System.Net.Sockets.UdpClient((New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Loopback, 0)))
$quiet = $null
$t0 = New-Object System.DateTime(2026, 10, 16, 0, 0, 0, ([System.DateTimeKind]::Utc))
function Get-Utc([double]$Seconds) { return Get-WatchUtcText $t0.AddSeconds($Seconds) }

# A hand-written watch: the header, a start row, the log enabled, one Perfy process, a DNS read and a heartbeat every
# 60 s for -Hours, the closing sample; -Skip leaves out the heartbeats strictly inside a time range (seconds), -Extra
# adds rows.
function Get-WatchFixture([double]$Hours = 24, [double[]]$Skip = @(), [string[]]$Extra = @(), [string]$Clients = '12') {
    $lines = New-Object System.Collections.ArrayList
    $null = $lines.Add('utc,kind,pid,name,detail')
    $null = $lines.Add((Get-Utc 0) + ',start,0,,interval=10 dnsEvery=60')
    $null = $lines.Add((Get-Utc 0) + ',dnslog,0,Microsoft-Windows-DNS-Client/Operational,enabled')
    $null = $lines.Add((Get-Utc 0) + ',process,4242,perfy-collector.exe,2026-10-15T23:00:00Z')
    $end = [int]($Hours * 60)
    for ($i = 1; $i -le $end; $i++) {
        $s = 60.0 * $i
        if (($Skip.Count -eq 2) -and ($s -gt $Skip[0]) -and ($s -lt $Skip[1])) { continue }
        $null = $lines.Add((Get-Utc $s) + ',dnsread,0,Microsoft-Windows-DNS-Client/Operational,events=12 clients=' + $Clients + ' first=' + (12 * $i - 11) + ' last=' + (12 * $i))
        $null = $lines.Add((Get-Utc $s) + ',sample,0,,processes=1')
    }
    foreach ($x in $Extra) { $null = $lines.Add($x) }
    $null = $lines.Add((Get-Utc (60.0 * $end)) + ',sample,0,,end')
    return [string[]]@($lines)
}
function Get-Summary([string[]]$Lines) {
    return Get-WatchSummary -Rows @($Lines | ConvertFrom-Csv) -Hours 24
}
function Test-Met($Summary, [string]$Name) { return (@($Summary.lines) -ccontains ('met: ' + $Name)) }
function Test-NotMet($Summary, [string]$Name) { return (@($Summary.lines) -ccontains ('NOT MET: ' + $Name)) }

try {
    # --- the watch itself, end to end, in both shells ---------------------------------------------------------------
    $port = ([System.Net.IPEndPoint]$udp.Client.LocalEndPoint).Port
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $info.Arguments = '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 60'
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $quiet = [System.Diagnostics.Process]::Start($info)
    $missingLog = 'perfy-test-' + [guid]::NewGuid().ToString('N')
    foreach ($shell in @((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'), $self)) {
        # Both runs use powershell.exe when this test runs in it: a file per run.
        $image = [System.IO.Path]::GetFileNameWithoutExtension($shell) + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
        $csv = Join-Path $work ($image + '-socket.csv')
        $out = & $shell -NoProfile -NonInteractive -File $script -ProcessId $PID -Samples 1 -IntervalSeconds 1 -DurationHours 0 -DnsLog $missingLog -OutCsv $csv 2>&1 | Out-String
        Assert-That ($LASTEXITCODE -eq 1) ('a process with a socket fails the watch in ' + $shell + ': ' + $out)
        Assert-That ($out.Contains('NOT MET: no TCP or UDP endpoint of a Perfy process') -and $out.Contains(':' + $port)) ('the endpoint is named in ' + $shell + ': ' + $out)
        Assert-That ($out.Contains('NOT MET: the DNS Client log enabled for the whole watch')) ('an unreadable DNS log is not taken as evidence in ' + $shell + ': ' + $out)
        Assert-That ($out.Contains('met: every endpoint read succeeded')) ('the endpoint reads of a live process succeed in ' + $shell + ': ' + $out)
        $rows = @(Import-Csv -LiteralPath $csv -Encoding UTF8)
        Assert-That (@($rows | Where-Object { ($_.kind -ceq 'process') -and ([int]$_.pid -eq $PID) }).Count -eq 1) ('the watched process is recorded once in ' + $shell)
        Assert-That (@($rows | Where-Object { ($_.kind -ceq 'dnslog') -and ($_.detail -ceq 'unreadable') }).Count -eq 1) ('the DNS log state is recorded in ' + $shell)
        Assert-That (@($rows | Where-Object { ($_.kind -ceq 'start') -and ($_.detail -ceq 'interval=1 dnsEvery=60') }).Count -eq 1) ('the start row records the intervals in ' + $shell)
        Assert-That (@($rows | Where-Object { ($_.kind -ceq 'sample') -and ($_.detail -ceq 'processes=1') }).Count -eq 1) ('a heartbeat is written at the DNS read whatever the log state in ' + $shell)
        Assert-That (Test-Path -LiteralPath ($csv + '.summary.json')) ('the summary JSON is written in ' + $shell)
        $csv = Join-Path $work ($image + '-quiet.csv')
        $out = & $shell -NoProfile -NonInteractive -File $script -ProcessId $quiet.Id -Samples 2 -IntervalSeconds 1 -DurationHours 0 -DnsLog $missingLog -OutCsv $csv 2>&1 | Out-String
        Assert-That ($out.Contains('met: no TCP or UDP endpoint of a Perfy process')) ('a process without a socket meets the endpoint criterion in ' + $shell + ': ' + $out)
        Assert-That ($out.Contains('met: one run without a restart or a gap of more than 120 s')) ('a short run without a gap is one run in ' + $shell + ': ' + $out)
    }

    # --- N3-F07R-05: every Perfy process seen during the watch owns its DNS events, by time ---------------------------
    $history = @{}
    $start = $t0.AddSeconds(-5)
    $c = @(Add-WatchSample -History $history -Watched @{ 4242 = @('perfy-broker.exe', (Get-WatchUtcText $start), $start) } -Now $t0)
    Assert-That (($c.Count -eq 1) -and ($c[0].kind -ceq 'process') -and ($c[0].pid -eq 4242)) ('a Perfy process first seen is reported: ' + ($c | ConvertTo-Json -Compress))
    $c = @(Add-WatchSample -History $history -Watched @{ 4242 = @('perfy-broker.exe', (Get-WatchUtcText $start), $start) } -Now $t0.AddSeconds(10))
    Assert-That ($c.Count -eq 0) 'a process seen again is not reported again'
    $c = @(Add-WatchSample -History $history -Watched @{} -Now $t0.AddSeconds(20))
    Assert-That (($c.Count -eq 1) -and ($c[0].kind -ceq 'gone')) ('a process no longer seen is reported gone: ' + ($c | ConvertTo-Json -Compress))
    # The DNS read after the process ended: its queries, between its start and the sample without it, are its own.
    $events = @(
        [pscustomobject]@{ pid = 4242; time = $t0.AddSeconds(15); record = 1 },
        [pscustomobject]@{ pid = 4242; time = $t0.AddSeconds(16); record = 2 },
        [pscustomobject]@{ pid = 4242; time = $t0.AddSeconds(40); record = 3 },
        [pscustomobject]@{ pid = 4242; time = $t0.AddSeconds(-30); record = 4 },
        [pscustomobject]@{ pid = 999; time = $t0.AddSeconds(15); record = 5 })
    $a = @(Get-WatchDnsAttribution -History $history -Events $events)
    Assert-That (($a.Count -eq 1) -and ($a[0].pid -eq 4242) -and ($a[0].name -ceq 'perfy-broker.exe') -and ($a[0].count -eq 2)) ('a query by a Perfy process seen only in an earlier sample is attributed to it; one before its start or after it ended (a reused ID) is not: ' + ($a | ConvertTo-Json -Compress))
    Assert-That ($null -eq (Find-WatchOwner -History $history -Id 999 -Time $t0)) 'an ID never seen as a Perfy process owns nothing'
    # A reused ID with another start time is another process.
    $restart = $t0.AddSeconds(50)
    $c = @(Add-WatchSample -History $history -Watched @{ 4242 = @('perfy-collector.exe', (Get-WatchUtcText $restart), $restart) } -Now $t0.AddSeconds(60))
    Assert-That (($c.Count -eq 1) -and ($c[0].kind -ceq 'process') -and ($c[0].name -ceq 'perfy-collector.exe')) 'a reused process ID with another start time is a new process'
    $owner = Find-WatchOwner -History $history -Id 4242 -Time $t0.AddSeconds(70)
    Assert-That (($null -ne $owner) -and ($owner.name -ceq 'perfy-collector.exe')) 'an event after the restart belongs to the new process'
    Assert-That (@(Get-WatchDnsAttribution -History $history -Events @()).Count -eq 0) 'no event, no attribution'

    # --- N3-F07R-07: lost events of the circular log, failed reads ----------------------------------------------------
    Assert-That ((Get-WatchDnsLoss -LastRecord 100 -FirstRecord 101) -eq 0) 'consecutive records: nothing lost'
    Assert-That ((Get-WatchDnsLoss -LastRecord 100 -FirstRecord 150) -eq 49) 'records 101 to 149 overwritten are counted'
    Assert-That ((Get-WatchDnsLoss -LastRecord -1 -FirstRecord 150) -eq 0) 'the first read has no previous record'
    Assert-That ((Get-WatchDnsLoss -LastRecord 100 -FirstRecord -1) -eq 0) 'no new event, nothing lost'
    Assert-That ((Get-WatchDnsLoss -LastRecord 100 -FirstRecord 1 -Reset) -eq -1) 'a cleared log is a loss of unknown size'
    Assert-That (Test-ErrorMessage { Read-WatchDnsEvent -Log $missingLog -Since $t0 -After -1 } '') 'a log that cannot be read is an error, never "no event"'
    $future = [DateTime]::UtcNow.AddHours(1)
    $read = Read-WatchDnsEvent -Log 'Application' -Since $future -After ([int64]::MaxValue - 1)
    Assert-That ($read.reset -and (@($read.events).Count -eq 0)) 'a newest record older than the last one read is a reset, read again by time'
    $read = Read-WatchDnsEvent -Log 'Application' -Since $future -After -1
    Assert-That ((-not $read.reset) -and ($read.first -eq -1) -and ($read.last -eq -1)) 'a read by time with no event reports no record'
    $notFound = New-Object System.Management.Automation.ErrorRecord((New-Object System.Exception 'No matching MSFT_NetUDPEndpoint objects'), 'CmdletizationQuery_NotFound', ([System.Management.Automation.ErrorCategory]::ObjectNotFound), $null)
    $denied = New-Object System.Management.Automation.ErrorRecord((New-Object System.Exception "Access denied`r`n"), 'HRESULT 0x80041003', ([System.Management.Automation.ErrorCategory]::PermissionDenied), $null)
    Assert-That (@(Get-WatchEndpointReadProblem -Errors @($notFound)).Count -eq 0) 'no endpoint of the process is not a failed read'
    $p = @(Get-WatchEndpointReadProblem -Errors @($notFound, $denied, $null))
    Assert-That (($p.Count -eq 1) -and ($p[0] -ceq 'PermissionDenied: Access denied')) ('any other error is a failed read: ' + ($p -join ' | '))
    # The real cmdlet: a process ID that owns no endpoint gives ObjectNotFound only.
    $none = $null
    $null = @(Get-NetUDPEndpoint -OwningProcess ([uint32]4000000000) -ErrorAction SilentlyContinue -ErrorVariable none)
    Assert-That ((@($none).Count -ge 1) -and (@(Get-WatchEndpointReadProblem -Errors @($none)).Count -eq 0)) ('no endpoint reads as ObjectNotFound: ' + (@($none) | ForEach-Object { $_.CategoryInfo.Category }))

    # --- the summary of hand-written watches --------------------------------------------------------------------------
    $clean = Join-Path $work 'clean.csv'
    [System.IO.File]::WriteAllLines($clean, (Get-WatchFixture))
    $out = & $self -NoProfile -NonInteractive -File $script -Summarize $clean | Out-String
    Assert-That ($LASTEXITCODE -eq 0) ('a 24 h watch without endpoint or Perfy query passes: ' + $out)
    Assert-That (Test-Path -LiteralPath ($clean + '.summary.json')) 'the summary JSON is written'
    $dirty = Join-Path $work 'dirty.csv'
    [System.IO.File]::WriteAllLines($dirty, (Get-WatchFixture -Extra @((Get-Utc 60) + ',dns,4242,perfy-collector.exe,3')))
    $out = & $self -NoProfile -NonInteractive -File $script -Summarize $dirty | Out-String
    Assert-That (($LASTEXITCODE -eq 1) -and $out.Contains('NOT MET: no DNS query by a Perfy process') -and $out.Contains('dns: 2026-10-16T00:01:00Z perfy-collector.exe 4242 3')) ('a query by a Perfy process fails the watch: ' + $out)
    $s = Get-Summary (Get-WatchFixture)
    Assert-That (($s.code -eq 0) -and ($s.summary.coveredHours -eq 24)) ('the clean watch covers 24 h: ' + ($s.lines -join ' | '))
    $s = Get-Summary (Get-WatchFixture -Clients '0')
    Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'the DNS events name their querying process')) 'events that name no querying process are not evidence'
    $s = Get-Summary (Get-WatchFixture -Hours 2)
    Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'watched for at least 24 h')) 'a watch shorter than 24 h fails'
    # N3-F07R-05: a 2 h gap (a sleep or a stopped watch) inside 26 h: the span and even the covered time are enough,
    # the coverage is not continuous.
    $s = Get-Summary (Get-WatchFixture -Hours 26 -Skip @(36000, 43200))
    Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'one run without a restart or a gap of more than 120 s') -and (@($s.lines | Where-Object { $_.StartsWith('gap: 2026-10-16T10:00:00Z to 2026-10-16T12:00:00Z') }).Count -eq 1)) ('a 2 h gap fails and is listed: ' + ($s.lines -join ' | '))
    Assert-That ((Test-Met $s 'watched for at least 24 h') -and ($s.summary.coveredHours -eq 24)) ('the gap is not counted as covered: ' + $s.summary.coveredHours)
    $s = Get-Summary (Get-WatchFixture -Hours 2 -Skip @(600, 3000))
    Assert-That ($s.summary.coveredHours -eq 1.33) ('a 40 min gap in 2 h leaves 1.33 h covered: ' + $s.summary.coveredHours)
    # A watch restarted on the same CSV, even without a gap.
    $s = Get-Summary (Get-WatchFixture -Extra @((Get-Utc 7200) + ',start,0,,interval=10 dnsEvery=60'))
    Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'one run without a restart or a gap of more than 120 s') -and (@($s.lines) -ccontains ('restart: ' + (Get-Utc 7200)))) ('a restarted watch fails: ' + ($s.lines -join ' | '))
    # A CSV without a start row has no run to judge.
    $s = Get-Summary @(Get-WatchFixture | Where-Object { -not $_.Contains(',start,') })
    Assert-That (Test-NotMet $s 'one run without a restart or a gap of more than 120 s') 'a CSV without a start row fails'
    $s = Get-Summary (Get-WatchFixture -Extra @((Get-Utc 120) + ',endpointerror,0,UDP,PermissionDenied: Access denied'))
    Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'every endpoint read succeeded') -and (Test-Met $s 'no TCP or UDP endpoint of a Perfy process')) 'a failed endpoint read fails the watch, never reads as no endpoint'
    foreach ($row in @(',dnslost,0,Microsoft-Windows-DNS-Client/Operational,records=49', ',dnslost,0,Microsoft-Windows-DNS-Client/Operational,reset', ',dnserror,0,Microsoft-Windows-DNS-Client/Operational,EventLogException: x')) {
        $s = Get-Summary (Get-WatchFixture -Extra @((Get-Utc 180) + $row))
        Assert-That (($s.code -eq 1) -and (Test-NotMet $s 'every DNS read succeeded and no event was lost')) ('a lost event or a failed DNS read fails the watch: ' + $row)
    }
    $s = Get-Summary (Get-WatchFixture -Extra @((Get-Utc 3600) + ',dnslog,0,Microsoft-Windows-DNS-Client/Operational,disabled'))
    Assert-That (Test-NotMet $s 'the DNS Client log enabled for the whole watch') 'a log disabled during the watch fails'
}
finally {
    $udp.Dispose()
    if ($null -ne $quiet) {
        if (-not $quiet.HasExited) { $quiet.Kill() }
        $quiet.Dispose()
    }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'NetworkWatch tests passed'
exit 0
