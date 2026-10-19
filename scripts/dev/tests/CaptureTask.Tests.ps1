# Non-elevated behaviour tests for scripts\dev\capture-task.ps1 and scripts\dev\notify.ps1 (M2c capture). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. capture-task.ps1 runs only with -WhatIf, in a
# child process of the same shell, on a temporary root with a random fake collector and a task name with a random
# suffix: the Task Scheduler validates the definitions (TASK_VALIDATE_ONLY) but nothing is copied, created or
# registered. notify.ps1 runs only with -WhatIf (no toast is shown).
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$inv = [System.Globalization.CultureInfo]::InvariantCulture
$dev = Split-Path -Parent $PSScriptRoot
$script = Join-Path $dev 'capture-task.ps1'
$notify = Join-Path $dev 'notify.ps1'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-capturetask-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $tmp
$suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
$taskName = 'Perfy test capture ' + $suffix

function Get-Sha256Hex([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try { $bytes = $sha.ComputeHash($stream) } finally { $stream.Dispose(); $sha.Dispose() }
    return (($bytes | ForEach-Object { $_.ToString('x2', $inv) }) -join '')
}

# Runs capture-task.ps1 in a child process of this shell; returns @{ code; result } (result: the parsed JSON).
function Invoke-CaptureTask([string[]]$Arguments) {
    $resultPath = Join-Path $tmp ('result-' + [guid]::NewGuid().ToString('N') + '.json')
    $all = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $script) + $Arguments +
        @('-Root', (Join-Path $tmp 'root'), '-TaskName', $taskName, '-ResultPath', $resultPath)
    $null = & $shell @all
    $code = $LASTEXITCODE
    $parsed = $null
    if (Test-Path -LiteralPath $resultPath) {
        $parsed = [System.IO.File]::ReadAllText($resultPath) | ConvertFrom-Json
    }
    return @{ code = $code; result = $parsed }
}

function Get-Step($Result, [string]$Name) {
    return @($Result.steps | Where-Object { $_.name -eq $Name })
}

function Test-NoTask([string]$Name) {
    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    try { $null = $service.GetFolder('\').GetTask($Name); return $false } catch { return $true }
}

try {
    $fake = Join-Path $tmp 'perfy-collector.exe'
    $bytes = New-Object byte[] 4096
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($bytes)
    $rng.Dispose()
    [System.IO.File]::WriteAllBytes($fake, $bytes)
    $hash = Get-Sha256Hex $fake
    $until = [DateTime]::UtcNow.AddDays(7)
    $until = New-Object DateTime ($until.Year, $until.Month, $until.Day, $until.Hour, 0, 0, [DateTimeKind]::Utc)
    $untilText = $until.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)

    # Register -WhatIf: the definitions are valid for the Task Scheduler and say exactly what was asked.
    $r = Invoke-CaptureTask @('-Collector', $fake, '-Sha256', $hash.ToUpperInvariant(), '-Until', $untilText, '-WhatIf')
    Assert-That ($r.code -eq 0) ('register -WhatIf exits 0, not ' + $r.code)
    if ($null -eq $r.result) { throw 'register -WhatIf wrote no result JSON' }
    $res = $r.result
    Assert-That ($res.whatIf -eq $true) 'the result records -WhatIf'
    Assert-That ($res.elevated -eq $false) 'the test session is not elevated'
    Assert-That ((Get-Step $res 'validate the definitions')[0].ok -eq $true) ('the Task Scheduler accepts both definitions: ' + ((Get-Step $res 'validate the definitions')[0].detail))
    Assert-That ((Get-Step $res 'copy')[0].detail -eq 'what if') 'nothing is copied under -WhatIf'
    Assert-That ((Get-Step $res 'register')[0].detail -eq 'what if') 'nothing is registered under -WhatIf'
    Assert-That ((Get-Step $res 'start')[0].detail -eq 'what if') 'nothing is started under -WhatIf'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $tmp 'root'))) 'the root is not created under -WhatIf'
    Assert-That (Test-NoTask $taskName) 'no capture task exists after -WhatIf'
    Assert-That (Test-NoTask ($taskName + ' end notice')) 'no notice task exists after -WhatIf'

    $root = Join-Path $tmp 'root'
    $exe = Join-Path $root ('bin\perfy-collector-' + $hash.Substring(0, 12) + '.exe')
    Assert-That ($res.capture.command -eq $exe) ('the task runs the hashed copy: ' + $res.capture.command)
    $commandLine = [string]$res.capture.arguments
    $pattern = '^--console --data-dir "' + [regex]::Escape((Join-Path $root 'data')) + '" --pipe perfy-dev-[0-9]{1,10}-[0-9a-f]{16} ' +
        '--lossless --lossless-max-gb 20 --min-free-gb 50 --until ' + [regex]::Escape($untilText) + ' --interval-s 60$'
    Assert-That ($commandLine -match $pattern) ('the exact command line: ' + $commandLine)

    $ns = @{ t = 'http://schemas.microsoft.com/windows/2004/02/mit/task' }
    $xml = [xml]$res.capture.xml
    $principal = (Select-Xml -Xml $xml -XPath '//t:Principal' -Namespace $ns).Node
    Assert-That ($principal.UserId -eq $sid) 'the principal is the current user, by SID'
    Assert-That ($principal.LogonType -eq 'InteractiveToken') 'runs only while the user is logged on, no stored password'
    Assert-That ($principal.RunLevel -eq 'LeastPrivilege') 'never elevated'
    $logon = (Select-Xml -Xml $xml -XPath '//t:LogonTrigger' -Namespace $ns).Node
    Assert-That ($logon.UserId -eq $sid) 'the logon trigger is for the current user only'
    Assert-That ($logon.EndBoundary -eq $untilText) 'the logon trigger ends at -Until'
    Assert-That ($logon.Delay -eq 'PT30S' -and $logon.Repetition.Interval -eq 'PT5M') 'logon: 30 s delay, then every 5 min'
    $resume = (Select-Xml -Xml $xml -XPath '//t:EventTrigger' -Namespace $ns).Node
    Assert-That ($resume.Subscription.Contains("Microsoft-Windows-Power-Troubleshooter'] and EventID=1")) 'resume trigger'
    Assert-That ($resume.EndBoundary -eq $untilText) 'the resume trigger ends at -Until'
    $repeat = (Select-Xml -Xml $xml -XPath '//t:Triggers/t:TimeTrigger' -Namespace $ns).Node
    Assert-That ($null -ne $repeat) 'a time trigger restarts a stopped host before any logon'
    Assert-That ($repeat.Repetition.Interval -eq 'PT5M' -and $repeat.EndBoundary -eq $untilText) 'the time trigger repeats every 5 min until -Until'
    $settings = (Select-Xml -Xml $xml -XPath '//t:Settings' -Namespace $ns).Node
    Assert-That ($settings.MultipleInstancesPolicy -eq 'IgnoreNew') 'one instance'
    Assert-That ($settings.ExecutionTimeLimit -eq 'PT0S') 'no execution time limit'
    Assert-That ($settings.Priority -eq '4') 'normal priority'
    Assert-That ($settings.DisallowStartIfOnBatteries -eq 'false' -and $settings.StopIfGoingOnBatteries -eq 'false') 'battery conditions off'
    Assert-That ($settings.RestartOnFailure.Interval -eq 'PT1M' -and $settings.RestartOnFailure.Count -eq '999') 'restart on failure'
    $exec = (Select-Xml -Xml $xml -XPath '//t:Exec' -Namespace $ns).Node
    Assert-That ($exec.Command -eq $exe -and $exec.Arguments -eq $commandLine -and $exec.WorkingDirectory -eq $root) 'the action is the command line above'

    $notice = [xml]$res.notice.xml
    $time = (Select-Xml -Xml $notice -XPath '//t:TimeTrigger' -Namespace $ns).Node
    Assert-That ($time.StartBoundary -eq $until.AddMinutes(2).ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)) 'the notice comes 2 min after the end'
    Assert-That ((Select-Xml -Xml $notice -XPath '//t:Principal' -Namespace $ns).Node.LogonType -eq 'InteractiveToken') 'the notice runs in the session'
    Assert-That ([string]$res.notice.arguments -like ('*-File "' + (Join-Path $root 'bin\notify.ps1') + '"*')) 'the notice runs the copied notify.ps1'

    # Preconditions: a wrong hash, a bad or past end time.
    $bad = Invoke-CaptureTask @('-Collector', $fake, '-Sha256', ('0' * 64), '-WhatIf')
    Assert-That ($bad.code -eq 2) ('a hash mismatch exits 2, not ' + $bad.code)
    Assert-That ((Get-Step $bad.result 'collector hash')[0].ok -eq $false) 'the hash step fails'
    $late = Invoke-CaptureTask @('-Collector', $fake, '-Sha256', $hash, '-Until', '2020-01-01T00:00:00Z', '-WhatIf')
    Assert-That ($late.code -eq 2) ('a past end time exits 2, not ' + $late.code)
    $odd = Invoke-CaptureTask @('-Collector', $fake, '-Sha256', $hash, '-Until', 'next week', '-WhatIf')
    Assert-That ($odd.code -eq 2) ('a malformed end time exits 2, not ' + $odd.code)
    $none = Invoke-CaptureTask @('-Collector', (Join-Path $tmp 'missing.exe'), '-Sha256', $hash, '-WhatIf')
    Assert-That ($none.code -eq 2) ('a missing collector exits 2, not ' + $none.code)

    # Default end: 7 days ahead, on the hour.
    $default = Invoke-CaptureTask @('-Collector', $fake, '-Sha256', $hash, '-WhatIf')
    # PowerShell 7's ConvertFrom-Json turns ISO 8601 strings into DateTime values; 5.1 keeps the string.
    $end = $default.result.until
    if ($end -is [DateTime]) {
        $end = $end.ToUniversalTime()
    } else {
        $end = [DateTime]::ParseExact([string]$end, 'yyyy-MM-ddTHH:mm:ssZ', $inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal)
    }
    $ahead = ($end - [DateTime]::UtcNow).TotalHours
    Assert-That ($ahead -gt 168 -and $ahead -le 169 -and $end.Minute -eq 0 -and $end.Second -eq 0) ('default end 7 days ahead on the hour: ' + $default.result.until)

    # Unregister -WhatIf with a data directory: the stop file and both deletions are only announced.
    $null = New-Item -ItemType Directory -Path (Join-Path $root 'data')
    $u = Invoke-CaptureTask @('-Unregister', '-WhatIf')
    Assert-That ($u.code -eq 0) ('unregister -WhatIf exits 0, not ' + $u.code)
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $root 'data\stop'))) 'no stop file under -WhatIf'
    Assert-That ((Get-Step $u.result ('delete ' + $taskName))[0].detail -eq 'not registered') 'nothing to delete'

    # notify.ps1: -WhatIf prints the notification (Windows PowerShell), PowerShell 7 is refused.
    $out = & (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe') -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $notify -Title 'Perfy' -Message 'test' -WhatIf
    Assert-That ($LASTEXITCODE -eq 0) 'notify -WhatIf exits 0 in Windows PowerShell'
    Assert-That (($out -join "`n").Contains('notification: Perfy: test')) ('notify -WhatIf prints the notification: ' + ($out -join ' '))
    if ($PSVersionTable.PSEdition -eq 'Core') {
        $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $notify -Title 'Perfy' -WhatIf
        Assert-That ($LASTEXITCODE -eq 2) 'notify refuses PowerShell 7'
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
Write-Output 'CaptureTask tests passed'
exit 0
