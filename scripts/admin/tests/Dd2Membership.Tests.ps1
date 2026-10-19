# Non-elevated behaviour tests of the DD2 step (DEC-96, M8.8): the reader's own account leaves Performance Log
# Users (S-1-5-32-559) by SID, with a read-back, -WhatIf and -Revert. Run by `cargo xtask check` in Windows
# PowerShell 5.1 and PowerShell 7. No membership is changed: the group commands are stand-ins (-TestSeam), which
# the module accepts only in a non-elevated process. Valid with Perfy installed: nothing here reads or changes the
# installed service.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Security', 'Utility') {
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

$g559 = 'S-1-5-32-559'
$name559 = (New-Object System.Security.Principal.SecurityIdentifier($g559)).Translate([System.Security.Principal.NTAccount]).Value.Split('\')[-1]
$reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$serviceSid = 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743'
$account = 'PC\fixture-user'
$sidPath = 'WinNT://' + $reader

# Stand-in group commands: $Fake.listed is the reader's membership, $Fake.service the service account's,
# $Fake.calls the commands run.
function Get-Seam([hashtable]$Fake) {
    $members = {
        param($g)
        if ($g -cne 'S-1-5-32-559') { throw 'wrong group' }
        $list = @()
        if ($Fake.listed) { $list += $Fake.sid }
        if ($Fake.service) { $list += 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743' }
        return $list
    }
    return @{
        cim        = { param($g) if ($Fake.cimFails) { throw 'cim down' }; & $members $g }.GetNewClosure()
        adsi       = { param($g) & $members $g }.GetNewClosure()
        account    = { param($s) if ($s -cne $Fake.sid) { throw 'wrong SID' }; if ($Fake.gone) { throw 'Some or all identity references could not be translated.' }; $Fake.account }.GetNewClosure()
        net        = { param([string[]]$Arguments) $null = $Fake.calls.Add('net ' + ($Arguments -join '|')); if ($Fake.netWorks) { $Fake.listed = ($Arguments[-1] -ceq '/add') }; return $Fake.netCode }.GetNewClosure()
        adsiRemove = { param($n, $p) if ($n -cne $Fake.groupName) { throw 'wrong group name' }; $null = $Fake.calls.Add('adsi ' + $p); if ($Fake.adsiWorks) { $Fake.listed = $false } else { throw 'Unspecified error' } }.GetNewClosure()
    }
}
function Get-Fake([hashtable]$Set) {
    $fake = @{ sid = $reader; account = $account; groupName = $name559; listed = $true; service = $true; cimFails = $false; gone = $false; netWorks = $true; netCode = 0; adsiWorks = $true; calls = (New-Object System.Collections.ArrayList) }
    foreach ($k in $Set.Keys) { $fake[$k] = $Set[$k] }
    return $fake
}

# The removal: net.exe with the names resolved from the SIDs, then a read-back by SID.
$fake = Get-Fake @{}
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam (Get-Seam $fake)
Assert-That (($change.by -ceq 'net.exe') -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name559 + '|' + $account + '|/delete'))) ('net.exe removes the reader: ' + ($fake.calls -join ';'))
Assert-That ((-not $fake.listed) -and $change.after.Contains('cim not listed') -and $change.before.Contains('cim listed')) ('read back by SID: ' + $change.before + ' -> ' + $change.after)
Assert-That $fake.service 'the service account stays a member'
# net.exe fails or the name does not resolve: ADSI by SID.
$fake = Get-Fake @{ netWorks = $false; netCode = 2 }
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam (Get-Seam $fake)
Assert-That (($change.by -ceq 'adsi') -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name559 + '|' + $account + '|/delete;adsi ' + $sidPath))) ('ADSI after net.exe: ' + ($fake.calls -join ';'))
$fake = Get-Fake @{ gone = $true }
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam (Get-Seam $fake)
Assert-That (($change.by -ceq 'adsi') -and $change.attempts.StartsWith('net.exe: not run')) ('ADSI when the name does not resolve: ' + $change.attempts)
# Still listed after both: an error, never "removed".
$fake = Get-Fake @{ netWorks = $false; adsiWorks = $false }
$seam = Get-Seam $fake
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam $seam } 'is still a member of S-1-5-32-559') 'a member left after both paths is reported'
# A membership that cannot be read is never taken as absent, before or after the change.
$fake = Get-Fake @{ cimFails = $true }
$seam = Get-Seam $fake
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam $seam } 'cannot be read') 'an unreadable membership stops the step'
Assert-That ($fake.calls.Count -eq 0) 'nothing runs after an unreadable read'
$fake = Get-Fake @{}
$seam = Get-Seam $fake
$seam.net = { param([string[]]$Arguments) $null = $fake.calls.Add('net ' + ($Arguments -join '|')); $fake.cimFails = $true; $fake.listed = $false; return 0 }.GetNewClosure()
$seam.adsiRemove = { param($n, $p) $null = $fake.calls.Add('adsi ' + $n + ' ' + $p) }.GetNewClosure()
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam $seam } 'is still a member') 'a failed read after the removal is a leftover'
# Already absent: nothing runs.
$fake = Get-Fake @{ listed = $false }
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam (Get-Seam $fake)
Assert-That (($fake.calls.Count -eq 0) -and ($change.by -ceq '') -and ($change.plan -ceq '')) 'an absent member needs no change'
# -WhatIf: the plan, no command.
$fake = Get-Fake @{}
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam (Get-Seam $fake) -WhatIf
Assert-That (($fake.calls.Count -eq 0) -and $fake.listed -and ($change.plan.IndexOf('net.exe localgroup') -eq 0) -and ($change.plan.IndexOf('/delete') -lt $change.plan.IndexOf('ADSI Remove ' + $sidPath))) ('removal plan: ' + $change.plan)
# -Revert: added back with net.exe /add and read back; already a member: nothing; not added: an error.
$fake = Get-Fake @{ listed = $false }
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -Revert -TestSeam (Get-Seam $fake)
Assert-That (($change.by -ceq 'net.exe') -and $change.revert -and $fake.listed -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name559 + '|' + $account + '|/add'))) ('revert adds the reader: ' + ($fake.calls -join ';'))
$fake = Get-Fake @{}
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -Revert -TestSeam (Get-Seam $fake)
Assert-That (($fake.calls.Count -eq 0) -and ($change.by -ceq '')) 'a member needs no revert'
$fake = Get-Fake @{ listed = $false; netWorks = $false; netCode = 2 }
$seam = Get-Seam $fake
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $reader -Revert -TestSeam $seam } 'was not added back') 'a failed revert is reported'
$fake = Get-Fake @{ listed = $false }
$change = Set-PerfyUserLogUsersMember -MemberSid $reader -Revert -TestSeam (Get-Seam $fake) -WhatIf
Assert-That (($fake.calls.Count -eq 0) -and ($change.plan -ceq ('net.exe localgroup "' + $name559 + '" <account of ' + $reader + '> /add'))) ('revert plan: ' + $change.plan)
# Only an account SID: never the service account, a built-in group, a well-known account or a crafted string.
foreach ($bad in @($serviceSid, 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-21-1-2-3', ($reader + ')(A;;FA;;;WD)'), ($reader + "`n"))) {
    $fake = Get-Fake @{}
    $seam = Get-Seam $fake
    Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $bad -TestSeam $seam } 'account SID') ('refused member: ' + $bad)
    Assert-That ($fake.calls.Count -eq 0) ('nothing ran for ' + $bad)
}
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid '' -TestSeam (Get-Seam (Get-Fake @{})) } 'MemberSid') 'an empty member is refused by the parameter binding'
Assert-That (Test-ErrorMessage { Set-PerfyUserLogUsersMember -MemberSid $reader -TestSeam @{ netx = {} } } 'unknown group command') 'an unknown seam entry is refused'

# The step: its record and steps; the service account's membership is read only.
$fake = Get-Fake @{}
$result = Initialize-PerfyResult -Name 'dd2-user-log-users'
Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake)
$steps = @($result.steps)
Assert-That (($steps.Count -eq 2) -and ($steps[0].name -ceq 'membership') -and $steps[0].ok -and ($steps[1].name -ceq 'service-membership') -and $steps[1].ok) ('step results: ' + (($steps | ForEach-Object { $_.name + '=' + $_.ok }) -join ','))
$record = $result['logUsers']
Assert-That (($record.request -ceq 'remove') -and ($record.by -ceq 'net.exe') -and ($record.effective -ceq 'at the next sign-in of the account') -and $record.serviceListed) ('record: ' + ($record | ConvertTo-Json -Compress))
Assert-That (-not (($fake.calls -join ';').Contains('S-1-5-80'))) 'no command names the service account'
$fake = Get-Fake @{ listed = $false }
$result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake)
Assert-That ((@($result.steps)[0].ok) -and ($result['logUsers'].request -ceq 'add back') -and $fake.listed) 'the revert step adds the reader back'
$fake = Get-Fake @{}
$result = Initialize-PerfyResult -Name 'dd2-user-log-users'
Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake) -WhatIf
Assert-That ((@($result.steps)[0].ok) -and @($result.steps)[0].detail.StartsWith('plan only: net.exe') -and $fake.listed -and ($fake.calls.Count -eq 0)) ('the -WhatIf step changes nothing: ' + @($result.steps)[0].detail)

# The two staged entry scripts: the removal, and the revert as a step of its own (the bootstrap passes only
# -Staging and -ReaderSid); each calls the step once, the revert with -Revert.
$steps = Join-Path (Split-Path -Parent $PSScriptRoot) 'steps'
foreach ($entry in @(@{ file = 'dd2-user-log-users.ps1'; revert = $false }, @{ file = 'dd2-user-log-users-revert.ps1'; revert = $true })) {
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $steps $entry.file), [ref]$tokens, [ref]$errors)
    Assert-That ($errors.Count -eq 0) ($entry.file + ' parses')
    $calls = @($ast.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Invoke-PerfyUserLogUsersStep') }, $true))
    Assert-That ($calls.Count -eq 1) ($entry.file + ' runs the step once')
    if ($calls.Count -eq 1) {
        $text = $calls[0].Extent.Text
        # The removal passes its own switch through (default off); the revert always sets it.
        $want = if ($entry.revert) { '-Revert -WhatIf' } else { '-Revert:$Revert -WhatIf' }
        Assert-That ($text.Contains($want)) ($entry.file + ': ' + $text)
        Assert-That ($text.Contains('-WhatIf:$WhatIfPreference')) ($entry.file + ' passes -WhatIf')
    }
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'Dd2Membership tests passed'
exit 0
