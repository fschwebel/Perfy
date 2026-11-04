# Non-elevated behaviour tests of the DD2 step (DEC-96, M8.8): the reader's own account leaves Performance Log
# Users (S-1-5-32-559) by SID, with a read-back, -WhatIf and -Revert; the removal records the membership it finds
# and the revert restores that record (BC-2620). Run by `cargo xtask check` in Windows PowerShell 5.1 and
# PowerShell 7. No membership is changed: the group commands are stand-ins (-TestSeam), which the module accepts only
# in a non-elevated process, and the state folder is a temporary one (-Root, -Admin). Valid with Perfy installed:
# nothing here reads or changes the installed service or this machine's ProgramData.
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

# The step (BC-2620): the removal records the membership it finds in an admin-only marker before any change, and the
# revert restores exactly that state. The state folder lives under this test's own folder, owned by the current user
# in place of Administrators (the -Root and -Admin seams), so this machine's ProgramData is never read or written.
$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-dd2-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
try {
    $stateRoot = Join-Path $work 'state'
    $null = New-Item -ItemType Directory -Path $stateRoot
    $st = @{ Root = $stateRoot; Admin = $me }
    $stateFolder = Join-Path $stateRoot 'PerfyAdmin-state'
    $markerName = 'dd2-log-users-' + $reader + '.json'
    $markerPath = Join-Path $stateFolder $markerName
    # The steps of that name, always as an array (a single record is not unrolled), and all steps as text.
    function Get-Step($Result, [string]$Name) { return , @($Result.steps | Where-Object { $_.name -ceq $Name }) }
    function Get-StepText($Result) { return ($Result.steps | ConvertTo-Json -Compress) }

    # The removal under -WhatIf: the plan (record, then net.exe), no marker, no state folder, no command.
    $fake = Get-Fake @{}
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake) @st -WhatIf
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.StartsWith('plan only: record member before: True') -and $s[0].detail.Contains('net.exe localgroup')) ('the -WhatIf removal records its plan: ' + (Get-StepText $result))
    Assert-That ($fake.listed -and ($fake.calls.Count -eq 0)) 'the -WhatIf removal runs no command'
    Assert-That (-not (Test-Path -LiteralPath $stateFolder)) 'the -WhatIf removal creates no state folder and no marker'

    # The removal of a member: the membership is recorded first, then removed; the service account stays.
    $fake = Get-Fake @{}
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake) @st
    $names = @($result.steps | ForEach-Object { $_.name }) -join ','
    $allOk = @($result.steps | Where-Object { -not $_.ok }).Count -eq 0
    Assert-That (($names -ceq 'membership-state,membership,service-membership') -and $allOk) ('the removal records, removes and reads back: ' + (Get-StepText $result))
    $read = Read-PerfyLogUsersState -MemberSid $reader @st
    Assert-That (($null -ne $read) -and ($read.listedBefore -eq $true) -and ($read.path -eq $markerPath)) 'the removal recorded the reader as a member'
    $sd = Get-Acl -LiteralPath $stateFolder
    Assert-That (($sd.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -eq $me) -and ($sd.GetSecurityDescriptorSddlForm('Access') -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')'))) ('the state folder has its owner and protected DACL: ' + $sd.Sddl)
    Assert-That ((-not $fake.listed) -and $fake.service) 'the reader is removed and the service account stays'
    $record = $result['logUsers']
    Assert-That (($record.request -ceq 'remove') -and ($record.recorded -eq $true) -and ($record.by -ceq 'net.exe') -and ($record.effective -ceq 'at the next sign-in of the account') -and $record.serviceListed) ('record: ' + ($record | ConvertTo-Json -Compress))
    Assert-That (-not (($fake.calls -join ';').Contains('S-1-5-80'))) 'no command names the service account'

    # A second removal while that state is recorded is refused, nothing runs, and the first record is kept.
    $fake = Get-Fake @{}
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake) @st
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('run dd2-user-log-users-revert first')) ('a removal is refused while a state is recorded: ' + (Get-StepText $result))
    Assert-That ($fake.listed -and ($fake.calls.Count -eq 0)) 'the refused removal runs no command'
    Assert-That ((Read-PerfyLogUsersState -MemberSid $reader @st).listedBefore -eq $true) 'the first recorded state is kept'
    Assert-That (Test-ErrorMessage { Save-PerfyLogUsersState -MemberSid $reader -ListedBefore $false @st } 'exists') 'a recorded state is never written over'

    # The revert under -WhatIf: the plan (net.exe /add), no command, the marker kept.
    $fake = Get-Fake @{ listed = $false }
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st -WhatIf
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.StartsWith('plan only: the reader was a member') -and $s[0].detail.Contains('/add')) ('the -WhatIf revert records its plan: ' + (Get-StepText $result))
    Assert-That ((-not $fake.listed) -and ($fake.calls.Count -eq 0) -and (Test-Path -LiteralPath $markerPath -PathType Leaf)) 'the -WhatIf revert runs no command and keeps the marker'

    # The revert of a removal that found a member: added back, read back, the marker removed, the folder kept.
    $fake = Get-Fake @{ listed = $false }
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st
    $names = @($result.steps | ForEach-Object { $_.name }) -join ','
    $allOk = @($result.steps | Where-Object { -not $_.ok }).Count -eq 0
    Assert-That (($names -ceq 'membership,membership-state,service-membership') -and $allOk) ('the revert adds the reader back: ' + (Get-StepText $result))
    Assert-That ($fake.listed -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name559 + '|' + $account + '|/add'))) ('the revert runs net.exe /add: ' + ($fake.calls -join ';'))
    $record = $result['logUsers']
    Assert-That (($record.request -ceq 'restore') -and ($record.plan -ceq 'add') -and ($record.recorded -eq $true) -and ($record.by -ceq 'net.exe')) ('revert record: ' + ($record | ConvertTo-Json -Compress))
    Assert-That ((-not (Test-Path -LiteralPath $markerPath)) -and (Test-Path -LiteralPath $stateFolder -PathType Container)) 'the marker is removed once the membership reads back, the state folder stays'

    # BC-2620: a reader that was not a member before the removal stays outside the group after the revert. The revert
    # before this fix ran net.exe /add whatever the removal had found.
    $fake = Get-Fake @{ listed = $false }
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -TestSeam (Get-Seam $fake) @st
    $allOk = @($result.steps | Where-Object { -not $_.ok }).Count -eq 0
    Assert-That ($allOk -and ($fake.calls.Count -eq 0) -and ((Read-PerfyLogUsersState -MemberSid $reader @st).listedBefore -eq $false)) ('a removal that finds no member records it and changes nothing: ' + (Get-StepText $result))
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st -WhatIf
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.Contains('was not a member') -and ($fake.calls.Count -eq 0) -and (Test-Path -LiteralPath $markerPath)) ('the -WhatIf revert of a non-member plans nothing: ' + (Get-StepText $result))
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.Contains('was not a member') -and ($result['logUsers'].plan -ceq 'keep')) ('the revert of a non-member keeps it out: ' + (Get-StepText $result))
    Assert-That ((-not $fake.listed) -and ($fake.calls.Count -eq 0)) ('the revert does not add a reader that was not a member: ' + ($fake.calls -join ';'))
    Assert-That (-not (Test-Path -LiteralPath $markerPath)) 'the marker of a non-member is removed by its revert'

    # Without a recorded state the revert changes nothing and fails, also under -WhatIf.
    foreach ($whatIf in $true, $false) {
        $fake = Get-Fake @{ listed = $false }
        $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
        Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st -WhatIf:$whatIf
        $s = Get-Step $result 'membership'
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('no membership recorded by dd2-user-log-users') -and $s[0].detail.Contains('left as it is')) ('without a recorded state the revert fails: ' + (Get-StepText $result))
        Assert-That ((-not $fake.listed) -and ($fake.calls.Count -eq 0) -and ($result['logUsers'].plan -ceq 'unknown')) ('without a recorded state nothing runs (-WhatIf ' + $whatIf + ')')
    }

    # A recorded state that fails its checks is refused: the revert changes nothing and names the reason, and the
    # removal stops before any change.
    $good = '"kind":"perfy-dd2-log-users-state","version":1,"group":"S-1-5-32-559"'
    foreach ($case in @(
            @(('{"kind":"other","version":1,"group":"S-1-5-32-559","member":"' + $reader + '","listedBefore":true,"createdUtc":"x"}'), 'not a Performance Log Users state'),
            @(('{"kind":"perfy-dd2-log-users-state","version":1,"group":"S-1-5-32-544","member":"' + $reader + '","listedBefore":true,"createdUtc":"x"}'), 'names another group'),
            @(('{' + $good + ',"member":"S-1-5-21-1111111111-2222222222-3333333333-1002","listedBefore":true,"createdUtc":"x"}'), 'names another member'),
            @(('{' + $good + ',"member":"' + $reader + '","listedBefore":"true","createdUtc":"x"}'), 'no boolean state'),
            @(('{' + $good + ',"listedBefore":true,"createdUtc":"x"}'), 'has no member'),
            @('not json', 'not valid JSON'))) {
        [System.IO.File]::WriteAllText($markerPath, $case[0])
        Assert-That (Test-ErrorMessage { Read-PerfyLogUsersState -MemberSid $reader @st } $case[1]) ('a malformed marker is refused: ' + $case[1])
        $fake = Get-Fake @{ listed = $false }
        $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
        Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @st
        $s = Get-Step $result 'membership'
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains($case[1]) -and $s[0].detail.Contains('left as it is')) ('the revert with a malformed marker changes nothing: ' + (Get-StepText $result))
        Assert-That ((-not $fake.listed) -and ($fake.calls.Count -eq 0)) ('nothing runs with a malformed marker: ' + $case[1])
        $fake = Get-Fake @{}
        $seam = Get-Seam $fake
        Assert-That (Test-ErrorMessage { Invoke-PerfyUserLogUsersStep -Result (Initialize-PerfyResult -Name 'dd2-user-log-users') -ReaderSid $reader -TestSeam $seam @st } $case[1]) ('the removal stops at a malformed marker: ' + $case[1])
        Assert-That ($fake.listed -and ($fake.calls.Count -eq 0)) ('the removal changes nothing at a malformed marker: ' + $case[1])
    }
    [System.IO.File]::Delete($markerPath)

    # Markers are per reader SID: a state recorded for one reader is never used for another; only an account SID of
    # the reader's shape names a marker.
    $other = 'S-1-5-21-1111111111-2222222222-3333333333-1002'
    $null = Save-PerfyLogUsersState -MemberSid $reader -ListedBefore $true @st
    Assert-That ($null -eq (Read-PerfyLogUsersState -MemberSid $other @st)) 'another reader has no recorded state'
    Remove-PerfyLogUsersState -MemberSid $reader @st -WhatIf
    Assert-That (Test-Path -LiteralPath $markerPath -PathType Leaf) 'Remove-PerfyLogUsersState -WhatIf keeps the marker'
    Remove-PerfyLogUsersState -MemberSid $reader @st
    Assert-That ($null -eq (Read-PerfyLogUsersState -MemberSid $reader @st)) 'the recorded state is removed'
    foreach ($bad in @($serviceSid, 'S-1-5-18', 'S-1-5-32-544', ($reader + ')(A;;FA;;;WD)'), ('..\' + $reader), ($reader + "`n"))) {
        Assert-That (Test-ErrorMessage { Get-PerfyLogUsersStateName -MemberSid $bad } 'account SID') ('a marker is named only by an account SID: ' + $bad)
    }

    # A failed add keeps the marker, so a rerun of the revert finishes the restore.
    $null = Save-PerfyLogUsersState -MemberSid $reader -ListedBefore $true @st
    $fake = Get-Fake @{ listed = $false; netWorks = $false; netCode = 2 }
    $seam = Get-Seam $fake
    Assert-That (Test-ErrorMessage { Invoke-PerfyUserLogUsersStep -Result (Initialize-PerfyResult -Name 'dd2-user-log-users-revert') -ReaderSid $reader -Revert -TestSeam $seam @st } 'was not added back') 'a failed add is reported'
    Assert-That (Test-Path -LiteralPath $markerPath -PathType Leaf) 'a failed add keeps the recorded state'
    Remove-PerfyLogUsersState -MemberSid $reader @st

    # A state folder that a standard user could create in ProgramData is refused and left untouched, with the marker in
    # it: owned by another SID, an inherited DACL, a junction. The revert changes nothing; the removal stops first.
    $planted = Join-Path $work 'planted'
    $null = New-Item -ItemType Directory -Path (Join-Path $planted 'PerfyAdmin-state')
    $plantedMarker = Join-Path $planted ('PerfyAdmin-state\' + $markerName)
    [System.IO.File]::WriteAllText($plantedMarker, ('{' + $good + ',"member":"' + $reader + '","listedBefore":true,"createdUtc":"x"}'))
    foreach ($case in @(@(@{ Root = $planted }, 'is owned by'), @(@{ Root = $planted; Admin = $me }, 'DACL differs'))) {
        $at = $case[0]
        $fake = Get-Fake @{ listed = $false }
        $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
        Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) @at
        $s = Get-Step $result 'membership'
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains($case[1]) -and $s[0].detail.Contains('left as it is') -and (-not $fake.listed) -and ($fake.calls.Count -eq 0)) ('the revert refuses a planted state folder (' + $case[1] + '): ' + (Get-StepText $result))
        $fake = Get-Fake @{}
        $seam = Get-Seam $fake
        Assert-That (Test-ErrorMessage { Invoke-PerfyUserLogUsersStep -Result (Initialize-PerfyResult -Name 'dd2-user-log-users') -ReaderSid $reader -TestSeam $seam @at } $case[1]) ('the removal stops at a planted state folder: ' + $case[1])
        Assert-That ($fake.listed -and ($fake.calls.Count -eq 0)) ('the removal changes nothing at a planted state folder: ' + $case[1])
    }
    Assert-That (Test-Path -LiteralPath $plantedMarker -PathType Leaf) 'the planted folder and its marker are left untouched'
    $null = Save-PerfyLogUsersState -MemberSid $reader -ListedBefore $true @st
    $linked = Join-Path $work 'linked'
    $null = New-Item -ItemType Directory -Path $linked
    $null = New-Item -ItemType Junction -Path (Join-Path $linked 'PerfyAdmin-state') -Target $stateFolder
    $fake = Get-Fake @{ listed = $false }
    $result = Initialize-PerfyResult -Name 'dd2-user-log-users-revert'
    Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -TestSeam (Get-Seam $fake) -Root $linked -Admin $me
    $s = Get-Step $result 'membership'
    Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('reparse point') -and (-not $fake.listed) -and ($fake.calls.Count -eq 0)) ('the revert refuses a state folder that is a junction: ' + (Get-StepText $result))
    [System.IO.Directory]::Delete((Join-Path $linked 'PerfyAdmin-state'))
    Assert-That (Test-Path -LiteralPath $markerPath -PathType Leaf) 'the marker behind the junction is kept'
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force
}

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
