# Non-elevated behaviour tests for scripts\dev\NvidiaSession.psm1, the decisions of the rented NVIDIA T4 session
# (PROGRESS item 12, runbook docs\dev\runs\nvidia-t4.md): the self-terminating user data, the launch arguments, the
# leftover check of the stop button, the cost estimate and the budget rule, the driver choice, the driver installer's
# signature check (R474-F9) and the bundle check.
# Run by `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Nothing here calls AWS: every input is data.
# The two session scripts are only parsed here.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
$dev = Split-Path -Parent $PSScriptRoot
Import-Module (Join-Path $dev 'NvidiaSession.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Test-Throw([scriptblock]$Block) {
    try { $null = & $Block; return $false } catch { return $true }
}
function Get-Utc([int]$Minutes) {
    return (New-Object System.DateTime(2026, 11, 8, 12, 0, 0, ([System.DateTimeKind]::Utc))).AddMinutes($Minutes)
}
$cfg = Get-NvSessionConfig

# The session scripts parse in this shell.
foreach ($name in 'cloud-nvidia.ps1', 'nvidia-session.ps1') {
    $tokens = $null; $errors = $null
    $null = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $dev $name), [ref]$tokens, [ref]$errors)
    Assert-That (@($errors).Count -eq 0) ($name + ' parses without error')
}

# BC-2920: a function that returns a value sends its progress lines to the console (Out-Host) or discards them, never
# to its output, which its caller receives mixed into the value.
foreach ($name in 'cloud-nvidia.ps1', 'nvidia-session.ps1') {
    $tokens = $null; $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $dev $name), [ref]$tokens, [ref]$errors)
    foreach ($f in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) {
        $returns = @($f.Body.FindAll({ param($n) $n -is [System.Management.Automation.Language.ReturnStatementAst] -and $null -ne $n.Pipeline }, $true))
        if ($returns.Count -eq 0) { continue }
        foreach ($w in $f.Body.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] -and @('Write-Step', 'Write-Output') -contains $n.GetCommandName() }, $true)) {
            $pipe = $w.Parent
            $toHost = @($pipe.PipelineElements | Where-Object { $_ -is [System.Management.Automation.Language.CommandAst] -and $_.GetCommandName() -eq 'Out-Host' }).Count -gt 0
            $assigned = $pipe.Parent -is [System.Management.Automation.Language.AssignmentStatementAst]
            Assert-That ($toHost -or $assigned) ($name + ' ' + $f.Name + ' line ' + $w.Extent.StartLineNumber + ' writes to the output of a function that returns a value')
        }
    }
}

# The instance ends itself: a shutdown after the limit, which the launch turns into a termination.
$ud = Get-NvUserData -Minutes 150
Assert-That ($ud.Contains('shutdown.exe /s /t 9000 ')) 'the user data shuts the instance down after 150 min (9000 s)'
Assert-That ($ud.StartsWith('<powershell>') -and $ud.Contains('<persist>false</persist>')) 'the user data runs once at the first start'
Assert-That (Test-Throw { Get-NvUserData -Minutes 5 }) 'a limit under 10 min is refused'
Assert-That (Test-Throw { Get-NvUserData -Minutes 601 }) 'a limit over 10 h is refused'

$argv = Get-NvRunInstancesArgument -Config $cfg -AmiId 'ami-0123456789abcdef0' -SecurityGroupId 'sg-0123456789abcdef0' `
    -KeyName 'k' -UserDataFile 'C:\x\userdata.txt'
$joined = $argv -join ' '
$i = [Array]::IndexOf($argv, '--instance-initiated-shutdown-behavior')
Assert-That ($i -ge 0 -and $argv[$i + 1] -ceq 'terminate') 'a shutdown terminates the instance'
Assert-That ($joined.Contains('DeleteOnTermination=true')) 'the disk is deleted with the instance'
Assert-That (-not $joined.Contains('"')) 'no argument carries a double quote (Windows PowerShell 5.1 would strip it)'
Assert-That ($joined.Contains('ResourceType=instance,Tags=[{Key=perfy-session,Value=nvidia-t4},{Key=Name,Value=perfy-nvidia-session}]')) 'the instance carries the session tag'
Assert-That ($joined.Contains('ResourceType=volume,Tags=[{Key=perfy-session,Value=nvidia-t4}')) 'the volume carries the session tag'
Assert-That ($joined.Contains('HttpTokens=required')) 'the instance metadata needs IMDSv2'
Assert-That ($joined.Contains('--instance-type g4dn.xlarge') -and $joined.Contains('--region us-east-1') -and $joined.Contains('--count 1')) 'one g4dn.xlarge in us-east-1'
Assert-That ($joined.Contains('--user-data file://C:\x\userdata.txt')) 'the user data comes from the file'
Assert-That (Test-Throw { Get-NvRunInstancesArgument -Config $cfg -AmiId 'ami-x; rm' -SecurityGroupId 'sg-0123456789abcdef0' -KeyName 'k' -UserDataFile 'f' }) 'a malformed image ID is refused'
Assert-That (Test-Throw { Get-NvRunInstancesArgument -Config $cfg -AmiId 'ami-0123456789abcdef0' -SecurityGroupId 'default' -KeyName 'k' -UserDataFile 'f' }) 'a malformed group ID is refused'

# The stop button's check: what can still cost.
function Get-Instance([string]$Id, [string]$State) { return [pscustomobject]@{ InstanceId = $Id; State = [pscustomobject]@{ Name = $State } } }
function Get-Volume([string]$Id, [string]$State) { return [pscustomobject]@{ VolumeId = $Id; State = $State } }
Assert-That (@(Get-NvLeftover).Count -eq 0) 'nothing tagged: nothing left'
$left = @(Get-NvLeftover -Instances @((Get-Instance 'i-1' 'running'), (Get-Instance 'i-2' 'terminated'), (Get-Instance 'i-3' 'shutting-down'), (Get-Instance 'i-4' 'stopped'), (Get-Instance 'i-5' 'pending')))
Assert-That ($left.Count -eq 3) 'running, stopped and pending instances are left; terminated and shutting-down ones are not'
Assert-That ($left[0] -ceq 'instance i-1 is running') 'a leftover line names the instance and its state'
$left = @(Get-NvLeftover -Volumes @((Get-Volume 'vol-1' 'available'), (Get-Volume 'vol-2' 'deleting'), (Get-Volume 'vol-3' 'in-use')))
Assert-That ($left.Count -eq 2 -and $left[0] -ceq 'volume vol-1 is available') 'available and attached volumes are left; deleting ones are not'
Assert-That (@(Get-NvLeftover -Instances @($null) -Volumes @($null)).Count -eq 0) 'null entries are skipped'

# Cost: per second, at least one minute, rounded up to the cent.
Assert-That ((Get-NvCostEstimate -Start (Get-Utc 0) -End (Get-Utc 0).AddSeconds(30) -HourlyUsd 0.71) -eq 0.02) 'a 30 s run is billed one minute (USD 0.02 rounded up)'
Assert-That ((Get-NvCostEstimate -Start (Get-Utc 0) -End (Get-Utc 90) -HourlyUsd 0.71) -eq 1.07) '90 min at 0.71/h is USD 1.07 (1.065 rounded up)'
Assert-That ((Get-NvCostEstimate -Start (Get-Utc 10) -End (Get-Utc 0) -HourlyUsd 0.71) -eq 0.02) 'an end before the start counts the minimum, not a negative cost'

# Budget: a full session (150 min at 0.71/h = USD 1.78) on top of the spend.
Assert-That ((Get-NvBudgetDecision -Config $cfg -SpentUsd 0) -ceq 'ok') 'the first session is within the budget'
Assert-That ((Get-NvBudgetDecision -Config $cfg -SpentUsd 1.30) -ceq 'ask') 'a session that would reach USD 3 needs the user again'
Assert-That ((Get-NvBudgetDecision -Config $cfg -SpentUsd 3.22) -ceq 'ask') 'a session that would end exactly at the USD 5 ceiling is asked, not refused'
Assert-That ((Get-NvBudgetDecision -Config $cfg -SpentUsd 3.30) -ceq 'refuse') 'a session that could cross USD 5 is refused'

$rows = @(
    [pscustomobject]@{ instance_id = 'i-1'; launch_utc = '2026-11-08T12:00:00Z'; stop_utc = '2026-11-08T13:30:00Z' },
    [pscustomobject]@{ instance_id = 'i-2'; launch_utc = '2026-11-08T14:00:00Z'; stop_utc = '' },
    [pscustomobject]@{ instance_id = ''; launch_utc = ''; stop_utc = '' }
)
Assert-That ((Get-NvSpent -Rows $rows -Now (Get-Utc 150) -HourlyUsd 0.71) -eq 1.43) 'the spend adds a stopped session (1.07) and a running one until now (30 min, 0.36)'
Assert-That ((Get-NvSpent -Now (Get-Utc 0) -HourlyUsd 0.71) -eq 0) 'no session: nothing spent'

# Driver choice among the bucket's keys.
$keys = @('latest/', 'latest/553.62_grid_win10_win11_server2022_dch_64bit_international.exe',
    'latest/581.42_grid_win10_win11_server2022_server2025_dch_64bit_international.exe',
    'latest/573.07_grid_win10_win11_server2025_dch_64bit_international.exe', 'latest/581.42_readme.txt')
$c = Get-NvDriverChoice -Keys $keys
Assert-That ($null -ne $c -and $c.Key -ceq 'latest/581.42_grid_win10_win11_server2022_server2025_dch_64bit_international.exe' -and $c.Note -eq '') 'the newest installer naming Server 2025 is chosen'
$c = Get-NvDriverChoice -Keys @('latest/553.62_grid_win10_win11_server2022_dch_64bit_international.exe')
Assert-That ($null -ne $c -and $c.Note.Contains('Server 2022')) 'a Server 2022 build is a fallback with a note'
Assert-That ($null -eq (Get-NvDriverChoice -Keys @('latest/readme.txt', ''))) 'no installer: no choice'

# R474-F9: the driver installer runs only with a Valid Authenticode signature by NVIDIA Corporation, checked before
# the installer is started.
$nvidia = 'CN=NVIDIA Corporation, O=NVIDIA Corporation, L=Santa Clara, S=California, C=US'
Assert-That ((Get-NvInstallerSignatureProblem -Status 'Valid' -Subject $nvidia) -eq '') 'a Valid signature by NVIDIA Corporation runs the installer'
Assert-That ((Get-NvInstallerSignatureProblem -Status 'Valid' -Subject 'CN=NVIDIA Corporation PE Sign v2023, O="NVIDIA Corporation", C=US') -eq '') 'the organisation alone names NVIDIA Corporation'
foreach ($bad in @(@('NotSigned', $nvidia), @('HashMismatch', $nvidia), @('UnknownError', $nvidia), @('', ''), @('Valid', 'CN=Someone Else, O=NVIDIA Corporation Fan Club'), @('Valid', 'CN=NVIDIA Corporation Ltd'), @('Valid', ''))) {
    Assert-That ((Get-NvInstallerSignatureProblem -Status $bad[0] -Subject $bad[1]) -ne '') ('the installer is not run: ' + $bad[0] + ' / ' + $bad[1])
}
$sessionText = [System.IO.File]::ReadAllText((Join-Path $dev 'nvidia-session.ps1'))
$checkAt = $sessionText.IndexOf('Get-NvInstallerSignatureProblem', [System.StringComparison]::Ordinal)
$runAt = $sessionText.IndexOf('Start-Process -FilePath $local', [System.StringComparison]::Ordinal)
Assert-That (($checkAt -gt 0) -and ($runAt -gt $checkAt)) 'nvidia-session.ps1 checks the installer''s signature before it starts it'

# Bundle check against the manifest.
$h1 = ('a' * 64); $h2 = ('b' * 64)
$lines = @(($h1 + '  perfy-0.1.900-x64.msi'), ($h2 + '  nvidia-session.ps1'), '')
Assert-That (@(Test-NvBundle -ManifestLines $lines -ActualHashes @{ 'perfy-0.1.900-x64.msi' = $h1; 'nvidia-session.ps1' = $h2; 'extra.txt' = $h1 }).Count -eq 0) 'matching files pass'
$p = @(Test-NvBundle -ManifestLines $lines -ActualHashes @{ 'perfy-0.1.900-x64.msi' = $h2 })
Assert-That ($p.Count -eq 2 -and $p -contains 'hash differs: perfy-0.1.900-x64.msi' -and $p -contains 'missing: nvidia-session.ps1') 'a changed and a missing file are reported'
Assert-That (@(Test-NvBundle -ManifestLines @(($h1.ToUpperInvariant() + '  a.msi')) -ActualHashes @{ 'a.msi' = $h1 }).Count -eq 0) 'an upper-case manifest hash matches'
Assert-That ((@(Test-NvBundle -ManifestLines @('..\x  y') -ActualHashes @{}) -join '|').Contains('manifest line not understood')) 'a malformed manifest line is reported'
Assert-That ((@(Test-NvBundle -ManifestLines @('', ' ') -ActualHashes @{}) -join '|').Contains('lists no file')) 'an empty manifest fails'

# The VC runtime prerequisite (the package's launch condition, 14.51.36247.0 or newer).
Assert-That (Test-NvVcRuntime -FileVersion '14.51.36247.0') 'the minimum runtime passes'
Assert-That (Test-NvVcRuntime -FileVersion '14.52.1.0') 'a newer runtime passes'
Assert-That (-not (Test-NvVcRuntime -FileVersion '14.42.34438.0')) 'an older runtime fails'
Assert-That (-not (Test-NvVcRuntime -FileVersion '')) 'a missing runtime fails'
Assert-That (-not (Test-NvVcRuntime -FileVersion 'garbage')) 'an unreadable version fails'

# The next step after the probe.
Assert-That ((Get-NvProbeHint -ProbeJson '{"opened":true}') -eq '') 'an opened NVML needs no hint'
Assert-That ((Get-NvProbeHint -ProbeJson '{"opened":false,"reason":"HashNotAllowListed","detail":"acceptance by signer and version is for a non-elevated user process only"}').Contains('standard user')) 'an elevated probe asks for a standard user'
Assert-That ((Get-NvProbeHint -ProbeJson '{"opened":false,"reason":"UnsafeDirectoryAcl","detail":"C:\\: S-1-5-32-545 has write rights 0x00000004"}').Contains('S-1-5-32-545')) 'a refused folder is named'
Assert-That ((Get-NvProbeHint -ProbeJson '').Contains('no report')) 'an empty report points to stderr'
Assert-That ((Get-NvProbeHint -ProbeJson '{not json').Contains('not valid JSON')) 'a broken report is said so'
Assert-That ((Get-NvProbeHint -ProbeJson '{"opened":false,"reason":"Other"}') -eq '') 'an unknown reason gives no hint'
# The preflight's verdict before installing (perfy-preflight/1).
Assert-That ((Get-NvPreflightHint -PreflightJson '{"ok":true,"folders":[{"path":"C:\\","verdict":"pass"}]}') -eq '') 'a passing preflight needs no hint'
$bad = Get-NvPreflightHint -PreflightJson '{"ok":false,"folders":[{"path":"C:\\","verdict":"S-1-5-32-545 has write rights 0x00000004"},{"path":"C:\\Windows","verdict":"pass"}]}'
Assert-That ($bad.Contains('S-1-5-32-545') -and -not $bad.Contains('Windows') -and $bad.Contains('roll back')) 'a refused folder is named, a passing one is not'
Assert-That ((Get-NvPreflightHint -PreflightJson '').Contains('no report')) 'no report is said so'
Assert-That ((Get-NvPreflightHint -PreflightJson '{bad').Contains('not valid JSON')) 'a broken report is said so'
Assert-That ((Get-NvPreflightHint -PreflightJson '{"ok":false}').Contains('without a refused folder')) 'a failing report without folders is said so'
# The runtime prerequisite only for the packages that still have it.
Assert-That (Test-NvRuntimeCondition -Conditions @('Privileged', 'Installed OR PERFY_VCRUNTIME140')) 'a 0.1.900 package needs the runtime'
Assert-That (-not (Test-NvRuntimeCondition -Conditions @('Privileged', 'VersionNT64 AND PERFY_OS_BUILD >= 22000'))) 'a DEC-186 package needs none'
Assert-That (-not (Test-NvRuntimeCondition -Conditions @())) 'no condition, no prerequisite'
# The hardware profile keeps models and ids, never identifiers.
$sample = @(
    'GPU UUID                              : GPU-1a2b3c4d-1111-2222-3333-444455556666',
    '    Serial Number                     : 1324021012345',
    '    Board Id                          : 0x1e',
    'Bus Id                                : 00000000:00:1E.0',
    'Product Name                          : Tesla T4',
    'adapter 0A-1B-2C-3D-4E-5F and 0a:1b:2c:3d:4e:5f',
    'PCI\VEN_10DE&DEV_1EB8&SUBSYS_12A210DE&REV_A1',
    'disk {6f1f4c2e-0d5a-4b6e-9d3a-2b1c0f9e8d7c} token 0123456789abcdef0123'
) -join "`n"
$red = Get-NvRedactedText -Text $sample
Assert-That (-not $red.Contains('1a2b3c4d') -and -not $red.Contains('1324021012345') -and -not $red.Contains('0x1e')) 'UUIDs, serial numbers and board ids are removed'
Assert-That (-not $red.Contains('4E-5F') -and -not $red.Contains('4e:5f')) 'MAC addresses are removed'
Assert-That (-not $red.Contains('6f1f4c2e') -and -not $red.Contains('0123456789abcdef0123')) 'GUIDs and long hex strings are removed'
Assert-That ($red.Contains('Tesla T4') -and $red.Contains('00000000:00:1E.0') -and $red.Contains('VEN_10DE&DEV_1EB8&SUBSYS_12A210DE&REV_A1')) 'the model, the bus address and the hardware id stay'
Assert-That ((Get-NvRedactedText -Text '') -eq '') 'an empty text stays empty'

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'NvidiaSession tests passed'
exit 0
