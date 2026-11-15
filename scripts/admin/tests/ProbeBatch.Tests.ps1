# Non-elevated behaviour tests for the M0b.5 probe-batch functions of PerfyAdmin.psm1 (SG1-F01). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Folders are created under a private temporary
# folder (with the current user as owner where Administrators would own them when elevated); services, group
# memberships and scheduled tasks are only built, read or run with -WhatIf: nothing is registered.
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
function Get-Sddl([string]$Path) { return (Get-Acl -LiteralPath $Path).GetSecurityDescriptorSddlForm('Access') }
# A stand-in for a registered task (IRegisteredTask): State follows -Sequence, one value per read (the last
# one repeats); LastRunTime is set once State 4 was read; Stop() moves the task to ready (3) unless
# -Unstoppable. With -ThrowAfterStart, every State read after the start throws until Stop (a failed RPC read;
# PowerShell turns an exception in a property getter into $null, which Wait-PerfyTaskRun refuses).
# $task.Log counts the reads, Stop and Run calls.
function Get-FakeTask([int[]]$Sequence, [int]$Result = 0, [switch]$Unstoppable, [switch]$RanBetweenPolls, [switch]$ThrowAfterStart, [switch]$ResultUnreadable) {
    $task = [pscustomobject]@{ Seq = $Sequence; Log = @{ reads = 0; stops = 0; runs = 0; ran = [bool]$RanBetweenPolls; stopped = $false; throwAfter = [bool]$ThrowAfterStart; resultFails = [bool]$ResultUnreadable }; Unstoppable = [bool]$Unstoppable; Result = $Result }
    Add-Member -InputObject $task -MemberType ScriptProperty -Name State -Value {
        $log = $this.Log
        if ($log.stopped) { return 3 }
        if ($log.throwAfter -and $log.ran) { throw 'the RPC server is unavailable' }
        $value = $this.Seq[[Math]::Min($log.reads, $this.Seq.Count - 1)]
        $log.reads++
        if ($value -eq 4) { $log.ran = $true }
        return $value
    }
    Add-Member -InputObject $task -MemberType ScriptProperty -Name LastRunTime -Value {
        if ($this.Log.ran) { return [DateTime]::Now } else { return [datetime]'1899-12-30' }
    }
    Add-Member -InputObject $task -MemberType ScriptProperty -Name LastTaskResult -Value { if ($this.Log.resultFails) { throw 'the RPC server is unavailable' }; return $this.Result }
    Add-Member -InputObject $task -MemberType ScriptMethod -Name Stop -Value { $this.Log.stops++; if (-not $this.Unstoppable) { $this.Log.stopped = $true } }
    Add-Member -InputObject $task -MemberType ScriptMethod -Name Run -Value { $this.Log.runs++; return $null }
    return $task
}
# A stand-in for Schedule.Service: NewTask comes from the real service (nothing is registered), the root
# folder registers -Task, deletes it (or fails to, with -DeleteFails) and finds it until it is deleted.
function Get-FakeScheduler($Real, $Task, [switch]$DeleteFails) {
    $folder = [pscustomobject]@{ Task = $Task; Log = @{ registered = ''; limit = ''; deleted = $false; deleteFails = [bool]$DeleteFails } }
    Add-Member -InputObject $folder -MemberType ScriptMethod -Name RegisterTaskDefinition -Value { $this.Log.registered = $args[0]; $this.Log.limit = [string]$args[1].Settings.ExecutionTimeLimit; return $this.Task }
    Add-Member -InputObject $folder -MemberType ScriptMethod -Name DeleteTask -Value { if ($this.Log.deleteFails) { throw 'access denied' }; $this.Log.deleted = $true }
    Add-Member -InputObject $folder -MemberType ScriptMethod -Name GetTask -Value {
        if ($this.Log.deleted) { throw (New-Object System.Runtime.InteropServices.COMException('The system cannot find the file specified. (0x80070002)', -2147024894)) }
        return $this.Task
    }
    $scheduler = [pscustomobject]@{ Real = $Real; Folder = $folder }
    Add-Member -InputObject $scheduler -MemberType ScriptMethod -Name NewTask -Value { return $this.Real.NewTask(0) }
    Add-Member -InputObject $scheduler -MemberType ScriptMethod -Name GetFolder -Value { return $this.Folder }
    return $scheduler
}
# Gives the current user (the owner, through its implicit WRITE_DAC) full control of a test folder tree, top
# down, so that folders created with SYSTEM-and-admin-only DACLs can be deleted afterwards.
function Grant-TestOwnerAccess([string]$Path, [string]$Sid) {
    $info = New-Object System.IO.DirectoryInfo($Path)
    if (-not $info.Exists) { return }
    if ($info.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { return }
    $security = New-Object System.Security.AccessControl.DirectorySecurity
    $security.SetSecurityDescriptorSddlForm('D:(A;OICI;FA;;;' + $Sid + ')', 'Access')
    if ($PSVersionTable.PSEdition -eq 'Core') { [System.IO.FileSystemAclExtensions]::SetAccessControl($info, $security) }
    else { [System.IO.Directory]::SetAccessControl($Path, $security) }
    foreach ($child in $info.GetDirectories()) { Grant-TestOwnerAccess -Path $child.FullName -Sid $Sid }
}

$me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$serviceSid = 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743'
$root = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-probebatch-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    # --- Service SID and reader names -------------------------------------------------------------------
    Assert-That ((Get-PerfyServiceSid -Name 'Perfy') -ceq $serviceSid) 'the service SID of Perfy matches the threat model'
    Assert-That ((Get-PerfyServiceSid -Name 'perfy') -ceq $serviceSid) 'the service SID ignores letter case'
    $names = @(Get-PerfyReaderName -ReaderSid $me)
    Assert-That ($names.Count -ge 2) 'account and domain names are found for the reader SID'
    Assert-That (@($names | Where-Object { (-not $_) -or $_.Contains('"') }).Count -eq 0) 'reader names are non-empty and quote-free'
    Assert-That (Test-ErrorMessage { Get-PerfyReaderName -ReaderSid 'S-1-5-18' } 'not a local or domain account SID') 'only account SIDs give reader names'

    # --- Command lines -----------------------------------------------------------------------------------
    $line = ConvertTo-PerfyCommandLine -Path 'C:\Program Files\Perfy\probe\perfy-probe.exe' -Arguments @('--out', 'C:\ProgramData\Perfy\probe\a.json', '--redact', 'First Last')
    Assert-That ($line -ceq '"C:\Program Files\Perfy\probe\perfy-probe.exe" --out C:\ProgramData\Perfy\probe\a.json --redact "First Last"') ('command line: ' + $line)
    foreach ($bad in @('a"b', "a`tb", 'C:\dir\', '')) {
        Assert-That (Test-ErrorMessage { ConvertTo-PerfyCommandLine -Path 'C:\x.exe' -Arguments @($bad) } 'command-line argument') ('argument refused: ' + $bad.Length)
    }
    # SG1A-F13: a percent sign is refused where Windows expands %VAR% (service ImagePath, task arguments).
    Assert-That ((ConvertTo-PerfyCommandLine -Path 'C:\x.exe' -Arguments @('50%')) -ceq 'C:\x.exe 50%') 'a percent sign passes where nothing expands it'
    Assert-That (Test-ErrorMessage { ConvertTo-PerfyCommandLine -Path 'C:\x.exe' -Arguments @('--redact', 'a%USERNAME%b') -Expanding } 'percent sign') 'a percent sign is refused for expanded command lines'
    Assert-That (Test-ErrorMessage { New-PerfyProbeService -Image 'C:\x.exe' -Arguments @('--redact', '%TEMP%') -WhatIf } 'percent sign') 'the probe service refuses a percent sign'

    # --- Probe folder: creation, quarantine of a pre-created root, -WhatIf --------------------------------
    # #149 (BC-2908): while Perfy is installed, the real ProgramData\Perfy (the collector's data folder) is never
    # moved aside. EventLog, a service every Windows has, stands in for the collector service: the call throws
    # before any move, so the real folder is not touched (and -WhatIf on top).
    $programData = Get-PerfyKnownFolder -Name ProgramData
    $liveBefore = Test-Path -LiteralPath (Join-Path $programData 'Perfy')
    Assert-That (Test-ErrorMessage { Initialize-PerfyProbeFolder -AdminSid $me -InstalledService 'EventLog' -WhatIf } 'Perfy is installed') 'an installed Perfy keeps its ProgramData folder'
    Assert-That ((Test-Path -LiteralPath (Join-Path $programData 'Perfy')) -eq $liveBefore) 'the refused call changed nothing at ProgramData\Perfy'
    Assert-That (Test-ErrorMessage { Initialize-PerfyProbeFolder -AdminSid $me -InstalledService 'a b' -WhatIf } 'does not match') 'an installed-service name with a space is refused'
    # Review L2: after that refusal the callers' cleanup has nothing recorded: no action, nothing left, and the
    # folder at the path untouched.
    $untouched = Join-Path $root 'Untouched'
    $null = New-Item -ItemType Directory -Path (Join-Path $untouched 'Perfy') -ErrorAction Stop
    $end = Invoke-PerfyProbeFolderCleanup -Created @() -Path (Join-Path $untouched 'Perfy') -Quarantined @()
    Assert-That ((@($end.cleanup).Count -eq 0) -and (@($end.left).Count -eq 0)) ('no cleanup after a refusal: ' + ($end | ConvertTo-Json -Compress))
    Assert-That (Test-Path -LiteralPath (Join-Path $untouched 'Perfy') -PathType Container) 'the folder at the path is untouched'
    $data = Join-Path $root 'ProgramData'
    $null = New-Item -ItemType Directory -Path $data
    # A test root is never the collector's folder: the guard does not apply to it.
    $guardFree = Initialize-PerfyProbeFolder -Root $data -AdminSid $me -InstalledService 'EventLog' -WhatIf
    Assert-That ($guardFree.probe -ceq (Join-Path $data 'Perfy\probe')) 'the guard applies to the real ProgramData only'
    $whatIf = Initialize-PerfyProbeFolder -Root $data -AdminSid $me -WhatIf
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $data 'Perfy'))) 'Initialize-PerfyProbeFolder -WhatIf creates nothing'
    Assert-That ($whatIf.probe -ceq (Join-Path $data 'Perfy\probe')) 'the probe folder is <root>\Perfy\probe'
    $folders = Initialize-PerfyProbeFolder -Root $data -AdminSid $me
    Assert-That ((Get-Sddl $folders.root) -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')(A;;0x1200a9;;;' + $serviceSid + ')')) ('root DACL: ' + (Get-Sddl $folders.root))
    Assert-That ((Get-Sddl $folders.probe) -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')(A;OICI;0x1301bf;;;' + $serviceSid + ')')) ('probe DACL: ' + (Get-Sddl $folders.probe))
    Assert-That ((Get-PerfyFolderProblem -Path $folders.probe -Sddl $folders.probeSddl) -ceq '') 'the new probe folder is safe to use'
    # Pre-created fixture (SG1-09): a folder a standard user made, with a planted file, is moved aside
    # untouched and a fresh folder is created.
    [System.IO.File]::WriteAllText((Join-Path $folders.probe 'planted.json'), 'planted')
    $again = Initialize-PerfyProbeFolder -Root $data -AdminSid $me
    Assert-That (@($again.quarantined).Count -eq 1) 'an existing root is moved aside once'
    $moved = @($again.quarantined)[0]
    Assert-That ([System.IO.Path]::GetFileName($moved) -cmatch '\APerfy\.quarantine-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{16}\z') ('quarantine name: ' + $moved)
    Assert-That ([System.IO.File]::ReadAllText((Join-Path $moved 'probe\planted.json')) -ceq 'planted') 'the quarantined content is untouched'
    Assert-That (@(Get-ChildItem -LiteralPath $again.probe -Force).Count -eq 0) 'the new probe folder is empty'
    # A junction planted at the root name is moved aside without following it.
    $elsewhere = Join-Path $root 'elsewhere'
    $null = New-Item -ItemType Directory -Path $elsewhere
    Remove-PerfyCreatedFolder -Path $again.probe -Sddl $again.probeSddl
    Remove-PerfyCreatedFolder -Path $again.root -Sddl $again.rootSddl
    $null = New-Item -ItemType Junction -Path (Join-Path $data 'Perfy') -Target $elsewhere
    $third = Initialize-PerfyProbeFolder -Root $data -AdminSid $me
    Assert-That (@($third.quarantined).Count -eq 1) 'a junction at the root name is moved aside'
    Assert-That (@(Get-ChildItem -LiteralPath $elsewhere -Force).Count -eq 0) 'the junction target is untouched'
    Assert-That (-not ((Get-Item -LiteralPath $third.root -Force).Attributes -band [System.IO.FileAttributes]::ReparsePoint)) 'the new root is a real folder'

    # --- Removal of created folders ---------------------------------------------------------------------
    [System.IO.File]::WriteAllText((Join-Path $third.probe 'result.json'), '{}')
    $null = New-Item -ItemType Directory -Path (Join-Path $third.probe 'sub')
    Assert-That (Test-ErrorMessage { Remove-PerfyCreatedFolder -Path $third.probe -Sddl $third.probeSddl } 'it holds sub') 'a folder holding a subfolder is not removed'
    Remove-Item -LiteralPath (Join-Path $third.probe 'sub')
    Assert-That (Test-ErrorMessage { Remove-PerfyCreatedFolder -Path $third.probe -Sddl $third.rootSddl } 'DACL differs') 'a folder with another DACL is not removed'
    Remove-PerfyCreatedFolder -Path $third.probe -Sddl $third.probeSddl -WhatIf
    Assert-That (Test-Path -LiteralPath (Join-Path $third.probe 'result.json')) 'Remove-PerfyCreatedFolder -WhatIf deletes nothing'
    Remove-PerfyCreatedFolder -Path $third.probe -Sddl $third.probeSddl
    Assert-That (-not (Test-Path -LiteralPath $third.probe)) 'the probe folder and its files are removed'

    # --- Copies and image installation -------------------------------------------------------------------
    $src = Join-Path $root 'src.bin'
    [System.IO.File]::WriteAllText($src, 'probe image')
    $dst = Join-Path $root 'dst.bin'
    $hash = Copy-PerfyFileNew -Source $src -Destination $dst
    Assert-That ($hash -ceq (Get-FileHash -Algorithm SHA256 -LiteralPath $src).Hash) 'the copy returns the SHA-256 of the bytes'
    Assert-That (Test-ErrorMessage { Copy-PerfyFileNew -Source $src -Destination $dst } 'exists') 'an existing destination is never overwritten'
    Assert-That (Test-ErrorMessage { Copy-PerfyFileNew -Source $src -Destination (Join-Path $root 'big.bin') -MaxBytes 4 } 'too large') 'size cap'
    $files = Join-Path $root 'ProgramFiles'
    $null = New-Item -ItemType Directory -Path $files
    # SG1A-F07: the folders created before the hash mismatch are recorded and removed by the cleanup.
    $created = New-Object System.Collections.ArrayList
    Assert-That (Test-ErrorMessage { Install-PerfyProbeImage -Source $src -ExpectedSha256 ('0' * 64) -ProgramFiles $files -AdminSid $me -Created $created } 'SHA-256 listed in STAGE.txt') 'a payload with another hash is refused'
    Assert-That ((@($created | ForEach-Object { $_.path }) -join '|') -ceq ((Join-Path $files 'Perfy') + '|' + (Join-Path $files 'Perfy\probe'))) 'both image folders are recorded when the install fails'
    Assert-That ((@(Get-PerfyLeftFolder -Created $created.ToArray()) -join '|') -ceq ((Join-Path $files 'Perfy') + '|' + (Join-Path $files 'Perfy\probe'))) 'both are left before the cleanup'
    $lines = @(Invoke-PerfyCleanup -Action @(Get-PerfyFolderCleanupAction -Created $created.ToArray()))
    Assert-That (@($lines | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) ('cleanup of a failed install: ' + ($lines -join '; '))
    Assert-That ($lines[0].StartsWith('remove ' + (Join-Path $files 'Perfy\probe'))) 'the deepest folder is removed first'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $files 'Perfy'))) 'no image folder is left after a failed install'
    Assert-That (@(Get-PerfyLeftFolder -Created $created.ToArray()).Count -eq 0) 'nothing is reported left'
    $dataCreated = New-Object System.Collections.ArrayList
    $dataRoot = Join-Path $root 'ProgramData2'
    $null = New-Item -ItemType Directory -Path $dataRoot
    $null = Initialize-PerfyProbeFolder -Root $dataRoot -AdminSid $me -Created $dataCreated
    Assert-That ($dataCreated.Count -eq 2) 'the probe folders are recorded as they are created'
    $null = Invoke-PerfyCleanup -Action @(Get-PerfyFolderCleanupAction -Created $dataCreated.ToArray())
    Assert-That (@(Get-ChildItem -LiteralPath $dataRoot -Force).Count -eq 0) 'the recorded probe folders are removed'

    # --- BC-2620: the item found at the root goes back once the step's own folders are removed ------------------------
    # A folder with its content (the data root of an installed or uninstalled Perfy): moved aside, recorded as soon as
    # it moved, and renamed back by the last cleanup action.
    $restoreRoot = Join-Path $root 'ProgramData3'
    $null = New-Item -ItemType Directory -Path (Join-Path $restoreRoot 'Perfy\data')
    [System.IO.File]::WriteAllText((Join-Path $restoreRoot 'Perfy\data\kept.db'), 'kept')
    $made = New-Object System.Collections.ArrayList
    $moved = New-Object System.Collections.ArrayList
    $null = Initialize-PerfyProbeFolder -Root $restoreRoot -AdminSid $me -Created $made -Quarantined $moved
    Assert-That ($moved.Count -eq 1) 'the folder moved aside is recorded as soon as it moved'
    $lines = @(Invoke-PerfyCleanup -Action (@(Get-PerfyFolderCleanupAction -Created $made.ToArray()) + @(Get-PerfyQuarantineRestoreAction -Path (Join-Path $restoreRoot 'Perfy') -Quarantined $moved.ToArray())))
    Assert-That ((@($lines | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and ($lines[-1] -ceq ('restore ' + (Join-Path $restoreRoot 'Perfy') + ': ok'))) ('the probe folders are removed, then the folder found before is put back: ' + ($lines -join '; '))
    Assert-That ([System.IO.File]::ReadAllText((Join-Path $restoreRoot 'Perfy\data\kept.db')) -ceq 'kept') 'the folder found before is back with its content'
    Assert-That (@(Get-ChildItem -LiteralPath $restoreRoot -Force).Count -eq 1) 'nothing stays moved aside'
    # A junction found at the root goes back as the junction itself; its target is never entered.
    $linkRoot = Join-Path $root 'ProgramData4'
    $linkTarget = Join-Path $root 'link-target'
    $null = New-Item -ItemType Directory -Path $linkRoot
    $null = New-Item -ItemType Directory -Path $linkTarget
    [System.IO.File]::WriteAllText((Join-Path $linkTarget 'target.txt'), 'target')
    $null = New-Item -ItemType Junction -Path (Join-Path $linkRoot 'Perfy') -Target $linkTarget
    $made = New-Object System.Collections.ArrayList
    $moved = New-Object System.Collections.ArrayList
    $null = Initialize-PerfyProbeFolder -Root $linkRoot -AdminSid $me -Created $made -Quarantined $moved
    $lines = @(Invoke-PerfyCleanup -Action (@(Get-PerfyFolderCleanupAction -Created $made.ToArray()) + @(Get-PerfyQuarantineRestoreAction -Path (Join-Path $linkRoot 'Perfy') -Quarantined $moved.ToArray())))
    $back = Get-Item -LiteralPath (Join-Path $linkRoot 'Perfy') -Force
    Assert-That ((@($lines | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and [bool]($back.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) ('the junction found before is back as a junction: ' + ($lines -join '; '))
    Assert-That ((@(Get-ChildItem -LiteralPath $linkTarget -Force).Count -eq 1) -and ([System.IO.File]::ReadAllText((Join-Path $linkTarget 'target.txt')) -ceq 'target')) 'the junction target is untouched'
    [System.IO.Directory]::Delete((Join-Path $linkRoot 'Perfy'))
    # A step folder that cannot be removed keeps the name taken: the restore is skipped and the item stays moved aside;
    # a name taken again by another item is never replaced.
    $busyRoot = Join-Path $root 'ProgramData5'
    $null = New-Item -ItemType Directory -Path (Join-Path $busyRoot 'Perfy')
    $made = New-Object System.Collections.ArrayList
    $moved = New-Object System.Collections.ArrayList
    $busy = Initialize-PerfyProbeFolder -Root $busyRoot -AdminSid $me -Created $made -Quarantined $moved
    $null = New-Item -ItemType Directory -Path (Join-Path $busy.probe 'sub')
    $lines = @(Invoke-PerfyCleanup -Action (@(Get-PerfyFolderCleanupAction -Created $made.ToArray()) + @(Get-PerfyQuarantineRestoreAction -Path $busy.root -Quarantined $moved.ToArray())))
    Assert-That ($lines[-1] -ceq ('restore ' + $busy.root + ': skipped, remove ' + $busy.root + ' failed')) ('the restore waits for the removal of the step folder: ' + ($lines -join '; '))
    Assert-That (Test-Path -LiteralPath @($moved)[0]) 'the item stays moved aside while the name is taken'
    Assert-That (Test-ErrorMessage { Restore-PerfyQuarantine -Path @($moved)[0] -Destination $busy.root } 'exists again') 'a name taken again is never replaced'
    Remove-Item -LiteralPath (Join-Path $busy.probe 'sub')
    Remove-PerfyCreatedFolder -Path $busy.probe -Sddl $busy.probeSddl
    Remove-PerfyCreatedFolder -Path $busy.root -Sddl $busy.rootSddl
    Restore-PerfyQuarantine -Path @($moved)[0] -Destination $busy.root -WhatIf
    Assert-That ((Test-Path -LiteralPath @($moved)[0]) -and -not (Test-Path -LiteralPath $busy.root)) 'Restore-PerfyQuarantine -WhatIf renames nothing'
    Restore-PerfyQuarantine -Path @($moved)[0] -Destination $busy.root
    Assert-That ((Test-Path -LiteralPath $busy.root -PathType Container) -and -not (Test-Path -LiteralPath @($moved)[0])) 'a free name is taken back'
    Assert-That (Test-ErrorMessage { Restore-PerfyQuarantine -Path @($moved)[0] -Destination (Join-Path $busyRoot 'other') } 'is gone') 'an item no longer moved aside is reported'
    # Only the first item moved aside was there before the step; one that appeared while it ran stays moved aside.
    $two = @(Get-PerfyQuarantineRestoreAction -Path 'C:\x\Perfy' -Quarantined @('C:\x\Perfy.quarantine-1', 'C:\x\Perfy.quarantine-2'))
    Assert-That (($two.Count -eq 1) -and ($two[0].from -ceq 'C:\x\Perfy.quarantine-1') -and ($two[0].after -ceq 'remove C:\x\Perfy')) 'only the first item moved aside is put back, after the removal of the root'
    Assert-That (@(Get-PerfyQuarantineRestoreAction -Path 'C:\x\Perfy' -Quarantined @()).Count -eq 0) 'nothing moved aside, nothing to put back'
    # -WhatIf moves nothing, so nothing is recorded to put back.
    $moved = New-Object System.Collections.ArrayList
    $planned = Initialize-PerfyProbeFolder -Root $busyRoot -AdminSid $me -Quarantined $moved -WhatIf
    Assert-That (($moved.Count -eq 0) -and (@($planned.quarantined).Count -eq 1) -and (Test-Path -LiteralPath $busy.root -PathType Container)) 'Initialize-PerfyProbeFolder -WhatIf records no move to undo'
    # N4-PS-05: the end of the three parts (Invoke-PerfyProbeFolderCleanup) judges the leftovers after the restore and
    # does not count the item found before as a folder of the part: with the root put back, holding a probe folder of
    # its own, nothing is reported left, where a check by path alone counts both.
    $endRoot = Join-Path $root 'ProgramData6'
    $null = New-Item -ItemType Directory -Path (Join-Path $endRoot 'Perfy\probe')
    [System.IO.File]::WriteAllText((Join-Path $endRoot 'Perfy\probe\kept.json'), 'kept')
    $made = New-Object System.Collections.ArrayList
    $moved = New-Object System.Collections.ArrayList
    $null = Initialize-PerfyProbeFolder -Root $endRoot -AdminSid $me -Created $made -Quarantined $moved
    $first = @{ name = 'first'; block = { param($action) $null = $action } }
    $end = Invoke-PerfyProbeFolderCleanup -Before @($first) -Created $made.ToArray() -Path (Join-Path $endRoot 'Perfy') -Quarantined $moved.ToArray()
    Assert-That ((@($end.cleanup | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and ($end.cleanup[0] -ceq 'first: ok') -and (@($end.left).Count -eq 0)) ('the actions of the part run first, and after the restore nothing of the part is left: ' + (@($end.cleanup) -join '; ') + '; left: ' + (@($end.left) -join ', '))
    Assert-That ([System.IO.File]::ReadAllText((Join-Path $endRoot 'Perfy\probe\kept.json')) -ceq 'kept') 'the folder found before is back with its own probe folder'
    Assert-That (@(Get-PerfyLeftFolder -Created $made.ToArray()).Count -eq 2) 'a check by path alone counts the folder found before as left'
    # A folder of the part that cannot be removed is still reported, and the root it took stays moved aside.
    $keptRoot = Join-Path $root 'ProgramData7'
    $null = New-Item -ItemType Directory -Path (Join-Path $keptRoot 'Perfy')
    $made = New-Object System.Collections.ArrayList
    $moved = New-Object System.Collections.ArrayList
    $kept = Initialize-PerfyProbeFolder -Root $keptRoot -AdminSid $me -Created $made -Quarantined $moved
    $null = New-Item -ItemType Directory -Path (Join-Path $kept.probe 'sub')
    $end = Invoke-PerfyProbeFolderCleanup -Created $made.ToArray() -Path $kept.root -Quarantined $moved.ToArray()
    Assert-That (((@($end.left) -join '|') -ceq ($kept.root + '|' + $kept.probe)) -and (Test-Path -LiteralPath @($moved)[0])) ('a folder of the part that is left is reported, and the root stays moved aside: ' + (@($end.left) -join ', '))
    # Nothing moved aside: the leftovers are the created folders still there, as before.
    $plainRoot = Join-Path $root 'ProgramData8'
    $null = New-Item -ItemType Directory -Path $plainRoot
    $made = New-Object System.Collections.ArrayList
    $null = Initialize-PerfyProbeFolder -Root $plainRoot -AdminSid $me -Created $made
    $end = Invoke-PerfyProbeFolderCleanup -Created $made.ToArray() -Path (Join-Path $plainRoot 'Perfy')
    Assert-That ((@($end.left).Count -eq 0) -and (@(Get-ChildItem -LiteralPath $plainRoot -Force).Count -eq 0)) ('without a folder found before, the part removes its own and reports nothing left: ' + (@($end.cleanup) -join '; '))
    # Each step that moves the root aside records it, and ends in its finally block with Invoke-PerfyProbeFolderCleanup,
    # which puts the root back and judges the leftovers after that (N4-PS-05); none calls the restore or the leftover
    # check by itself.
    $tokens = $null
    $errors = $null
    $module = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'), [ref]$tokens, [ref]$errors)
    foreach ($stepName in 'Invoke-PerfyProbeServiceStep', 'Invoke-PerfyRmProbeStep', 'Invoke-PerfyWkstaSystemStep') {
        $fn = @($module.FindAll({ param($n) ($n -is [System.Management.Automation.Language.FunctionDefinitionAst]) -and ($n.Name -ceq $stepName) }, $true))
        $init = @(if ($fn.Count -eq 1) { $fn[0].FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Initialize-PerfyProbeFolder') }, $true) })
        $passes = ($init.Count -eq 1) -and (@($init[0].CommandElements | Where-Object { ($_ -is [System.Management.Automation.Language.CommandParameterAst]) -and ($_.ParameterName -ceq 'Quarantined') }).Count -eq 1)
        $ends = @(if ($fn.Count -eq 1) {
                $fn[0].FindAll({ param($n) ($n -is [System.Management.Automation.Language.TryStatementAst]) -and ($null -ne $n.Finally) }, $true) | ForEach-Object {
                    $_.Finally.FindAll({ param($c) ($c -is [System.Management.Automation.Language.CommandAst]) -and ($c.GetCommandName() -ceq 'Invoke-PerfyProbeFolderCleanup') -and (@($c.CommandElements | Where-Object { ($_ -is [System.Management.Automation.Language.CommandParameterAst]) -and ($_.ParameterName -ceq 'Quarantined') }).Count -eq 1) }, $true)
                }
            })
        $direct = @(if ($fn.Count -eq 1) { $fn[0].FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and (@('Get-PerfyLeftFolder', 'Get-PerfyQuarantineRestoreAction') -ccontains $n.GetCommandName()) }, $true) })
        Assert-That ($passes -and ($ends.Count -eq 1) -and ($direct.Count -eq 0)) ($stepName + ' records the folder it moves aside, and puts it back and judges the leftovers through Invoke-PerfyProbeFolderCleanup in finally')
    }
    $image = Install-PerfyProbeImage -Source $src -ExpectedSha256 $hash -ProgramFiles $files -AdminSid $me
    Assert-That ((Get-FileHash -Algorithm SHA256 -LiteralPath $image.image).Hash -ceq $hash) 'the installed image has the staged hash'
    Assert-That ((Get-Sddl $image.folder) -ceq ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $me + ')(A;OICI;0x1200a9;;;' + $serviceSid + ')')) 'the image folder grants the service read and execute only'
    Assert-That (Test-ErrorMessage { Install-PerfyProbeImage -Source $src -ExpectedSha256 $hash -ProgramFiles $files -AdminSid $me } 'already exists') 'an existing Program Files\Perfy is refused'

    # --- Service configuration contract --------------------------------------------------------------------
    $good = [pscustomobject]@{ imagePath = 'X'; objectName = 'NT SERVICE\Perfy'; type = 16; start = 3; sidType = 1; requiredPrivileges = @('SeChangeNotifyPrivilege'); failureActions = $false }
    Assert-That (@(Test-PerfyProbeServiceConfig -Config $good -ImagePath 'X').Count -eq 0) 'the contract accepts the expected configuration'
    $cases = @(
        @('imagePath', 'Y', 'image path'), @('objectName', 'LocalSystem', 'account'), @('type', 32, 'own process'),
        @('start', 2, 'demand'), @('sidType', 0, 'SID type'), @('failureActions', $true, 'failure actions')
    )
    foreach ($case in $cases) {
        $bad = $good.PSObject.Copy()
        $bad.($case[0]) = $case[1]
        Assert-That ((@(Test-PerfyProbeServiceConfig -Config $bad -ImagePath 'X') -join ';').Contains($case[2])) ('contract reports ' + $case[2])
    }
    $bad = $good.PSObject.Copy()
    $bad.requiredPrivileges = @('SeChangeNotifyPrivilege', 'SeImpersonatePrivilege')
    Assert-That ((@(Test-PerfyProbeServiceConfig -Config $bad -ImagePath 'X') -join ';').Contains('required privileges')) 'an extra required privilege is reported'
    Assert-That ((@(Test-PerfyProbeServiceConfig -Config $null -ImagePath 'X') -join ';').Contains('does not exist')) 'a missing service is reported'
    Assert-That ($null -eq (Get-PerfyServiceConfig -Name ('PerfyNoSuchService' + [guid]::NewGuid().ToString('N')))) 'a missing service reads as null'
    $eventLog = Get-PerfyServiceConfig -Name 'EventLog'
    Assert-That (($null -ne $eventLog) -and ($eventLog.type -gt 0)) 'an existing service configuration is read from the registry'
    # Since M3b.7 the real Perfy service may be installed: the temporary probe service must then be refused.
    $perfyInstalled = $null -ne (Get-PerfyServiceConfig)
    if ($perfyInstalled) {
        Assert-That (Test-ErrorMessage { New-PerfyProbeService -Image $image.image -Arguments @('--service') -WhatIf } 'a service named Perfy already exists') 'the probe service is refused next to an installed Perfy service'
    }
    else {
        $null = New-PerfyProbeService -Image $image.image -Arguments @('--service') -WhatIf
        Assert-That ($null -eq (Get-PerfyServiceConfig)) 'New-PerfyProbeService -WhatIf creates no service'
    }

    # --- Group membership by SID -------------------------------------------------------------------------
    # The installed service (M3b.7, Core + FrameTiming) is a member of 558 and 559; otherwise of neither.
    foreach ($g in 'S-1-5-32-558', 'S-1-5-32-559') {
        $before = @(Get-PerfyGroupMemberSid -GroupSid $g) -contains $serviceSid
        Assert-That ($before -eq $perfyInstalled) ('the service SID is a member of ' + $g + ' exactly when Perfy is installed')
        $null = Set-PerfyGroupMember -GroupSid $g -Present -WhatIf
        Assert-That ((@(Get-PerfyGroupMemberSid -GroupSid $g) -contains $serviceSid) -eq $before) ('-WhatIf changes no member of ' + $g)
    }
    Assert-That (Test-ErrorMessage { Set-PerfyGroupMember -GroupSid 'S-1-5-32-544' -Present -WhatIf } 'only the Performance') 'Administrators is never a target group'
    # SG1S-F01: membership is read by SID through CIM and through the ADSI member list; both reads work
    # non-elevated and agree on real groups (no name is compared).
    foreach ($g in 'S-1-5-32-544', 'S-1-5-32-545', 'S-1-5-32-558', 'S-1-5-32-559') {
        # CIM (Win32_GroupUser) does not list virtual service accounts (NT SERVICE\<name>, S-1-5-80-*), ADSI
        # does (measured after M3b.7): they agree on every other member, and only ADSI may add S-1-5-80 SIDs.
        # Test-PerfyGroupMember counts a SID listed by either read, so a service member is never missed.
        $cimSids = @(Get-PerfyGroupMemberSidCim -GroupSid $g | Where-Object { $_ -cnotlike 'S-1-5-80-*' } | Sort-Object)
        $adsiAll = @(Get-PerfyGroupMemberSid -GroupSid $g)
        $adsiSids = @($adsiAll | Where-Object { $_ -cnotlike 'S-1-5-80-*' } | Sort-Object)
        Assert-That (($cimSids -join ',') -ceq ($adsiSids -join ',')) ('CIM and ADSI list the same non-service member SIDs of ' + $g + ' (' + $cimSids.Count + ' and ' + $adsiSids.Count + ')')
    }
    $interactive = Test-PerfyGroupMember -GroupSid 'S-1-5-32-545' -MemberSid 'S-1-5-4'
    Assert-That ($interactive.listed -and -not $interactive.failed -and ($interactive.detail -ceq 'cim listed, adsi listed')) ('INTERACTIVE is read as a member of Users: ' + $interactive.detail)
    $read558 = Test-PerfyGroupMember -GroupSid 'S-1-5-32-558' -MemberSid $serviceSid
    Assert-That ($read558.member -eq $perfyInstalled) ('the service SID is read as a member of 558 exactly when Perfy is installed: ' + $read558.detail)
    Assert-That (Test-ErrorMessage { Get-PerfyGroupMemberSidCim -GroupSid 'S-1-5-21-1-2-3-500' } 'built-in') 'only built-in groups are read'
    # The member name given to net.exe is resolved from the service SID and maps back to it.
    Assert-That ((Get-PerfyAccountName -Sid (Get-PerfyServiceSid -Name 'EventLog')) -eq 'NT SERVICE\EventLog') 'an existing service SID resolves to NT SERVICE\<name>'
    # A service SID that never existed does not resolve; after the service is deleted, LSA may still map it to
    # NT SERVICE\<name> until a reboot (seen after the M0b.5 batch). Both are legitimate; anything else is not.
    $notMapped = $false
    $resolved = $null
    try { $resolved = Get-PerfyAccountName -Sid $serviceSid }
    catch {
        for ($e = $_.Exception; $null -ne $e; $e = $e.InnerException) { if ($e -is [System.Security.Principal.IdentityNotMappedException]) { $notMapped = $true } }
    }
    Assert-That ($notMapped -or ($resolved -ceq 'NT SERVICE\Perfy')) ('the absent Perfy service SID is unmapped or maps to NT SERVICE\Perfy: ' + $resolved)
    # Stand-in group commands (-TestSeam): $fake.listed is the membership, $fake.calls the commands run.
    function Get-GroupSeam([hashtable]$Fake) {
        return @{
            cim        = { param($g) if ($g -cne $Fake.group) { throw 'wrong group' }; if ($Fake.cimFails) { throw 'cim down' }; if ($Fake.listed) { @($Fake.sid) } else { @() } }.GetNewClosure()
            adsi       = { param($g) if ($g -cne $Fake.group) { throw 'wrong group' }; if ($Fake.listed) { @($Fake.sid) } else { @() } }.GetNewClosure()
            account    = { param($s) if ($s -cne $Fake.sid) { throw 'wrong SID' }; if ($Fake.gone) { throw 'Some or all identity references could not be translated.' }; 'NT SERVICE\Perfy' }.GetNewClosure()
            net        = { param([string[]]$Arguments) $null = $Fake.calls.Add('net ' + ($Arguments -join '|')); if ($Fake.netWorks) { $Fake.listed = ($Arguments[-1] -ceq '/add') }; return $Fake.netCode }.GetNewClosure()
            adsiRemove = { param($n, $p) if ($n -cne $Fake.groupName) { throw 'wrong group name' }; $null = $Fake.calls.Add('adsi ' + $p); if ($Fake.adsiWorks) { $Fake.listed = $false } else { throw 'Unspecified error' } }.GetNewClosure()
        }
    }
    function Get-FakeGroup([hashtable]$Set) {
        $fake = @{ sid = $serviceSid; group = 'S-1-5-32-558'; groupName = $name558; listed = $true; cimFails = $false; gone = $false; netWorks = $true; netCode = 0; adsiWorks = $true; calls = (New-Object System.Collections.ArrayList) }
        foreach ($k in $Set.Keys) { $fake[$k] = $Set[$k] }
        return $fake
    }
    $g558 = 'S-1-5-32-558'
    $name558 = (New-Object System.Security.Principal.SecurityIdentifier($g558)).Translate([System.Security.Principal.NTAccount]).Value.Split('\')[-1]
    $sidPath = 'WinNT://' + $serviceSid
    # While the service exists, net.exe removes the member by name and ADSI is not used.
    $fake = Get-FakeGroup @{}
    $change = Set-PerfyGroupMember -GroupSid $g558 -TestSeam (Get-GroupSeam $fake)
    Assert-That (($change.by -ceq 'net.exe') -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name558 + '|NT SERVICE\Perfy|/delete'))) ('net.exe removes the member first: ' + ($fake.calls -join ';') + ' by ' + $change.by)
    $line = ConvertTo-PerfyCommandLine -Path 'net.exe' -Arguments @('localgroup', $name558, 'NT SERVICE\Perfy', '/delete')
    $quotedName = if ($name558.Contains(' ')) { '"' + $name558 + '"' } else { $name558 }
    Assert-That ($line -ceq ('net.exe localgroup ' + $quotedName + ' "NT SERVICE\Perfy" /delete')) ('net.exe command line: ' + $line)
    # net.exe fails (or leaves the member listed): ADSI by SID is the fallback.
    $fake = Get-FakeGroup @{ netWorks = $false; netCode = 2 }
    $change = Set-PerfyGroupMember -GroupSid $g558 -TestSeam (Get-GroupSeam $fake)
    Assert-That (($change.by -ceq 'adsi') -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name558 + '|NT SERVICE\Perfy|/delete;adsi ' + $sidPath)) -and $change.attempts.StartsWith('net.exe: exit 2')) ('ADSI after a failed net.exe: ' + ($fake.calls -join ';') + ' / ' + $change.attempts)
    # The service is gone (its name no longer resolves): net.exe is not run, ADSI by SID is.
    $fake = Get-FakeGroup @{ gone = $true }
    $change = Set-PerfyGroupMember -GroupSid $g558 -TestSeam (Get-GroupSeam $fake)
    Assert-That (($change.by -ceq 'adsi') -and (($fake.calls -join ';') -ceq ('adsi ' + $sidPath)) -and $change.attempts.StartsWith('net.exe: not run')) ('ADSI when the name does not resolve: ' + $change.attempts)
    # Both fail: the leftover member is reported, and the service is kept by the cleanup order.
    $fake = Get-FakeGroup @{ netWorks = $false; netCode = 2; adsiWorks = $false }
    $seam = Get-GroupSeam $fake
    Assert-That (Test-ErrorMessage { Set-PerfyGroupMember -GroupSid $g558 -TestSeam $seam } 'left over as a member of S-1-5-32-558') 'a member left after both paths is reported'
    $lines = @(Invoke-PerfyCleanup -Action @(
            @{ name = 'memberships'; block = { $null = Set-PerfyGroupMember -GroupSid $g558 -TestSeam $seam }.GetNewClosure() },
            @{ name = 'service'; after = 'memberships'; block = { throw 'the service must be kept' } }
        ))
    Assert-That ($lines[0].StartsWith('memberships: the service SID is left over') -and ($lines[1] -ceq 'service: skipped, memberships failed')) ('the service is kept while a member is left: ' + ($lines -join '|'))
    # A membership read that fails after the removal is never taken as "removed" (fail closed).
    $fake = Get-FakeGroup @{}
    $seam = Get-GroupSeam $fake
    $seam.net = { param([string[]]$Arguments) $null = $fake.calls.Add('net ' + ($Arguments -join '|')); $fake.cimFails = $true; $fake.listed = $false; return 0 }.GetNewClosure()
    Assert-That (Test-ErrorMessage { Set-PerfyGroupMember -GroupSid $g558 -TestSeam $seam } 'cim failed: cim down') 'a failed read after the removal is a leftover'
    # -WhatIf runs no command and its plan names net.exe first, then ADSI by SID.
    $fake = Get-FakeGroup @{}
    $change = Set-PerfyGroupMember -GroupSid $g558 -TestSeam (Get-GroupSeam $fake) -WhatIf
    Assert-That (($fake.calls.Count -eq 0) -and ($change.by -ceq '') -and ($change.plan.IndexOf('net.exe localgroup') -eq 0) -and ($change.plan.IndexOf('net.exe') -lt $change.plan.IndexOf('ADSI Remove ' + $sidPath))) ('removal plan: ' + $change.plan)
    # Adding uses net.exe with the resolved name; an unreadable membership stops the add.
    $fake = Get-FakeGroup @{ listed = $false }
    $change = Set-PerfyGroupMember -GroupSid $g558 -Present -TestSeam (Get-GroupSeam $fake)
    Assert-That (($change.by -ceq 'net.exe') -and (($fake.calls -join ';') -ceq ('net localgroup|' + $name558 + '|NT SERVICE\Perfy|/add'))) ('net.exe adds the member: ' + ($fake.calls -join ';'))
    $fake = Get-FakeGroup @{ listed = $false; cimFails = $true }
    $seam = Get-GroupSeam $fake
    Assert-That (Test-ErrorMessage { Set-PerfyGroupMember -GroupSid $g558 -Present -TestSeam $seam } 'cannot be read') 'an unreadable membership is not added to'
    Assert-That (Test-ErrorMessage { Set-PerfyGroupMember -GroupSid $g558 -TestSeam @{ netx = {} } } 'unknown group command') 'an unknown seam entry is refused'
    # SG1A-F06: the ADSI fallback names the member by SID, so it needs no account name.
    Assert-That ((ConvertTo-PerfyAdsiSidPath -Sid $serviceSid) -ceq ('WinNT://' + $serviceSid)) 'the member path is the SID itself'
    foreach ($bad in 'NT SERVICE\Perfy', 'S-1-5-80', 'S-1-5-80-1,group', 'WinNT://S-1-5-80-1') {
        Assert-That (Test-ErrorMessage { ConvertTo-PerfyAdsiSidPath -Sid $bad } 'not a local') ('not a SID: ' + $bad)
    }
    # The service is kept while a membership removal failed; every other action still runs.
    $order = New-Object System.Collections.ArrayList
    $lines = @(Invoke-PerfyCleanup -Action @(
            @{ name = 'memberships'; block = { $null = $order.Add('memberships'); throw 'access denied' }.GetNewClosure() },
            @{ name = 'service'; after = 'memberships'; block = { $null = $order.Add('service') }.GetNewClosure() },
            @{ name = 'folder'; block = { $null = $order.Add('folder') }.GetNewClosure() },
            @{ name = 'after-service'; after = 'service'; block = { $null = $order.Add('after-service') }.GetNewClosure() }
        ))
    Assert-That (($order -join ',') -ceq 'memberships,folder') ('cleanup actions run: ' + ($order -join ','))
    Assert-That (($lines -join '|') -ceq 'memberships: access denied|service: skipped, memberships failed|folder: ok|after-service: skipped, service failed') ('cleanup record: ' + ($lines -join '|'))

    # --- Staged tasks ------------------------------------------------------------------------------------
    $staging = Join-Path $root 'PerfyAdmin-20261004T000000Z-0123abcd'
    $payload = Join-Path $staging 'bundle\payload'
    $null = New-Item -ItemType Directory -Path $payload
    $exe = Join-Path $payload 'perfy-probe.exe'
    [System.IO.File]::WriteAllText($exe, 'not a real executable')
    $scheduler = New-Object -ComObject 'Schedule.Service'
    $scheduler.Connect()
    $definition = Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -Arguments @('--label', 'a b') -WorkingDirectory $staging
    $xml = [xml]$definition.XmlText
    Assert-That ($xml.Task.Principals.Principal.UserId -ceq 'S-1-5-18') 'the task runs as LocalSystem by SID'
    Assert-That ($definition.Principal.LogonType -eq 5) 'service-account logon (TASK_LOGON_SERVICE_ACCOUNT)'
    Assert-That ($xml.Task.Actions.Exec.WorkingDirectory -ceq $staging) 'the staging folder is the working folder'
    Assert-That ($xml.Task.Actions.Exec.Arguments -ceq '--label "a b"') ('task arguments: ' + $xml.Task.Actions.Exec.Arguments)
    Assert-That ($xml.Task.Settings.ExecutionTimeLimit -ceq 'PT600S') 'the task has a time limit'
    Assert-That ($definition.Triggers.Count -eq 0) 'the task has no trigger'
    $local = Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -WorkingDirectory $staging -AccountSid 'S-1-5-19'
    Assert-That (([xml]$local.XmlText).Task.Principals.Principal.UserId -ceq 'S-1-5-19') 'LocalService by SID'
    Assert-That (Test-ErrorMessage { Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -WorkingDirectory $staging -AccountSid 'S-1-5-21-1-2-3-1001' } 'AccountSid') 'only LocalSystem and LocalService'
    Assert-That (Test-ErrorMessage { Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -Arguments @('--redact', '%USERNAME%') -WorkingDirectory $staging } 'percent sign') 'task arguments refuse a percent sign'
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -WhatIf
    Assert-That ($record.state -ceq 'not run') 'Invoke-PerfyStagedTask -WhatIf registers nothing'
    Assert-That (Test-ErrorMessage { Invoke-PerfyStagedTask -Staging $staging -Exe $src -WhatIf } 'bundle\payload') 'an executable outside the payload is refused'
    # M9.18: -OutputFile runs the same command line through System32 cmd.exe with its output redirected.
    $out = Join-Path $staging 'results\console.txt'
    $captured = Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -Arguments @('--console', '--pawnio-dir', 'C:\Program Files\PawnIO') -WorkingDirectory $staging -OutputFile $out
    $exec = ([xml]$captured.XmlText).Task.Actions.Exec
    Assert-That ($exec.Command -ceq (Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe')) ('the captured task runs System32 cmd.exe: ' + $exec.Command)
    Assert-That ($exec.Arguments -ceq ('/d /s /c ""' + $exe + '" --console --pawnio-dir "C:\Program Files\PawnIO" 1>"' + $out + '" 2>&1"')) ('the captured command line: ' + $exec.Arguments)
    Assert-That (Test-ErrorMessage { Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -Arguments @('a&b') -WorkingDirectory $staging -OutputFile $out } 'metacharacter') 'a cmd.exe metacharacter is refused'
    Assert-That (Test-ErrorMessage { Get-PerfyTaskDefinition -Service $scheduler -Exe $exe -WorkingDirectory $staging -OutputFile ($out + '.log') } 'plain local .txt') 'only a .txt output file'
    Assert-That (Test-ErrorMessage { Invoke-PerfyStagedTask -Staging $staging -Exe $exe -OutputFile (Join-Path $staging 'console.txt') -WhatIf } 'results') 'an output file outside results is refused'

    # SG1A-F05: the wait covers the start and the end of the task; a task that does not start or end in
    # time is stopped and its processes are ended. SG5-F02: the cleanup runs after every wait ($kill finds
    # nothing left, $leftKill ends a process).
    $kills = New-Object System.Collections.ArrayList
    $kill = { $null = $kills.Add('kill'); return '' }.GetNewClosure()
    $leftKill = { $null = $kills.Add('kill'); return 'ended 1234' }.GetNewClosure()
    $fake = Get-FakeTask -Sequence @(2, 2, 3, 4, 4, 3) -Result 0
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'finished') -and ($wait.exitCode -eq 0) -and $wait.started -and ($kills.Count -eq 1) -and ($wait.killed -ceq '') -and ($fake.Log.stops -eq 0)) ('a queued task is waited for until it ran and ended, then its cleanup finds nothing: ' + ($wait | ConvertTo-Json -Compress))
    # SG5-F02: the scheduler's time limit (or a run whose direct process ended first) leaves the task
    # "finished" with a process of the task still running: it is ended, and the run is not a completed one.
    $kills.Clear()
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -Result 0x41306
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $leftKill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'finished with processes left') -and ($wait.killed -ceq 'ended 1234') -and ($kills.Count -eq 1) -and ($wait.exitCode -eq 0x41306)) ('a finished task with a process left is cleaned up and not finished: ' + ($wait | ConvertTo-Json -Compress))
    $leftRecord = [pscustomobject]@{ state = $wait.state; exitCode = 0; deleted = $true }
    Assert-That (-not (Test-PerfyStagedTaskRecord -Record $leftRecord)) 'a run with a process left is not complete'
    Assert-That ([bool](Get-PerfyTaskStopReason -Record $leftRecord)) 'a run with a process left stops the batch'
    $fake = Get-FakeTask -Sequence @(3) -Result 5 -RanBetweenPolls
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'finished') -and ($wait.exitCode -eq 5)) 'a task that ran between two polls is finished, with its exit code'
    $kills.Clear()
    $fake = Get-FakeTask -Sequence @(2) -Result 0x41303
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 1 -TimeoutSeconds 5 -StopSeconds 1 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'not started') -and ($wait.exitCode -eq -1) -and ($fake.Log.stops -eq 1) -and ($kills.Count -eq 1)) ('a task still queued is not reported finished; it is stopped and its processes ended: ' + ($wait | ConvertTo-Json -Compress))
    $fake = Get-FakeTask -Sequence @(4) -Result 0x41301
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $leftKill -StartSeconds 5 -TimeoutSeconds 1 -StopSeconds 1 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'timeout') -and ($fake.Log.stops -eq 1) -and ($kills.Count -eq 2) -and ($wait.killed -ceq 'ended 1234')) ('a task running past its limit is stopped and its processes ended: ' + ($wait | ConvertTo-Json -Compress))
    $fake = Get-FakeTask -Sequence @(4) -Unstoppable
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 1 -StopSeconds 1 -PollMilliseconds 10
    Assert-That (($wait.state -ceq 'timeout') -and ($kills.Count -eq 3)) 'a task that ignores Stop still has its processes ended'
    # SG1S-F02: a result that cannot be read is no exit code 0 ([int64]$null would be 0).
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -ResultUnreadable
    Assert-That (Test-ErrorMessage { Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10 } 'result could not be read') 'an unreadable task result is refused'

    # The whole runner with a stand-in scheduler: deletion read back, failures recorded.
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -Result 0
    $fakeScheduler = Get-FakeScheduler -Real $scheduler -Task $fake
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler $fakeScheduler -TestKill $kill
    Assert-That (($record.state -ceq 'finished') -and ($record.deleted -eq $true) -and ($fake.Log.runs -eq 1)) ('a completed run is deleted and read back: ' + ($record | ConvertTo-Json -Compress))
    Assert-That (Test-PerfyStagedTaskRecord -Record $record) 'a finished, deleted run with exit code 0 is complete'
    # SG5-F02: the scheduler's limit is above the step's wait and its stop window, so the step's own timeout
    # path (stop, then the cleanup of the process tree) runs first.
    $limit = 0
    if ($fakeScheduler.Folder.Log.limit -cmatch '\APT([0-9]+)S\z') { $limit = [int]$Matches[1] }
    Assert-That (($limit -eq $record.limitSeconds) -and ($record.waitSeconds -eq 630) -and ($limit -ge ($record.waitSeconds + 30 + 30))) ('the task limit ' + $fakeScheduler.Folder.Log.limit + ' is above the wait ' + $record.waitSeconds + ' and the stop window')
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -Result 0
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler (Get-FakeScheduler -Real $scheduler -Task $fake -DeleteFails) -TestKill $kill
    Assert-That (($record.deleted -eq $false) -and $record.state.Contains('task deletion failed') -and $record.state.Contains('still registered')) ('a failed deletion is recorded: ' + $record.state)
    Assert-That (-not (Test-PerfyStagedTaskRecord -Record $record)) 'a run whose task was not deleted is not complete'
    $fake = Get-FakeTask -Sequence @(2)
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -StartSeconds 1 -TestScheduler (Get-FakeScheduler -Real $scheduler -Task $fake) -TestKill $kill
    Assert-That (($record.state -ceq 'not started') -and ($record.deleted -eq $true) -and ($fake.Log.stops -eq 1)) ('a task that never starts is stopped and deleted: ' + ($record | ConvertTo-Json -Compress))
    Assert-That (-not (Test-PerfyStagedTaskRecord -Record $record)) 'a task that never started is not complete'
    # SG1S-F02: the wait throws after the start (a failed State read). The task is stopped, its processes are
    # ended and it is deleted before the error, which carries the record, reaches the caller.
    $kills = New-Object System.Collections.ArrayList
    $countKill = { $null = $kills.Add('kill'); return 'ended 4321' }.GetNewClosure()
    $fake = Get-FakeTask -Sequence @(4) -ThrowAfterStart
    $fakeScheduler = Get-FakeScheduler -Real $scheduler -Task $fake
    $message = ''
    try { $null = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler $fakeScheduler -TestKill $countKill } catch { $message = $_.Exception.Message }
    Assert-That ($message.Contains('the task state could not be read') -and $message.Contains('"deleted":true') -and $message.Contains('ended 4321')) ('the failure is rethrown with the record: ' + $message)
    Assert-That (($fake.Log.stops -eq 1) -and ($kills.Count -eq 1) -and $fakeScheduler.Folder.Log.deleted) ('one Stop, one kill and the deletion after the exception: stops ' + $fake.Log.stops + ', kills ' + $kills.Count)
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -Result 0
    $kills.Clear()
    $quietKill = { $null = $kills.Add('kill'); return '' }.GetNewClosure()
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler (Get-FakeScheduler -Real $scheduler -Task $fake) -TestKill $quietKill
    Assert-That (($fake.Log.stops -eq 0) -and ($kills.Count -eq 1) -and (Test-PerfyStagedTaskRecord -Record $record)) ('a finished run is not stopped; its cleanup runs once and finds nothing: ' + ($record | ConvertTo-Json -Compress))
    # SG5-F02: a finished run with a process left (the scheduler stopped cmd.exe only) is cleaned up, deleted,
    # and stops the batch.
    $fake = Get-FakeTask -Sequence @(2, 4, 3) -Result 0
    $kills.Clear()
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler (Get-FakeScheduler -Real $scheduler -Task $fake) -TestKill $countKill
    Assert-That (($record.state -ceq 'finished with processes left') -and ($record.killed -ceq 'ended 4321') -and ($record.deleted -eq $true) -and ($kills.Count -eq 1)) ('a finished run with a process left is recorded: ' + ($record | ConvertTo-Json -Compress))
    Assert-That ([bool](Get-PerfyTaskStopReason -Record $record)) 'a finished run with a process left stops the batch'
    # M9.18: -While runs once while the task runs, after -WhileAfterSeconds; its output or failure is recorded.
    $calls = New-Object System.Collections.ArrayList
    $fake = Get-FakeTask -Sequence @(2, 4, 4, 4, 4, 3) -Result 0
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10 -While { $null = $calls.Add(1); 'observed' }.GetNewClosure()
    Assert-That (($wait.while -ceq 'observed') -and ($calls.Count -eq 1) -and ($wait.state -ceq 'finished')) ('the observation runs once while the task runs: ' + ($wait | ConvertTo-Json -Compress))
    $fake = Get-FakeTask -Sequence @(2, 4, 4, 3) -Result 0
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10 -While { throw 'no helper' }
    Assert-That ($wait.while -ceq 'failed: no helper') ('a failed observation is recorded, not thrown: ' + $wait.while)
    $fake = Get-FakeTask -Sequence @(3) -Result 0 -RanBetweenPolls
    $wait = Wait-PerfyTaskRun -Task $fake -Kill $kill -StartSeconds 5 -TimeoutSeconds 5 -PollMilliseconds 10 -While { 'late' }
    Assert-That ($null -eq $wait.while) 'no observation of a task that already ended'
    $fake = Get-FakeTask -Sequence @(2, 4, 4, 3) -Result 0
    $record = Invoke-PerfyStagedTask -Staging $staging -Exe $exe -TestScheduler (Get-FakeScheduler -Real $scheduler -Task $fake) -While { 'seen' }
    Assert-That ($record.while -ceq 'seen') 'the runner records the observation'
    # Task records that stop the batch: not finished, or not deleted; a finished run with another exit code
    # and a -WhatIf record do not.
    $stopCases = @(
        @(@{ state = 'finished'; exitCode = 0; deleted = $true }, $false),
        @(@{ state = 'finished'; exitCode = 6; deleted = $true }, $false),
        @(@{ state = 'not run'; exitCode = -1; deleted = $null }, $false),
        @(@{ state = 'timeout'; exitCode = -1; deleted = $true }, $true),
        @(@{ state = 'not started'; exitCode = -1; deleted = $true }, $true),
        @(@{ state = 'finished'; exitCode = 0; deleted = $false }, $true)
    )
    foreach ($case in $stopCases) {
        $reason = Get-PerfyTaskStopReason -Record ([pscustomobject]$case[0])
        Assert-That ([bool]$reason -eq $case[1]) ('stop reason for ' + ($case[0] | ConvertTo-Json -Compress) + ': ' + $reason)
    }

    # Stop-PerfyStagedProcess ends the processes of exactly that image (here a renamed copy of cmd.exe).
    $loop = Join-Path $root ('perfy-kill-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.exe')
    [System.IO.File]::Copy((Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'), $loop)
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $loop
    $info.Arguments = '/d /c "for /l %i in (0,0,1) do rem"'
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $looping = [System.Diagnostics.Process]::Start($info)
    try {
        Start-Sleep -Milliseconds 300
        Assert-That ((Stop-PerfyStagedProcess -Path $loop -WhatIf) -ceq '') 'Stop-PerfyStagedProcess -WhatIf ends nothing'
        Assert-That (-not $looping.HasExited) 'the process still runs after -WhatIf'
        $ended = Stop-PerfyStagedProcess -Path $loop
        Assert-That ($ended -ceq ('ended ' + $looping.Id)) ('the staged image process is ended: ' + $ended)
        Assert-That ($looping.WaitForExit(10000)) 'the process has exited'
        Assert-That ((Stop-PerfyStagedProcess -Path $loop) -ceq '') 'nothing left to end'
    }
    finally {
        # Kill() throws under Windows PowerShell 5.1 when the process has just exited (BC-1170).
        if (-not $looping.HasExited) { try { $looping.Kill() } catch [System.InvalidOperationException] { $null = $_ } }
        $looping.Dispose()
    }
    # SG5-F02: the task's whole tree. System32 cmd.exe (the -OutputFile wrapper) runs the staged image, which
    # starts a second process of the image (as the console broker starts its helper); the innermost waits on
    # standard input. Ended through the wrapper, or after the wrapper alone was ended (what the scheduler's
    # stop does), no process of the tree is left.
    # BC-2945: Windows PowerShell 5.1 gives a child's redirected standard input the console's input encoding with
    # its preamble. Under a UTF-8 console (code page 65001) the innermost process receives a byte-order mark at
    # its start and "set /p" returns at once, so the tree ends before it is counted. The same encoding without a
    # preamble sends nothing. Without a console the encoding cannot be set and stays as it is.
    if (@([Console]::InputEncoding.GetPreamble()).Count -gt 0) {
        try { [Console]::InputEncoding = New-Object System.Text.UTF8Encoding $false } catch [System.IO.IOException] { $null = $_ }
    }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $countStaged = { @(Get-CimInstance -ClassName Win32_Process -Filter ("ExecutablePath = '" + $loop.Replace('\', '\\') + "'")).Count }.GetNewClosure()
    $startTree = {
        $tree = New-Object System.Diagnostics.ProcessStartInfo
        $tree.FileName = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
        $tree.Arguments = '/d /s /c ""' + $loop + '" /d /c ""' + $loop + '" /d /c set /p x=""'
        $tree.UseShellExecute = $false
        $tree.CreateNoWindow = $true
        $tree.RedirectStandardInput = $true
        # The renamed cmd.exe finds no message resources: its few lines stay out of the test output.
        $tree.RedirectStandardOutput = $true
        $tree.RedirectStandardError = $true
        $p = [System.Diagnostics.Process]::Start($tree)
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while (((& $countStaged) -lt 2) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Milliseconds 100 }
        return $p
    }.GetNewClosure()
    foreach ($case in 'through the wrapper', 'after the wrapper alone was ended') {
        $wrapper = & $startTree
        try {
            Assert-That ((& $countStaged) -eq 2) ('the test tree runs two processes of the staged image (' + $case + ')')
            if ($case -ceq 'after the wrapper alone was ended') {
                # The wrapper may already have exited under load; Kill() then throws under 5.1 (BC-1170).
                if (-not $wrapper.HasExited) { try { $wrapper.Kill() } catch [System.InvalidOperationException] { $null = $_ } }
                $null = $wrapper.WaitForExit(10000)
                Start-Sleep -Milliseconds 300
                Assert-That ((& $countStaged) -eq 2) 'ending the direct process alone leaves the processes it started running (BC-34)'
            }
            $ended = Stop-PerfyStagedProcess -Path $loop
            Assert-That ($ended -cmatch '\Aended [0-9]+, [0-9]+') ('the processes of the tree are reported (' + $case + '): ' + $ended)
            if ($case -ceq 'through the wrapper') { Assert-That ($ended.Contains([string]$wrapper.Id)) ('the wrapper is ended: ' + $ended) }
            Assert-That ($wrapper.WaitForExit(10000)) ('the wrapper has exited (' + $case + ')')
            $deadline = [DateTime]::UtcNow.AddSeconds(10)
            while (((& $countStaged) -gt 0) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Milliseconds 100 }
            Assert-That ((& $countStaged) -eq 0) ('no process of the staged image is left (' + $case + ')')
        }
        finally {
            if (-not $wrapper.HasExited) { $null = Stop-PerfyProcessTree -Process $wrapper }
            $null = Stop-PerfyStagedProcess -Path $loop
            $wrapper.Dispose()
        }
    }
    # R4-F07: a process that is gone when the cleanup reaches it counts as ended only when the listing leads from it
    # to a tree this call ended. Process IDs 3 and 7 are never used (Windows process IDs are multiples of 4), so the
    # listed entries below are processes that ended between the listing and the cleanup.
    $gone = { param([int]$Id, [int]$Parent) [ordered]@{ id = $Id; parentId = $Parent; name = [System.IO.Path]::GetFileName($loop); created = [DateTime]::UtcNow.AddSeconds(-5) } }.GetNewClosure()
    $alone = [ordered]@{ path = $loop; wrappers = @(); staged = @((& $gone 3 4)) }
    Assert-That ((Stop-PerfyListedProcess -List $alone) -ceq '') 'a staged process that exited by itself after a finished run is not reported as left'
    $wrapper = & $startTree
    try {
        $list = Get-PerfyStagedProcessList -Path $loop
        Assert-That ((@($list.wrappers).Count -eq 1) -and (@($list.staged).Count -eq 2)) ('the listing has the wrapper and the two staged processes: ' + ($list | ConvertTo-Json -Compress -Depth 4))
        $inner = @($list.staged | Where-Object { [int]$_.parentId -ne $wrapper.Id })
        # W2PR-F06: a listing without the inner staged process (a tree not started within the 20 s of startTree, seen
        # under load in Windows PowerShell 5.1) fails this case like the assertion above, instead of an index error
        # that ends the file before its later checks.
        if ($inner.Count -eq 0) {
            Assert-That $false ('the listing has the inner staged process: ' + ($list | ConvertTo-Json -Compress -Depth 4))
        }
        else {
            $list.staged = @($list.staged) + @((& $gone 3 ([int]$inner[0].id)), (& $gone 7 4))
            $ended = Stop-PerfyListedProcess -List $list
            Assert-That ($ended -cmatch ', 3(,|\z)') ('a gone child of a tree this call ended is reported: ' + $ended)
            Assert-That ($ended -cnotmatch ', 7(,|\z)') ('a gone process outside every tree this call ended is not reported: ' + $ended)
            Assert-That ($ended.Contains([string]$wrapper.Id)) ('the wrapper is ended: ' + $ended)
        }
    }
    finally {
        if (-not $wrapper.HasExited) { $null = Stop-PerfyProcessTree -Process $wrapper }
        $null = Stop-PerfyStagedProcess -Path $loop
        $wrapper.Dispose()
    }

    # --- The whole probe step with -WhatIf --------------------------------------------------------------
    $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash
    [System.IO.File]::WriteAllText((Join-Path $staging 'bundle\STAGE.txt'), "step: probe-service`ncommit: 0`n" + $sha + "  payload/perfy-probe.exe`n")
    $stepData = Join-Path $root 'StepData'
    $stepFiles = Join-Path $root 'StepFiles'
    $null = New-Item -ItemType Directory -Path $stepData, $stepFiles
    $result = Initialize-PerfyResult -Name 'test'
    if ($perfyInstalled) {
        # The installed service's SID is a member of 558 and 559, and a service named Perfy exists: refused first.
        $refused = $false
        try { Invoke-PerfyProbeServiceStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -ProgramData $stepData -ProgramFiles $stepFiles -WhatIf }
        catch { $refused = ($_.Exception.Message -match 'already a member|already exists') }
        Assert-That $refused 'the probe-service step is refused next to an installed Perfy service'
        Assert-That ((@(Get-ChildItem -LiteralPath $stepData -Force).Count + @(Get-ChildItem -LiteralPath $stepFiles -Force).Count) -eq 0) 'the refused step creates no folder'
        $result = Initialize-PerfyResult -Name 'test'
    }
    else {
    Invoke-PerfyProbeServiceStep -Result $result -Staging $staging -ReaderSid $me -ResultFolder $root -ProgramData $stepData -ProgramFiles $stepFiles -WhatIf
    $stepNames = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That ($stepNames -ceq 'probe-folder,probe-image,probe-vaccount-none,probe-vaccount-558,probe-vaccount-559,probe-system-dropped,cleanup,no-service-sid-member,service-removed,folders-removed') ('step names: ' + $stepNames)
    Assert-That (@($result.steps | Where-Object { -not $_.ok }).Count -eq 0) ('-WhatIf steps ok: ' + (@($result.steps | Where-Object { -not $_.ok } | ForEach-Object { $_.name + '=' + $_.detail }) -join '; '))
    Assert-That ((@(Get-ChildItem -LiteralPath $stepData -Force).Count + @(Get-ChildItem -LiteralPath $stepFiles -Force).Count) -eq 0) 'the -WhatIf step creates no folder'
    Assert-That ($null -eq (Get-PerfyServiceConfig)) 'the -WhatIf step creates no service'
    }
    # Paths under the test's temporary folder contain the profile name; real runs use ProgramData.
    $json = ($result | ConvertTo-Json -Depth 8).Replace((ConvertTo-Json $root).Trim('"'), '<root>')
    foreach ($n in $names) {
        if ($n.Length -ge 3) { Assert-That (-not $json.Contains($n)) 'the result record carries no reader name' }
    }

    # --- Batch parts (SG1A-F03): a part that reports a side effect stops the batch -------------------------
    $result = Initialize-PerfyResult -Name 'test'
    $ran = New-Object System.Collections.ArrayList
    $parts = @(
        @{ name = 'one'; block = { $null = $ran.Add('one'); throw 'boom' }.GetNewClosure() },
        @{ name = 'two'; block = { $null = $ran.Add('two'); $result['stopBatch'] = 'side effect' }.GetNewClosure() },
        @{ name = 'three'; block = { $null = $ran.Add('three') }.GetNewClosure() },
        @{ name = 'four'; block = { $null = $ran.Add('four') }.GetNewClosure() }
    )
    Invoke-PerfyBatchPart -Result $result -Part $parts
    Assert-That (($ran -join ',') -ceq 'one,two') ('parts after a stop do not run: ' + ($ran -join ','))
    $names = @($result.steps | ForEach-Object { $_.name + '=' + $_.ok }) -join ','
    Assert-That ($names -ceq 'one-exception=False,batch-stopped=False') ('batch steps: ' + $names)
    Assert-That (@($result.steps)[1].detail -ceq 'side effect; skipped: three, four') ('stop detail: ' + @($result.steps)[1].detail)

    # --- rm_probe step (SG1-08, SG1-12) -------------------------------------------------------------------
    $pins = [ordered]@{
        SdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'; DriverService = 'AMDRyzenMasterDriverV32'
        DriverSha256 = ('A' * 64); DeviceSha256 = ('B' * 64); DeviceVersion = '3.1.1.5478'
        PlatformSha256 = ('C' * 64); PlatformVersion = '3.1.1.5478'; Signer = 'Advanced Micro Devices, Inc.'
    }
    Assert-That (@(Test-PerfyRmProbePin -Pins $pins).Count -eq 0) 'a complete pin set is accepted'
    $empty = [ordered]@{ SdkDir = ''; DriverService = ''; DriverSha256 = ''; DeviceSha256 = ''; DeviceVersion = ''; PlatformSha256 = ''; PlatformVersion = ''; Signer = '' }
    Assert-That (@(Test-PerfyRmProbePin -Pins $empty).Count -eq 8) 'every empty pin is reported'
    $badCases = @(
        @('SdkDir', 'relative\bin'), @('SdkDir', 'C:\SDK\'), @('DriverService', 'a b'), @('DriverSha256', 'XYZ'),
        @('DeviceVersion', '3.1.1'), @('Signer', 'a"b'),
        # SG1A-F02: the DLLs are in the SDK's bin folder, not in the SDK folder.
        @('SdkDir', 'C:\Program Files\AMD\RyzenMasterMonitoringSDK'), @('SdkDir', 'C:\SDK\bin-prebuilt')
    )
    foreach ($case in $badCases) {
        $bad = [ordered]@{}
        foreach ($k in $pins.Keys) { $bad[$k] = $pins[$k] }
        $bad[$case[0]] = $case[1]
        Assert-That (@(Test-PerfyRmProbePin -Pins $bad).Count -eq 1) ('pin refused: ' + $case[0])
    }
    Assert-That (((Test-PerfyRmProbePin -Pins $pins) -join ';') -ceq '') 'SdkDir ending in \bin is accepted'
    $bad = [ordered]@{}
    foreach ($k in $pins.Keys) { $bad[$k] = $pins[$k] }
    $bad.SdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK'
    Assert-That ((Test-PerfyRmProbePin -Pins $bad) -join ';').Contains('bin folder') 'SdkDir without \bin is refused as not the bin folder'
    # Pin blocks are read through the parser: literal strings only, the eight names in order.
    $pinScript = Join-Path $root 'pins.ps1'
    $block = "`$Pins = [ordered]@{`r`n    SdkDir          = 'C:\SDK\bin'`r`n    DriverService   = 'Drv'`r`n    DriverSha256    = ''`r`n    DeviceSha256    = ''`r`n    DeviceVersion   = ''`r`n    PlatformSha256  = ''`r`n    PlatformVersion = ''`r`n    Signer          = 'A B'`r`n}`r`n"
    [System.IO.File]::WriteAllText($pinScript, $block)
    $read = Get-PerfyRmProbePinBlock -Path $pinScript
    Assert-That (($read.SdkDir -ceq 'C:\SDK\bin') -and ($read.Signer -ceq 'A B') -and ($read.DeviceSha256 -ceq '')) 'a literal pin block is read'
    [System.IO.File]::WriteAllText($pinScript, $block.Replace("'Drv'", '$env:AMDRMSDKPATH'))
    Assert-That (Test-ErrorMessage { Get-PerfyRmProbePinBlock -Path $pinScript } 'not a single-quoted string constant') 'a pin from the environment is refused'
    [System.IO.File]::WriteAllText($pinScript, $block.Replace('Signer ', 'Signer2'))
    Assert-That (Test-ErrorMessage { Get-PerfyRmProbePinBlock -Path $pinScript } 'pin names differ') 'an unknown pin name is refused'
    [System.IO.File]::WriteAllText($pinScript, $block + $block)
    Assert-That (Test-ErrorMessage { Get-PerfyRmProbePinBlock -Path $pinScript } 'exactly once') 'a second assignment is refused'
    # M0b.5b: variant lists follow rm_probe's own rules; the default is the batch-1 set.
    Assert-That (@(Test-PerfyRmProbeVariant -Variant @('enabled-set', 'strict')).Count -eq 0) 'the batch-1 variants are valid'
    Assert-That (@(Test-PerfyRmProbeVariant -Variant @('enabled-set', 'no-com-preset', 'base-priority', 'relaxed', 'dyncode')).Count -eq 0) 'the batch-2 variants are valid'
    Assert-That (@(Test-PerfyRmProbeVariant -Variant @('enabled-set', 'preload')).Count -eq 0) 'the batch-3 variants (control, then the BC-64 preload) are valid'
    Assert-That ((Test-PerfyRmProbeVariant -Variant @('enabled-set', 'nope')) -join ';').Contains('unknown variant nope') 'an unknown variant is refused'
    Assert-That ((Test-PerfyRmProbeVariant -Variant @('relaxed', 'relaxed')) -join ';').Contains('given twice') 'a repeated variant is refused'
    Assert-That ((Test-PerfyRmProbeVariant -Variant @('strict', 'dyncode')) -join ';').Contains('diagnostic variant') 'a list of compatibility runs only is refused'
    Assert-That ((Test-PerfyRmProbeVariant -Variant @()) -join ';').Contains('diagnostic variant') 'an empty list is refused'
    $run = @(Get-PerfyRmProbeArgument -Pins $pins -OutDir 'C:\x')
    Assert-That (($run[-2] -ceq '--variants') -and ($run[-1] -ceq 'enabled-set,strict')) ('default variants argument: ' + ($run -join ' '))
    $run = @(Get-PerfyRmProbeArgument -Pins $pins -OutDir 'C:\x' -Variant @('enabled-set', 'relaxed'))
    Assert-That ($run[-1] -ceq 'enabled-set,relaxed') ('variants argument: ' + ($run -join ' '))
    Assert-That (Test-ErrorMessage { Get-PerfyRmProbeArgument -Pins $pins -OutDir 'C:\x' -Variant @('a b') } 'variants are not usable') 'a malformed variant never reaches the command line'
    Assert-That ((@(Get-PerfyRmProbeResultFile -Variant @('enabled-set', 'relaxed')) -join ',') -ceq 'rm-probe.json,helper-enabled-set.json,helper-relaxed.json,rapl.csv') 'the result files follow the variants'
    $check = @(Get-PerfyRmProbeArgument -Pins $pins -CheckPins)
    Assert-That (($check[0] -ceq '--check-pins') -and ($check -notcontains '--out-dir') -and ($check -contains $pins.SdkDir)) ('check-pins arguments: ' + ($check -join ' '))
    $rmExe = Join-Path $payload 'rm_probe.exe'
    [System.IO.File]::WriteAllText($rmExe, 'not a real executable')
    $rmData = Join-Path $root 'RmData'
    $null = New-Item -ItemType Directory -Path $rmData
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $empty -ProgramData $rmData -WhatIf } 'pins are not usable') 'the step refuses empty pins'
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $pins -ProgramData $rmData -WhatIf
    $stepNames = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That ($stepNames -ceq 'rm-probe-folder,rm-probe,rm-probe-cleanup') ('rm_probe step names: ' + $stepNames)
    Assert-That ($result.rmProbe.task.state -ceq 'not run') 'the -WhatIf rm_probe step registers no task'
    Assert-That ((@($result.rmProbe.variants) -join ',') -ceq 'enabled-set,strict') 'the step records the default variants'
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $pins -Variant @('strict') -ProgramData $rmData -WhatIf } 'variants are not usable') 'the step refuses a list without a diagnostic variant'
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $pins -Variant @('enabled-set', 'no-com-preset', 'base-priority', 'relaxed', 'dyncode') -ProgramData $rmData -WhatIf
    Assert-That ((@($result.rmProbe.copied) -join ',') -ceq 'rm-probe.json,helper-enabled-set.json,helper-no-com-preset.json,helper-base-priority.json,helper-relaxed.json,helper-dyncode.json,rapl.csv') ('-WhatIf copies of the batch-2 files: ' + (@($result.rmProbe.copied) -join ','))
    Assert-That (@(Get-ChildItem -LiteralPath $rmData -Force).Count -eq 0) 'the -WhatIf rm_probe step creates no folder'
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $pins -Variant @('enabled-set', 'preload') -IdleSeconds 20 -LoadSeconds 20 -ProgramData $rmData -WhatIf
    Assert-That ((@($result.rmProbe.copied) -join ',') -ceq 'rm-probe.json,helper-enabled-set.json,helper-preload.json,rapl.csv') ('-WhatIf copies of the batch-3 files: ' + (@($result.rmProbe.copied) -join ','))
    Assert-That (@($result.steps | Where-Object { -not $_.ok }).Count -eq 0) 'the -WhatIf batch-3 rm_probe step passes'

    # --- M0b.5c: the workstation diagnostic parts (batch 3) ----------------------------------------------------
    Assert-That (@(Test-PerfyWkstaConfig -Config @('C0', 'C1', 'C2', 'C3', 'C4', 'C5', 'P0', 'P1', 'P2', 'P3', 'P4', 'P5', 'U4') -Part System).Count -eq 0) 'the batch-3 SYSTEM configurations are valid'
    Assert-That (@(Test-PerfyWkstaConfig -Config @('C7', 'C8', 'P7', 'P8') -Part Admin).Count -eq 0) 'the batch-3 administrator configurations are valid'
    Assert-That ((Test-PerfyWkstaConfig -Config @('C7') -Part System) -join ';').Contains('not a System configuration') 'an administrator configuration is refused in the SYSTEM part'
    Assert-That ((Test-PerfyWkstaConfig -Config @('C1') -Part Admin) -join ';').Contains('not a Admin configuration') 'a SYSTEM configuration is refused in the administrator part'
    Assert-That ((Test-PerfyWkstaConfig -Config @('C6') -Part System) -join ';').Contains('C6') 'C6 is not defined'
    Assert-That ((Test-PerfyWkstaConfig -Config @('K-SeTcbPrivilege') -Part System) -join ';').Contains('K-SeTcbPrivilege') 'sweep IDs come from --sweep only'
    Assert-That ((Test-PerfyWkstaConfig -Config @('C1', 'C1') -Part System) -join ';').Contains('given twice') 'a repeated configuration is refused'
    Assert-That ((Test-PerfyWkstaConfig -Config @() -Part System) -join ';').Contains('empty') 'an empty list is refused'
    $wkArgs = @(Get-PerfyWkstaDiagArgument -OutFile 'C:\x\wksta-system.json' -Config @('C1', 'P4') -Part System -Sweep)
    Assert-That (($wkArgs -join ' ') -ceq '--wksta-diag C:\x\wksta-system.json --configs C1,P4 --sweep') ('wksta arguments: ' + ($wkArgs -join ' '))
    $wkArgs = @(Get-PerfyWkstaDiagArgument -OutFile 'C:\x\a.json' -Config @('C7') -Part Admin)
    Assert-That ($wkArgs -notcontains '--sweep') 'no --sweep unless asked'
    Assert-That (Test-ErrorMessage { Get-PerfyWkstaDiagArgument -OutFile 'C:\x\a.json' -Config @('C1 C2') -Part System } 'not usable') 'a malformed configuration never reaches the command line'
    $wkEnv = Get-PerfyWkstaEnvironment
    Assert-That ((@($wkEnv.Keys) -join ',') -ceq 'SystemRoot,SystemDrive,PATH') ('the administrator part environment is built from scratch: ' + (@($wkEnv.Keys) -join ','))
    Assert-That ($wkEnv.PATH -ceq ($wkEnv.SystemRoot + '\System32;' + $wkEnv.SystemRoot)) 'System32-only PATH'

    # The SYSTEM part with -WhatIf: no folder, no task, the result file planned.
    $wkData = Join-Path $root 'WkstaData'
    $null = New-Item -ItemType Directory -Path $wkData
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyWkstaSystemStep -Result $result -Staging $staging -ResultFolder $root -Sweep -ProgramData $wkData -WhatIf
    $wkNames = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That ($wkNames -ceq 'wksta-system-folder,wksta-system,wksta-system-cleanup') ('wksta-system step names: ' + $wkNames)
    Assert-That (@($result.steps | Where-Object { -not $_.ok }).Count -eq 0) ('-WhatIf wksta-system steps ok: ' + (@($result.steps | Where-Object { -not $_.ok } | ForEach-Object { $_.name + '=' + $_.detail }) -join '; '))
    Assert-That ($result.wkstaSystem.task.state -ceq 'not run') 'the -WhatIf SYSTEM part registers no task'
    Assert-That ((@($result.wkstaSystem.configs) -join ',') -ceq 'C0,C1,C2,C3,C4,C5,P0,P1,P2,P3,P4,P5,U4') 'the SYSTEM part defaults to the batch-3 SYSTEM configurations'
    Assert-That ($result.wkstaSystem.sweep -and ((@($result.wkstaSystem.copied) -join ',') -ceq 'wksta-system.json')) 'the SYSTEM part sweeps and copies its one result file'
    Assert-That (@(Get-ChildItem -LiteralPath $wkData -Force).Count -eq 0) 'the -WhatIf SYSTEM part creates no folder'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $root 'wksta-system.json'))) 'the -WhatIf SYSTEM part copies nothing'
    # A refused configuration list is an exception of a part that starts tasks: it stops the batch.
    $ran = New-Object System.Collections.ArrayList
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyBatchPart -Result $result -Part @(
        @{ name = 'wksta-system'; block = { Invoke-PerfyWkstaSystemStep -Result $result -Staging $staging -ResultFolder $root -Config @('C7') -ProgramData $wkData -WhatIf }.GetNewClosure() },
        @{ name = 'wksta-admin'; block = { $null = $ran.Add('admin') }.GetNewClosure() }
    )
    $wkNames = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That (($ran.Count -eq 0) -and ($wkNames -ceq 'wksta-system-exception,batch-stopped') -and ([string]$result['stopBatch']).StartsWith('wksta-system failed: the wksta configurations are not usable')) ('a wksta-system exception stops the batch: ' + $wkNames + '; ' + $result['stopBatch'])

    # The administrator part with -WhatIf: nothing runs, no folder in the staging folder, arguments recorded.
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyWkstaAdminStep -Result $result -Staging $staging -ResultFolder $root -Sweep -WhatIf
    Assert-That ((@($result.steps | ForEach-Object { $_.name + '=' + $_.detail }) -join ',') -ceq 'wksta-admin=whatif') ('wksta-admin -WhatIf steps: ' + (@($result.steps | ForEach-Object { $_.name }) -join ','))
    Assert-That ((@($result.wkstaAdmin.arguments) -join ' ') -ceq ('--wksta-diag ' + (Join-Path $staging 'wksta\wksta-admin.json') + ' --configs C7,C8,P7,P8 --sweep')) ('wksta-admin arguments: ' + (@($result.wkstaAdmin.arguments) -join ' '))
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $staging 'wksta'))) 'the -WhatIf administrator part creates no folder'
    $result = Initialize-PerfyResult -Name 'test'
    Assert-That (Test-ErrorMessage { Invoke-PerfyWkstaAdminStep -Result $result -Staging $staging -ResultFolder $root -Config @('C4') -WhatIf } 'not usable') 'the administrator part refuses a SYSTEM configuration'
    Assert-That ($result.steps.Count -eq 0) 'a refused administrator part records no step and runs nothing'
    # M0b5C-F07: an exception in the administrator part stops the batch before the SDK part.
    $ran = New-Object System.Collections.ArrayList
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyBatchPart -Result $result -Part @(
        @{ name = 'wksta-admin'; block = { Invoke-PerfyWkstaAdminStep -Result $result -Staging $staging -ResultFolder $root -Config @('C4') -WhatIf }.GetNewClosure() },
        @{ name = 'rm-probe'; block = { $null = $ran.Add('rm-probe') }.GetNewClosure() }
    )
    $wkNames = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That (($ran.Count -eq 0) -and ($wkNames -ceq 'wksta-admin-exception,batch-stopped') -and ([string]$result['stopBatch']).StartsWith('wksta-admin failed: the wksta configurations are not usable')) ('a wksta-admin exception stops the batch: ' + $wkNames + '; ' + $result['stopBatch'])

    # --- SG1S-F02: a failed read never reads as "nothing" -----------------------------------------------------
    # Module functions do not see the step script's $ErrorActionPreference, so every CIM read in the module
    # names -ErrorAction Stop: a failed query throws instead of returning no process, service or member.
    $tokens = $null
    $errors = $null
    $moduleAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1'), [ref]$tokens, [ref]$errors)
    $cimReads = @($moduleAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and (@('Get-CimInstance', 'Get-CimAssociatedInstance') -contains $n.GetCommandName()) }, $true))
    $loose = @($cimReads | Where-Object { $_.Extent.Text -cnotmatch ' -ErrorAction Stop\z' } | ForEach-Object { $_.Extent.StartLineNumber })
    Assert-That (($cimReads.Count -ge 7) -and ($loose.Count -eq 0)) ('every CIM read in the module stops on an error (' + $cimReads.Count + ' reads; without: lines ' + ($loose -join ', ') + ')')
    # N4-W2P-02 (BC-2711): the same for the file-system reads (Get-ChildItem, Get-Item, Get-FileHash, Get-Acl): each
    # names its error action, Stop, or SilentlyContinue where a missing object is a valid answer and the code checks
    # for it; in the checks a staged step relies on (Assert-Perfy*) and in the elevated-test step, Stop only.
    $fsReads = @($moduleAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and (@('Get-ChildItem', 'Get-Item', 'Get-FileHash', 'Get-Acl') -contains $n.GetCommandName()) }, $true))
    $readAction = {
        param($Command)
        $elements = @($Command.CommandElements)
        for ($k = 0; $k -lt ($elements.Count - 1); $k++) {
            if (($elements[$k] -is [System.Management.Automation.Language.CommandParameterAst]) -and ($elements[$k].ParameterName -ceq 'ErrorAction')) { return $elements[$k + 1].Extent.Text }
        }
        return ''
    }
    $unnamed = @($fsReads | Where-Object { @('Stop', 'SilentlyContinue') -cnotcontains (& $readAction $_) } | ForEach-Object { $_.Extent.StartLineNumber })
    $guarded = @($fsReads | Where-Object {
            $f = $_.Parent
            while (($null -ne $f) -and -not ($f -is [System.Management.Automation.Language.FunctionDefinitionAst])) { $f = $f.Parent }
            ($null -ne $f) -and (($f.Name -clike 'Assert-Perfy*') -or ($f.Name -ceq 'Invoke-PerfyElevatedTestStep'))
        })
    $soft = @($guarded | Where-Object { (& $readAction $_) -cne 'Stop' } | ForEach-Object { $_.Extent.StartLineNumber })
    Assert-That (($fsReads.Count -ge 40) -and ($unnamed.Count -eq 0)) ('every file-system read in the module names its error action (' + $fsReads.Count + ' reads; without: lines ' + ($unnamed -join ', ') + ')')
    Assert-That (($guarded.Count -ge 9) -and ($soft.Count -eq 0)) ('the reads of the staged checks stop on an error (' + $guarded.Count + ' reads; not Stop: lines ' + ($soft -join ', ') + ')')
    # W2PR-F01 (BC-2711): the writes too (Copy-Item, Remove-Item, New-Item, New-Service): each names -ErrorAction
    # Stop, so a failed copy, deletion or creation stops the function instead of being counted as done.
    $writes = @($moduleAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and (@('Copy-Item', 'Remove-Item', 'New-Item', 'New-Service') -contains $n.GetCommandName()) }, $true))
    $softWrites = @($writes | Where-Object { (& $readAction $_) -cne 'Stop' } | ForEach-Object { $_.Extent.StartLineNumber })
    Assert-That (($writes.Count -ge 8) -and ($softWrites.Count -eq 0)) ('every write in the module stops on an error (' + $writes.Count + ' writes; not Stop: lines ' + ($softWrites -join ', ') + ')')
    # BC-34 (SG5-F02): a process is ended only with every process it started. Process.Kill appears only in
    # Stop-PerfyProcessTree (net.exe, for example, runs net1.exe as its child).
    $killCalls = @($moduleAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.InvokeMemberExpressionAst]) -and ($n.Member.Extent.Text -ceq 'Kill') }, $true))
    $outside = @($killCalls | Where-Object {
            $f = $_.Parent
            while (($null -ne $f) -and -not ($f -is [System.Management.Automation.Language.FunctionDefinitionAst])) { $f = $f.Parent }
            ($null -eq $f) -or ($f.Name -cne 'Stop-PerfyProcessTree')
        } | ForEach-Object { $_.Extent.StartLineNumber })
    Assert-That (($killCalls.Count -ge 2) -and ($outside.Count -eq 0)) ('Process.Kill only in Stop-PerfyProcessTree (' + $killCalls.Count + ' calls; elsewhere: lines ' + ($outside -join ', ') + ')')

    # --- SG1S-F02: an exception in a part that starts tasks stops the batch ----------------------------------
    # (here the rm_probe step with unusable pins and the probe step without STAGE.txt); an exception in another
    # part does not (part 'one' above).
    $emptyStaging = Join-Path $root 'PerfyAdmin-20261004T000000Z-89abcdef'
    $null = New-Item -ItemType Directory -Path (Join-Path $emptyStaging 'bundle')
    $ran = New-Object System.Collections.ArrayList
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyBatchPart -Result $result -Part @(
        @{ name = 'rm-probe'; block = { Invoke-PerfyRmProbeStep -Result $result -Staging $staging -ResultFolder $root -Pins $empty -ProgramData $rmData -WhatIf }.GetNewClosure() },
        @{ name = 'next'; block = { $null = $ran.Add('next') }.GetNewClosure() }
    )
    $names = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That (($ran.Count -eq 0) -and ($names -ceq 'rm-probe-exception,batch-stopped') -and ([string]$result['stopBatch']).StartsWith('rm-probe failed: the rm_probe pins are not usable')) ('an rm-probe exception stops the batch: ' + $names + '; ' + $result['stopBatch'])
    $result = Initialize-PerfyResult -Name 'test'
    Invoke-PerfyBatchPart -Result $result -Part @(
        @{ name = 'probe-service'; block = { Invoke-PerfyProbeServiceStep -Result $result -Staging $emptyStaging -ReaderSid $me -ResultFolder $root -ProgramData $stepData -ProgramFiles $stepFiles -WhatIf }.GetNewClosure() },
        @{ name = 'next'; block = { $null = $ran.Add('next') }.GetNewClosure() }
    )
    $names = @($result.steps | ForEach-Object { $_.name }) -join ','
    Assert-That (($ran.Count -eq 0) -and ($names -ceq 'probe-service-exception,batch-stopped') -and ([string]$result['stopBatch']).StartsWith('probe-service failed: ')) ('a probe-service exception stops the batch: ' + $names + '; ' + $result['stopBatch'])
    # N4-W2P-05 (BC-146): every Invoke-Perfy*Step that a step script runs as a batch part ({name; block}) stops the
    # batch on an exception: its function has a trap that calls Add-PerfyBatchStop.
    $partSteps = @{}
    foreach ($script in @(Get-ChildItem -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'steps') -Filter '*.ps1' -File)) {
        $scriptAst = [System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$tokens, [ref]$errors)
        foreach ($table in @($scriptAst.FindAll({ param($n) $n -is [System.Management.Automation.Language.HashtableAst] }, $true))) {
            $block = @($table.KeyValuePairs | Where-Object { $_.Item1.Extent.Text -ceq 'block' } | ForEach-Object { $_.Item2 })
            if (@($table.KeyValuePairs | Where-Object { $_.Item1.Extent.Text -ceq 'name' }).Count -ne 1 -or $block.Count -ne 1) { continue }
            foreach ($call in @($block[0].FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ([string]$n.GetCommandName() -clike 'Invoke-Perfy*Step') }, $true))) {
                $partSteps[$call.GetCommandName()] = $true
            }
        }
    }
    $untrapped = @($partSteps.Keys | Where-Object {
            $name = $_
            $traps = @($moduleAst.FindAll({ param($n) ($n -is [System.Management.Automation.Language.FunctionDefinitionAst]) -and ($n.Name -ceq $name) }, $true) | ForEach-Object { @($_.Body.EndBlock.Traps) } | Where-Object { $null -ne $_ })
            @($traps | Where-Object { @($_.Body.FindAll({ param($n) ($n -is [System.Management.Automation.Language.CommandAst]) -and ($n.GetCommandName() -ceq 'Add-PerfyBatchStop') }, $true)).Count -gt 0 }).Count -eq 0
        } | Sort-Object)
    Assert-That (($partSteps.Count -ge 5) -and ($untrapped.Count -eq 0)) ('every batch part stops the batch on an exception (' + $partSteps.Count + ' part steps; without: ' + ($untrapped -join ', ') + ')')
}
finally {
    Grant-TestOwnerAccess -Path $root -Sid $me
    Remove-Item -LiteralPath $root -Recurse -Force
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'ProbeBatch tests passed'
exit 0
