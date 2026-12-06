# Non-elevated behaviour tests of the rmsdk-diag step (#148): Get-PerfySdkClient keeps only the Ryzen Master SDK
# DLLs of the process list (a profile path redacted), Invoke-PerfyRmsdkDiagStep -WhatIf creates nothing, stops
# no service, registers no task and never names ProgramData\Perfy (the installed collector's data folder), and
# the bounded stop and start report a service that does not exist. Run by `cargo xtask check` in Windows
# PowerShell 5.1 and PowerShell 7. The real reads are Get-PerfySdkClient on this session's processes and the
# service state of a name that does not exist; no service is stopped or started.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Security', 'Utility', 'Host') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

# Get-PerfySdkClient: only Device.dll and Platform.dll under an AMD folder are kept; an unreadable process is
# counted, never listed.
$fake = {
    @(
        [pscustomobject]@{ name = 'RadeonSoftware'; id = 20; modules = @(
                [pscustomobject]@{ path = 'C:\Program Files\AMD\CNext\CNext\Platform.dll'; version = '3.1.0.1000' },
                [pscustomobject]@{ path = 'C:\Program Files\AMD\CNext\CNext\avformat-62.dll'; version = '62.12.102' }
            )
        },
        [pscustomobject]@{ name = 'Other'; id = 30; modules = @(
                [pscustomobject]@{ path = 'C:\Windows\System32\Device.dll'; version = '10.0' },
                [pscustomobject]@{ path = 'C:\Tools\AMDish\Platform.dll'; version = '1.0' }
            )
        },
        [pscustomobject]@{ name = 'Protected'; id = 4; modules = $null },
        [pscustomobject]@{ name = 'BoardCenter.Service'; id = 10; modules = @(
                [pscustomobject]@{ path = 'C:\Program Files\AMD\RyzenMasterSDK\bin\Device.dll'; version = '3.0.0.1000' }
            )
        }
    )
}
# Review L5: a client loaded from the user profile is recorded with %USERPROFILE%.
$profileDll = Join-Path ([Environment]::GetFolderPath('UserProfile')) 'AppData\Local\AMD\Tool\Platform.dll'
$fromProfile = Get-PerfySdkClient -Read { @([pscustomobject]@{ name = 'Tool'; id = 7; modules = @([pscustomobject]@{ path = $profileDll; version = '1.0' }) }) }.GetNewClosure()
Assert-That (@($fromProfile.clients)[0].module -ceq '%USERPROFILE%\AppData\Local\AMD\Tool\Platform.dll') ('a profile path is redacted: ' + @($fromProfile.clients)[0].module)
# R474-F4: under Administrator protection the elevated session is another account, so a path under the reader's (or
# any other account's) profile must be redacted too. A path under the profiles folder of this machine's ProfileList
# (C:\Users) for an account that is not this session's, through the same -Read seam. Before, only the session's own
# profile was redacted and this path kept the account's name.
$profileList = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64).OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList')
$profilesFolder = [string]$profileList.GetValue('ProfilesDirectory', '')
$profileList.Dispose()
$otherDll = Join-Path $profilesFolder ('perfy-test-other-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '\Downloads\AMD\SDK\bin\Device.dll')
$fromOther = Get-PerfySdkClient -Read { @([pscustomobject]@{ name = 'Other'; id = 8; modules = @([pscustomobject]@{ path = $otherDll; version = '1.0' }) }) }.GetNewClosure()
Assert-That (($profilesFolder -ne '') -and (@($fromOther.clients)[0].module -ceq '%USERPROFILE%\Downloads\AMD\SDK\bin\Device.dll')) ('another account''s profile path is redacted: ' + @($fromOther.clients)[0].module)
# The rule itself: a profile outside the profiles folder (a ProfileImagePath elsewhere), letter case, the longest
# profile first, and paths outside every profile kept.
$redact = { param($p) ConvertTo-PerfyRedactedProfilePath -Path $p -ProfilePath @('D:\Profiles\someone', 'C:\Users\x', 'C:\Users\x.y') -ProfilesDirectory 'C:\Users' }
foreach ($c in @(
        @('d:\profiles\SOMEONE\AMD\Device.dll', '%USERPROFILE%\AMD\Device.dll'),
        @('C:\Users\x.y\AMD\Platform.dll', '%USERPROFILE%\AMD\Platform.dll'),
        @('C:\Users\unlisted\AppData\AMD\Device.dll', '%USERPROFILE%\AppData\AMD\Device.dll'),
        @('C:\Program Files\AMD\RyzenMasterSDK\bin\Device.dll', 'C:\Program Files\AMD\RyzenMasterSDK\bin\Device.dll'),
        @('D:\Profiles\someoneelse\AMD\Device.dll', 'D:\Profiles\someoneelse\AMD\Device.dll'),
        @('C:\UsersX\AMD\Device.dll', 'C:\UsersX\AMD\Device.dll'))) {
    $got = & $redact $c[0]
    Assert-That ($got -ceq $c[1]) ('redaction of ' + $c[0] + ': ' + $got)
}
$folders = Get-PerfyProfileFolder
Assert-That ($folders.root -ceq $profilesFolder) ('the profiles folder is read from ProfileList: ' + $folders.root)
Assert-That (@($folders.profiles) -contains [Environment]::GetFolderPath('UserProfile')) 'the session''s own profile is among the profiles'
$clients = Get-PerfySdkClient -Read $fake
$clientsOf = { Get-PerfySdkClient -Read $fake }.GetNewClosure()
$names = @($clients.clients | ForEach-Object { $_.process + ':' + $_.pid }) -join ','
Assert-That ($names -ceq 'BoardCenter.Service:10,RadeonSoftware:20') ('the SDK clients, sorted: ' + $names)
Assert-That ($clients.unreadable -eq 1) ('an unreadable process is counted: ' + $clients.unreadable)
$line = Format-PerfySdkClient -Clients $clients
Assert-That ($line -ceq 'BoardCenter.Service (10): C:\Program Files\AMD\RyzenMasterSDK\bin\Device.dll 3.0.0.1000; RadeonSoftware (20): C:\Program Files\AMD\CNext\CNext\Platform.dll 3.1.0.1000; unreadable processes: 1') ('the client line: ' + $line)
Assert-That ((Format-PerfySdkClient -Clients (Get-PerfySdkClient -Read { @() })) -ceq 'none; unreadable processes: 0') 'no client is said so'
# The real read runs non-elevated and returns the same shape.
$real = Get-PerfySdkClient
Assert-That (($real.unreadable -is [int]) -and ($null -ne $real.PSObject.Properties['clients'])) 'the real read has the recorded shape'

$root = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-rmsdkdiag-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    $staging = Join-Path $root 'PerfyAdmin-20261106T000000Z-0123abcd'
    $payload = Join-Path $staging 'bundle\payload'
    $null = New-Item -ItemType Directory -Path $payload
    [System.IO.File]::WriteAllText((Join-Path $payload 'rm_probe.exe'), 'not a real executable')
    $results = Join-Path $staging 'results'
    $null = New-Item -ItemType Directory -Path $results
    $pins = [ordered]@{
        SdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'; DriverService = 'AMDRyzenMasterDriverV32'
        DriverSha256 = ('A' * 64); DeviceSha256 = ('B' * 64); DeviceVersion = '3.1.1.5478'
        PlatformSha256 = ('C' * 64); PlatformVersion = '3.1.1.5478'; Signer = 'Advanced Micro Devices, Inc.'
    }
    $empty = [ordered]@{ SdkDir = ''; DriverService = ''; DriverSha256 = ''; DeviceSha256 = ''; DeviceVersion = ''; PlatformSha256 = ''; PlatformVersion = ''; Signer = '' }

    $result = Initialize-PerfyResult -Name 'rmsdk-diag'
    Assert-That (Test-ErrorMessage { Invoke-PerfyRmsdkDiagStep -Result $result -Staging $staging -ResultFolder $results -Pins $empty -ReadClients $clientsOf -WhatIf } 'pins are not usable') 'empty pins are refused'
    Assert-That (@($result.steps).Count -eq 0) 'nothing is recorded before the pins are checked'

    $reads = New-Object System.Collections.ArrayList
    $result = Initialize-PerfyResult -Name 'rmsdk-diag'
    Invoke-PerfyRmsdkDiagStep -Result $result -Staging $staging -ResultFolder $results -Pins $pins -ReadClients { $null = $reads.Add(1); Get-PerfySdkClient -Read $fake }.GetNewClosure() -WhatIf
    $steps = @($result.steps | ForEach-Object { $_.name + ':' + $_.ok }) -join ','
    Assert-That ($steps -ceq 'sdk-clients-before:True,rmsdk-diag-folder:True,broker-stop:True,broker-restart:True,rmsdk-diag:True,sdk-clients-after:True') ('the -WhatIf steps: ' + $steps)
    Assert-That (($null -eq $result.rmsdkDiag.brokerStop) -and ($null -eq $result.rmsdkDiag.brokerStart)) 'the -WhatIf step stops and starts no service'
    Assert-That ((Get-Service -Name 'PerfyBroker' -ErrorAction SilentlyContinue | ForEach-Object { [string]$_.Status }) -cne 'Stopped') 'the installed broker, if any, was not stopped'
    Assert-That ($reads.Count -eq 2) ('the clients are read before and after: ' + $reads.Count)
    Assert-That ($result.rmsdkDiag.task.state -ceq 'not run') 'the -WhatIf step registers no task'
    Assert-That ((@($result.rmsdkDiag.copied) -join ',') -ceq 'rm-probe.json,helper-preload.json,rapl.csv') ('the result files: ' + (@($result.rmsdkDiag.copied) -join ','))
    # The first staged run used enabled-set, the M0b control that fails in Init by design (BC-64): the diagnosis
    # must run the broker helper's configuration, preload.
    Assert-That ((@($result.rmsdkDiag.variants) -join ',') -ceq 'preload') ('the diagnostic variant: ' + (@($result.rmsdkDiag.variants) -join ','))
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $staging 'probe'))) 'the -WhatIf step creates no folder'
    $folder = @($result.steps | Where-Object { $_.name -ceq 'rmsdk-diag-folder' })[0].detail
    Assert-That ($folder -ceq (Join-Path $staging 'probe')) ('the output folder is inside the staging folder: ' + $folder)
    $json = $result | ConvertTo-Json -Depth 8 -Compress
    Assert-That (-not $json.Contains('ProgramData\\Perfy')) 'the step never names ProgramData\Perfy'

    # Review M1: the bounded stop and start of a service that does not exist report it, never throw.
    $absent = 'PerfyTestAbsent' + [guid]::NewGuid().ToString('N').Substring(0, 8)
    $stop = Stop-PerfyServiceBounded -Name $absent -Seconds 1
    Assert-That ((-not $stop.stopped) -and ($stop.stopState -ceq 'absent')) ('an absent service: ' + ($stop | ConvertTo-Json -Compress))
    $start = Start-PerfyServiceBounded -Name $absent -Seconds 1 -SettleSeconds 0
    Assert-That ((-not $start.restarted) -and ([string]$start.restartError).Contains('did not reach Running')) ('an absent service is not started: ' + ($start | ConvertTo-Json -Compress))
    Assert-That (Test-ErrorMessage { Stop-PerfyServiceBounded -Name 'a b' } 'does not match') 'a service name with a space is refused'

    # An existing probe folder is not reused.
    $null = New-Item -ItemType Directory -Path (Join-Path $staging 'probe')
    $result = Initialize-PerfyResult -Name 'rmsdk-diag'
    Assert-That (Test-ErrorMessage { Invoke-PerfyRmsdkDiagStep -Result $result -Staging $staging -ResultFolder $results -Pins $pins -ReadClients $clientsOf -WhatIf } 'the probe folder already exists') 'an existing probe folder stops the step'
}
finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'RmsdkDiag tests passed'
exit 0
