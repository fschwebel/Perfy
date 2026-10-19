# Decisions of the SG6-09 no-network watch (scripts\dev\network-watch.ps1; SG6D-F08, DEC-148 item 3): which Perfy
# process a DNS event belongs to (every Perfy process seen during the watch, with the time it was seen, N3-F07R-05),
# events lost in the circular DNS Client log and endpoint reads that failed (N3-F07R-07), and the summary of a watch
# CSV with its coverage (one run, no gap longer than two DNS reads). They take their inputs as data, so the behaviour
# tests give them fixed processes, events and rows; only Read-WatchDnsEvent and network-watch.ps1 read this machine.
# This file is ASCII only and runs on Windows PowerShell 5.1 and PowerShell 7.
Set-StrictMode -Version 3.0

$script:Inv = [System.Globalization.CultureInfo]::InvariantCulture

function Get-WatchUtcText {
    <#
    .SYNOPSIS
    A time as the watch writes it: UTC, invariant culture, seconds.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][DateTime]$Time)
    return $Time.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $script:Inv)
}

function Add-WatchSample {
    <#
    .SYNOPSIS
    Adds one sample of the watched processes to the history and returns what changed: a 'process' row for each
    process first seen and a 'gone' row for each process of the history no longer seen.
    .DESCRIPTION
    -Watched maps a process ID to @(image name, start UTC text, start UTC time). The history maps 'pid|start' to a
    record {pid, name, startText, start, last, gone}: a process is identified by its ID and its start time, so a
    reused ID is a new record. 'gone' is the time of the first sample without the process (it ended before it), and
    a record is never removed: a DNS event is attributed to it later by its time (Find-WatchOwner).
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param(
        [Parameter(Mandatory)][hashtable]$History,
        [Parameter(Mandatory)][hashtable]$Watched,
        [Parameter(Mandatory)][DateTime]$Now
    )
    $changes = New-Object System.Collections.ArrayList
    $present = @{}
    foreach ($id in @($Watched.Keys)) {
        $entry = $Watched[$id]
        $key = [string]$id + '|' + [string]$entry[1]
        $present[$key] = $true
        if ($History.ContainsKey($key)) {
            $History[$key].last = $Now
            continue
        }
        $History[$key] = [pscustomobject]@{ pid = [int]$id; name = [string]$entry[0]; startText = [string]$entry[1]; start = ([DateTime]$entry[2]).ToUniversalTime(); last = $Now; gone = $null }
        $null = $changes.Add([pscustomobject]@{ kind = 'process'; pid = [int]$id; name = [string]$entry[0]; detail = [string]$entry[1] })
    }
    foreach ($key in @($History.Keys)) {
        $h = $History[$key]
        if (($null -eq $h.gone) -and -not $present.ContainsKey($key)) {
            $h.gone = $Now
            $null = $changes.Add([pscustomobject]@{ kind = 'gone'; pid = $h.pid; name = $h.name; detail = $h.startText })
        }
    }
    return $changes.ToArray()
}

function Find-WatchOwner {
    <#
    .SYNOPSIS
    The history record of the Perfy process that had the process ID at the time (from its start, with 1 s for the
    clock's granularity, to the first sample without it), or $null.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][hashtable]$History,
        [Parameter(Mandatory)][int]$Id,
        [Parameter(Mandatory)][DateTime]$Time
    )
    $t = $Time.ToUniversalTime()
    foreach ($h in @($History.Values)) {
        if ($h.pid -ne $Id) { continue }
        if ($t -lt $h.start.AddSeconds(-1)) { continue }
        if (($null -ne $h.gone) -and ($t -gt $h.gone)) { continue }
        return $h
    }
    return $null
}

function Get-WatchDnsAttribution {
    <#
    .SYNOPSIS
    The DNS events of Perfy processes, counted per process: {pid, name, start, count} for each history record that
    owned at least one event ({pid, time} each) at its time.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param(
        [Parameter(Mandatory)][hashtable]$History,
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Events
    )
    $counts = [ordered]@{}
    foreach ($e in $Events) {
        $owner = Find-WatchOwner -History $History -Id ([int]$e.pid) -Time ([DateTime]$e.time)
        if ($null -eq $owner) { continue }
        $key = [string]$owner.pid + '|' + $owner.startText
        if ($counts.Contains($key)) { $counts[$key].count += 1 }
        else { $counts[$key] = [pscustomobject]@{ pid = $owner.pid; name = $owner.name; start = $owner.startText; count = 1 } }
    }
    return @($counts.Values)
}

function Get-WatchDnsLoss {
    <#
    .SYNOPSIS
    The number of DNS Client events overwritten in the circular log between two reads: the read after record
    -LastRecord (-1: no record read yet) starts at -FirstRecord (-1: no event read), so the records in between were
    lost. A log cleared or restarted since the last read (-Reset) counts as a loss of unknown size (-1).
    #>
    [CmdletBinding()]
    [OutputType([int64])]
    param(
        [Parameter(Mandatory)][int64]$LastRecord,
        [Parameter(Mandatory)][int64]$FirstRecord,
        [switch]$Reset
    )
    if ($Reset) { return [int64]-1 }
    if (($LastRecord -lt 0) -or ($FirstRecord -lt 0)) { return [int64]0 }
    if ($FirstRecord -gt ($LastRecord + 1)) { return [int64]($FirstRecord - $LastRecord - 1) }
    return [int64]0
}

function Read-WatchDnsEvent {
    <#
    .SYNOPSIS
    Reads the DNS Client events after record -After (or, when -After is -1 or the log was cleared since, the events
    since -Since) and returns {events: {pid, time, record} each, first, last, reset}. Only the process ID, the time
    and the record number of each event are read (an EventLogReader, so no event text is formatted).
    .DESCRIPTION
    reset is true when the log's newest record is older than -After (the log was cleared or recreated): the events
    are then read by time, and the caller reports the loss. A log that cannot be read throws.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Log,
        [Parameter(Mandatory)][DateTime]$Since,
        [Parameter(Mandatory)][int64]$After
    )
    $info = [System.Diagnostics.Eventing.Reader.EventLogSession]::GlobalSession.GetLogInformation($Log, [System.Diagnostics.Eventing.Reader.PathType]::LogName)
    $reset = $false
    if (($After -ge 0) -and ($null -ne $info.OldestRecordNumber) -and ($null -ne $info.RecordCount)) {
        $newest = [int64]$info.OldestRecordNumber + [int64]$info.RecordCount - 1
        if ($newest -lt $After) { $reset = $true }
    }
    if (($After -ge 0) -and -not $reset) {
        $xpath = '*[System[(EventRecordID > ' + $After.ToString($script:Inv) + ')]]'
    }
    else {
        $xpath = '*[System[TimeCreated[@SystemTime>=''' + $Since.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ss.fffZ', $script:Inv) + ''']]]'
    }
    $events = New-Object System.Collections.ArrayList
    $first = [int64]-1
    $last = [int64]-1
    $query = New-Object System.Diagnostics.Eventing.Reader.EventLogQuery($Log, [System.Diagnostics.Eventing.Reader.PathType]::LogName, $xpath)
    $reader = New-Object System.Diagnostics.Eventing.Reader.EventLogReader($query)
    try {
        while ($null -ne ($e = $reader.ReadEvent())) {
            try {
                $record = if ($null -eq $e.RecordId) { [int64]-1 } else { [int64]$e.RecordId }
                if (($record -ge 0) -and (($first -lt 0) -or ($record -lt $first))) { $first = $record }
                if ($record -gt $last) { $last = $record }
                $time = if ($null -eq $e.TimeCreated) { [DateTime]::UtcNow } else { ([DateTime]$e.TimeCreated).ToUniversalTime() }
                $id = if ($null -eq $e.ProcessId) { 0 } else { [int]$e.ProcessId }
                $null = $events.Add([pscustomobject]@{ pid = $id; time = $time; record = $record })
            }
            finally { $e.Dispose() }
        }
    }
    finally { $reader.Dispose() }
    return [pscustomobject]@{ events = $events.ToArray(); first = $first; last = $last; reset = $reset }
}

function Get-WatchEndpointReadProblem {
    <#
    .SYNOPSIS
    The errors of an endpoint read (Get-NetTCPConnection or Get-NetUDPEndpoint with -ErrorVariable) that are not
    "no endpoint of this process" (category ObjectNotFound, the only expected error): each as 'category: message'.
    A failed read is evidence of nothing, never "no endpoint" (N3-F07R-07).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([AllowNull()][AllowEmptyCollection()][object[]]$Errors)
    $out = New-Object System.Collections.ArrayList
    foreach ($e in @($Errors)) {
        if ($null -eq $e) { continue }
        $category = if ($e -is [System.Management.Automation.ErrorRecord]) { [string]$e.CategoryInfo.Category } else { 'NotSpecified' }
        if ($category -ceq 'ObjectNotFound') { continue }
        $message = if ($e -is [System.Management.Automation.ErrorRecord]) { $e.Exception.Message } else { [string]$e }
        $null = $out.Add($category + ': ' + ($message -replace '[\r\n]+', ' ').Trim())
    }
    return [string[]]@($out)
}

function Get-WatchCoverage {
    <#
    .SYNOPSIS
    The coverage of a watch CSV: {coveredHours, boundSeconds, gaps, restarts, starts}. The heartbeat rows ('start',
    'sample', 'dnsread') must follow each other within -BoundSeconds (default: twice the largest dnsEvery of the
    'start' rows, else 120 s); a longer interval (a sleep, a stopped watch) is a gap and is not counted as covered,
    and every 'start' row after the first is a restart (the watch appends to an existing CSV).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Rows,
        [int]$BoundSeconds = 0
    )
    $starts = @($Rows | Where-Object { $_.kind -ceq 'start' } | Sort-Object -Property { ConvertFrom-WatchUtc $_.utc })
    if ($BoundSeconds -le 0) {
        $every = 0
        foreach ($s in $starts) {
            if (($s.detail -cmatch '(\A| )dnsEvery=([0-9]{1,5})( |\z)') -and ([int]$Matches[2] -gt $every)) { $every = [int]$Matches[2] }
        }
        $BoundSeconds = if ($every -gt 0) { 2 * $every } else { 120 }
    }
    $beats = @($Rows | Where-Object { @('start', 'sample', 'dnsread') -ccontains $_.kind } | ForEach-Object { ConvertFrom-WatchUtc $_.utc } | Sort-Object)
    $covered = 0.0
    $gaps = New-Object System.Collections.ArrayList
    for ($i = 1; $i -lt $beats.Count; $i++) {
        $delta = ($beats[$i] - $beats[$i - 1]).TotalSeconds
        if ($delta -le $BoundSeconds) { $covered += $delta }
        else { $null = $gaps.Add((Get-WatchUtcText $beats[$i - 1]) + ' to ' + (Get-WatchUtcText $beats[$i]) + ' (' + [Math]::Round($delta).ToString($script:Inv) + ' s)') }
    }
    $restarts = @($starts | Select-Object -Skip 1 | ForEach-Object { [string]$_.utc })
    return [pscustomobject]@{ coveredHours = ($covered / 3600.0); boundSeconds = $BoundSeconds; gaps = [string[]]@($gaps); restarts = [string[]]$restarts; starts = $starts.Count }
}

function ConvertFrom-WatchUtc {
    <#
    .SYNOPSIS
    Parses a UTC time of the watch CSV (invariant culture); an unreadable time is an error.
    #>
    [CmdletBinding()]
    [OutputType([DateTime])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    return [DateTime]::Parse($Text, $script:Inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal)
}

function Get-WatchSummary {
    <#
    .SYNOPSIS
    Judges the rows of a watch CSV and returns {summary, lines, code}: summary the record written as JSON, lines the
    text summary, code 0 when every criterion is met and 1 otherwise.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Rows,
        [Parameter(Mandatory)][double]$Hours,
        [string]$File = ''
    )
    $times = @($Rows | ForEach-Object { ConvertFrom-WatchUtc $_.utc } | Sort-Object)
    $coverage = Get-WatchCoverage -Rows $Rows
    $of = { param([string]$Kind) @($Rows | Where-Object { $_.kind -ceq $Kind }) }
    $endpoints = @(& $of 'endpoint')
    $endpointErrors = @(& $of 'endpointerror')
    $dns = @(& $of 'dns')
    $dnsErrors = @(& $of 'dnserror')
    $dnsLost = @(& $of 'dnslost')
    $states = @(& $of 'dnslog' | ForEach-Object { $_.detail } | Sort-Object -Unique)
    $clients = 0
    foreach ($r in (& $of 'dnsread')) { if ($r.detail -cmatch '(\A| )clients=([0-9]+)( |\z)') { $clients += [int]$Matches[2] } }
    $criteria = [ordered]@{
        ('watched for at least ' + $Hours.ToString('0.#', $script:Inv) + ' h') = ($coverage.coveredHours -ge $Hours)
        ('one run without a restart or a gap of more than ' + $coverage.boundSeconds + ' s') = (($coverage.starts -ge 1) -and ($coverage.gaps.Count -eq 0) -and ($coverage.restarts.Count -eq 0))
        'every endpoint read succeeded' = ($endpointErrors.Count -eq 0)
        'no TCP or UDP endpoint of a Perfy process' = ($endpoints.Count -eq 0)
        'the DNS Client log enabled for the whole watch' = (($states.Count -eq 1) -and ($states[0] -ceq 'enabled'))
        'every DNS read succeeded and no event was lost' = (($dnsErrors.Count -eq 0) -and ($dnsLost.Count -eq 0))
        'the DNS events name their querying process' = ($clients -gt 0)
        'no DNS query by a Perfy process' = ($dns.Count -eq 0)
    }
    $summary = [ordered]@{
        file              = $File
        first             = $(if ($times.Count -gt 0) { Get-WatchUtcText $times[0] } else { '' })
        last              = $(if ($times.Count -gt 0) { Get-WatchUtcText $times[-1] } else { '' })
        coveredHours      = [Math]::Round($coverage.coveredHours, 2)
        gapBoundSeconds   = $coverage.boundSeconds
        gaps              = $coverage.gaps
        restarts          = $coverage.restarts
        processes         = @(& $of 'process').Count
        endpoints         = $endpoints.Count
        endpointReadFails = $endpointErrors.Count
        dnsQueriesByPerfy = $dns.Count
        dnsReadFails      = $dnsErrors.Count
        dnsLosses         = $dnsLost.Count
        dnsLogStates      = [string[]]$states
        dnsClientEvents   = $clients
        criteria          = $criteria
    }
    $lines = New-Object System.Collections.ArrayList
    $null = $lines.Add('network watch ' + $summary.first + ' to ' + $summary.last + ' (' + $summary.coveredHours.ToString('0.##', $script:Inv) + ' h covered), ' + $summary.processes + ' Perfy processes')
    $ok = $true
    foreach ($k in $criteria.Keys) {
        $null = $lines.Add($(if ($criteria[$k]) { 'met' } else { 'NOT MET' }) + ': ' + $k)
        if (-not $criteria[$k]) { $ok = $false }
    }
    foreach ($g in $coverage.gaps) { $null = $lines.Add('gap: ' + $g) }
    foreach ($s in $coverage.restarts) { $null = $lines.Add('restart: ' + $s) }
    foreach ($e in $endpointErrors) { $null = $lines.Add('endpoint read failed: ' + $e.utc + ' ' + $e.name + ' ' + $e.detail) }
    foreach ($e in $endpoints) { $null = $lines.Add('endpoint: ' + $e.utc + ' ' + $e.name + ' ' + $e.pid + ' ' + $e.detail) }
    foreach ($e in $dnsErrors) { $null = $lines.Add('DNS read failed: ' + $e.utc + ' ' + $e.detail) }
    foreach ($e in $dnsLost) { $null = $lines.Add('DNS events lost: ' + $e.utc + ' ' + $e.detail) }
    foreach ($d in $dns) { $null = $lines.Add('dns: ' + $d.utc + ' ' + $d.name + ' ' + $d.pid + ' ' + $d.detail + ' event(s)') }
    return [pscustomobject]@{ summary = $summary; lines = [string[]]@($lines); code = $(if ($ok) { 0 } else { 1 }) }
}

Export-ModuleMember -Function Get-WatchUtcText, Add-WatchSample, Find-WatchOwner, Get-WatchDnsAttribution, Get-WatchDnsLoss, Read-WatchDnsEvent,
    Get-WatchEndpointReadProblem, Get-WatchCoverage, ConvertFrom-WatchUtc, Get-WatchSummary
