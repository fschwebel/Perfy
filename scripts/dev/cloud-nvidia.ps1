# The rented NVIDIA T4 session from this PC (PROGRESS item 12, DEC-122; runbook docs\dev\runs\nvidia-t4.md).
# Non-elevated; calls the AWS CLI (aws.exe) with the default profile. Actions:
#   Check     read-only: identity, GPU quota, default network, image, the session's role, key, security group and
#             budget, running session instances and the estimated spend so far (free)
#   Setup     creates the free parts that are missing: the role and instance profile that read the NVIDIA driver
#             buckets, the key pair (private key under %LOCALAPPDATA%\PerfyCloud, readable by this account only)
#             and the security group (no rule until a launch); -RequestQuota asks for the GPU quota (free)
#   Budget    creates the cost alert (USD 3 and 5, e-mail to -BudgetEmail, which the user gives)
#   Bundle    copies the package, nvidia-session.ps1, NvidiaSession.psm1 and a SHA-256 manifest to
#             %LOCALAPPDATA%\PerfyCloud\bundle, for the user to copy to the instance over Remote Desktop
#   Launch    COSTS MONEY, needs -ConfirmCost: one instance that shuts down and terminates itself after
#             MaxMinutes; opens Remote Desktop to this PC's address only and writes session.rdp
#   Password  prints the instance's Administrator password (console only)
#   Status    the session's instances, their state, address, running time and estimated cost
#   Stop      THE STOP BUTTON: terminates every instance with the session tag, waits until terminated, closes
#             Remote Desktop, deletes leftover tagged volumes and checks nothing is left; exit code 0 only then
#   Shortcut  puts a "Stop Perfy NVIDIA session" shortcut for Stop on the desktop
# This file is ASCII only and runs on Windows PowerShell 5.1 and PowerShell 7.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Check', 'Setup', 'Budget', 'Bundle', 'Launch', 'Password', 'Status', 'Stop', 'Shortcut')]
    [string]$Action,
    [switch]$ConfirmCost,
    [switch]$AcceptAboveAsk,
    [switch]$RequestQuota,
    [string]$BudgetEmail = '',
    [string]$Msi = ''
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
Import-Module (Join-Path $PSScriptRoot 'NvidiaSession.psm1') -Force

$cfg = Get-NvSessionConfig
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$home2 = Join-Path $env:LOCALAPPDATA 'PerfyCloud'
$keyFile = Join-Path $home2 ($cfg.Name + '.pem')
$logFile = Join-Path $home2 'sessions.csv'
if (-not (Test-Path -LiteralPath $home2)) { $null = New-Item -ItemType Directory -Path $home2 }

function Invoke-AwsCli([string[]]$Arguments, [switch]$AllowFailure) {
    # Native stderr under ErrorActionPreference Stop would throw in Windows PowerShell 5.1: collect it instead.
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & aws @Arguments 2>&1
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $old }
    $text = (@($out) | ForEach-Object { [string]$_ }) -join "`n"
    if ($code -ne 0 -and -not $AllowFailure) {
        throw ('aws ' + ($Arguments[0..1] -join ' ') + ' failed (exit ' + $code + '): ' + ($text -replace '\d{12}', '<account>'))
    }
    return [pscustomobject]@{ Code = $code; Text = $text.Trim() }
}
function Get-AwsText([string[]]$Arguments) { return (Invoke-AwsCli $Arguments).Text }
function Get-AwsJson([string[]]$Arguments) { return ((Invoke-AwsCli ($Arguments + @('--output', 'json'))).Text | ConvertFrom-Json) }
function Get-UtcText([DateTime]$Time) { return $Time.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) }
function Get-LogRow {
    if (-not (Test-Path -LiteralPath $logFile)) { return @() }
    return @(Import-Csv -LiteralPath $logFile)
}
function Save-LogRow([object[]]$Rows) {
    $lines = @('instance_id,launch_utc,stop_utc')
    foreach ($r in $Rows) { $lines += ($r.instance_id + ',' + $r.launch_utc + ',' + $r.stop_utc) }
    [System.IO.File]::WriteAllLines($logFile, [string[]]$lines, (New-Object System.Text.UTF8Encoding($false)))
}
function Get-SessionInstance {
    $r = Get-AwsJson @('ec2', 'describe-instances', '--region', $cfg.Region, '--filters',
        ('Name=tag:' + $cfg.TagKey + ',Values=' + $cfg.TagValue))
    $all = @()
    foreach ($res in @($r.Reservations)) { $all += @($res.Instances) }
    return $all
}
function Get-SessionVolume {
    $r = Get-AwsJson @('ec2', 'describe-volumes', '--region', $cfg.Region, '--filters',
        ('Name=tag:' + $cfg.TagKey + ',Values=' + $cfg.TagValue))
    return @($r.Volumes)
}
function Get-GroupId {
    $r = Invoke-AwsCli @('ec2', 'describe-security-groups', '--region', $cfg.Region, '--filters',
        ('Name=group-name,Values=' + $cfg.Name), '--query', 'SecurityGroups[0].GroupId', '--output', 'text') -AllowFailure
    if ($r.Code -ne 0 -or $r.Text -eq 'None' -or $r.Text -eq '') { return '' }
    return $r.Text
}
function Get-PublicAddress {
    $ip = ([string](Invoke-RestMethod -Uri 'https://checkip.amazonaws.com' -UseBasicParsing -TimeoutSec 20)).Trim()
    if ($ip -notmatch '^\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}$') { throw 'could not read this PC''s public IPv4 address' }
    return $ip
}
function Close-RemoteDesktop([string]$GroupId) {
    if ($GroupId -eq '') { return }
    $g = Get-AwsJson @('ec2', 'describe-security-groups', '--region', $cfg.Region, '--group-ids', $GroupId)
    foreach ($p in @($g.SecurityGroups[0].IpPermissions)) {
        foreach ($range in @($p.IpRanges)) {
            $null = Invoke-AwsCli @('ec2', 'revoke-security-group-ingress', '--region', $cfg.Region, '--group-id', $GroupId,
                '--protocol', 'tcp', '--port', '3389', '--cidr', [string]$range.CidrIp) -AllowFailure
        }
    }
}

switch ($Action) {
    'Check' {
        $arn = Get-AwsText @('sts', 'get-caller-identity', '--query', 'Arn', '--output', 'text')
        Write-Output ('identity: ' + ($arn -replace '\d{12}', '<account>'))
        $q = Invoke-AwsCli @('service-quotas', 'get-service-quota', '--region', $cfg.Region, '--service-code', 'ec2',
            '--quota-code', $cfg.QuotaCode, '--query', 'Quota.Value', '--output', 'text') -AllowFailure
        Write-Output ('GPU quota (Running On-Demand G and VT instances, vCPUs): ' + $q.Text + ', needed ' + $cfg.QuotaNeeded)
        $pending = Invoke-AwsCli @('service-quotas', 'list-requested-service-quota-change-history-by-quota', '--region',
            $cfg.Region, '--service-code', 'ec2', '--quota-code', $cfg.QuotaCode, '--query',
            'RequestedQuotas[].[Status,DesiredValue]', '--output', 'text') -AllowFailure
        if ($pending.Text -ne '') { Write-Output ('quota requests: ' + ($pending.Text -replace "`t", ' ' -replace "`n", '; ')) }
        $vpc = Get-AwsText @('ec2', 'describe-vpcs', '--region', $cfg.Region, '--filters', 'Name=isDefault,Values=true',
            '--query', 'Vpcs[0].VpcId', '--output', 'text')
        Write-Output ('default network: ' + $(if ($vpc -match '^vpc-') { 'present' } else { 'MISSING' }))
        $ami = Get-AwsText @('ssm', 'get-parameter', '--region', $cfg.Region, '--name', $cfg.AmiParameter, '--query',
            'Parameter.Value', '--output', 'text')
        Write-Output ('image (Windows Server 2025): ' + $ami)
        $role = Invoke-AwsCli @('iam', 'get-instance-profile', '--instance-profile-name', $cfg.Name) -AllowFailure
        Write-Output ('role and instance profile: ' + $(if ($role.Code -eq 0) { 'present' } else { 'missing (Setup)' }))
        $key = Invoke-AwsCli @('ec2', 'describe-key-pairs', '--region', $cfg.Region, '--key-names', $cfg.Name) -AllowFailure
        Write-Output ('key pair: ' + $(if ($key.Code -eq 0 -and (Test-Path -LiteralPath $keyFile)) { 'present' } elseif ($key.Code -eq 0) { 'present in AWS but the private key file is missing' } else { 'missing (Setup)' }))
        $gid = Get-GroupId
        Write-Output ('security group: ' + $(if ($gid -ne '') { 'present' } else { 'missing (Setup)' }))
        $acct = Get-AwsText @('sts', 'get-caller-identity', '--query', 'Account', '--output', 'text')
        $b = Invoke-AwsCli @('budgets', 'describe-budgets', '--account-id', $acct, '--query', 'Budgets[].BudgetName',
            '--output', 'text') -AllowFailure
        Write-Output ('budgets: ' + $(if ($b.Code -ne 0) { 'not readable' } elseif ($b.Text -eq '') { 'none' } else { $b.Text -replace "`t", ', ' }))
        $live = @(Get-SessionInstance | Where-Object { @('terminated', 'shutting-down') -notcontains $_.State.Name })
        Write-Output ('session instances running or stopped: ' + $live.Count)
        $spent = Get-NvSpent -Rows (Get-LogRow) -Now ([DateTime]::UtcNow) -HourlyUsd $cfg.HourlyUsd
        Write-Output ('estimated spend so far: USD ' + $spent.ToString('0.00', $inv) + ' (ask from ' +
            $cfg.AskUsd.ToString('0.00', $inv) + ', ceiling ' + $cfg.CeilingUsd.ToString('0.00', $inv) + ')')
    }
    'Setup' {
        $tmp = Join-Path $home2 'policy'
        if (-not (Test-Path -LiteralPath $tmp)) { $null = New-Item -ItemType Directory -Path $tmp }
        $enc = New-Object System.Text.UTF8Encoding($false)
        if ((Invoke-AwsCli @('iam', 'get-role', '--role-name', $cfg.Name) -AllowFailure).Code -ne 0) {
            $trust = '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"ec2.amazonaws.com"},"Action":"sts:AssumeRole"}]}'
            [System.IO.File]::WriteAllText((Join-Path $tmp 'trust.json'), $trust, $enc)
            $null = Invoke-AwsCli @('iam', 'create-role', '--role-name', $cfg.Name, '--assume-role-policy-document',
                ('file://' + (Join-Path $tmp 'trust.json')), '--description', 'Perfy NVIDIA session: reads the NVIDIA driver buckets')
            Write-Output 'role created'
        }
        $res = @()
        foreach ($b in $cfg.DriverBuckets) { $res += ('"arn:aws:s3:::' + $b + '"'); $res += ('"arn:aws:s3:::' + $b + '/*"') }
        $policy = '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListBucket","s3:GetObject"],"Resource":[' + ($res -join ',') + ']}]}'
        [System.IO.File]::WriteAllText((Join-Path $tmp 'read-drivers.json'), $policy, $enc)
        $null = Invoke-AwsCli @('iam', 'put-role-policy', '--role-name', $cfg.Name, '--policy-name', 'read-nvidia-driver-buckets',
            '--policy-document', ('file://' + (Join-Path $tmp 'read-drivers.json')))
        if ((Invoke-AwsCli @('iam', 'get-instance-profile', '--instance-profile-name', $cfg.Name) -AllowFailure).Code -ne 0) {
            $null = Invoke-AwsCli @('iam', 'create-instance-profile', '--instance-profile-name', $cfg.Name)
            $null = Invoke-AwsCli @('iam', 'add-role-to-instance-profile', '--instance-profile-name', $cfg.Name, '--role-name', $cfg.Name)
            Write-Output 'instance profile created'
        }
        if ((Invoke-AwsCli @('ec2', 'describe-key-pairs', '--region', $cfg.Region, '--key-names', $cfg.Name) -AllowFailure).Code -ne 0) {
            $pem = Get-AwsText @('ec2', 'create-key-pair', '--region', $cfg.Region, '--key-name', $cfg.Name, '--key-type', 'rsa',
                '--key-format', 'pem', '--query', 'KeyMaterial', '--output', 'text')
            [System.IO.File]::WriteAllText($keyFile, ($pem -replace "`r?`n", "`n") + "`n", $enc)
            $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            $null = & icacls.exe $keyFile /inheritance:r /grant:r ('*' + $sid + ':R')
            if ($LASTEXITCODE -ne 0) { throw 'could not restrict the private key file' }
            Write-Output ('key pair created; private key in ' + $keyFile)
        }
        if ((Get-GroupId) -eq '') {
            $vpc = Get-AwsText @('ec2', 'describe-vpcs', '--region', $cfg.Region, '--filters', 'Name=isDefault,Values=true',
                '--query', 'Vpcs[0].VpcId', '--output', 'text')
            if ($vpc -notmatch '^vpc-') { throw 'no default network in ' + $cfg.Region }
            $null = Invoke-AwsCli @('ec2', 'create-security-group', '--region', $cfg.Region, '--group-name', $cfg.Name,
                '--description', 'Perfy NVIDIA session: Remote Desktop from one address during a session', '--vpc-id', $vpc)
            Write-Output 'security group created (no rule)'
        }
        if ($RequestQuota) {
            $v = [double]::Parse((Get-AwsText @('service-quotas', 'get-service-quota', '--region', $cfg.Region, '--service-code',
                'ec2', '--quota-code', $cfg.QuotaCode, '--query', 'Quota.Value', '--output', 'text')), $inv)
            if ($v -lt $cfg.QuotaNeeded) {
                $null = Invoke-AwsCli @('service-quotas', 'request-service-quota-increase', '--region', $cfg.Region,
                    '--service-code', 'ec2', '--quota-code', $cfg.QuotaCode, '--desired-value', [string]$cfg.QuotaNeeded)
                Write-Output ('GPU quota increase to ' + $cfg.QuotaNeeded + ' vCPUs requested')
            } else { Write-Output 'GPU quota already sufficient' }
        }
        Write-Output 'setup done'
    }
    'Budget' {
        if ($BudgetEmail -notmatch '^[^@\s]+@[^@\s]+\.[^@\s]+$') { throw '-BudgetEmail <address> is required' }
        $acct = Get-AwsText @('sts', 'get-caller-identity', '--query', 'Account', '--output', 'text')
        $enc = New-Object System.Text.UTF8Encoding($false)
        $budget = '{"BudgetName":"' + $cfg.Name + '","BudgetLimit":{"Amount":"5","Unit":"USD"},"TimeUnit":"MONTHLY","BudgetType":"COST"}'
        $notes = '[{"Notification":{"NotificationType":"ACTUAL","ComparisonOperator":"GREATER_THAN","Threshold":60,"ThresholdType":"PERCENTAGE"},"Subscribers":[{"SubscriptionType":"EMAIL","Address":"' + $BudgetEmail + '"}]},' +
            '{"Notification":{"NotificationType":"ACTUAL","ComparisonOperator":"GREATER_THAN","Threshold":100,"ThresholdType":"PERCENTAGE"},"Subscribers":[{"SubscriptionType":"EMAIL","Address":"' + $BudgetEmail + '"}]}]'
        [System.IO.File]::WriteAllText((Join-Path $home2 'budget.json'), $budget, $enc)
        [System.IO.File]::WriteAllText((Join-Path $home2 'notifications.json'), $notes, $enc)
        $null = Invoke-AwsCli @('budgets', 'create-budget', '--account-id', $acct, '--budget', ('file://' + (Join-Path $home2 'budget.json')),
            '--notifications-with-subscribers', ('file://' + (Join-Path $home2 'notifications.json')))
        Remove-Item -LiteralPath (Join-Path $home2 'notifications.json')
        Write-Output 'budget created: e-mail above USD 3 and USD 5 of actual monthly cost'
    }
    'Bundle' {
        if ($Msi -eq '' -or -not (Test-Path -LiteralPath $Msi)) { throw '-Msi <package path> is required' }
        $dir = Join-Path $home2 'bundle'
        if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
        $null = New-Item -ItemType Directory -Path $dir
        $files = @((Get-Item -LiteralPath $Msi).FullName, (Join-Path $PSScriptRoot 'nvidia-session.ps1'), (Join-Path $PSScriptRoot 'NvidiaSession.psm1'))
        $lines = @()
        foreach ($f in $files) {
            Copy-Item -LiteralPath $f -Destination $dir
            $h = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
            $lines += ($h + '  ' + (Split-Path -Leaf $f))
        }
        [System.IO.File]::WriteAllLines((Join-Path $dir 'MANIFEST.txt'), [string[]]$lines, (New-Object System.Text.UTF8Encoding($false)))
        Write-Output ('bundle written to ' + $dir)
        $lines | ForEach-Object { Write-Output ('  ' + $_) }
    }
    'Launch' {
        if (-not $ConfirmCost) { throw 'Launch starts a paid instance: add -ConfirmCost once the user has approved this session' }
        $live = @(Get-SessionInstance | Where-Object { @('terminated', 'shutting-down') -notcontains $_.State.Name })
        if ($live.Count -gt 0) { throw 'a session instance already exists: Status, or Stop first' }
        $spent = Get-NvSpent -Rows (Get-LogRow) -Now ([DateTime]::UtcNow) -HourlyUsd $cfg.HourlyUsd
        $decision = Get-NvBudgetDecision -Config $cfg -SpentUsd $spent
        if ($decision -eq 'refuse') { throw ('budget: USD ' + $spent.ToString('0.00', $inv) + ' spent; one more session could cross the USD ' + $cfg.CeilingUsd.ToString('0.00', $inv) + ' ceiling') }
        if ($decision -eq 'ask' -and -not $AcceptAboveAsk) { throw ('budget: USD ' + $spent.ToString('0.00', $inv) + ' spent; the user must approve going past USD ' + $cfg.AskUsd.ToString('0.00', $inv) + ' (-AcceptAboveAsk)') }
        $gid = Get-GroupId
        if ($gid -eq '' -or -not (Test-Path -LiteralPath $keyFile)) { throw 'run Setup first' }
        $ami = Get-AwsText @('ssm', 'get-parameter', '--region', $cfg.Region, '--name', $cfg.AmiParameter, '--query', 'Parameter.Value', '--output', 'text')
        Close-RemoteDesktop $gid
        $ip = Get-PublicAddress
        $null = Invoke-AwsCli @('ec2', 'authorize-security-group-ingress', '--region', $cfg.Region, '--group-id', $gid,
            '--protocol', 'tcp', '--port', '3389', '--cidr', ($ip + '/32'))
        $ud = Join-Path $home2 'userdata.txt'
        [System.IO.File]::WriteAllText($ud, (Get-NvUserData -Minutes $cfg.MaxMinutes), (New-Object System.Text.UTF8Encoding($false)))
        $argv = Get-NvRunInstancesArgument -Config $cfg -AmiId $ami -SecurityGroupId $gid -KeyName $cfg.Name -UserDataFile $ud
        $r = (Invoke-AwsCli $argv).Text | ConvertFrom-Json
        $id = [string]$r.Instances[0].InstanceId
        $rows = @(Get-LogRow) + @([pscustomobject]@{ instance_id = $id; launch_utc = (Get-UtcText ([DateTime]::UtcNow)); stop_utc = '' })
        Save-LogRow $rows
        Write-Output ('launched ' + $id + '; it terminates itself after ' + $cfg.MaxMinutes + ' min at the latest')
        $null = Invoke-AwsCli @('ec2', 'wait', 'instance-running', '--region', $cfg.Region, '--instance-ids', $id)
        $addr = Get-AwsText @('ec2', 'describe-instances', '--region', $cfg.Region, '--instance-ids', $id, '--query',
            'Reservations[0].Instances[0].PublicIpAddress', '--output', 'text')
        $rdp = @('full address:s:' + $addr, 'username:s:Administrator', 'redirectclipboard:i:1', 'prompt for credentials:i:1',
            'authentication level:i:2', 'screen mode id:i:1', 'desktopwidth:i:1600', 'desktopheight:i:900')
        [System.IO.File]::WriteAllLines((Join-Path $home2 'session.rdp'), [string[]]$rdp, (New-Object System.Text.UTF8Encoding($false)))
        Write-Output ('running at ' + $addr + '; Remote Desktop file: ' + (Join-Path $home2 'session.rdp'))
        # Decision 490: authentication level 2, so Remote Desktop warns when the identity cannot be verified.
        Write-Output 'Remote Desktop asks once to accept this instance''s own certificate (a new one per instance)'
        Write-Output 'the Administrator password is ready about 4 to 8 min after the start: -Action Password'
    }
    'Password' {
        $live = @(Get-SessionInstance | Where-Object { $_.State.Name -eq 'running' })
        if ($live.Count -ne 1) { throw ('expected one running session instance, found ' + $live.Count) }
        $p = Get-AwsText @('ec2', 'get-password-data', '--region', $cfg.Region, '--instance-id', [string]$live[0].InstanceId,
            '--priv-launch-key', $keyFile, '--query', 'PasswordData', '--output', 'text')
        if ($p -eq '') { Write-Output 'not ready yet: try again in a minute' } else { Write-Output ('Administrator password: ' + $p) }
    }
    'Status' {
        $now = [DateTime]::UtcNow
        foreach ($i in @(Get-SessionInstance)) {
            $line = [string]$i.InstanceId + ' ' + [string]$i.State.Name
            if ($i.State.Name -eq 'running') {
                $start = ([DateTime]$i.LaunchTime).ToUniversalTime()
                $line += ', ' + [int]($now - $start).TotalMinutes + ' min, about USD ' +
                    (Get-NvCostEstimate -Start $start -End $now -HourlyUsd $cfg.HourlyUsd).ToString('0.00', $inv) +
                    ', address ' + [string]$i.PublicIpAddress
            }
            Write-Output $line
        }
        $spent = Get-NvSpent -Rows (Get-LogRow) -Now $now -HourlyUsd $cfg.HourlyUsd
        Write-Output ('estimated spend of all sessions: USD ' + $spent.ToString('0.00', $inv))
    }
    'Stop' {
        $ids = @(Get-SessionInstance | Where-Object { @('terminated', 'shutting-down') -notcontains $_.State.Name } |
            ForEach-Object { [string]$_.InstanceId })
        if ($ids.Count -gt 0) {
            $null = Invoke-AwsCli (@('ec2', 'terminate-instances', '--region', $cfg.Region, '--instance-ids') + $ids)
            Write-Output ('terminating ' + ($ids -join ', '))
            $null = Invoke-AwsCli (@('ec2', 'wait', 'instance-terminated', '--region', $cfg.Region, '--instance-ids') + $ids)
        }
        Close-RemoteDesktop (Get-GroupId)
        foreach ($v in @(Get-SessionVolume | Where-Object { $_.State -eq 'available' })) {
            $null = Invoke-AwsCli @('ec2', 'delete-volume', '--region', $cfg.Region, '--volume-id', [string]$v.VolumeId)
        }
        $now = Get-UtcText ([DateTime]::UtcNow)
        $rows = @(Get-LogRow)
        foreach ($r in $rows) { if ([string]::IsNullOrEmpty([string]$r.stop_utc)) { $r.stop_utc = $now } }
        if ($rows.Count -gt 0) { Save-LogRow $rows }
        $left = @(Get-NvLeftover -Instances @(Get-SessionInstance) -Volumes @(Get-SessionVolume))
        if ($left.Count -gt 0) {
            $left | ForEach-Object { Write-Output ('LEFT: ' + $_) }
            Write-Output 'NOT STOPPED: terminate these in the EC2 console (region us-east-1)'
            exit 1
        }
        $spent = Get-NvSpent -Rows (Get-LogRow) -Now ([DateTime]::UtcNow) -HourlyUsd $cfg.HourlyUsd
        Write-Output ('stopped: no session instance or volume is left; estimated spend of all sessions USD ' + $spent.ToString('0.00', $inv))
    }
    'Shortcut' {
        $desktop = [Environment]::GetFolderPath('Desktop')
        $shell = New-Object -ComObject WScript.Shell
        $lnk = $shell.CreateShortcut((Join-Path $desktop 'Stop Perfy NVIDIA session.lnk'))
        $lnk.TargetPath = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
        $lnk.Arguments = '-NoProfile -NoExit -ExecutionPolicy Bypass -File "' + $PSCommandPath + '" -Action Stop'
        $lnk.Description = 'Terminates the rented NVIDIA instance and checks nothing is left'
        $lnk.Save()
        Write-Output 'shortcut "Stop Perfy NVIDIA session" created on the desktop'
    }
}
