# Registers, or removes with -Unregister, the per-user scheduled tasks of the M2c one-week lossless capture
# (docs/dev/runs/M2c-capture.md, docs/design/storage.md section 13). Run it non-elevated, as the user whose
# session is captured; it refuses an elevated session.
#
# Register:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\capture-task.ps1 `
#       -Collector <release perfy-collector.exe> -Sha256 <its audited SHA-256> [-Until <yyyy-MM-ddTHH:mm:ssZ>]
#   1. copies the collector, after checking its SHA-256, to <Root>\bin\perfy-collector-<12 hex>.exe, and
#      notify.ps1 to <Root>\bin\notify.ps1 (Root: %LOCALAPPDATA%\Perfy\capture), and checks both copies;
#   2. registers the task 'Perfy M2c capture' for the current user only (principal and triggers by SID,
#      InteractiveToken: runs only while the user is logged on, never elevated, no stored password). It starts
#      at logon (30 s delay, then every 5 min while the user stays logged on, so a host that stopped is started
#      again; the host's lock makes a second instance impossible and MultipleInstancesPolicy IgnoreNew skips a
#      start while one runs) and 30 s after each resume from sleep or hibernation, until -Until. Settings: no
#      execution time limit, priority 4 (normal), battery conditions off, restart on failure every minute; a time
#      trigger also repeats every 5 min from registration to -Until, so a stopped host restarts before any logon;
#   3. registers 'Perfy M2c capture end notice': once, 2 min after -Until, notify.ps1 shows a toast;
#   4. starts the capture task at once.
#   The collector runs: --console --data-dir <Root>\data --pipe perfy-dev-<pid>-<16 hex> --lossless
#   --lossless-max-gb <MaxGb> --min-free-gb <MinFreeGb> --until <Until> --interval-s 60 (in a console window).
#
# Unregister:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\capture-task.ps1 -Unregister
#   creates <Root>\data\stop (the host stops cleanly within a second and never runs again while it exists),
#   waits up to 30 s for the capture task to stop running, then deletes both tasks. The data stays.
#
# -WhatIf validates the task definitions with the Task Scheduler (TASK_VALIDATE_ONLY) and records the exact
# definitions and command line in the result JSON, without copying, creating or registering anything.
# Result JSON: -ResultPath, default target\admin-logs\capture-task-<UTC>.result.json in the repository.
# Exit code: 0 done; 1 a step failed; 2 a precondition failed (elevated session, hash mismatch, bad -Until,
# a task or a different binary already there).
[CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Register')]
param(
    [Parameter(ParameterSetName = 'Register', Mandatory)][string]$Collector,
    [Parameter(ParameterSetName = 'Register', Mandatory)][string]$Sha256,
    [Parameter(ParameterSetName = 'Register')][string]$Until = '',
    [Parameter(ParameterSetName = 'Register')][ValidateRange(1, 100000)][int]$MaxGb = 20,
    [Parameter(ParameterSetName = 'Register')][ValidateRange(1, 100000)][int]$MinFreeGb = 50,
    [Parameter(ParameterSetName = 'Unregister', Mandatory)][switch]$Unregister,
    [string]$Root = '',
    [string]$TaskName = 'Perfy M2c capture',
    [string]$ResultPath = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$started = [DateTime]::UtcNow
if ($Root -eq '') { $Root = Join-Path $env:LOCALAPPDATA 'Perfy\capture' }
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($ResultPath -eq '') {
    $ResultPath = Join-Path $repo ('target\admin-logs\capture-task-' + $started.ToString('yyyyMMddTHHmmssZ', $inv) + '.result.json')
}
$noticeName = $TaskName + ' end notice'
$steps = New-Object System.Collections.ArrayList
$result = [ordered]@{
    script     = 'capture-task.ps1'
    gitRevision = $null
    startUtc   = $started.ToString('o', $inv)
    endUtc     = $null
    elevated   = $false
    whatIf     = [bool]$WhatIfPreference
    mode       = $PSCmdlet.ParameterSetName
    root       = $Root
    steps      = $steps
    exitCode   = 0
}

function Add-Step([string]$Name, [bool]$Ok, [string]$Detail) {
    $null = $steps.Add([ordered]@{ name = $Name; ok = $Ok; detail = $Detail })
}

function Write-Result([int]$Code) {
    $result.exitCode = $Code
    $result.endUtc = [DateTime]::UtcNow.ToString('o', $inv)
    $dir = Split-Path -Parent $ResultPath
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir -WhatIf:$false }
    $json = $result | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($ResultPath, $json, (New-Object System.Text.UTF8Encoding $false))
    Write-Output ('result: ' + $ResultPath)
    exit $Code
}

function Get-Sha256Hex([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try { $bytes = $sha.ComputeHash($stream) } finally { $stream.Dispose(); $sha.Dispose() }
    return (($bytes | ForEach-Object { $_.ToString('x2', $inv) }) -join '')
}

function ConvertTo-XmlText([string]$Text) {
    return [System.Security.SecurityElement]::Escape($Text)
}

# The task definition (Task Scheduler schema 1.4). Every value is escaped; the principal and the logon trigger
# name the user by SID.
function ConvertTo-TaskXml([string]$Sid, [string]$Description, [string]$Triggers, [string]$Settings, [string]$Command, [string]$Arguments, [string]$WorkingDirectory) {
    return @(
        '<?xml version="1.0" encoding="UTF-16"?>'
        '<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">'
        ('  <RegistrationInfo><Description>' + (ConvertTo-XmlText $Description) + '</Description></RegistrationInfo>')
        ('  <Triggers>' + $Triggers + '</Triggers>')
        '  <Principals>'
        '    <Principal id="Author">'
        ('      <UserId>' + (ConvertTo-XmlText $Sid) + '</UserId>')
        '      <LogonType>InteractiveToken</LogonType>'
        '      <RunLevel>LeastPrivilege</RunLevel>'
        '    </Principal>'
        '  </Principals>'
        ('  <Settings>' + $Settings + '</Settings>')
        '  <Actions Context="Author">'
        '    <Exec>'
        ('      <Command>' + (ConvertTo-XmlText $Command) + '</Command>')
        ('      <Arguments>' + (ConvertTo-XmlText $Arguments) + '</Arguments>')
        ('      <WorkingDirectory>' + (ConvertTo-XmlText $WorkingDirectory) + '</WorkingDirectory>')
        '    </Exec>'
        '  </Actions>'
        '</Task>'
) -join "`r`n"
}

# TASK_VALIDATE_ONLY (0x1) or TASK_CREATE (0x2), with TASK_LOGON_INTERACTIVE_TOKEN (3) and no password.
function Register-TaskXml($Folder, [string]$Name, [string]$Xml, [int]$Flags) {
    $null = $Folder.RegisterTask($Name, $Xml, $Flags, $null, $null, 3, $null)
}

function Get-Task($Folder, [string]$Name) {
    try { return $Folder.GetTask($Name) } catch { return $null }
}

try { $result.gitRevision = (& git -C $repo rev-parse HEAD 2>$null) } catch { $result.gitRevision = $null }
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$result.elevated = (New-Object System.Security.Principal.WindowsPrincipal $identity).IsInRole([System.Security.Principal.SecurityIdentifier]'S-1-5-32-544')
if ($result.elevated) {
    Add-Step -Name 'non-elevated session' -Ok $false -Detail 'run this script from the non-elevated session of the user to capture'
    Write-Result 2
}
$service = New-Object -ComObject Schedule.Service
$service.Connect()
$folder = $service.GetFolder('\')
$dataDir = Join-Path $Root 'data'
$binDir = Join-Path $Root 'bin'

if ($Unregister) {
    $stopFile = Join-Path $dataDir 'stop'
    if (Test-Path -LiteralPath $dataDir -PathType Container) {
        if ($PSCmdlet.ShouldProcess($stopFile, 'create the stop file')) {
            [System.IO.File]::WriteAllText($stopFile, '')
        }
        Add-Step -Name 'stop file' -Ok $true -Detail $stopFile
    } else {
        Add-Step -Name 'stop file' -Ok $true -Detail ('no data directory ' + $dataDir)
    }
    $task = Get-Task $folder $TaskName
    if ($null -ne $task -and -not $WhatIfPreference) {
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ($task.State -eq 4 -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 500 }
        Add-Step -Name 'capture stopped' -Ok ($task.State -ne 4) -Detail ('task state ' + $task.State.ToString($inv))
    }
    $code = 0
    foreach ($name in @($TaskName, $noticeName)) {
        if ($null -eq (Get-Task $folder $name)) {
            Add-Step -Name ('delete ' + $name) -Ok $true -Detail 'not registered'
            continue
        }
        if ($PSCmdlet.ShouldProcess($name, 'delete the scheduled task')) {
            try { $folder.DeleteTask($name, 0); Add-Step -Name ('delete ' + $name) -Ok $true -Detail 'deleted' }
            catch { Add-Step -Name ('delete ' + $name) -Ok $false -Detail $_.Exception.Message; $code = 1 }
        } else {
            Add-Step -Name ('delete ' + $name) -Ok $true -Detail 'what if'
        }
    }
    Write-Result $code
}

# Preconditions: the end time, the collector and its hash, no task or different binary already there.
$now = [DateTime]::UtcNow
if ($Until -eq '') {
    $end = $now.AddDays(7)
    $end = (New-Object DateTime ($end.Year, $end.Month, $end.Day, $end.Hour, 0, 0, [DateTimeKind]::Utc)).AddHours(1)
} else {
    $parsed = [DateTime]::MinValue
    $styles = [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal
    if (-not [DateTime]::TryParseExact($Until, 'yyyy-MM-ddTHH:mm:ssZ', $inv, $styles, [ref]$parsed)) {
        Add-Step -Name 'end time' -Ok $false -Detail ('-Until must look like 2026-10-11T18:00:00Z, not ' + $Until)
        Write-Result 2
    }
    $end = $parsed
}
if ($end -le $now.AddHours(1) -or $end -gt $now.AddDays(31)) {
    Add-Step -Name 'end time' -Ok $false -Detail ('the end time must be between 1 hour and 31 days from now: ' + $end.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv))
    Write-Result 2
}
$untilText = $end.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
$result.until = $untilText
Add-Step -Name 'end time' -Ok $true -Detail $untilText
if (-not (Test-Path -LiteralPath $Collector -PathType Leaf)) {
    Add-Step -Name 'collector' -Ok $false -Detail ('not found: ' + $Collector)
    Write-Result 2
}
$expected = $Sha256.ToLowerInvariant()
$actual = Get-Sha256Hex (Get-Item -LiteralPath $Collector).FullName
if ($actual -cne $expected) {
    Add-Step -Name 'collector hash' -Ok $false -Detail ('SHA-256 ' + $actual + ', expected ' + $expected)
    Write-Result 2
}
Add-Step -Name 'collector hash' -Ok $true -Detail $actual
foreach ($name in @($TaskName, $noticeName)) {
    if ($null -ne (Get-Task $folder $name)) {
        Add-Step -Name ('task ' + $name) -Ok $false -Detail 'already registered: run with -Unregister first'
        Write-Result 2
    }
}
$exe = Join-Path $binDir ('perfy-collector-' + $actual.Substring(0, 12) + '.exe')
$notify = Join-Path $binDir 'notify.ps1'
$notifySource = Join-Path $PSScriptRoot 'notify.ps1'
$notifyHash = Get-Sha256Hex $notifySource
foreach ($pair in @(@($exe, $actual), @($notify, $notifyHash))) {
    if ((Test-Path -LiteralPath $pair[0]) -and ((Get-Sha256Hex $pair[0]) -cne $pair[1])) {
        Add-Step -Name 'binaries' -Ok $false -Detail ('a different file is already at ' + $pair[0])
        Write-Result 2
    }
}

# The definitions.
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
$random = New-Object byte[] 8
$rng.GetBytes($random)
$rng.Dispose()
$pipe = 'perfy-dev-' + $PID.ToString($inv) + '-' + (($random | ForEach-Object { $_.ToString('x2', $inv) }) -join '')
$arguments = '--console --data-dir "' + $dataDir + '" --pipe ' + $pipe + ' --lossless --lossless-max-gb ' + $MaxGb.ToString($inv) +
    ' --min-free-gb ' + $MinFreeGb.ToString($inv) + ' --until ' + $untilText + ' --interval-s 60'
$resume = '<QueryList><Query Id="0" Path="System"><Select Path="System">' +
    "*[System[Provider[@Name='Microsoft-Windows-Power-Troubleshooter'] and EventID=1]]" + '</Select></Query></QueryList>'
# The logon trigger's repetition only runs after a logon; registering starts the task directly, so a time
# trigger repeats every 5 min from registration to -Until as well (a host that stopped, for example killed,
# is started again without waiting for the next logon; measured 2026-10-04: no restart in 6 min without it).
$repeatFrom = [DateTime]::UtcNow.AddMinutes(1).ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
$triggers = '<LogonTrigger><EndBoundary>' + $untilText + '</EndBoundary><Enabled>true</Enabled><UserId>' + $sid +
    '</UserId><Delay>PT30S</Delay><Repetition><Interval>PT5M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition></LogonTrigger>' +
    '<EventTrigger><EndBoundary>' + $untilText + '</EndBoundary><Enabled>true</Enabled><Subscription>' + (ConvertTo-XmlText $resume) +
    '</Subscription><Delay>PT30S</Delay></EventTrigger>' +
    '<TimeTrigger><StartBoundary>' + $repeatFrom + '</StartBoundary><EndBoundary>' + $untilText +
    '</EndBoundary><Enabled>true</Enabled><Repetition><Interval>PT5M</Interval><StopAtDurationEnd>false</StopAtDurationEnd>' +
    '</Repetition></TimeTrigger>'
$common = '<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>' +
    '<AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>true</StartWhenAvailable>' +
    '<RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable><IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd>' +
    '<RestartOnIdle>false</RestartOnIdle></IdleSettings><AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled>' +
    '<Hidden>false</Hidden><RunOnlyIfIdle>false</RunOnlyIfIdle><WakeToRun>false</WakeToRun>'
$settings = '<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>' + $common +
    '<ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority><RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>'
$captureXml = ConvertTo-TaskXml -Sid $sid -Description ('Perfy M2c one-week lossless capture until ' + $untilText + ' (docs/dev/runs/M2c-capture.md).') -Triggers $triggers -Settings $settings -Command $exe -Arguments $arguments -WorkingDirectory $Root
$noticeAt = $end.AddMinutes(2).ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
$powershell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$noticeArguments = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $notify +
    '" -Title "Perfy capture ended" -Message "The M2c lossless capture ended at ' + $untilText + '. Data: ' + $dataDir + '"'
$noticeSettings = '<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>' + $common + '<ExecutionTimeLimit>PT5M</ExecutionTimeLimit><Priority>7</Priority>'
$noticeXml = ConvertTo-TaskXml -Sid $sid -Description ('Toast at the end of the Perfy M2c capture (' + $untilText + ').') -Triggers ('<TimeTrigger><StartBoundary>' + $noticeAt + '</StartBoundary><Enabled>true</Enabled></TimeTrigger>') -Settings $noticeSettings -Command $powershell -Arguments $noticeArguments -WorkingDirectory $Root
$result.capture = [ordered]@{ name = $TaskName; command = $exe; arguments = $arguments; workingDirectory = $Root; xml = $captureXml }
$result.notice = [ordered]@{ name = $noticeName; at = $noticeAt; command = $powershell; arguments = $noticeArguments; xml = $noticeXml }
$result.sid = $sid

try {
    Register-TaskXml -Folder $folder -Name $TaskName -Xml $captureXml -Flags 1
    Register-TaskXml -Folder $folder -Name $noticeName -Xml $noticeXml -Flags 1
    Add-Step -Name 'validate the definitions' -Ok $true -Detail 'TASK_VALIDATE_ONLY accepted both'
} catch {
    Add-Step -Name 'validate the definitions' -Ok $false -Detail $_.Exception.Message
    Write-Result 1
}

try {
    if ($PSCmdlet.ShouldProcess($binDir, 'copy the collector and notify.ps1')) {
        if (-not (Test-Path -LiteralPath $binDir)) { $null = New-Item -ItemType Directory -Path $binDir }
        foreach ($pair in @(@($Collector, $exe, $actual), @($notifySource, $notify, $notifyHash))) {
            if (-not (Test-Path -LiteralPath $pair[1])) { Copy-Item -LiteralPath $pair[0] -Destination $pair[1] }
            if ((Get-Sha256Hex $pair[1]) -cne $pair[2]) { throw ('the copy ' + $pair[1] + ' does not have the expected SHA-256') }
        }
        if (-not (Test-Path -LiteralPath $dataDir)) { $null = New-Item -ItemType Directory -Path $dataDir }
        Add-Step -Name 'copy' -Ok $true -Detail ($exe + '; ' + $notify)
    } else {
        Add-Step -Name 'copy' -Ok $true -Detail 'what if'
    }
    if ($PSCmdlet.ShouldProcess($TaskName + ', ' + $noticeName, 'register the scheduled tasks')) {
        Register-TaskXml -Folder $folder -Name $TaskName -Xml $captureXml -Flags 2
        Register-TaskXml -Folder $folder -Name $noticeName -Xml $noticeXml -Flags 2
        Add-Step -Name 'register' -Ok $true -Detail ('both tasks registered; the end notice at ' + $noticeAt)
    } else {
        Add-Step -Name 'register' -Ok $true -Detail 'what if'
    }
    if ($PSCmdlet.ShouldProcess($TaskName, 'start the capture now')) {
        $null = $folder.GetTask($TaskName).Run($null)
        Add-Step -Name 'start' -Ok $true -Detail 'started now; started again at each logon and resume until the end'
    } else {
        Add-Step -Name 'start' -Ok $true -Detail 'what if'
    }
} catch {
    Add-Step -Name 'register' -Ok $false -Detail $_.Exception.Message
    Write-Result 1
}
Write-Output ('command: "' + $exe + '" ' + $arguments)
Write-Result 0
