# The no-network watch of SG6-09 (V6; SG6D-F08, DEC-148 item 3): for 24 h, no TCP or UDP endpoint owned by a Perfy
# process and no DNS query by one. Non-elevated, by the user: the process list and the endpoint tables are readable by
# any user, and so is the DNS Client operational log (interactive users may read it), which the staged step
# dns-log-enable switches on before the watch and dns-log-disable restores after it. Nothing of Perfy is opened or
# changed. Do not run the standard-account cases (msi-tests.md section 7) during the watch: every interactive logon
# may read the log.
#
# Watch (runs until -DurationHours, -Samples or Ctrl+C; the CSV is appended and flushed after every sample):
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\network-watch.ps1 [-OutCsv <file>]
#       [-IntervalSeconds 10] [-DnsEverySeconds 60] [-DurationHours 24]
# Summarize (after the watch, or at any time on the file so far):
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\network-watch.ps1 -Summarize <file>
#
# CSV columns (invariant culture, UTC): utc, kind, pid, name, detail. kind:
# - `start` (the watch starts; detail `interval=<s> dnsEvery=<s>`), `sample` (the heartbeat, at every DNS read
#   whatever the log's state; detail `processes=<n>`, `end` at the end);
# - `process` (a Perfy process first seen; detail its start UTC), `gone` (no longer seen; detail its start UTC);
# - `endpoint` (a TCP or UDP endpoint of one; detail protocol, local port, remote address and port, state),
#   `endpointerror` (an endpoint read failed for another reason than "no endpoint"; name the protocol);
# - `dns` (DNS Client events of a Perfy process since the previous read; detail the count), `dnsread` (each read:
#   detail `events=<n> clients=<m> first=<record> last=<record>`, m the events not written by the DNS Client service
#   itself, which shows that the log names the querying process), `dnslost` (events overwritten in the circular log
#   since the previous read, or `reset` when the log was cleared), `dnserror` (a read failed), `dnslog` (the log's
#   state, at the start and when it changes: enabled, disabled or unreadable).
# Names queried are never read or written. A DNS event counts for a Perfy process when its process ID was the ID of a
# Perfy process at the event's time: every Perfy process seen during the watch is kept with its start time and the
# first sample without it (N3-F07R-05); a process that starts and ends between two samples is not seen.
# Processes: perfy-collector, perfy-broker, perfy-agent, perfy and the PresentMon child (-Pattern); -ProcessId and
# -DnsLog are test seams. Exit codes: 0 done (summary: every criterion met); 1 a criterion failed; 2 a precondition
# failed (run elevated). Result of -Summarize: <csv>.summary.json and a text summary (NetworkWatch.psm1,
# Get-WatchSummary: 24 h covered by one run without a gap of more than two DNS reads, every read succeeded, no event
# lost, no endpoint, the log enabled throughout, events that name their process, no query by a Perfy process).
[CmdletBinding(DefaultParameterSetName = 'Watch')]
param(
    [Parameter(ParameterSetName = 'Watch')][string]$OutCsv = '',
    [Parameter(ParameterSetName = 'Watch')][ValidateRange(1, 3600)][int]$IntervalSeconds = 10,
    [Parameter(ParameterSetName = 'Watch')][ValidateRange(1, 3600)][int]$DnsEverySeconds = 60,
    [Parameter(ParameterSetName = 'Watch')][ValidateRange(0, 1000)][double]$DurationHours = 24,
    [Parameter(ParameterSetName = 'Watch')][ValidateRange(0, 1000000)][int]$Samples = 0,
    [Parameter(ParameterSetName = 'Watch')][string]$Pattern = '^(perfy-collector|perfy-broker|perfy-agent|perfy|PresentMon-[0-9.]+-x64)\.exe$',
    [Parameter(ParameterSetName = 'Watch')][int[]]$ProcessId = @(),
    [Parameter(ParameterSetName = 'Watch')][string]$DnsLog = 'Microsoft-Windows-DNS-Client/Operational',
    [Parameter(ParameterSetName = 'Summarize', Mandatory)][string]$Summarize,
    [Parameter(ParameterSetName = 'Summarize')][ValidateRange(0, 1000)][double]$RequiredHours = 24
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Diagnostics') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Import-Module ($PSHOME + '\Modules\CimCmdlets')
Import-Module (Join-Path ([System.Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\Modules\NetTCPIP\NetTCPIP.psd1')
Import-Module (Join-Path $PSScriptRoot 'NetworkWatch.psm1') -Force
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$header = 'utc,kind,pid,name,detail'

function ConvertTo-CsvField([string]$Text) {
    if ($Text -match '[",\r\n]') { return '"' + $Text.Replace('"', '""') + '"' }
    return $Text
}

function Get-Watched([string]$NamePattern, [int[]]$Ids) {
    # The processes watched: {pid -> [name, start UTC text, start UTC]}.
    $out = @{}
    $list = if (@($Ids).Count -gt 0) {
        foreach ($id in $Ids) { Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + [int]$id) }
    }
    else {
        @(Get-CimInstance -ClassName Win32_Process -Filter "Name LIKE 'perfy%' OR Name LIKE 'PresentMon%'" | Where-Object { [string]$_.Name -cmatch $NamePattern })
    }
    foreach ($p in @($list)) {
        if ($null -eq $p) { continue }
        $start = ([DateTime]$p.CreationDate).ToUniversalTime()
        $out[[int]$p.ProcessId] = @([string]$p.Name, (Get-WatchUtcText $start), $start)
    }
    return $out
}

function Get-DnsLogState([string]$Log) {
    try {
        if ((Get-WinEvent -ListLog $Log -ErrorAction Stop).IsEnabled) { return 'enabled' }
        return 'disabled'
    }
    catch { return 'unreadable' }
}

function Exit-WithSummary([string]$Path, [double]$Hours) {
    $rows = @(Import-Csv -LiteralPath $Path -Encoding UTF8)
    $s = Get-WatchSummary -Rows $rows -Hours $Hours -File ([System.IO.Path]::GetFileName($Path))
    $json = ConvertTo-Json -InputObject $s.summary -Depth 4
    [System.IO.File]::WriteAllText($Path + '.summary.json', $json, (New-Object System.Text.UTF8Encoding($false)))
    foreach ($l in $s.lines) { Write-Output $l }
    exit $s.code
}

if ($PSCmdlet.ParameterSetName -ceq 'Summarize') {
    if (-not (Test-Path -LiteralPath $Summarize -PathType Leaf)) {
        Write-Output ('no such file: ' + $Summarize)
        exit 2
    }
    Exit-WithSummary -Path $Summarize -Hours $RequiredHours
}

$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
if ((New-Object System.Security.Principal.WindowsPrincipal($identity)).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Output 'run this watch as the user, not elevated'
    exit 2
}
if ($OutCsv -eq '') {
    $folder = Join-Path $repo 'target\soak'
    $null = New-Item -ItemType Directory -Force -Path $folder
    $OutCsv = Join-Path $folder ('network-' + [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', $inv) + '.csv')
}
$writer = New-Object System.IO.StreamWriter($OutCsv, $true, (New-Object System.Text.UTF8Encoding($false)))
try {
    if ($writer.BaseStream.Length -eq 0) { $writer.WriteLine($header) }
    $emit = {
        param([string]$Kind, [int]$Id, [string]$Name, [string]$Detail)
        $writer.WriteLine(((Get-WatchUtcText ([DateTime]::UtcNow)), $Kind, $Id.ToString($inv), (ConvertTo-CsvField $Name), (ConvertTo-CsvField $Detail)) -join ',')
    }
    & $emit 'start' 0 '' ('interval=' + $IntervalSeconds + ' dnsEvery=' + $DnsEverySeconds)
    $history = @{}
    $endpointsSeen = @{}
    $dnsState = ''
    $dnsSince = [DateTime]::UtcNow
    $lastRecord = [int64]-1
    $nextDns = [DateTime]::UtcNow
    $end = [DateTime]::UtcNow.AddHours($DurationHours)
    $dnsCache = @(Get-CimInstance -ClassName Win32_Service -Filter "Name='Dnscache'" | ForEach-Object { [int]$_.ProcessId })
    $taken = 0
    Write-Output ('network watch writing ' + $OutCsv)
    while ($true) {
        $watched = Get-Watched -NamePattern $Pattern -Ids $ProcessId
        foreach ($change in @(Add-WatchSample -History $history -Watched $watched -Now ([DateTime]::UtcNow))) {
            & $emit $change.kind $change.pid $change.name $change.detail
        }
        $ids = [uint32[]]@($watched.Keys | ForEach-Object { [uint32]$_ })
        if ($ids.Count -gt 0) {
            # "No endpoint of this process" is an ObjectNotFound error; any other error is a failed read, reported
            # (N3-F07R-07), never taken as "no endpoint".
            $tcpErrors = $null
            $tcp = @(Get-NetTCPConnection -OwningProcess $ids -ErrorAction SilentlyContinue -ErrorVariable tcpErrors)
            foreach ($p in @(Get-WatchEndpointReadProblem -Errors @($tcpErrors))) { & $emit 'endpointerror' 0 'TCP' $p }
            foreach ($c in $tcp) {
                $detail = 'TCP ' + $c.LocalPort + ' -> ' + $c.RemoteAddress + ':' + $c.RemotePort + ' ' + $c.State
                $key = [string]$c.OwningProcess + '|' + $detail
                $owner = if ($watched.ContainsKey([int]$c.OwningProcess)) { $watched[[int]$c.OwningProcess][0] } else { '' }
                if (-not $endpointsSeen.ContainsKey($key)) { $endpointsSeen[$key] = $true; & $emit 'endpoint' ([int]$c.OwningProcess) $owner $detail }
            }
            $udpErrors = $null
            $udp = @(Get-NetUDPEndpoint -OwningProcess $ids -ErrorAction SilentlyContinue -ErrorVariable udpErrors)
            foreach ($p in @(Get-WatchEndpointReadProblem -Errors @($udpErrors))) { & $emit 'endpointerror' 0 'UDP' $p }
            foreach ($u in $udp) {
                $detail = 'UDP ' + $u.LocalAddress + ':' + $u.LocalPort
                $key = [string]$u.OwningProcess + '|' + $detail
                $owner = if ($watched.ContainsKey([int]$u.OwningProcess)) { $watched[[int]$u.OwningProcess][0] } else { '' }
                if (-not $endpointsSeen.ContainsKey($key)) { $endpointsSeen[$key] = $true; & $emit 'endpoint' ([int]$u.OwningProcess) $owner $detail }
            }
        }
        $now = [DateTime]::UtcNow
        if ($now -ge $nextDns) {
            $state = Get-DnsLogState $DnsLog
            if ($state -cne $dnsState) { $dnsState = $state; & $emit 'dnslog' 0 $DnsLog $state }
            if ($state -ceq 'enabled') {
                try {
                    $read = Read-WatchDnsEvent -Log $DnsLog -Since $dnsSince -After $lastRecord
                    $lost = Get-WatchDnsLoss -LastRecord $lastRecord -FirstRecord $read.first -Reset:$read.reset
                    if ($lost -lt 0) { & $emit 'dnslost' 0 $DnsLog 'reset' }
                    elseif ($lost -gt 0) { & $emit 'dnslost' 0 $DnsLog ('records=' + $lost) }
                    $clients = 0
                    foreach ($e in $read.events) {
                        if (($e.pid -ne 0) -and (@($dnsCache) -notcontains $e.pid)) { $clients += 1 }
                    }
                    foreach ($a in @(Get-WatchDnsAttribution -History $history -Events $read.events)) { & $emit 'dns' $a.pid $a.name ([string]$a.count) }
                    & $emit 'dnsread' 0 $DnsLog ('events=' + @($read.events).Count + ' clients=' + $clients + ' first=' + $read.first + ' last=' + $read.last)
                    if ($read.last -ge 0) { $lastRecord = $read.last }
                }
                catch { & $emit 'dnserror' 0 $DnsLog ($_.Exception.GetType().Name + ': ' + ($_.Exception.Message -replace '[\r\n]+', ' ')) }
            }
            $dnsSince = $now
            & $emit 'sample' 0 '' ('processes=' + $watched.Count)
            $nextDns = $now.AddSeconds($DnsEverySeconds)
        }
        $writer.Flush()
        $taken += 1
        if ((($Samples -gt 0) -and ($taken -ge $Samples)) -or (($Samples -eq 0) -and ([DateTime]::UtcNow -ge $end))) { break }
        Start-Sleep -Seconds $IntervalSeconds
    }
    # The last sample closes the time span the summary measures.
    & $emit 'sample' 0 '' 'end'
}
finally { $writer.Dispose() }
Exit-WithSummary -Path $OutCsv -Hours $DurationHours
