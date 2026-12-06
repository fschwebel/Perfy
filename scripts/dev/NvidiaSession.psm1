# Decisions of the rented NVIDIA T4 session (PROGRESS item 12, DEC-122, runbook docs\dev\runs\nvidia-t4.md): the
# session settings, the user data that makes the instance stop and terminate itself, the arguments of the launch,
# the leftover check after a stop, the cost estimate and the budget rule, the choice of the driver file and the
# check of the bundle copied to the instance. They take their inputs as data and call nothing, so the behaviour
# tests give them fixed values; only cloud-nvidia.ps1 (on this PC) and nvidia-session.ps1 (on the instance) act.
# This file is ASCII only and runs on Windows PowerShell 5.1 and PowerShell 7.
Set-StrictMode -Version 3.0

$script:Inv = [System.Globalization.CultureInfo]::InvariantCulture

function Get-NvSessionConfig {
    <#
    .SYNOPSIS
    The fixed settings of a session: region, instance type, image, tags, limits and the budget in USD.
    .DESCRIPTION
    HourlyUsd is the estimate used for the running cost (g4dn.xlarge with Windows, us-east-1, about USD 0.71 an
    hour, docs/design/compatibility.md section 4); AskUsd is the spend from which a new launch needs the user's
    answer again, CeilingUsd the spend no launch may cross. MaxMinutes is the instance's own shutdown timer.
    #>
    [CmdletBinding()]
    [OutputType([hashtable])]
    param()
    return @{
        Region          = 'us-east-1'
        InstanceType    = 'g4dn.xlarge'
        AmiParameter    = '/aws/service/ami-windows-latest/Windows_Server-2025-English-Full-Base'
        TagKey          = 'perfy-session'
        TagValue        = 'nvidia-t4'
        Name            = 'perfy-nvidia-session'
        VolumeGiB       = 50
        MaxMinutes      = 150
        HourlyUsd       = 0.71
        AskUsd          = 3.0
        CeilingUsd      = 5.0
        QuotaCode       = 'L-DB2E81BA'
        QuotaNeeded     = 4
        DriverBuckets   = @('ec2-windows-nvidia-drivers', 'nvidia-gaming')
    }
}

function Get-NvUserData {
    <#
    .SYNOPSIS
    The instance's user data: a shutdown after -Minutes, which terminates the instance (launched with the shutdown
    behaviour 'terminate'), so a forgotten session ends by itself.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][ValidateRange(10, 600)][int]$Minutes)
    $seconds = ($Minutes * 60).ToString($script:Inv)
    return "<powershell>`r`nshutdown.exe /s /t $seconds /c `"Perfy session limit: the instance terminates`"`r`n</powershell>`r`n<persist>false</persist>`r`n"
}

function Get-NvRunInstancesArgument {
    <#
    .SYNOPSIS
    The arguments of `aws ec2 run-instances` for one session instance: shutdown behaviour terminate, tags on the
    instance and its volume, the root volume deleted with the instance, IMDSv2 only.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][hashtable]$Config,
        [Parameter(Mandatory)][string]$AmiId,
        [Parameter(Mandatory)][string]$SecurityGroupId,
        [Parameter(Mandatory)][string]$KeyName,
        [Parameter(Mandatory)][string]$UserDataFile
    )
    if ($AmiId -notmatch '^ami-[0-9a-f]{8,17}$') { throw "not an image ID: $AmiId" }
    if ($SecurityGroupId -notmatch '^sg-[0-9a-f]{8,17}$') { throw "not a security group ID: $SecurityGroupId" }
    $tags = 'Key=' + $Config.TagKey + ',Value=' + $Config.TagValue + '},{Key=Name,Value=' + $Config.Name + '}'
    # Shorthand syntax, not JSON: Windows PowerShell 5.1 strips embedded double quotes from native arguments.
    $disk = 'DeviceName=/dev/sda1,Ebs={VolumeSize=' + $Config.VolumeGiB.ToString($script:Inv) +
        ',VolumeType=gp3,DeleteOnTermination=true}'
    return [string[]]@(
        'ec2', 'run-instances',
        '--region', $Config.Region,
        '--image-id', $AmiId,
        '--instance-type', $Config.InstanceType,
        '--count', '1',
        '--key-name', $KeyName,
        '--security-group-ids', $SecurityGroupId,
        '--iam-instance-profile', ('Name=' + $Config.Name),
        '--instance-initiated-shutdown-behavior', 'terminate',
        '--metadata-options', 'HttpTokens=required,HttpEndpoint=enabled',
        '--block-device-mappings', $disk,
        '--tag-specifications',
        ('ResourceType=instance,Tags=[{' + $tags + ']'),
        ('ResourceType=volume,Tags=[{' + $tags + ']'),
        '--user-data', ('file://' + $UserDataFile),
        '--output', 'json'
    )
}

function Get-NvLeftover {
    <#
    .SYNOPSIS
    What a stop left behind that can still cost: instances not yet shutting down or terminated, and volumes not being
    deleted. -Instances are the objects of describe-instances' Reservations[].Instances[], -Volumes those of
    describe-volumes' Volumes[], both already filtered on the session tag. Returns one text line per leftover.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([object[]]$Instances = @(), [object[]]$Volumes = @())
    $out = New-Object System.Collections.ArrayList
    foreach ($i in $Instances) {
        if ($null -eq $i) { continue }
        $state = [string]$i.State.Name
        if (@('shutting-down', 'terminated') -notcontains $state) {
            $null = $out.Add('instance ' + [string]$i.InstanceId + ' is ' + $state)
        }
    }
    foreach ($v in $Volumes) {
        if ($null -eq $v) { continue }
        $state = [string]$v.State
        if (@('deleting', 'deleted') -notcontains $state) {
            $null = $out.Add('volume ' + [string]$v.VolumeId + ' is ' + $state)
        }
    }
    return [string[]]@($out)
}

function Get-NvCostEstimate {
    <#
    .SYNOPSIS
    The estimated cost in USD of an instance that ran from -Start to -End (per-second billing, at least one
    minute), at -HourlyUsd, rounded up to the cent.
    #>
    [CmdletBinding()]
    [OutputType([double])]
    param(
        [Parameter(Mandatory)][DateTime]$Start,
        [Parameter(Mandatory)][DateTime]$End,
        [Parameter(Mandatory)][double]$HourlyUsd
    )
    $seconds = ($End.ToUniversalTime() - $Start.ToUniversalTime()).TotalSeconds
    if ($seconds -lt 0) { $seconds = 0 }
    if ($seconds -lt 60) { $seconds = 60 }
    return [Math]::Ceiling($seconds / 3600.0 * $HourlyUsd * 100.0) / 100.0
}

function Get-NvBudgetDecision {
    <#
    .SYNOPSIS
    Whether a new session may start: 'ok' when the spend so far plus a full session (the shutdown timer at the
    hourly rate) stays under AskUsd, 'ask' when it reaches AskUsd but stays within CeilingUsd (the user answers
    again), 'refuse' above CeilingUsd.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][hashtable]$Config,
        [Parameter(Mandatory)][double]$SpentUsd
    )
    $session = [Math]::Ceiling($Config.MaxMinutes / 60.0 * $Config.HourlyUsd * 100.0) / 100.0
    $after = [Math]::Round($SpentUsd + $session, 2)
    if ($after -gt $Config.CeilingUsd) { return 'refuse' }
    if ($after -ge $Config.AskUsd) { return 'ask' }
    return 'ok'
}

function Get-NvSpent {
    <#
    .SYNOPSIS
    The estimated spend of the sessions recorded in the session log (rows of launch and stop times, invariant
    ISO 8601 UTC): a session without a stop time counts until -Now.
    #>
    [CmdletBinding()]
    [OutputType([double])]
    param(
        [object[]]$Rows = @(),
        [Parameter(Mandatory)][DateTime]$Now,
        [Parameter(Mandatory)][double]$HourlyUsd
    )
    $total = 0.0
    $styles = [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal
    foreach ($r in $Rows) {
        if ($null -eq $r -or [string]::IsNullOrEmpty([string]$r.launch_utc)) { continue }
        $start = [DateTime]::Parse([string]$r.launch_utc, $script:Inv, $styles)
        $end = $Now
        if (-not [string]::IsNullOrEmpty([string]$r.stop_utc)) {
            $end = [DateTime]::Parse([string]$r.stop_utc, $script:Inv, $styles)
        }
        $total += Get-NvCostEstimate -Start $start -End $end -HourlyUsd $HourlyUsd
    }
    return [Math]::Round($total, 2)
}

function Get-NvDriverChoice {
    <#
    .SYNOPSIS
    The driver installer to use among the S3 keys of a driver bucket: the newest .exe (by its leading version) whose
    name names Windows Server 2025, else one that names Server 2022 (with a note, since the instance runs 2025),
    else none. Returns @{ Key; Note } or $null.
    #>
    [CmdletBinding()]
    [OutputType([hashtable])]
    param([string[]]$Keys = @())
    $best = $null
    foreach ($tier in @('server2025', 'server2022')) {
        foreach ($k in $Keys) {
            if ([string]::IsNullOrEmpty($k)) { continue }
            $leaf = ($k -split '/')[-1]
            if ($leaf -notmatch '\.exe$' -or $leaf.ToLowerInvariant() -notmatch $tier) { continue }
            $version = 0.0
            if ($leaf -match '^(\d+\.\d+)') { $version = [double]::Parse($Matches[1], $script:Inv) }
            if ($null -eq $best -or $version -gt $best.Version) { $best = @{ Key = $k; Version = $version } }
        }
        if ($null -ne $best) {
            $note = ''
            if ($tier -eq 'server2022') { $note = 'no driver names Windows Server 2025; using the Server 2022 build' }
            return @{ Key = $best.Key; Note = $note }
        }
    }
    return $null
}

function Get-NvInstallerSignatureProblem {
    <#
    .SYNOPSIS
    R474-F9: '' when the downloaded driver installer may run, else why not: its Authenticode status must be Valid
    (Get-AuthenticodeSignature: signed, unchanged since, chain trusted) and its signer's subject must name NVIDIA
    Corporation (as CN or O; the exact subject of current drivers is unverified, so either field counts). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [AllowEmptyString()][string]$Status = '',
        [AllowEmptyString()][string]$Subject = ''
    )
    if ($Status -cne 'Valid') { return ('its Authenticode signature is ' + $(if ($Status -eq '') { 'unread' } else { $Status }) + ', not Valid') }
    if ($Subject -notmatch '(?i)(\A|,)\s*(CN|O)=("?)NVIDIA Corporation\3\s*(,|\z)') { return ('it is signed by ' + $Subject + ', not by NVIDIA Corporation') }
    return ''
}

function Test-NvBundle {
    <#
    .SYNOPSIS
    Checks the files of the bundle copied to the instance against its manifest ('<sha256>  <name>' per line, names
    without folders): returns one text line per problem, none when every file matches and nothing is missing.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][AllowEmptyString()][AllowEmptyCollection()][string[]]$ManifestLines,
        [Parameter(Mandatory)][hashtable]$ActualHashes
    )
    $out = New-Object System.Collections.ArrayList
    $seen = 0
    foreach ($line in $ManifestLines) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($line -notmatch '^([0-9a-fA-F]{64})  ([A-Za-z0-9._-]+)$') {
            $null = $out.Add('manifest line not understood: ' + $line)
            continue
        }
        $seen++
        $want = $Matches[1].ToLowerInvariant()
        $name = $Matches[2]
        if (-not $ActualHashes.ContainsKey($name)) { $null = $out.Add('missing: ' + $name); continue }
        if ([string]$ActualHashes[$name] -ne $want) { $null = $out.Add('hash differs: ' + $name) }
    }
    if ($seen -eq 0) { $null = $out.Add('the manifest lists no file') }
    return [string[]]@($out)
}

function Test-NvVcRuntime {
    <#
    .SYNOPSIS
    Whether the System32 vcruntime140.dll file version (empty when the file is missing) meets the package's launch
    condition, the minimum version (docs\install.md); a version that does not parse fails.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param(
        [Parameter(Mandatory)][AllowEmptyString()][string]$FileVersion,
        [string]$Minimum = '14.51.36247.0'
    )
    $found = $null
    if (-not [System.Version]::TryParse($FileVersion.Trim(), [ref]$found)) { return $false }
    return ($found -ge [System.Version]::Parse($Minimum))
}

function Get-NvProbeHint {
    <#
    .SYNOPSIS
    The next step after the NVML probe report (perfy-nvml-probe/1, its JSON text): empty when NVML opened or when the
    report says nothing actionable; otherwise one sentence. An elevated process accepts NVIDIA's library by hash pin
    only, so a refusal for that reason asks for a run as a standard user; a folder refused under the admin-only rule
    names the folder.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$ProbeJson)
    if ([string]::IsNullOrWhiteSpace($ProbeJson)) { return 'the probe wrote no report: see probe-nvml.stderr.txt' }
    try { $r = $ProbeJson | ConvertFrom-Json } catch { return 'the probe report is not valid JSON' }
    $names = @($r.PSObject.Properties | ForEach-Object { $_.Name })
    if ($names -contains 'opened' -and $r.opened -eq $true) { return '' }
    $reason = ''; if ($names -contains 'reason') { $reason = [string]$r.reason }
    $detail = ''; if ($names -contains 'detail') { $detail = [string]$r.detail }
    if ($reason -eq 'HashNotAllowListed' -and $detail.Contains('non-elevated')) {
        return 'the probe ran elevated: run it again as a standard user (runbook nvidia-t4.md section 8)'
    }
    if ($reason -eq 'UnsafeDirectoryAcl') { return ('a folder failed the admin-only rule: ' + $detail) }
    if ($reason -eq 'NotPresent') { return 'no NVIDIA driver library on this machine' }
    return ''
}

function Get-NvPreflightHint {
    <#
    .SYNOPSIS
    One sentence from a preflight report (perfy-preflight/1, its JSON text): empty when every folder passes; otherwise
    the folders Perfy's own checks refuse, so the install's likely failure is known before installing.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$PreflightJson)
    if ([string]::IsNullOrWhiteSpace($PreflightJson)) { return 'no report written' }
    try { $r = $PreflightJson | ConvertFrom-Json } catch { return 'the report is not valid JSON' }
    $names = @($r.PSObject.Properties | ForEach-Object { $_.Name })
    if ($names -contains 'ok' -and $r.ok -eq $true) { return '' }
    $bad = New-Object System.Collections.ArrayList
    if ($names -contains 'folders') {
        foreach ($f in @($r.folders)) {
            $fn = @($f.PSObject.Properties | ForEach-Object { $_.Name })
            $why = ''; if ($fn -contains 'verdict') { $why = [string]$f.verdict }
            if ($why -eq 'pass') { continue }
            $path = ''; if ($fn -contains 'path') { $path = [string]$f.path }
            $null = $bad.Add(($path + ': ' + $why).Trim())
        }
    }
    if ($bad.Count -eq 0) { return 'the report is not ok, without a refused folder' }
    return ('Perfy refuses ' + ($bad -join '; ') + ' (the service would not start; the install would roll back)')
}

function Test-NvRuntimeCondition {
    <#
    .SYNOPSIS
    Whether a package's LaunchCondition rows (their Condition texts) include the Visual C++ runtime prerequisite of the
    packages up to 0.1.900 (DEC-86); packages since DEC-186 carry the runtime and have none.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Conditions)
    return (@($Conditions | Where-Object { $_ -match 'PERFY_VCRUNTIME140' }).Count -gt 0)
}

function Get-NvRedactedText {
    <#
    .SYNOPSIS
    Removes identifiers from tool output before the hardware profile saves it (AGENTS.md section 8): UUIDs (also
    nvidia-smi's GPU-<uuid>), MAC addresses, the values of serial-number, UUID and board-id lines, and hex strings of
    16 digits or more. Model names, vendor and device ids, versions and bus addresses stay.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    $t = $Text -replace '(?i)\b(GPU-)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b', '<uuid>'
    $t = $t -replace '(?i)\b([0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b', '<mac>'
    $t = $t -replace '(?im)^(\s*(Serial Number|Serial|GPU UUID|UUID|Board Id|Module Id)\s*:\s*)\S.*$', '$1<redacted>'
    $t = $t -replace '(?i)\b[0-9a-f]{16,}\b', '<hex>'
    return $t
}

Export-ModuleMember -Function Get-NvRedactedText, Get-NvProbeHint, Get-NvPreflightHint, Test-NvRuntimeCondition, Get-NvSessionConfig, Get-NvUserData, Get-NvRunInstancesArgument, Get-NvLeftover,
    Get-NvCostEstimate, Get-NvBudgetDecision, Get-NvSpent, Get-NvDriverChoice, Get-NvInstallerSignatureProblem, Test-NvBundle, Test-NvVcRuntime
