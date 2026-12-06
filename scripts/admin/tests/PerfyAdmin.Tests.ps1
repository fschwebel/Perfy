# Non-elevated behaviour tests for PerfyAdmin.psm1. Run by `cargo xtask check` in Windows PowerShell 5.1
# and PowerShell 7. They use a private temporary folder and never touch real staging folders. Module
# autoloading is off, as in the staged flow: the Microsoft modules are imported from $PSHOME like the
# bootstrap does, so a command the module would only find by autoloading fails here too.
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
# True when the block throws an error whose message contains the expected text (so that a negative test
# cannot pass because of an unrelated failure, such as a command that does not resolve).
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

$root = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-admin-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    # Test-PerfySid accepts account SIDs only, with ASCII digits and nothing after the last part.
    Assert-That (Test-PerfySid -Sid 'S-1-5-21-1-2-3-1001') 'account SID accepted'
    Assert-That (-not (Test-PerfySid -Sid 'S-1-5-18')) 'LocalSystem SID rejected'
    Assert-That (-not (Test-PerfySid -Sid 'S-1-5-21-1-2-3-1001)(A;;FA;;;WD')) 'SDDL injection rejected'
    Assert-That (-not (Test-PerfySid -Sid "S-1-5-21-1-2-3-1001`n")) 'trailing line feed rejected'
    Assert-That (-not (Test-PerfySid -Sid ('S-1-5-21-1-2-3-' + [char]0x0661))) 'non-ASCII digit rejected'

    # #145: the events of a source are read raw (no message formatting); a source without events is an empty list,
    # and a log this non-elevated test cannot read (Security) throws even when the caller's error preference is
    # Continue (review M2: an empty list there could have cleared a held safety stop).
    Assert-That (@(Read-PerfyApplicationEvent -XPath "*[System[Provider[@Name='PerfyTestNoSuchSource']]]" -Max 5).Count -eq 0) 'a source without events reads as an empty list'
    # In a child shell of the same edition, with no enclosing try (an enclosing one would catch the error even from
    # code that does not throw; delta review L-c): the script must stop at the read and never print 'continued'.
    $child = Join-Path $root 'read-continue.ps1'
    $module = Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'
    $lines = @(
        "`$global:PSModuleAutoLoadingPreference = 'None'",
        "foreach (`$m in 'Management', 'Security', 'Utility') { Import-Module (`$PSHOME + '\Modules\Microsoft.PowerShell.' + `$m) }",
        ("Import-Module '" + $module.Replace("'", "''") + "' -Force"),
        "`$ErrorActionPreference = 'Continue'",
        "`$null = Read-PerfyApplicationEvent -LogName 'Security' -XPath '*' -Max 1",
        "Write-Output 'continued'"
    )
    [System.IO.File]::WriteAllLines($child, $lines, (New-Object System.Text.UTF8Encoding($false)))
    $shell = (Get-Process -Id $PID).Path
    # Windows PowerShell 5.1 turns a native program's redirected stderr into error records: Continue for this call only.
    $outcome = & { $ErrorActionPreference = 'Continue'; @(& $shell -NoProfile -ExecutionPolicy Bypass -File $child 2>&1 | ForEach-Object { [string]$_ }) }
    Assert-That (-not ($outcome -ccontains 'continued')) ('an unreadable log stops the script under Continue: ' + ($outcome -join ' / '))

    # Remove-PerfyOldStaging never removes folders owned by a normal user, even when old and well named.
    $old = Join-Path $root 'PerfyAdmin-20200101T000000Z-0123abcd'
    $null = New-Item -ItemType Directory -Path $old
    (Get-Item -LiteralPath $old).CreationTimeUtc = [DateTime]::UtcNow.AddDays(-30)
    Remove-PerfyOldStaging -Root $root -Days 7
    Assert-That (Test-Path -LiteralPath $old) 'user-owned staging folder kept'

    # Names that are not exact staging names are ignored.
    $other = Join-Path $root 'PerfyAdmin-not-a-staging-folder'
    $null = New-Item -ItemType Directory -Path $other
    Remove-PerfyOldStaging -Root $root -Days 0
    Assert-That (Test-Path -LiteralPath $other) 'non-staging folder kept'

    # W2S-F05: an old staging folder that cannot be removed is left and recorded as the step staging-cleanup (not ok,
    # with its reason); the next old folder is still removed, and nothing is thrown. The owners accepted are this
    # account (-OwnerSid, a test seam), which cannot create folders owned by Administrators.
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $cleanRoot = Join-Path $root 'cleanup'
    $busy = Join-Path $cleanRoot 'PerfyAdmin-20200101T000000Z-0badf00d'
    $gone = Join-Path $cleanRoot 'PerfyAdmin-20200101T000000Z-0c0ffee0'
    foreach ($d in $busy, $gone) {
        $null = New-Item -ItemType Directory -Path $d
        (Get-Item -LiteralPath $d).CreationTimeUtc = [DateTime]::UtcNow.AddDays(-30)
    }
    $held = [System.IO.File]::Open((Join-Path $busy 'held.txt'), [System.IO.FileMode]::Create, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
    try {
        $r = Initialize-PerfyResult -Name 'test'
        $thrown = ''
        try { Remove-PerfyOldStaging -Root $cleanRoot -Days 7 -OwnerSid @($me) -Result $r }
        catch { $thrown = $_.Exception.Message }
        $cleanup = @($r.steps | Where-Object { $_.name -ceq 'staging-cleanup' })
        Assert-That (($thrown -eq '') -and ($cleanup.Count -eq 1) -and (-not $cleanup[0].ok) -and ([string]$cleanup[0].detail).Contains('0badf00d')) ('a folder that cannot be removed is a staging-cleanup step: ' + $thrown + ' ' + ($r.steps | ConvertTo-Json -Compress))
        Assert-That ((Test-Path -LiteralPath $busy) -and -not (Test-Path -LiteralPath $gone)) 'the next old folder is still removed'
    }
    finally { $held.Dispose() }
    $r = Initialize-PerfyResult -Name 'test'
    Remove-PerfyOldStaging -Root $cleanRoot -Days 7 -OwnerSid @($me) -Result $r
    Assert-That ((@($r.steps).Count -eq 0) -and -not (Test-Path -LiteralPath $busy)) ('once free, it is removed and no step is recorded: ' + ($r.steps | ConvertTo-Json -Compress))
    # R474-F8 (BC-2711): a root the cleanup cannot list is recorded as staging-cleanup, with the session's error
    # preference (Continue). Before, the failed listing removed nothing and recorded no step.
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $null = & $icacls $cleanRoot /deny ('*' + $me + ':(RD)')
    try {
        $r = Initialize-PerfyResult -Name 'test'
        Remove-PerfyOldStaging -Root $cleanRoot -Days 7 -OwnerSid @($me) -Result $r -ErrorAction Continue 2>$null
    }
    finally { $null = & $icacls $cleanRoot /remove:d ('*' + $me) }
    $cleanup = @($r.steps | Where-Object { $_.name -ceq 'staging-cleanup' })
    Assert-That (($cleanup.Count -eq 1) -and (-not $cleanup[0].ok) -and ([string]$cleanup[0].detail).Contains('the staging folders could not be listed')) ('a root that cannot be listed is a staging-cleanup step: ' + ($r.steps | ConvertTo-Json -Compress))

    # Assert-PerfyStaging refuses a folder a normal user created, a wrong name and a wrong parent.
    $sid = 'S-1-5-21-1-2-3-1001'
    Assert-That (Test-ErrorMessage { Assert-PerfyStaging -Staging $old -ReaderSid $sid -Root $root } 'not owned by Administrators') 'user-owned staging folder refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyStaging -Staging $other -ReaderSid $sid -Root $root } 'not a staging name') 'non-staging name refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyStaging -Staging $old -ReaderSid $sid } 'not directly under ProgramData') 'folder outside ProgramData refused'

    # Initialize-PerfyResult and Save-PerfyResult -WhatIf write nothing.
    $result = Initialize-PerfyResult -Name 'whatif-test'
    Add-PerfyStep -Result $result -Name 'sample' -Ok $true -Detail 'detail'
    Assert-That ($result.steps.Count -eq 1) 'one step recorded'
    $path = Save-PerfyResult -Result $result -Directory $root -ExitCode 0 -WhatIf
    Assert-That (-not (Test-Path -LiteralPath $path)) 'Save-PerfyResult -WhatIf writes nothing'

    # R474-F3 (BC-01): the date stamps are written and read in the invariant culture. Under th-TH (Buddhist calendar)
    # and ar-SA (Umm al-Qura) the culture's own format writes another year, which is checked so that the culture is
    # known to be in effect; the module's stamps stay Gregorian: the result file and quarantine names, the stamp
    # parser and the age of a staging folder judged by its name. Before, Save-PerfyResult named the file
    # <name>-2569...Z.result.json under th-TH, and a staging folder named under ar-SA read as centuries old.
    $fixed = [DateTime]::new(2026, 12, 6, 13, 4, 5, [DateTimeKind]::Utc)
    foreach ($culture in 'th-TH', 'ar-SA') {
        $thread = [System.Threading.Thread]::CurrentThread
        $saved = $thread.CurrentCulture
        try {
            $thread.CurrentCulture = [System.Globalization.CultureInfo]::GetCultureInfo($culture)
            $own = $fixed.ToString('yyyy')
            $stamp = Get-PerfyUtcStamp -At $fixed
            $parsed = ConvertFrom-PerfyUtcStamp -Stamp '20261206T130405Z'
            $resultName = Split-Path -Leaf (Save-PerfyResult -Result (Initialize-PerfyResult -Name 'culture') -Directory $root -ExitCode 0 -WhatIf)
            $quarantineName = Split-Path -Leaf (Move-PerfyQuarantine -Path (Join-Path $root 'held') -WhatIf)
            $judged = @(Get-PerfyRemovedStateProblem -Now $fixed -State ([ordered]@{
                        services = [string[]]@(); memberships = [ordered]@{}; perfyKey = $null; runValue = $null; eventSource = $null
                        installFolderExists = $false; products = [string[]]@(); dataEntries = [string[]]@('Perfy')
                        stagingFolders = [string[]]@(('PerfyAdmin-' + (Get-PerfyUtcStamp -At $fixed.AddHours(-1)) + '-0123abcd'), 'PerfyAdmin-20261120T000000Z-89abcdef')
                    }))
        }
        finally { $thread.CurrentCulture = $saved }
        Assert-That ($own -cne '2026') ('the culture ' + $culture + ' is in effect (its own year: ' + $own + ')')
        Assert-That ($stamp -ceq '20261206T130405Z') ('a stamp under ' + $culture + ' is Gregorian: ' + $stamp)
        Assert-That (($null -ne $parsed) -and ($parsed -eq $fixed)) ('a stamp read under ' + $culture + ' is the same time: ' + [string]$parsed)
        Assert-That ($resultName -cmatch '\Aculture-20[0-9]{6}T[0-9]{6}Z\.result\.json\z') ('the result name under ' + $culture + ': ' + $resultName)
        Assert-That ($quarantineName -cmatch '\Aheld\.quarantine-20[0-9]{6}T[0-9]{6}Z-[0-9a-f]{16}\z') ('the quarantine name under ' + $culture + ': ' + $quarantineName)
        Assert-That (($judged.Count -eq 1) -and ($judged[0] -ceq 'staging folders older than 7 days remain: PerfyAdmin-20261120T000000Z-89abcdef')) ('staging names judged under ' + $culture + ': ' + ($judged -join '; '))
    }
    Assert-That ($null -eq (ConvertFrom-PerfyUtcStamp -Stamp '2026-12-06')) 'a text that is not a stamp reads as none'

    # R474-F3 (BC-01), the class: no custom date format or date parse of the admin and developer scripts depends on
    # the session's culture. A ToString or ParseExact with a format holding yy, MM, dd, HH, mm or ss names a culture;
    # [DateTime]::Parse and TryParse name one; the -f operator formats no date pattern.
    $scripts = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
    $sources = @(Get-ChildItem -LiteralPath $scripts -Recurse -File -Include '*.ps1', '*.psm1' | Where-Object { $_.FullName -notmatch '\\tests\\' })
    $datePattern = 'yy|MM|dd|HH|mm|ss'
    $unbound = New-Object System.Collections.ArrayList
    foreach ($file in $sources) {
        $parseTokens = $null
        $parseErrors = $null
        $fileAst = [System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$parseTokens, [ref]$parseErrors)
        foreach ($call in @($fileAst.FindAll({ param($n) $n -is [System.Management.Automation.Language.InvokeMemberExpressionAst] }, $true))) {
            $member = [string]$call.Member.Extent.Text
            $arguments = @($call.Arguments)
            $first = if ($arguments.Count -gt 0) { $arguments[0] } else { $null }
            $format = if ($arguments.Count -gt 1) { $arguments[1] } else { $null }
            $bad = (($member -ceq 'ToString') -and ($arguments.Count -eq 1) -and ($first -is [System.Management.Automation.Language.StringConstantExpressionAst]) -and ($first.Value -cmatch $datePattern)) -or
                ((@('Parse', 'TryParse') -ccontains $member) -and $call.Static -and ($call.Expression.Extent.Text -match '\[(System\.)?DateTime\]') -and ($arguments.Count -le 2)) -or
                ((@('ParseExact', 'TryParseExact') -ccontains $member) -and ($format -is [System.Management.Automation.Language.StringConstantExpressionAst]) -and ($arguments.Count -lt 3))
            if ($bad) { $null = $unbound.Add($file.Name + ':' + $call.Extent.StartLineNumber + ': ' + $call.Extent.Text) }
        }
        foreach ($op in @($fileAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.BinaryExpressionAst]) -and ($n.Operator -eq [System.Management.Automation.Language.TokenKind]::Format) }, $true))) {
            if (($op.Left -is [System.Management.Automation.Language.StringConstantExpressionAst]) -and ($op.Left.Value -cmatch ('\{[0-9]+:[^}]*(' + $datePattern + ')'))) { $null = $unbound.Add($file.Name + ':' + $op.Extent.StartLineNumber + ': ' + $op.Extent.Text) }
        }
    }
    Assert-That ($sources.Count -ge 40) ('the scan reads the admin and developer scripts: ' + $sources.Count)
    Assert-That ($unbound.Count -eq 0) ('date formats or parses without a culture: ' + ($unbound -join ' | '))

    # Initialize-PerfyResultFolder rejects a malformed reader SID, and a pre-created results folder or
    # junction, before doing anything.
    Assert-That (Test-ErrorMessage { Initialize-PerfyResultFolder -Staging $root -ReaderSid 'S-1-1-0' -WhatIf } 'not a local or domain account SID') 'Everyone SID rejected as reader'
    $stagingWithJunction = Join-Path $root 'staging-junction'
    $elsewhere = Join-Path $root 'elsewhere'
    $null = New-Item -ItemType Directory -Path $stagingWithJunction, $elsewhere
    $null = New-Item -ItemType Junction -Path (Join-Path $stagingWithJunction 'results') -Target $elsewhere
    Assert-That (Test-ErrorMessage { Initialize-PerfyResultFolder -Staging $stagingWithJunction -ReaderSid $sid } 'already exists') 'pre-created results junction refused'
    Assert-That (@(Get-ChildItem -LiteralPath $elsewhere -Force).Count -eq 0) 'junction target untouched'

    # Regression (SG1-F08): a step refuses a process started without -NoProfile.
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyHost -CommandLine @('pwsh.exe', '-NoProfile') } '')) '-NoProfile accepted'
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyHost -CommandLine @('pwsh.exe', '-noprofile', '-File', 'x.ps1') } '')) '-NoProfile accepted in any letter case'
    Assert-That (Test-ErrorMessage { Assert-PerfyHost -CommandLine @('pwsh.exe') } 'started with -NoProfile') 'missing -NoProfile refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyHost -CommandLine @('-NoProfile') } 'started with -NoProfile') 'the executable name is not an argument'
    # SG1A-F14: after -File, -Command or a script path, pwsh hands -NoProfile to the script.
    foreach ($late in @(@('pwsh.exe', '-File', 'x.ps1', '-NoProfile'), @('pwsh.exe', '-c', 'x', '-NoProfile'), @('pwsh.exe', 'x.ps1', '-NoProfile'), @('pwsh.exe', '-NonInteractive', '-NoProfile'))) {
        Assert-That (Test-ErrorMessage { Assert-PerfyHost -CommandLine $late } 'as its first argument') ('-NoProfile not first refused: ' + ($late -join ' '))
    }
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyHost } '')) 'this test process runs with -NoProfile'

    # Regression (SG1-F07): a protected folder is created atomically; an existing folder, file or junction at
    # the path is refused and left untouched, and no temporary folder is left behind.
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $protected = 'O:' + $me + 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')'
    $created = New-PerfyProtectedFolder -Path (Join-Path $root 'protected') -Sddl $protected
    Assert-That ((Get-Acl -LiteralPath $created).GetSecurityDescriptorSddlForm('Access') -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')')) 'new folder has the protected DACL'
    $preexisting = Join-Path $root 'preexisting'
    $null = New-Item -ItemType Directory -Path $preexisting
    [System.IO.File]::WriteAllText((Join-Path $preexisting 'planted.txt'), 'x')
    Assert-That (Test-ErrorMessage { New-PerfyProtectedFolder -Path $preexisting -Sddl $protected } 'already exists') 'pre-created folder refused'
    Assert-That ((Test-Path -LiteralPath (Join-Path $preexisting 'planted.txt')) -and ((Get-Acl -LiteralPath $preexisting).GetSecurityDescriptorSddlForm('Access') -cnotmatch '\AD:P\(')) 'pre-created folder untouched'
    $plantedFile = Join-Path $root 'planted-file'
    [System.IO.File]::WriteAllText($plantedFile, 'x')
    Assert-That (Test-ErrorMessage { New-PerfyProtectedFolder -Path $plantedFile -Sddl $protected } 'already exists') 'file at the path refused'
    $plantedLink = Join-Path $root 'planted-link'
    $linkTarget = Join-Path $root 'link-target'
    $null = New-Item -ItemType Directory -Path $linkTarget
    $null = New-Item -ItemType Junction -Path $plantedLink -Target $linkTarget
    Assert-That (Test-ErrorMessage { New-PerfyProtectedFolder -Path $plantedLink -Sddl $protected } 'already exists') 'junction at the path refused'
    Assert-That (@(Get-ChildItem -LiteralPath $linkTarget -Force).Count -eq 0) 'junction target untouched'
    # The existence check before the rename is not what refuses: a folder created after it still makes the
    # rename fail (the race the rename closes).
    $race = Join-Path $root 'race'
    $sd = New-Object System.Security.AccessControl.DirectorySecurity
    $sd.SetSecurityDescriptorSddlForm($protected)
    $temporary = Join-Path $root ('perfy-new-' + [guid]::NewGuid().ToString('N'))
    if ($PSVersionTable.PSEdition -eq 'Core') { $null = [System.IO.FileSystemAclExtensions]::CreateDirectory($sd, $temporary) } else { $null = [System.IO.Directory]::CreateDirectory($temporary, $sd) }
    $null = New-Item -ItemType Directory -Path $race
    $moved = $true
    try { [System.IO.Directory]::Move($temporary, $race) } catch { $moved = $false }
    Assert-That (-not $moved) 'a rename onto an existing folder fails'
    [System.IO.Directory]::Delete($temporary)
    $race2 = Join-Path $root 'race2'
    $hook = { $null = New-Item -ItemType Directory -Path $race2 }.GetNewClosure()
    Assert-That (Test-ErrorMessage { New-PerfyProtectedFolder -Path $race2 -Sddl $protected -TestHook $hook } 'already exists') 'a folder created after the existence check is refused'
    Assert-That ((Get-Acl -LiteralPath $race2).GetSecurityDescriptorSddlForm('Access') -cnotmatch '\AD:P\(') 'the racing folder keeps its own DACL'
    Assert-That (@(Get-ChildItem -LiteralPath $root -Force -Filter 'perfy-new-*').Count -eq 0) 'no temporary folder left behind'
    Assert-That (Test-ErrorMessage { New-PerfyProtectedFolder -Path (Join-Path $root 'no-owner') -Sddl 'D:P(A;;FA;;;SY)' } 'must name its owner') 'a descriptor without owner refused'
    $whatIf = Join-Path $root 'whatif-folder'
    $null = New-PerfyProtectedFolder -Path $whatIf -Sddl $protected -WhatIf
    Assert-That (-not (Test-Path -LiteralPath $whatIf)) 'New-PerfyProtectedFolder -WhatIf creates nothing'

    # Assert-PerfyBundle accepts exactly the listed files with their hashes, and nothing else.
    $bundle = Join-Path $root 'bundle'
    $null = New-Item -ItemType Directory -Path $bundle, (Join-Path $bundle 'payload')
    [System.IO.File]::WriteAllText((Join-Path $bundle 'step.ps1'), "Write-Output 1`r`n")
    [System.IO.File]::WriteAllText((Join-Path $bundle 'payload\data.bin'), 'payload')
    $manifest = "step: test`ncommit: 0`n"
    foreach ($name in 'step.ps1', 'payload/data.bin') {
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $bundle $name)).Hash
        $manifest += $hash + '  ' + $name + "`n"
    }
    [System.IO.File]::WriteAllText((Join-Path $bundle 'STAGE.txt'), $manifest)
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyBundle -Bundle $bundle } '')) 'intact bundle accepted'
    $extra = Join-Path $bundle 'payload\VCRUNTIME140.dll'
    [System.IO.File]::WriteAllText($extra, 'planted')
    Assert-That (Test-ErrorMessage { Assert-PerfyBundle -Bundle $bundle } 'not listed in STAGE.txt') 'unlisted file refused'
    Remove-Item -LiteralPath $extra
    [System.IO.File]::WriteAllText((Join-Path $bundle 'payload\data.bin'), 'changed')
    Assert-That (Test-ErrorMessage { Assert-PerfyBundle -Bundle $bundle } 'differs from STAGE.txt') 'changed file refused'
    Remove-Item -LiteralPath (Join-Path $bundle 'payload\data.bin')
    Assert-That (Test-ErrorMessage { Assert-PerfyBundle -Bundle $bundle } 'is missing') 'missing file refused'
    [System.IO.File]::WriteAllText((Join-Path $bundle 'payload\data.bin'), 'payload')
    $null = New-Item -ItemType Junction -Path (Join-Path $bundle 'payload\link') -Target $elsewhere
    Assert-That (Test-ErrorMessage { Assert-PerfyBundle -Bundle $bundle } 'reparse point') 'junction in the bundle refused'
    # N4-W2P-02 (BC-2711): a bundle folder the check cannot list stops it with that error, also with the session's
    # error preference (Continue), which the module's functions get when the bootstrap runs a step with the call
    # operator: a file in that folder is never taken for absent (here an unlisted one).
    $sealed = Join-Path $root 'bundle-unlisted'
    $null = New-Item -ItemType Directory -Path $sealed, (Join-Path $sealed 'payload')
    [System.IO.File]::WriteAllText((Join-Path $sealed 'step.ps1'), "Write-Output 1`r`n")
    [System.IO.File]::WriteAllText((Join-Path $sealed 'payload\planted.dll'), 'planted')
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $sealed 'step.ps1')).Hash
    [System.IO.File]::WriteAllText((Join-Path $sealed 'STAGE.txt'), "step: test`ncommit: 0`n" + $hash + "  step.ps1`n")
    $icacls = Join-Path ([System.Environment]::SystemDirectory) 'icacls.exe'
    $ownSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $null = & $icacls (Join-Path $sealed 'payload') /deny ('*' + $ownSid + ':(RD)')
    try {
        $stopped = 'passed'
        try { Assert-PerfyBundle -Bundle $sealed -ErrorAction Continue 2>$null }
        catch { $stopped = [string]$_.FullyQualifiedErrorId }
        Assert-That ($stopped -like 'DirUnauthorizedAccessError,*') ('a bundle folder the check cannot list stops it: ' + $stopped)
    }
    finally { $null = & $icacls (Join-Path $sealed 'payload') /remove:d ('*' + $ownSid) }

    # SG6D-F08: the DNS Client log step reads the log state without elevation; a log that does not exist cannot be
    # read. The state folder and its marker live under this test's folder, owned by the current user in place of
    # Administrators (the -Root and -Admin seams), so this machine's ProgramData is never read or written.
    $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $missingLog = 'perfy-test-' + [guid]::NewGuid().ToString('N')
    $state = Get-PerfyDnsLogEnabled
    Assert-That ($state -is [bool]) ('the DNS Client log state reads as a boolean: ' + $state)
    Assert-That (Test-ErrorMessage { Get-PerfyDnsLogEnabled -Log $missingLog } '') 'a log that does not exist is an error, never a state'
    Assert-That ((Get-PerfyDnsLogRecordCount) -ge 0) 'the DNS Client log event count reads'
    Assert-That (Test-ErrorMessage { Get-PerfyDnsLogRecordCount -Log $missingLog } '') 'the event count of a log that does not exist is an error, never 0'
    $dnsRoot = Join-Path $root 'dns-state'
    $null = New-Item -ItemType Directory -Path $dnsRoot
    $seam = @{ Root = $dnsRoot; Admin = $me }
    $stateFolder = Join-Path $dnsRoot 'PerfyAdmin-state'
    # The steps of that name, always as an array (a single record is not unrolled).
    function Get-DnsStep($Result, [string]$Name) { return , @($Result.steps | Where-Object { $_.name -ceq $Name }) }

    # N3-F07R-03: without a recorded state the restore leaves the log as it is and fails, with no command.
    Assert-That ($null -eq (Read-PerfyDnsLogState @seam)) 'no state folder: no recorded state'
    Assert-That ((Get-PerfyDnsLogRestorePlan -State $null) -ceq 'unknown') 'no recorded state: the restore plan is unknown'
    $r = Initialize-PerfyResult -Name 'dns-log-disable'
    Invoke-PerfyDnsLogStep -Result $r -Tmp $root @seam -WhatIf
    $s = Get-DnsStep $r 'dns-log'
    Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('no state recorded by dns-log-enable') -and $s[0].detail.Contains('left as it is')) ('without a recorded state the restore fails and changes nothing: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That (@($r.dnsLog.commands).Count -eq 0) 'without a recorded state no command is planned'

    # The enable step under -WhatIf: the plan (and the wevtutil command when the log is disabled), no folder created.
    $r = Initialize-PerfyResult -Name 'dns-log-enable'
    Invoke-PerfyDnsLogStep -Result $r -Enable -Tmp $root @seam -WhatIf
    $s = Get-DnsStep $r 'dns-log'
    $planned = if ($state) { $s[0].detail.Contains('already enabled') } else { $s[0].detail.Contains('wevtutil.exe sl Microsoft-Windows-DNS-Client/Operational /e:true /q:true') }
    Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.StartsWith('WhatIf: ') -and $planned) ('-WhatIf records the plan of the enable: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That (($r.dnsLog.enabledBefore -eq $state) -and -not $r.dnsLog.Contains('enabledAfter')) 'the state before is recorded and nothing after it under -WhatIf'
    Assert-That (-not (Test-Path -LiteralPath $stateFolder)) 'the enable under -WhatIf creates no state folder'

    # Both recorded states: written once, read back, restored as found (-WhatIf), the enable refused until removed.
    foreach ($was in $false, $true) {
        $path = Save-PerfyDnsLogState -EnabledBefore $was @seam
        $read = Read-PerfyDnsLogState @seam
        Assert-That (($null -ne $read) -and ($read.enabledBefore -eq $was) -and ($read.path -eq $path)) ('the recorded state reads back (' + $was + ')')
        $sd = Get-Acl -LiteralPath $stateFolder
        Assert-That (($sd.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -eq $me) -and ($sd.GetSecurityDescriptorSddlForm('Access') -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')'))) ('the state folder is created with its owner and protected DACL: ' + $sd.Sddl)
        $want = if ($was) { 'keep' } else { 'disable' }
        Assert-That ((Get-PerfyDnsLogRestorePlan -State $read) -ceq $want) ('a log ' + $(if ($was) { 'enabled' } else { 'disabled' }) + ' before the watch is restored by ' + $want)
        $r = Initialize-PerfyResult -Name 'dns-log-disable'
        Invoke-PerfyDnsLogStep -Result $r -Tmp $root @seam -WhatIf
        $s = Get-DnsStep $r 'dns-log'
        if ($was) {
            Assert-That (($s.Count -eq 1) -and $s[0].ok -and $s[0].detail.Contains('left enabled') -and (@($r.dnsLog.commands).Count -eq 0)) ('a log enabled before the watch is left enabled: ' + ($r.steps | ConvertTo-Json -Compress))
        }
        else {
            $commands = @($r.dnsLog.commands) -join '; '
            Assert-That (($s.Count -eq 1) -and $s[0].ok -and $commands.Contains('wevtutil.exe sl Microsoft-Windows-DNS-Client/Operational /e:false /q:true') -and $commands.Contains('wevtutil.exe cl Microsoft-Windows-DNS-Client/Operational')) ('a log disabled before the watch is disabled and cleared (N3-F07R-08): ' + ($r.steps | ConvertTo-Json -Compress))
        }
        Assert-That ($r.dnsLog.recorded -eq $was) 'the restore records the state it found in the marker'
        Assert-That (Test-Path -LiteralPath $path -PathType Leaf) 'the restore under -WhatIf keeps the marker'
        $r = Initialize-PerfyResult -Name 'dns-log-enable'
        Invoke-PerfyDnsLogStep -Result $r -Enable -Tmp $root @seam -WhatIf
        $s = Get-DnsStep $r 'dns-log'
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('run dns-log-disable first')) ('an enable is refused while an earlier state is recorded: ' + ($r.steps | ConvertTo-Json -Compress))
        Assert-That (Test-ErrorMessage { Save-PerfyDnsLogState -EnabledBefore (-not $was) @seam } 'exists') 'a recorded state is never written over'
        Assert-That ((Read-PerfyDnsLogState @seam).enabledBefore -eq $was) 'the first recorded state is kept'
        Remove-PerfyDnsLogState @seam
        Assert-That ($null -eq (Read-PerfyDnsLogState @seam)) 'the recorded state is removed'
        Assert-That (Test-Path -LiteralPath $stateFolder -PathType Container) 'the state folder stays'
    }

    # A marker that fails its checks is refused: the restore leaves the log as it is and names the reason.
    $markerPath = Join-Path $stateFolder 'dns-log.json'
    foreach ($case in @(
            @('{"kind":"other","version":1,"log":"Microsoft-Windows-DNS-Client/Operational","enabledBefore":false,"createdUtc":"x"}', 'not a DNS log state'),
            @('{"kind":"perfy-dns-log-state","version":1,"log":"Microsoft-Windows-DNS-Client/Operational","enabledBefore":"false","createdUtc":"x"}', 'no boolean state'),
            @('{"kind":"perfy-dns-log-state","version":1,"log":"Application","enabledBefore":false,"createdUtc":"x"}', 'names another log'),
            @('not json', 'not valid JSON'))) {
        [System.IO.File]::WriteAllText($markerPath, $case[0])
        Assert-That (Test-ErrorMessage { Read-PerfyDnsLogState @seam } $case[1]) ('a malformed marker is refused: ' + $case[1])
        $r = Initialize-PerfyResult -Name 'dns-log-disable'
        Invoke-PerfyDnsLogStep -Result $r -Tmp $root @seam -WhatIf
        $s = Get-DnsStep $r 'dns-log'
        Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains($case[1]) -and $s[0].detail.Contains('left as it is')) ('the restore with a malformed marker changes nothing: ' + ($r.steps | ConvertTo-Json -Compress))
    }
    [System.IO.File]::Delete($markerPath)

    # N3-F07R-03: a state folder that a standard user could create in ProgramData is refused and left untouched, with
    # any marker in it: owned by another SID, an inherited DACL, a junction.
    $planted = Join-Path $root 'dns-planted'
    $null = New-Item -ItemType Directory -Path (Join-Path $planted 'PerfyAdmin-state')
    $plantedMarker = Join-Path $planted 'PerfyAdmin-state\dns-log.json'
    [System.IO.File]::WriteAllText($plantedMarker, '{"kind":"perfy-dns-log-state","version":1,"log":"Microsoft-Windows-DNS-Client/Operational","enabledBefore":true,"createdUtc":"x"}')
    Assert-That (Test-ErrorMessage { Read-PerfyDnsLogState -Root $planted } 'is owned by') 'a state folder owned by a user is refused'
    Assert-That (Test-ErrorMessage { Read-PerfyDnsLogState -Root $planted -Admin $me } 'DACL differs') 'a state folder with another DACL is refused'
    Assert-That (Test-ErrorMessage { Save-PerfyDnsLogState -EnabledBefore $false -Root $planted -Admin $me } 'DACL differs') 'no state is recorded in a planted folder'
    $r = Initialize-PerfyResult -Name 'dns-log-disable'
    Invoke-PerfyDnsLogStep -Result $r -Tmp $root -Root $planted -Admin $me -WhatIf
    $s = Get-DnsStep $r 'dns-log'
    Assert-That (($s.Count -eq 1) -and (-not $s[0].ok) -and $s[0].detail.Contains('DACL differs') -and $s[0].detail.Contains('left as it is')) ('the restore refuses a planted state folder: ' + ($r.steps | ConvertTo-Json -Compress))
    Assert-That (Test-ErrorMessage { Invoke-PerfyDnsLogStep -Result (Initialize-PerfyResult -Name 'dns-log-enable') -Enable -Tmp $root -Root $planted -Admin $me -WhatIf } 'DACL differs') 'the enable stops at a planted state folder'
    Assert-That (Test-Path -LiteralPath $plantedMarker -PathType Leaf) 'the planted folder and its file are left untouched'
    $linked = Join-Path $root 'dns-linked'
    $null = New-Item -ItemType Directory -Path $linked
    $null = New-Item -ItemType Junction -Path (Join-Path $linked 'PerfyAdmin-state') -Target $stateFolder
    Assert-That (Test-ErrorMessage { Read-PerfyDnsLogState -Root $linked -Admin $me } 'reparse point') 'a state folder that is a junction is refused'
    [System.IO.Directory]::Delete((Join-Path $linked 'PerfyAdmin-state'))

    # The marker helpers shared by the steps that restore a recorded state (N3-F07R-03). A name is one file of the state
    # folder, never a path; each error names the marker by its label; a marker that is a folder, too large, of another
    # kind or version, or without a field is refused.
    foreach ($bad in @('..\x.json', 'a\b.json', 'x.txt', '.json', 'x y.json')) {
        Assert-That (Test-ErrorMessage { Save-PerfyAdminStateMarker -Name $bad -State @{ kind = 'k'; version = 1 } -Label 'test state' -Action 'x' @seam -WhatIf } 'Name') ('a marker name that is not a file name is refused: ' + $bad)
        Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker -Name $bad -Kind 'k' -Label 'test state' @seam } 'Name') ('a marker name that is not a file name is refused on read: ' + $bad)
    }
    $kindSeam = @{ Name = 'test-marker.json'; Kind = 'perfy-test-state'; Label = 'test state' }
    Assert-That ($null -eq (Read-PerfyAdminStateMarker @kindSeam @seam)) 'no marker of that name: nothing recorded'
    $written = Save-PerfyAdminStateMarker -Name 'test-marker.json' -State ([ordered]@{ kind = 'perfy-test-state'; version = 1; value = 7 }) -Label 'test state' -Action 'record a test state' @seam
    $marker = Read-PerfyAdminStateMarker @kindSeam @seam
    Assert-That (($null -ne $marker) -and ($marker.path -eq $written) -and ((Get-PerfyAdminStateField -Marker $marker -Name 'value') -eq 7)) 'a marker reads back with its fields'
    Assert-That (Test-ErrorMessage { Get-PerfyAdminStateField -Marker $marker -Name 'absent' } 'the test state has no absent') 'a missing field names the marker'
    Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker -Name 'test-marker.json' -Kind 'other-kind' -Label 'test state' @seam } 'the file is not a test state') 'a marker of another kind is refused, naming its label'
    [System.IO.File]::WriteAllText($written, '{"kind":"perfy-test-state","version":2}')
    Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker @kindSeam @seam } 'unsupported test state version') 'a marker of another version is refused'
    [System.IO.File]::WriteAllText($written, ('{"kind":"perfy-test-state","version":1,"pad":"' + ('x' * 70000) + '"}'))
    Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker @kindSeam @seam } 'larger than 64 KiB') 'a marker larger than 64 KiB is refused'
    [System.IO.File]::WriteAllText($written, '[1,2]')
    Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker @kindSeam @seam } 'the test state is not an object') 'a marker that is not a JSON object is refused'
    [System.IO.File]::Delete($written)
    $null = New-Item -ItemType Directory -Path $written
    Assert-That (Test-ErrorMessage { Read-PerfyAdminStateMarker @kindSeam @seam } 'the test state is not a regular file') 'a folder at the marker name is refused'
    Assert-That (Test-ErrorMessage { Save-PerfyAdminStateMarker -Name 'test-marker.json' -State @{ kind = 'perfy-test-state'; version = 1 } -Label 'test state' -Action 'x' @seam } '') 'a folder at the marker name is never replaced'
    [System.IO.Directory]::Delete($written)
}
finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'PerfyAdmin tests passed'
exit 0
