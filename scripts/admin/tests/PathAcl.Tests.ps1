# Non-elevated behaviour tests for the PATH ACL fix in PerfyAdmin.psm1 (M0b.4). Run by `cargo xtask check` in
# Windows PowerShell 5.1 and PowerShell 7. Each scenario builds its own folder tree under the temporary folder,
# owned by the current user, whose root grants Authenticated Users Modify by inheritance (like the C:\ root
# does for C:\Tools), and passes it as -TestRoot. Nothing outside these trees is written; the real target
# is never touched.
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
# True when the block throws an error whose message contains the expected text.
function Test-ErrorMessage([scriptblock]$Block, [string]$Expected) {
    try { $null = & $Block; return $false } catch { return $_.Exception.Message.Contains($Expected) }
}

$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$au = 'S-1-5-11'
$bu = 'S-1-5-32-545'
$wd = 'S-1-1-0'
$iu = 'S-1-5-4'
$bg = 'S-1-5-32-546'
$readExecute = [int64]0x1200a9

function Get-Sddl([string]$Path) {
    return (Get-Acl -LiteralPath $Path).GetSecurityDescriptorSddlForm('Access')
}
# Writes a DACL with Set-Acl, independently of the module under test.
function Write-TestDacl([string]$Path, [string]$Sddl) {
    $acl = Get-Acl -LiteralPath $Path
    $acl.SetSecurityDescriptorSddlForm($Sddl, 'Access')
    Set-Acl -LiteralPath $Path -AclObject $acl
}
# Path -> DACL of the folder and of every item under it, in a fixed order.
function Get-TreeState([string]$Folder) {
    $state = [ordered]@{}
    $state[$Folder] = Get-Sddl $Folder
    foreach ($item in @(Get-ChildItem -LiteralPath $Folder -Recurse -Force | Sort-Object -Property FullName)) {
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { continue }
        $state[$item.FullName] = Get-Sddl $item.FullName
    }
    return $state
}
function Test-SameState($Expected, $Actual) {
    if ($Expected.Count -ne $Actual.Count) { return $false }
    foreach ($key in $Expected.Keys) {
        if (-not $Actual.Contains($key)) { return $false }
        if ($Expected[$key] -cne $Actual[$key]) { return $false }
    }
    return $true
}
# The allow ACEs of a principal: @{ mask; inherited } records.
function Get-Allow([string]$Path, [string]$Sid) {
    return @(Get-PerfyDaclAce -Sddl (Get-Sddl $Path) | Where-Object { ($_.type -eq 'allow') -and ($_.sid -eq $Sid) -and -not $_.inheritOnly })
}
function Test-NoWrite([string]$Path, [string]$Sid) {
    foreach ($ace in @(Get-PerfyDaclAce -Sddl (Get-Sddl $Path))) {
        if (($ace.type -eq 'allow') -and ($ace.sid -eq $Sid) -and (($ace.mask -band [int64]0x520D0156) -ne 0)) { return $false }
    }
    return $true
}
# A tree like the real one: <root>\sdk\ver\Bin with files, a subfolder and a sibling folder. The root grants
# Authenticated Users Modify to everything below it by inheritance, like the C:\ root.
function Build-TestTree {
    $root = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-pathacl-test-' + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $root
    Write-TestDacl $root ('D:P(A;OICI;FA;;;' + $me + ')(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;AU)(A;OICI;0x1200a9;;;BU)')
    $t = [ordered]@{ root = $root }
    $t.sdk = Join-Path $root 'sdk'
    $t.ver = Join-Path $t.sdk 'ver'
    $t.bin = Join-Path $t.ver 'Bin'
    $t.sub = Join-Path $t.bin 'sub'
    $t.lib = Join-Path $t.ver 'Lib'
    $null = New-Item -ItemType Directory -Path $t.sdk, $t.ver, $t.bin, $t.sub, $t.lib, (Join-Path $root 'results')
    $t.results = Join-Path $root 'results'
    $t.a = Join-Path $t.bin 'a.dll'
    $t.b = Join-Path $t.sub 'b.dll'
    $t.c = Join-Path $t.bin 'c.dll'
    $t.l = Join-Path $t.lib 'l.lib'
    foreach ($file in $t.a, $t.b, $t.c, $t.l) { [System.IO.File]::WriteAllText($file, 'x') }
    return $t
}

$trees = New-Object System.Collections.ArrayList
try {
    # --- Pure DACL rewriting -------------------------------------------------------------------------------
    $inherited = 'D:AI(A;OICIID;FA;;;BA)(A;OICIID;FA;;;SY)(A;OICIID;0x1200a9;;;BU)(A;ID;0x1301bf;;;AU)(A;OICIIOID;SDGXGWGR;;;AU)'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl $inherited -Protect) -ceq 'D:PAI(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;BU)(A;;0x1200a9;;;AU)(A;OICIIO;GXGR;;;AU)') 'protect copies the inherited ACEs minus the write rights'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl $inherited) -ceq $inherited) 'inherited ACEs unchanged without -Protect'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:(A;;0x1301bf;;;AU)') -ceq 'D:(A;;0x1200a9;;;AU)') 'Authenticated Users Modify becomes read and execute'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:(A;;FA;;;BU)') -ceq 'D:(A;;0x1200a9;;;BU)') 'Users full control becomes read and execute'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:(A;OICI;GA;;;WD)') -ceq 'D:(A;OICI;GXGR;;;WD)') 'Everyone generic all becomes generic read and execute'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:(A;;0x100116;;;IU)') -ceq 'D:') 'Interactive write-only ACE removed'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:(A;;0xd0040;;;AU)') -ceq 'D:') 'delete child, delete, change permissions and take ownership removed'
    $others = 'D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1301bf;;;BG)(A;;FA;;;' + $me + ')(D;;FA;;;AN)'
    Assert-That ((ConvertTo-PerfyNoUserWriteSddl -Sddl $others -Protect) -ceq ('D:P' + $others.Substring(2))) 'other principals and deny ACEs untouched'
    Assert-That (Test-ErrorMessage { ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:NO_ACCESS_CONTROL' } 'null DACL') 'null DACL refused'
    Assert-That (Test-ErrorMessage { ConvertTo-PerfyNoUserWriteSddl -Sddl 'D:AI(A;;FA;;;BA)(D;ID;FA;;;AN)' -Protect } 'inherited deny ACE') 'inherited deny after explicit allow refused'
    Assert-That ((Compare-PerfyDacl -Expected 'D:AI(A;ID;FA;;;BA)(A;ID;FA;;;SY)' -Actual 'D:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)') -eq 'equivalent') 'allow ACEs in another order are equivalent'
    Assert-That ((Compare-PerfyDacl -Expected 'D:AI(A;ID;FA;;;BA)' -Actual 'D:PAI(A;;FA;;;BA)') -eq 'different') 'protection change is different'

    # --- Target validation -----------------------------------------------------------------------------------
    Assert-That (Test-ErrorMessage { Assert-PerfyPathAclCandidate -Path 'C:\Tools\Bin' -MachinePath @('C:\Windows') -ProfileRoot @() } 'not on the machine PATH') 'folder not on the machine PATH refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyPathAclCandidate -Path 'C:\Users\someone\Bin' -MachinePath @('C:\Users\someone\Bin\') -ProfileRoot @('C:\Users') } 'under a user profile') 'folder under a profile refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyPathAclCandidate -Path 'C:\Tools\..\Bin' -MachinePath @('C:\Bin') -ProfileRoot @() } 'not a normalized full path') 'non-normalized path refused'
    Assert-That (Test-ErrorMessage { Assert-PerfyPathAclCandidate -Path 'C:\PROGRA~1\Bin' -MachinePath @('C:\PROGRA~1\Bin') -ProfileRoot @() } 'plain characters') 'short-name path refused'
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyPathAclCandidate -Path 'C:\Tools\Bin' -MachinePath @('C:\Windows', ' c:\tools\bin\ ') -ProfileRoot @('C:\Users') } '')) 'PATH entry outside profiles accepted'
    Assert-That (Test-ErrorMessage { Get-PerfyPathAclChain -Target 'C:\Windows\System32' } 'not on the allow-list') 'target outside the allow-list refused'

    # --- Reparse points ----------------------------------------------------------------------------------------
    $t = Build-TestTree
    $null = $trees.Add($t.root)
    $elsewhere = Join-Path $t.root 'elsewhere'
    $null = New-Item -ItemType Directory -Path $elsewhere
    Assert-That (Test-ErrorMessage { Get-PerfyPathAclChain -Target $elsewhere -TestRoot $t.bin } 'not a normalized path under the test root') 'target outside the test root refused'
    $null = New-Item -ItemType Junction -Path (Join-Path $t.root 'jsdk') -Target $t.sdk
    Assert-That (Test-ErrorMessage { Get-PerfyPathAclChain -Target (Join-Path $t.root 'jsdk\ver\Bin') -TestRoot $t.root } 'reparse point in the target chain') 'junction above the target refused'
    $null = New-Item -ItemType Junction -Path (Join-Path $t.ver 'JBin') -Target $elsewhere
    Assert-That (Test-ErrorMessage { Get-PerfyPathAclChain -Target (Join-Path $t.ver 'JBin') -TestRoot $t.root } 'reparse point in the target chain') 'junction as the target refused'
    $link = Join-Path $t.sub 'link'
    $null = New-Item -ItemType Junction -Path $link -Target $elsewhere
    $before = Get-TreeState $t.root
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root } 'reparse point in the target tree') 'junction inside the target tree refused'
    Assert-That (Test-SameState $before (Get-TreeState $t.root)) 'nothing changed when a junction is in the tree'
    Assert-That (Test-ErrorMessage { Set-PerfyItemDacl -Path $link -Sddl 'D:(A;;FA;;;BA)' } 'reparse point') 'DACL write through a junction refused'
    Remove-Item -LiteralPath $link

    # --- Chain hold and identity (SG1-F02) -----------------------------------------------------------------
    $t = Build-TestTree
    $null = $trees.Add($t.root)
    $id = Get-PerfyFileId -Path $t.sdk
    Assert-That ($id -cmatch '\A0x[0-9a-f]{32}\z') ('file ID format: ' + $id)
    Assert-That ($id -ceq (Get-PerfyFileId -Path $t.sdk)) 'the file ID of a folder is stable'
    Assert-That ($id -cne (Get-PerfyFileId -Path $t.ver)) 'two folders have different file IDs'
    $identity = Get-PerfyChainIdentity -Chain @($t.sdk, $t.ver, $t.bin)
    Assert-That (-not (Test-ErrorMessage { Assert-PerfyChainIdentity -Identity $identity -When 'now' } '')) 'an unchanged chain passes'
    # Without the hold, the top folder can be swapped for another one at the same path: the identity check sees it.
    [System.IO.Directory]::Move($t.sdk, (Join-Path $t.root 'sdk-old'))
    $null = New-Item -ItemType Directory -Path $t.bin
    Assert-That (Test-ErrorMessage { Assert-PerfyChainIdentity -Identity $identity -When 'now' } ('the folder at ' + $t.sdk + ' was replaced now')) 'a swapped chain folder is detected'
    Remove-Item -LiteralPath $t.sdk -Recurse -Force
    $null = New-Item -ItemType Junction -Path $t.sdk -Target (Join-Path $t.root 'sdk-old')
    Assert-That (Test-ErrorMessage { Assert-PerfyChainIdentity -Identity $identity -When 'now' } 'reparse point in the target chain') 'a junction in place of a chain folder is detected'
    [System.IO.Directory]::Delete($t.sdk)
    [System.IO.Directory]::Move((Join-Path $t.root 'sdk-old'), $t.sdk)
    # The hold refuses a target with no file to hold, and holds the file of the shallowest folder first.
    $empty = Join-Path $t.root 'empty'
    $null = New-Item -ItemType Directory -Path (Join-Path $empty 'sub')
    Assert-That (Test-ErrorMessage { Open-PerfyPathHold -Target $empty } 'no regular file below the target') 'a target without a file is refused'
    $held = Open-PerfyPathHold -Target $t.bin
    try {
        Assert-That ($held.Name -ceq $t.a) ('held file: ' + $held.Name)
        $refused = $true
        try { [System.IO.Directory]::Move($t.sdk, $t.sdk + '-x') ; $refused = $false } catch { $refused = $true }
        Assert-That $refused 'the top folder cannot be renamed while the hold is open'
        $writer = $true
        try { $w = [System.IO.File]::Open($t.a, 'Open', 'Write', 'ReadWrite'); $w.Dispose(); $writer = $false } catch { $writer = $true }
        Assert-That $writer 'the held file cannot be opened for writing'
    }
    finally { $held.Dispose() }

    # --- Fix -------------------------------------------------------------------------------------------------
    $t = Build-TestTree
    $null = $trees.Add($t.root)
    # Explicit ACEs on a chain folder: write for Users, Everyone and Interactive (inheritable for Users and
    # Interactive) and for Guests (not a principal the fix handles). Below the target only an explicit Guests
    # ACE on a file: tree items may change through inheritance only (SG1A-F01).
    Write-TestDacl $t.ver ('D:AI(A;OICI;0x100116;;;BU)(A;;0x1301bf;;;WD)(A;OICI;FA;;;IU)(A;;0x1301bf;;;' + $bg + ')')
    Write-TestDacl $t.c ('D:AI(A;;0x1301bf;;;' + $bg + ')')
    $original = Get-TreeState $t.sdk

    $plan = Get-PerfyPathAclPlan -Target $t.bin -TestRoot $t.root
    # M0b.5b batch precondition: before the fix, the fix does not hold.
    Assert-That (Test-ErrorMessage { Assert-PerfyPathAclHeld -Target $t.bin -TestRoot $t.root } 'no longer holds') 'a writable chain is reported before the fix'
    $actions = ($plan.items | ForEach-Object { $_.path.Substring($t.root.Length + 1) + '=' + $_.action }) -join ' '
    Assert-That ($actions -ceq 'sdk=protect sdk\ver=rewrite sdk\ver\Bin=inherit sdk\ver\Bin\a.dll=inherit sdk\ver\Bin\c.dll=inherit sdk\ver\Bin\sub=inherit sdk\ver\Bin\sub\b.dll=inherit') ('plan actions: ' + $actions)

    # -WhatIf writes no DACL and no backup.
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root -WhatIf
    Assert-That (Test-SameState $original (Get-TreeState $t.sdk)) '-WhatIf changes no DACL'
    Assert-That (@(Get-ChildItem -LiteralPath $t.results -Force).Count -eq 0) '-WhatIf writes no backup'
    Assert-That (@($result.steps | Where-Object { $_.name -eq 'whatif' }).Count -eq 1) '-WhatIf recorded'
    Assert-That (@($result.pathAcl.planned).Count -eq 2) '-WhatIf records the planned changes'
    Assert-That ($result.pathAcl.inheriting -eq 5) '-WhatIf counts the items fixed through inheritance'

    # The backup is written before any change: without a backup folder nothing changes.
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder (Join-Path $t.root 'missing') -Target $t.bin -TestRoot $t.root } 'backup folder does not exist') 'missing backup folder refused'
    Assert-That (Test-SameState $original (Get-TreeState $t.sdk)) 'nothing changed without a backup'

    # Regression (SG1-F02): while the fix writes, a file below the target is held, so no folder of the chain
    # can be renamed. The test hook tries to rename every chain folder just before each DACL write.
    $renames = New-Object System.Collections.ArrayList
    $hooked = New-Object System.Collections.ArrayList
    $hook = {
        param($item)
        $null = $hooked.Add($item.path)
        foreach ($folder in $t.sdk, $t.ver, $t.bin) {
            try { [System.IO.Directory]::Move($folder, $folder + '-swapped'); $null = $renames.Add('moved ' + $folder) }
            catch { $null = $renames.Add('refused') }
        }
    }.GetNewClosure()
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root -TestHook $hook
    $held = $true
    try { Assert-PerfyPathAclHeld -Target $t.bin -TestRoot $t.root } catch { $held = $false; $null = $failures.Add('after the fix: ' + $_.Exception.Message) }
    Assert-That $held 'the M0b.5b precondition accepts a fixed chain'
    Assert-That (($hooked -join '|') -ceq (@($t.sdk, $t.ver) -join '|')) ('the hook ran before each DACL write: ' + ($hooked -join '|'))
    Assert-That ($renames.Count -eq 6) ('the hook ran before each of the two DACL writes: ' + $renames.Count)
    Assert-That (@($renames | Where-Object { $_ -ne 'refused' }).Count -eq 0) ('a chain folder was renamed during the fix: ' + ($renames -join ', '))
    Assert-That (([string]$result.pathAcl.hold).StartsWith($t.bin + [System.IO.Path]::DirectorySeparatorChar)) 'the held file is below the target'
    Assert-That (@($result.pathAcl.identity.folders).Count -eq 3) 'the identity of the three chain folders is recorded'
    [System.IO.Directory]::Move($t.sdk, $t.sdk + '-moved')
    [System.IO.Directory]::Move($t.sdk + '-moved', $t.sdk)
    $names = @($result.steps | ForEach-Object { $_.name })
    $ok = @{}
    foreach ($step in $result.steps) { $ok[$step.name] = $step.ok }
    Assert-That (($names -join ',') -ceq 'chain-held,target-validated,plan-trusted,backup-written,acl-changed,no-non-admin-write,no-other-writer,owners-trusted') ('fix steps: ' + ($names -join ','))
    Assert-That ($ok['plan-trusted'] -and $ok['no-non-admin-write'] -and $ok['owners-trusted']) 'fix verified'
    $otherStep = @($result.steps | Where-Object { $_.name -eq 'no-other-writer' })[0]
    Assert-That ((-not $otherStep.ok) -and $otherStep.detail.Contains($bg)) 'write of another principal reported'
    Assert-That (@($result.pathAcl.changes).Count -eq 2) 'two DACLs written, both of chain folders'

    $backups = @(Get-ChildItem -LiteralPath $t.results -Filter '*.backup.json' -Force)
    Assert-That ($backups.Count -eq 1) 'one backup written'
    $backup = ConvertFrom-Json -InputObject ([System.IO.File]::ReadAllText($backups[0].FullName))
    $backedUp = @($backup.items | ForEach-Object { $_.path })
    Assert-That (($backedUp -join '|') -ceq (@($t.sdk, $t.ver) -join '|')) 'backup lists the changed items'
    Assert-That (@($backup.items | Where-Object { $_.sddl -cne $original[$_.path] }).Count -eq 0) 'backup holds the DACLs from before the change'

    foreach ($path in @($t.sdk, $t.ver, $t.bin, $t.a, $t.c, $t.sub, $t.b)) {
        foreach ($sid in $au, $bu, $wd, $iu) {
            Assert-That (Test-NoWrite $path $sid) ('no write for ' + $sid + ' on ' + $path)
        }
    }
    foreach ($path in @($t.sdk, $t.ver, $t.bin, $t.a, $t.b)) {
        Assert-That (@(Get-Allow $path $au | Where-Object { $_.mask -eq $readExecute }).Count -eq 1) ('Authenticated Users keep read and execute on ' + $path)
    }
    Assert-That (@(Get-Allow $t.ver $wd | Where-Object { ($_.mask -eq $readExecute) -and -not $_.inherited }).Count -eq 1) 'Everyone keeps read and execute on the chain folder'
    Assert-That (@(Get-Allow $t.ver $iu | Where-Object { ($_.mask -eq $readExecute) -and -not $_.inherited }).Count -eq 1) 'Interactive keeps read and execute on the chain folder'
    Assert-That (@(Get-Allow $t.ver $bu | Where-Object { -not $_.inherited }).Count -eq 0) 'write-only ACE of Users removed'
    Assert-That (@(Get-Allow $t.ver $bu | Where-Object { ($_.mask -eq $readExecute) -and $_.inherited }).Count -eq 1) 'Users keep their inherited read and execute'
    Assert-That (@(Get-Allow $t.b $iu | Where-Object { ($_.mask -eq $readExecute) -and $_.inherited }).Count -eq 1) 'Interactive read and execute inherited from the rewritten chain folder'
    Assert-That (@(Get-Allow $t.ver $bg | Where-Object { ($_.mask -eq [int64]0x1301bf) -and -not $_.inherited }).Count -eq 1) 'Guests ACE untouched on the chain folder'
    Assert-That (@(Get-Allow $t.c $bg | Where-Object { ($_.mask -eq [int64]0x1301bf) -and -not $_.inherited }).Count -eq 1) 'Guests ACE untouched on the tree file'
    foreach ($path in @($t.sdk, $t.bin, $t.c, $t.l)) {
        Assert-That (@(Get-Allow $path $me | Where-Object { $_.mask -eq [int64]0x1f01ff }).Count -eq 1) ('owner full control kept on ' + $path)
        Assert-That (@(Get-Allow $path 'S-1-5-18' | Where-Object { $_.mask -eq [int64]0x1f01ff }).Count -eq 1) ('LocalSystem full control kept on ' + $path)
    }
    Assert-That ((Get-Sddl $t.bin) -cmatch '\AD:AI\(') 'folders below the top keep inheriting'
    Assert-That ((Get-Acl -LiteralPath $t.sdk).GetOwner([System.Security.Principal.SecurityIdentifier]).Value -eq $me) 'owner unchanged'
    $fixed = Get-TreeState $t.sdk

    # A second run finds nothing to change and writes no backup.
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root
    Assert-That (@($result.steps | Where-Object { $_.name -eq 'nothing-to-change' }).Count -eq 1) 'second run changes nothing'
    Assert-That (@(Get-ChildItem -LiteralPath $t.results -Filter '*.backup.json' -Force).Count -eq 1) 'second run writes no backup'
    Assert-That (Test-SameState $fixed (Get-TreeState $t.sdk)) 'second run leaves the DACLs as they are'

    # --- Backup validation -------------------------------------------------------------------------------------
    $bad = Join-Path $t.root 'bad.backup.json'
    $template = [System.IO.File]::ReadAllText($backups[0].FullName)
    $cases = @(
        @('{"kind": "other", "version": 1}', 'not a path ACL backup'),
        @('not json', 'not valid JSON'),
        @($template.Replace('"items"', '"entries"'), 'has no items'),
        @($template.Replace((ConvertTo-Json $t.ver), (ConvertTo-Json 'C:\Windows\System32')), 'outside the target chain'),
        @($template.Replace((ConvertTo-Json $t.ver), (ConvertTo-Json ($t.bin + '\..\..\Lib\l.lib'))), 'outside the target chain'),
        @($template.Replace((ConvertTo-Json $t.ver), (ConvertTo-Json $t.c)), 'below the target, only chain folders are restored'),
        @($template.Replace((ConvertTo-Json $t.ver), (ConvertTo-Json $t.sdk)), 'listed twice'),
        @($template.Replace('"D:', '"O:BAD:'), 'malformed DACL')
    )
    foreach ($case in $cases) {
        [System.IO.File]::WriteAllText($bad, $case[0])
        Assert-That (Test-ErrorMessage { Read-PerfyPathAclBackup -Path $bad -TestRoot $t.root } $case[1]) ('backup refused: ' + $case[1])
    }

    # --- Restore -----------------------------------------------------------------------------------------------
    Remove-Item -LiteralPath $bad
    $fixed = Get-TreeState $t.sdk
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backups[0].FullName -TestRoot $t.root -WhatIf
    Assert-That (Test-SameState $fixed (Get-TreeState $t.sdk)) 'restore -WhatIf changes no DACL'
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backups[0].FullName -TestRoot $t.root
    Assert-That (@($result.steps | Where-Object { ($_.name -eq 'restored') -and $_.ok }).Count -eq 1) 'restore step succeeded'
    Assert-That (@($result.pathAcl.restored | Where-Object { $_.status -ne 'exact' }).Count -eq 0) 'restore reports exact DACLs'
    Assert-That (Test-SameState $original (Get-TreeState $t.sdk)) 'restore brings back every DACL exactly'

    # While the chain is user-writable a restore is refused.
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backups[0].FullName -TestRoot $t.root } 'user-writable') 'restore refused while the chain is user-writable'
    Assert-That (Test-SameState $original (Get-TreeState $t.sdk)) 'refused restore changes nothing'

    # --- Refusals before any write (SG1A-F01) ---------------------------------------------------------------
    $trusted = @('S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
    $t = Build-TestTree
    $null = $trees.Add($t.root)
    # Pure: an item of the tree owned by another account is reported, and only that item.
    $plan = Get-PerfyPathAclPlan -Target $t.bin -TestRoot $t.root
    @($plan.items | Where-Object { $_.path -ceq $t.sub })[0].owner = 'S-1-5-21-1-2-3-1001'
    $problems = @(Get-PerfyPathAclRefusal -Plan $plan -TrustedOwner ($trusted + @($me)))
    Assert-That (($problems.Count -eq 1) -and $problems[0].Contains('owner S-1-5-21-1-2-3-1001 is not trusted: ' + $t.sub)) ('a user-owned tree item is refused: ' + ($problems -join '; '))
    Assert-That (@(Get-PerfyPathAclRefusal -Plan (Get-PerfyPathAclPlan -Target $t.bin -TestRoot $t.root) -TrustedOwner ($trusted + @($me))).Count -eq 0) 'a plan with trusted owners and inheritance-only tree changes is accepted'
    Assert-That (Test-ErrorMessage { Get-PerfyPathAclTrustedOwner -TestTrustedOwner $trusted } 'needs TestRoot') 'TestTrustedOwner needs TestRoot'

    # A planted subfolder with an explicit Authenticated Users write ACE and an ACE for another SID: the fix
    # stops before the backup and writes nothing.
    Write-TestDacl $t.sub ('D:AI(A;OICI;FA;;;AU)(A;OICI;FA;;;' + $bg + ')')
    $before = Get-TreeState $t.root
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root } 'no DACL was written') 'a tree item that needs a rewrite stops the fix'
    $names = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That ($names -ceq 'chain-held,target-validated,plan-trusted') ('the fix stops at the plan check: ' + $names)
    $check = @($result.steps | Where-Object { $_.name -eq 'plan-trusted' })[0]
    Assert-That ((-not $check.ok) -and $check.detail.Contains('own DACL written (rewrite): ' + $t.sub)) ('the subfolder is named: ' + $check.detail)
    Assert-That (@(Get-ChildItem -LiteralPath $t.results -Force).Count -eq 0) 'no backup when the fix is refused'
    Assert-That (Test-SameState $before (Get-TreeState $t.root)) 'no DACL changed when the fix is refused'
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root -WhatIf } 'no DACL was written') '-WhatIf reports the refusal'
    Write-TestDacl $t.sub 'D:AI'

    # Owners outside LocalSystem, Administrators and TrustedInstaller stop the fix (here every test item, owned
    # by the current user, once the user is not counted as trusted).
    $before = Get-TreeState $t.root
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root -TestTrustedOwner $trusted } ('owner ' + $me + ' is not trusted: ' + $t.sdk)) 'an untrusted owner stops the fix'
    Assert-That (@(Get-ChildItem -LiteralPath $t.results -Force).Count -eq 0) 'no backup when an owner is untrusted'
    Assert-That (Test-SameState $before (Get-TreeState $t.root)) 'no DACL changed when an owner is untrusted'

    # The same checks guard the restore.
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root
    $backup = @(Get-ChildItem -LiteralPath $t.results -Filter '*.backup.json' -Force)[0].FullName
    $before = Get-TreeState $t.root
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backup -TestRoot $t.root -TestTrustedOwner $trusted } 'the restore is refused, no DACL was written') 'an untrusted owner stops the restore'
    Write-TestDacl $t.b ('D:AI(A;;FA;;;AU)')
    $before = Get-TreeState $t.root
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyPathAclRestoreStep -Result $result -BackupPath $backup -TestRoot $t.root } ('own DACL written (rewrite): ' + $t.b)) 'a tree item that needs a rewrite stops the restore'
    Assert-That (Test-SameState $before (Get-TreeState $t.root)) 'no DACL changed when the restore is refused'

    # Junction swap below the target (SG1A-F01 attack): before each write, a tree folder that is not an
    # ancestor of the held file is renamed and replaced by a junction to a folder outside the tree. The fix
    # writes only chain DACLs, so no write reaches the junction target, also through inheritance.
    $t = Build-TestTree
    $null = $trees.Add($t.root)
    $outside = Join-Path $t.root 'outside'
    $null = New-Item -ItemType Directory -Path (Join-Path $outside 'inner')
    [System.IO.File]::WriteAllText((Join-Path $outside 'victim.dll'), 'x')
    $outsideBefore = Get-TreeState $outside
    $swaps = New-Object System.Collections.ArrayList
    $swapHook = {
        param($item)
        if (-not (Test-Path -LiteralPath ($t.sub + '-old'))) {
            try {
                [System.IO.Directory]::Move($t.sub, $t.sub + '-old')
                $null = New-Item -ItemType Junction -Path $t.sub -Target $outside
                $null = $swaps.Add('swapped before ' + $item.path)
            }
            catch { $null = $swaps.Add('refused: ' + $_.Exception.Message) }
        }
    }.GetNewClosure()
    $result = Initialize-PerfyResult -Name 'test'
    $swapError = ''
    try { Invoke-PerfyPathAclFixStep -Result $result -ResultFolder $t.results -Target $t.bin -TestRoot $t.root -TestHook $swapHook }
    catch { $swapError = $_.Exception.Message }
    Assert-That (($swaps.Count -eq 1) -and $swaps[0].StartsWith('swapped')) ('the tree folder was swapped for a junction: ' + ($swaps -join '; '))
    Assert-That ($swapError.Contains('reparse point in the target tree')) ('the read-back reports the junction: ' + $swapError)
    Assert-That (Test-SameState $outsideBefore (Get-TreeState $outside)) 'no DACL write reached the junction target'
    Assert-That (@($result.pathAcl.changes | Where-Object { $_.path -cne $t.sdk }).Count -eq 0) 'only the chain top was written'
    [System.IO.Directory]::Delete($t.sub)
}
finally {
    foreach ($root in $trees) { Remove-Item -LiteralPath $root -Recurse -Force }
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'PathAcl tests passed'
exit 0
