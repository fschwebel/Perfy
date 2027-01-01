# PerfyAdmin: helpers for staged elevated steps (see docs/design/security-architecture.md).
#
# Rules for every elevated step:
# - It runs only from <staging>\bundle, extracted from the hash-verified bundle by the bootstrap, and
#   first calls Assert-PerfyStaging and Assert-PerfyBundle. The entry script imports this module before
#   Assert-PerfyBundle runs, so the bundle check is this file's own code checking the other members (and this file
#   by its own reading): this file's integrity rests on the bootstrap's archive hash and on the staging folder, which
#   only SYSTEM and Administrators can write (R474-F7).
# - It never executes, imports, writes, deletes or re-ACLs anything under user-writable paths
#   (the repository, target, TEMP, user profiles).
# - It writes results only under <staging>\results, readable by the reader SID.
# - Module autoloading is off: the bootstrap imports the Microsoft modules it needs from $PSHOME.
# - Every CIM and file-system read names its error action (-ErrorAction Stop unless a missing object is a
#   valid answer): module functions do not see the step script's $ErrorActionPreference, so a read error would
#   otherwise be skipped and read as nothing (SG1S-F02, N4-W2P-02, BC-2711). Every Copy-Item, Remove-Item,
#   New-Item and New-Service names -ErrorAction Stop, so a failed write is never counted as done (W2PR-F01).
# This file is ASCII only and runs on Windows PowerShell 5.1 and PowerShell 7.

Set-StrictMode -Version 3.0
$PSModuleAutoLoadingPreference = 'None'

$script:StagingPattern = '\APerfyAdmin-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z'
$script:AdministratorsSid = 'S-1-5-32-544'

function Test-PerfyElevated {
    <#
    .SYNOPSIS
    Returns $true when the current process runs with an elevated administrator token.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param()
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Test-PerfySid {
    <#
    .SYNOPSIS
    Returns $true when the value is a local or domain account SID (S-1-5-21-...) or a Microsoft Entra ID account SID
    (S-1-12-1-..., item 211), four sub-authorities, ASCII digits only.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][string]$Sid)
    return ($Sid -cmatch '\AS-1-(5-21|12-1)-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z')
}

function Get-PerfyStagingSddl {
    <#
    .SYNOPSIS
    Returns the exact DACL (SDDL access part) of a staging folder for the given reader SID.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$ReaderSid)
    return 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;' + $ReaderSid + ')'
}

function Get-PerfyKnownFolder {
    <#
    .SYNOPSIS
    Returns the ProgramData or Program Files folder from the shell's known folders, never from an environment
    variable: a process started with a scratch environment (the elevated test runner, a task) has no
    ProgramData or ProgramFiles variable, and an empty default would reach GetFullPath or Join-Path (BC-62).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][ValidateSet('ProgramData', 'ProgramFiles')][string]$Name)
    $folder = if ($Name -ceq 'ProgramData') { [System.Environment+SpecialFolder]::CommonApplicationData } else { [System.Environment+SpecialFolder]::ProgramFiles }
    $path = [System.Environment]::GetFolderPath($folder)
    if ([string]::IsNullOrEmpty($path)) { throw ('the known folder ' + $Name + ' is not available') }
    return $path
}

function Assert-PerfyStaging {
    <#
    .SYNOPSIS
    Throws unless the path is a genuine staging folder: exact name directly under the root (ProgramData),
    not a reparse point, owned by Administrators, with the exact protected DACL.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root'
    if (-not (Test-PerfySid -Sid $ReaderSid)) { throw 'ReaderSid is not a local or domain account SID' }
    $item = Get-Item -LiteralPath $Staging -Force -ErrorAction Stop
    if (-not $item.PSIsContainer) { throw 'the staging path is not a folder' }
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw 'the staging folder is a reparse point' }
    if ($item.Name -cnotmatch $script:StagingPattern) { throw 'the staging folder name is not a staging name' }
    $parent = [System.IO.Path]::GetFullPath($item.Parent.FullName).TrimEnd('\')
    if ($parent -ne [System.IO.Path]::GetFullPath($Root).TrimEnd('\')) { throw 'the staging folder is not directly under ProgramData' }
    $acl = Get-Acl -LiteralPath $item.FullName -ErrorAction Stop
    if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $script:AdministratorsSid) {
        throw 'the staging folder is not owned by Administrators'
    }
    if ($acl.GetSecurityDescriptorSddlForm('Access') -cne (Get-PerfyStagingSddl -ReaderSid $ReaderSid)) {
        throw 'the staging folder DACL differs from the expected one'
    }
}

function Assert-PerfyBundle {
    <#
    .SYNOPSIS
    Throws unless the extracted bundle holds exactly the files listed in its STAGE.txt, each with the
    listed SHA-256, and no reparse point.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Bundle)
    $root = [System.IO.Path]::GetFullPath($Bundle).TrimEnd('\')
    $expected = @{}
    foreach ($line in [System.IO.File]::ReadAllLines((Join-Path $root 'STAGE.txt'))) {
        if ($line -cmatch '\A([0-9A-F]{64})  ([A-Za-z0-9._/-]+)\z') { $expected[$Matches[2]] = $Matches[1] }
    }
    if ($expected.Count -eq 0) { throw 'STAGE.txt lists no file' }
    $seen = @{}
    foreach ($item in (Get-ChildItem -LiteralPath $root -Recurse -Force -ErrorAction Stop)) {
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            throw ('reparse point in the bundle: ' + $item.Name)
        }
        if ($item.PSIsContainer) { continue }
        $relative = $item.FullName.Substring($root.Length + 1).Replace('\', '/')
        if ($relative -ceq 'STAGE.txt') { continue }
        if (-not $expected.ContainsKey($relative)) { throw ('file not listed in STAGE.txt: ' + $relative) }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName -ErrorAction Stop).Hash
        if ($hash -cne $expected[$relative]) { throw ('SHA-256 differs from STAGE.txt: ' + $relative) }
        $seen[$relative] = $true
    }
    foreach ($name in $expected.Keys) {
        if (-not $seen.ContainsKey($name)) { throw ('file listed in STAGE.txt is missing: ' + $name) }
    }
}

function Initialize-PerfyResultFolder {
    <#
    .SYNOPSIS
    Creates <Staging>\results, readable but not writable by the reader SID, and returns its path.
    .DESCRIPTION
    The folder must not exist yet (a pre-created folder or junction is refused). It is created with its
    protected descriptor in one call, and the owner and DACL are read back.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid
    )
    if (-not (Test-PerfySid -Sid $ReaderSid)) { throw 'ReaderSid is not a local or domain account SID' }
    $results = Join-Path $Staging 'results'
    if (Test-Path -LiteralPath $results) { throw 'the results folder already exists: refusing to reuse it' }
    $sddl = 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;' + $ReaderSid + ')'
    $null = New-PerfyProtectedFolder -Path $results -Sddl $sddl
    return $results
}

function Assert-PerfyHost {
    <#
    .SYNOPSIS
    Throws unless this process was started with -NoProfile as its first argument (SG1-F08, SG1A-F14), so that
    no profile script ran in the elevated session before the step: after -File or -Command (or a script
    path) pwsh passes -NoProfile to the script instead. -CommandLine is for the tests (default: this
    process's arguments).
    .DESCRIPTION
    The bootstrap checks the same before it imports anything; a step checks it again because it runs in the
    process the bootstrap ran in, so a later change of the bootstrap cannot drop the check silently.
    #>
    [CmdletBinding()]
    param([string[]]$CommandLine = [System.Environment]::GetCommandLineArgs())
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'CommandLine'
    $arguments = @($CommandLine | Select-Object -Skip 1)
    if (($arguments.Count -eq 0) -or ($arguments[0] -ne '-NoProfile')) { throw 'the step must run in a PowerShell process started with -NoProfile (as its first argument)' }
}

function New-PerfyProtectedFolder {
    <#
    .SYNOPSIS
    Creates a folder with the given security descriptor (SDDL with owner and protected DACL) and returns its
    path. An existing folder, file or junction at the path is refused, atomically (SG1-F07).
    .DESCRIPTION
    The folder is created with its descriptor in one call under a fresh random name next to the path and then
    renamed to the path: a rename never replaces an existing folder, so a pre-created folder or junction makes
    it fail, and the random folder is removed again. The owner, the reparse attribute and the DACL are read
    back.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Sddl,
        [scriptblock]$TestHook = $null
    )
    Assert-PerfyTestHook -Hook $TestHook
    $sd = New-Object System.Security.AccessControl.DirectorySecurity
    $sd.SetSecurityDescriptorSddlForm($Sddl)
    $owner = $sd.GetOwner([System.Security.Principal.SecurityIdentifier])
    if ($null -eq $owner) { throw 'the descriptor of a new folder must name its owner' }
    $parent = [System.IO.Path]::GetDirectoryName([System.IO.Path]::GetFullPath($Path))
    if (Test-Path -LiteralPath $Path) { throw ('the folder already exists: refusing to reuse it: ' + $Path) }
    if (-not $PSCmdlet.ShouldProcess($Path, 'create folder with ' + $Sddl)) { return $Path }
    $temporary = Join-Path $parent ('perfy-new-' + [guid]::NewGuid().ToString('N'))
    # -TestHook (non-elevated tests only) runs between the existence check and the creation.
    if ($null -ne $TestHook) { $null = & $TestHook }
    if ($PSVersionTable.PSEdition -eq 'Core') {
        $null = [System.IO.FileSystemAclExtensions]::CreateDirectory($sd, $temporary)
    }
    else {
        $null = [System.IO.Directory]::CreateDirectory($temporary, $sd)
    }
    try { [System.IO.Directory]::Move($temporary, $Path) }
    catch {
        [System.IO.Directory]::Delete($temporary)
        throw ('the folder already exists: refusing to reuse it: ' + $Path)
    }
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('the new folder is a reparse point: ' + $Path) }
    $acl = Get-Acl -LiteralPath $Path -ErrorAction Stop
    if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $owner.Value) {
        throw ('the new folder is not owned by ' + $owner.Value + ': ' + $Path)
    }
    if ($acl.GetSecurityDescriptorSddlForm('Access') -cne $sd.GetSecurityDescriptorSddlForm('Access')) {
        throw ('the new folder DACL differs from the expected one: ' + $Path)
    }
    return $Path
}

function Initialize-PerfyResult {
    <#
    .SYNOPSIS
    Returns an empty result record for a staged step.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Name)
    return [ordered]@{
        script    = $Name
        startUtc  = [DateTime]::UtcNow.ToString('o')
        endUtc    = $null
        elevated  = (Test-PerfyElevated)
        psVersion = $PSVersionTable.PSVersion.ToString()
        steps     = New-Object System.Collections.ArrayList
        exitCode  = $null
    }
}

function Add-PerfyStep {
    <#
    .SYNOPSIS
    Appends one named step outcome to a result record.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][bool]$Ok,
        [string]$Detail = ''
    )
    $null = $Result.steps.Add([ordered]@{ name = $Name; ok = $Ok; detail = $Detail })
}

function Save-PerfyResult {
    <#
    .SYNOPSIS
    Writes the result record as UTF-8 JSON into the results folder and returns the file path.
    .DESCRIPTION
    Exit codes: 0 ok, 1 a step failed, 2 precondition failed, 3010 reboot required.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Directory,
        [Parameter(Mandatory)][int]$ExitCode
    )
    $Result.endUtc = [DateTime]::UtcNow.ToString('o')
    $Result.exitCode = $ExitCode
    $stamp = Get-PerfyUtcStamp
    $path = Join-Path $Directory ($Result.script + '-' + $stamp + '.result.json')
    if ($PSCmdlet.ShouldProcess($path, 'write result')) {
        $json = $Result | ConvertTo-Json -Depth 6
        [System.IO.File]::WriteAllText($path, $json, (New-Object System.Text.UTF8Encoding($false)))
    }
    return $path
}

function Get-PerfyUtcStamp {
    <#
    .SYNOPSIS
    R474-F3 (BC-01): the UTC time -At (now by default) as yyyyMMddTHHmmssZ in the invariant culture, for the names of
    results, backups and quarantined folders (the entry scripts and the bootstrap write theirs alike). A custom date
    format without a culture follows the session's calendar: under th-TH or ar-SA it wrote 2569 or 1448 for 2026, in
    names that still match the staging pattern. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([DateTime]$At = [DateTime]::UtcNow)
    return $At.ToUniversalTime().ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
}

function ConvertFrom-PerfyUtcStamp {
    <#
    .SYNOPSIS
    R474-F3 (BC-01): the UTC time of a yyyyMMddTHHmmssZ stamp (Get-PerfyUtcStamp), read in the invariant culture, so in
    the Gregorian calendar whatever the session's culture; $null when the text is not one. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.DateTime])]
    param([AllowEmptyString()][AllowNull()][string]$Stamp)
    $at = [DateTime]::MinValue
    $styles = [System.Globalization.DateTimeStyles]::AdjustToUniversal -bor [System.Globalization.DateTimeStyles]::AssumeUniversal
    if ([string]::IsNullOrEmpty($Stamp) -or -not [DateTime]::TryParseExact($Stamp, 'yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture, $styles, [ref]$at)) { return $null }
    return $at
}

# R474-F2: the owners whose staging-named folders the cleanup removes, and the days a staged run keeps them; the
# uninstall's machine-state check judges the staging folders by the same rule (Get-PerfyStagingFolderState).
$script:StagingOwnerSids = @($script:AdministratorsSid, 'S-1-5-18')
$script:StagingKeepDays = 7

function Get-PerfyStagingFolderVerdict {
    <#
    .SYNOPSIS
    R474-F2: whether Remove-PerfyOldStaging removes the staging-named folder -Folder once it is old: {ok, reason,
    unreadable}. ok when it is not a reparse point and its owner is one of -OwnerSid (Administrators or LocalSystem);
    otherwise reason says why not ('a reparse point', 'owned by an account other than Administrators or SYSTEM', or
    'owner not readable: <error>' with unreadable set). Any user can create a folder with a staging name in
    ProgramData, so those folders are neither removed nor judged. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][System.IO.DirectoryInfo]$Folder,
        [Parameter(Mandatory)][string[]]$OwnerSid
    )
    if ($Folder.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { return [pscustomobject]@{ ok = $false; reason = 'a reparse point'; unreadable = $false } }
    try {
        # Well-known SIDs, never localized account names.
        $owner = (Get-Acl -LiteralPath $Folder.FullName -ErrorAction Stop).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    }
    catch { return [pscustomobject]@{ ok = $false; reason = ('owner not readable: ' + $_.Exception.Message); unreadable = $true } }
    if ($owner -notin $OwnerSid) { return [pscustomobject]@{ ok = $false; reason = 'owned by an account other than Administrators or SYSTEM'; unreadable = $false } }
    return [pscustomobject]@{ ok = $true; reason = ''; unreadable = $false }
}

function Get-PerfyStagingFolderState {
    <#
    .SYNOPSIS
    R474-F2 (SG6D-F06): the staging-named folders directly under -Root (ProgramData), split by the rule of
    Remove-PerfyOldStaging (Get-PerfyStagingFolderVerdict): {folders: the names of those it removes once older than
    7 days, sorted; created: name -> creation time (UTC, ISO 8601), the age it judges by; foreign: '<name> (<reason>)'
    of the others, recorded and never judged}. A listing that fails throws (BC-2711); it is not filtered by
    Get-ChildItem -Filter, which in PowerShell 7 reads a folder it may not list as empty without an error
    (Get-PerfyStateListing). -Root and -OwnerSid are the test seams. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [string[]]$OwnerSid = $script:StagingOwnerSids
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'OwnerSid'
    $folders = New-Object System.Collections.ArrayList
    $created = [ordered]@{}
    $foreign = New-Object System.Collections.ArrayList
    foreach ($dir in @(Get-ChildItem -LiteralPath $Root -Directory -Force -ErrorAction Stop | Where-Object { $_.Name -cmatch $script:StagingPattern } | Sort-Object -Property Name)) {
        $verdict = Get-PerfyStagingFolderVerdict -Folder $dir -OwnerSid $OwnerSid
        if (-not $verdict.ok) {
            $null = $foreign.Add($dir.Name + ' (' + $verdict.reason + ')')
            continue
        }
        $null = $folders.Add($dir.Name)
        $created[$dir.Name] = $dir.CreationTimeUtc.ToString('o', [System.Globalization.CultureInfo]::InvariantCulture)
    }
    return [ordered]@{ folders = [string[]]@($folders); created = $created; foreign = [string[]]@($foreign) }
}

function Get-PerfyStagingCleanupTime {
    <#
    .SYNOPSIS
    R474b-4: the time Remove-PerfyOldStaging aged the staging folders from, as recorded in -Result
    (stagingCleanupUtc), in UTC; now when the cleanup did not record one. The uninstall's machine-state check ages the
    folders from it, so a folder the cleanup kept because it was younger than 7 days is not judged older once msiexec
    has run.
    #>
    [CmdletBinding()]
    [OutputType([System.DateTime])]
    param([AllowNull()]$Result)
    $at = [DateTime]::MinValue
    if (($Result -is [System.Collections.IDictionary]) -and $Result.Contains('stagingCleanupUtc') -and [DateTime]::TryParse([string]$Result['stagingCleanupUtc'], [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::RoundtripKind, [ref]$at)) {
        return $at.ToUniversalTime()
    }
    return [DateTime]::UtcNow
}

function Remove-PerfyOldStaging {
    <#
    .SYNOPSIS
    Removes PerfyAdmin-* staging folders older than the given number of days.
    .DESCRIPTION
    Only exact staging-folder names are considered, never reparse points, and only folders owned by
    Administrators (S-1-5-32-544) or LocalSystem (S-1-5-18) (Get-PerfyStagingFolderVerdict, the rule the uninstall's
    machine-state check shares, R474-F2). A folder whose owner cannot be read or that cannot
    be removed is left and the next ones are still removed; the folders left are recorded in Result as the step
    staging-cleanup (not ok, with the reason of each), which the entry scripts leave out of their exit code: a
    housekeeping failure never turns a step that did its work into a failed one (W2S-F05). Without Result they
    are written as a warning. -Root and -OwnerSid (the owners accepted) are the test seams. R474b-4: the time the
    folders were aged by is recorded in Result as stagingCleanupUtc (ISO 8601), so that the uninstall's machine-state
    check judges by the same time, not by its own after msiexec.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [int]$Days = $script:StagingKeepDays,
        [string]$Keep = '',
        $Result = $null,
        [string[]]$OwnerSid = $script:StagingOwnerSids
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'OwnerSid'
    $now = [DateTime]::UtcNow
    if ($null -ne $Result) { $Result.stagingCleanupUtc = $now.ToString('o', [System.Globalization.CultureInfo]::InvariantCulture) }
    $limit = $now.AddDays(-$Days)
    $left = New-Object System.Collections.ArrayList
    # R474-F8 (BC-2711): a listing that fails is recorded (staging-cleanup), not read as no staging folder.
    $dirs = @()
    try { $dirs = @(Get-ChildItem -LiteralPath $Root -Directory -Force -ErrorAction Stop) }
    catch { $null = $left.Add('the staging folders could not be listed: ' + $_.Exception.Message) }
    foreach ($dir in $dirs) {
        if ($dir.Name -cnotmatch $script:StagingPattern) { continue }
        if ($Keep -and ($dir.FullName -eq $Keep)) { continue }
        if ($dir.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { continue }
        if ($dir.CreationTimeUtc -gt $limit) { continue }
        try {
            $verdict = Get-PerfyStagingFolderVerdict -Folder $dir -OwnerSid $OwnerSid
            if ($verdict.unreadable) { throw $verdict.reason }
            if (-not $verdict.ok) { continue }
            if ($PSCmdlet.ShouldProcess($dir.FullName, 'remove old staging folder')) {
                Remove-Item -LiteralPath $dir.FullName -Recurse -Force -ErrorAction Stop
            }
        }
        catch { $null = $left.Add($dir.Name + ': ' + $_.Exception.Message) }
    }
    if ($left.Count -eq 0) { return }
    $detail = 'old staging folders left: ' + ($left -join '; ')
    if ($null -ne $Result) { Add-PerfyStep -Result $Result -Name 'staging-cleanup' -Ok $false -Detail $detail }
    else { Write-Warning $detail }
}

# --- PATH ACL fix (M0b.4, TM-16, DEC-66) -------------------------------------------------------------------
#
# The machine PATH entry C:\Tools\bin and the folders above it up to C:\Tools inherit Modify
# for Authenticated Users from the C:\ root, so a DLL planted there can load into any process that searches
# the PATH, SYSTEM services included. The fix removes the write-type rights of the non-admin principals below,
# keeps their read and execute rights and leaves every other principal untouched:
# - explicit ACEs of chain folders are rewritten;
# - when the write comes from inheritance (from above the chain), the top folder of the chain gets a protected
#   DACL holding the inherited ACEs as explicit copies minus the write rights. Its subfolders and files keep
#   inheriting, so they change through inheritance only;
# - below the target nothing is written by path: a tree item with an explicit non-admin write ACE, or any item
#   of the chain or tree owned by a SID other than LocalSystem, Administrators or TrustedInstaller, stops the
#   fix before the backup and the first write (SG1A-F01). The hold below protects the chain only; a tree folder
#   that is not an ancestor of the held file can be renamed and replaced by a junction at any time.
# The scope is the chain (the target and its ancestors below the volume root) and the target's subtree. The
# DACLs that will change are backed up into results\ before the first change; the restore re-applies them.
# DACLs are written by path (SetNamedSecurityInfoW resolves the path again and follows junctions). Until the top
# folder is fixed, Authenticated Users hold DELETE on it and FILE_ADD_SUBDIRECTORY on the volume root, so they
# could rename it and put another folder or a junction at its path between a check and a write (SG1-F02). The
# write would then replace the DACL of a folder the adversary chose with a protected, inheritable DACL that grants
# Users and Authenticated Users read and execute: read access would extend to that folder's whole subtree and its
# previous trustees could lose their access. Mitigation (SG1-F02 option A): before the plan is computed, the fix
# opens one file below the target for reading with read-only sharing and holds it until the result is read back;
# NTFS refuses to rename or delete a folder whose subtree holds an open file, so no folder of the chain can be
# swapped while it is held. The file ID of every chain folder and the volume serial number are recorded after the
# hold is taken and compared before and after every write; a difference stops the fix. Residual: the path may
# already name an adversary's folder before the hold is taken (one the adversary could rename, so one it could
# already modify); its DACL is in the plan and the backup, and the restore puts it back. The restore holds the
# same kind of file and runs only while the chain grants no non-admin write.

$script:PathAclAllowList = @('C:\Tools\bin')
# Authenticated Users, Users, Everyone, Interactive.
$script:NonAdminSids = @('S-1-5-11', 'S-1-5-32-545', 'S-1-1-0', 'S-1-5-4')
$script:TrustedInstallerSid = 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
# LocalSystem, Administrators, TrustedInstaller.
$script:TrustedOwnerSids = @('S-1-5-18', $script:AdministratorsSid, $script:TrustedInstallerSid)
# The trusted owners plus CREATOR OWNER and OWNER RIGHTS: their write rights are not reported.
$script:TrustedWriterSids = $script:TrustedOwnerSids + @('S-1-3-0', 'S-1-3-4')
# Write-type rights: FILE_WRITE_DATA 0x2, FILE_APPEND_DATA 0x4, FILE_WRITE_EA 0x10, FILE_DELETE_CHILD 0x40,
# FILE_WRITE_ATTRIBUTES 0x100, DELETE 0x10000, WRITE_DAC 0x40000, WRITE_OWNER 0x80000, MAXIMUM_ALLOWED 0x2000000,
# GENERIC_ALL 0x10000000, GENERIC_WRITE 0x40000000.
$script:WriteRights = [int64]0x520D0156
$script:GenericAll = [int64]0x10000000
# GENERIC_READ 0x80000000 + GENERIC_EXECUTE 0x20000000, in decimal (hexadecimal literals above 0x7FFFFFFF
# are negative in PowerShell).
$script:GenericReadExecute = [int64]2684354560
$script:PathAclBackupKind = 'perfy-path-acl-backup'
# A DACL in SDDL form as Get-Acl writes it for a file or folder: allow and deny ACEs only, well-known SID
# abbreviations or numeric SIDs, no object GUIDs.
$script:DaclPattern = '\AD:(P|AI|AR)*(\((A|D);([A-Z]{2})*;(0x[0-9a-f]+|([A-Z]{2})+);;;([A-Z]{2}|S-1-[0-9]+(-[0-9]+)+)\))*\z'

function ConvertFrom-PerfyAccessMask {
    # The 32-bit access mask of an ACE (an Int32 in .NET) as an unsigned value.
    [OutputType([long])]
    param([int]$Mask)
    return [int64][System.BitConverter]::ToUInt32([System.BitConverter]::GetBytes($Mask), 0)
}

function ConvertTo-PerfyAccessMask {
    # An unsigned 32-bit access mask back into the Int32 form .NET expects.
    [OutputType([int])]
    param([long]$Mask)
    return [System.BitConverter]::ToInt32([System.BitConverter]::GetBytes([uint32]$Mask), 0)
}

function Get-PerfyDaclAce {
    <#
    .SYNOPSIS
    Parses the DACL of an SDDL string into ACE records (type, sid, mask, inherited, inheritOnly, flags).
    .DESCRIPTION
    Throws on a null DACL (every principal has full access) and on ACE kinds that a file DACL does not use.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][string]$Sddl)
    $raw = New-Object System.Security.AccessControl.RawSecurityDescriptor($Sddl)
    if ($null -eq $raw.DiscretionaryAcl) { throw 'null DACL: every principal has full access; not handled' }
    $list = New-Object System.Collections.ArrayList
    foreach ($ace in $raw.DiscretionaryAcl) {
        if ($ace -isnot [System.Security.AccessControl.CommonAce]) {
            throw ('unsupported ACE kind in the DACL: ' + $ace.AceType)
        }
        $type = 'other'
        if ($ace.AceQualifier -eq [System.Security.AccessControl.AceQualifier]::AccessAllowed) { $type = 'allow' }
        elseif ($ace.AceQualifier -eq [System.Security.AccessControl.AceQualifier]::AccessDenied) { $type = 'deny' }
        $null = $list.Add([pscustomobject]@{
                type        = $type
                sid         = $ace.SecurityIdentifier.Value
                mask        = (ConvertFrom-PerfyAccessMask -Mask $ace.AccessMask)
                inherited   = $ace.IsInherited
                inheritOnly = (([int]$ace.AceFlags -band [int][System.Security.AccessControl.AceFlags]::InheritOnly) -ne 0)
                flags       = [string]$ace.AceFlags
            })
    }
    return $list.ToArray()
}

function Get-PerfyDaclWriter {
    <#
    .SYNOPSIS
    Returns the allow ACEs of an SDDL DACL that grant a write-type right to a principal other than LocalSystem,
    Administrators, TrustedInstaller, CREATOR OWNER or OWNER RIGHTS (inherit-only ACEs included).
    .DESCRIPTION
    nonAdmin is $true for Authenticated Users, Users, Everyone and Interactive: the principals whose write
    rights the PATH ACL fix removes.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][string]$Sddl)
    $list = New-Object System.Collections.ArrayList
    foreach ($ace in @(Get-PerfyDaclAce -Sddl $Sddl)) {
        if ($ace.type -ne 'allow') { continue }
        if (($ace.mask -band $script:WriteRights) -eq 0) { continue }
        if ($script:TrustedWriterSids -contains $ace.sid) { continue }
        $null = $list.Add([pscustomobject]@{
                sid         = $ace.sid
                mask        = ('0x{0:x}' -f $ace.mask)
                inherited   = $ace.inherited
                inheritOnly = $ace.inheritOnly
                nonAdmin    = ($script:NonAdminSids -contains $ace.sid)
            })
    }
    return $list.ToArray()
}

function ConvertTo-PerfyNoUserWriteSddl {
    <#
    .SYNOPSIS
    Returns the SDDL DACL with the write-type rights of Authenticated Users, Users, Everyone and Interactive
    removed from their explicit allow ACEs; read and execute rights are kept.
    .DESCRIPTION
    An ACE left with no right other than SYNCHRONIZE is removed; GENERIC_ALL becomes GENERIC_READ + GENERIC_EXECUTE. Inherited ACEs are
    left as they are, unless -Protect is given: the DACL is then protected and the inherited ACEs become explicit
    copies, stripped the same way. Every other principal and ACE is kept unchanged.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Sddl,
        [switch]$Protect
    )
    $null = Get-PerfyDaclAce -Sddl $Sddl
    $raw = New-Object System.Security.AccessControl.RawSecurityDescriptor($Sddl)
    $dacl = $raw.DiscretionaryAcl
    $allowed = [System.Security.AccessControl.AceQualifier]::AccessAllowed
    $protectedFlag = [System.Security.AccessControl.ControlFlags]::DiscretionaryAclProtected
    $convert = $Protect -and (([int]$raw.ControlFlags -band [int]$protectedFlag) -eq 0)
    if ($convert) {
        $explicitAllow = $false
        $inheritedDeny = $false
        foreach ($ace in $dacl) {
            if ((-not $ace.IsInherited) -and ($ace.AceQualifier -eq $allowed)) { $explicitAllow = $true }
            if ($ace.IsInherited -and ($ace.AceQualifier -ne $allowed)) { $inheritedDeny = $true }
        }
        if ($explicitAllow -and $inheritedDeny) {
            throw 'an inherited deny ACE would follow an explicit allow ACE once copied: not handled'
        }
    }
    for ($i = $dacl.Count - 1; $i -ge 0; $i--) {
        $ace = $dacl[$i]
        $inherited = $ace.IsInherited
        if ($convert -and $inherited) {
            # Clear INHERITED_ACE (0x10): the copy becomes explicit.
            $ace.AceFlags = [System.Security.AccessControl.AceFlags]([int]$ace.AceFlags -band 0xEF)
        }
        if ($ace.AceQualifier -ne $allowed) { continue }
        if ($script:NonAdminSids -notcontains $ace.SecurityIdentifier.Value) { continue }
        if ($inherited -and -not $convert) { continue }
        $mask = ConvertFrom-PerfyAccessMask -Mask $ace.AccessMask
        if (($mask -band $script:WriteRights) -eq 0) { continue }
        $kept = $mask -band (-bnot $script:WriteRights)
        if (($mask -band $script:GenericAll) -ne 0) { $kept = $kept -bor $script:GenericReadExecute }
        # An ACE left with SYNCHRONIZE (0x100000) alone grants nothing useful: it is removed too.
        if (($kept -band (-bnot [int64]0x100000)) -eq 0) { $dacl.RemoveAce($i) } else { $ace.AccessMask = ConvertTo-PerfyAccessMask -Mask $kept }
    }
    if ($convert) { $raw.SetFlags([System.Security.AccessControl.ControlFlags]([int]$raw.ControlFlags -bor [int]$protectedFlag)) }
    return $raw.GetSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
}

function Get-PerfyExplicitDacl {
    # The protection flag and the explicit ACEs of an SDDL DACL, as text: what a DACL write keeps of it.
    [OutputType([string])]
    param([string]$Sddl)
    if ($Sddl -cnotmatch '\AD:([A-Z]*)((\([^()]*\))*)\z') { throw 'malformed DACL' }
    $text = 'protected=' + $Matches[1].Contains('P') + ';'
    foreach ($token in [regex]::Matches($Matches[2], '\([^()]*\)')) {
        $flags = $token.Value.Split(';')[1]
        $inherited = $false
        for ($i = 0; $i + 1 -lt $flags.Length; $i += 2) {
            if ($flags.Substring($i, 2) -ceq 'ID') { $inherited = $true }
        }
        if (-not $inherited) { $text += $token.Value }
    }
    return $text
}

function Compare-PerfyDacl {
    <#
    .SYNOPSIS
    Compares two SDDL DACLs: 'exact' (same text), 'equivalent' (same flags and the same ACEs in another order,
    allow ACEs only, so the order has no effect) or 'different'.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Expected,
        [Parameter(Mandatory)][string]$Actual
    )
    if ($Expected -ceq $Actual) { return 'exact' }
    $parts = foreach ($s in $Expected, $Actual) {
        if ($s -cnotmatch '\AD:([A-Z]*)((\([^()]*\))*)\z') { return 'different' }
        $aces = @([regex]::Matches($Matches[2], '\([^()]*\)') | ForEach-Object { $_.Value } | Sort-Object)
        $Matches[1] + '|' + ($aces -join '')
    }
    if (($parts[0] -ceq $parts[1]) -and -not $Expected.Contains('(D;')) { return 'equivalent' }
    return 'different'
}

function Get-PerfyProfileRoot {
    <#
    .SYNOPSIS
    Returns the profile folders (the profiles root and every profile path in the registry) and the current
    session's profile and temporary folders.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param()
    $roots = New-Object System.Collections.ArrayList
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList')
    if ($null -ne $key) {
        try {
            foreach ($name in 'ProfilesDirectory', 'Default', 'Public') {
                $value = $key.GetValue($name)
                if ($value) { $null = $roots.Add([string]$value) }
            }
            foreach ($sub in $key.GetSubKeyNames()) {
                $profileKey = $key.OpenSubKey($sub)
                if ($null -eq $profileKey) { continue }
                try {
                    $value = $profileKey.GetValue('ProfileImagePath')
                    if ($value) { $null = $roots.Add([string]$value) }
                }
                finally { $profileKey.Close() }
            }
        }
        finally { $key.Close() }
    }
    foreach ($value in $env:USERPROFILE, $env:TEMP, $env:TMP, $env:LOCALAPPDATA, $env:APPDATA) {
        if ($value) { $null = $roots.Add([string]$value) }
    }
    return $roots.ToArray()
}

function Assert-PerfyPathAclCandidate {
    <#
    .SYNOPSIS
    Throws unless the path is a normalized absolute local path that is an entry of the given machine PATH and
    lies under none of the given profile or temporary folders.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][AllowEmptyCollection()][AllowEmptyString()][string[]]$MachinePath,
        [Parameter(Mandatory)][AllowEmptyCollection()][AllowEmptyString()][string[]]$ProfileRoot
    )
    if ($Path -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9 ._()\\-]+\z') {
        throw 'the target is not an absolute local path made of plain characters'
    }
    if (([System.IO.Path]::GetFullPath($Path) -cne $Path) -or $Path.EndsWith('\') -or $Path.Contains('\\')) {
        throw 'the target is not a normalized full path'
    }
    $onPath = $false
    foreach ($entry in $MachinePath) {
        if ($entry -and ($entry.Trim().TrimEnd('\') -eq $Path)) { $onPath = $true }
    }
    if (-not $onPath) { throw 'the target is not on the machine PATH' }
    foreach ($root in $ProfileRoot) {
        if (-not $root) { continue }
        $prefix = $root.Trim().TrimEnd('\')
        if (($Path -eq $prefix) -or $Path.StartsWith($prefix + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
            throw 'the target is under a user profile or temporary folder'
        }
    }
}

function Assert-PerfyPlainFolder {
    # Throws unless the path is an existing folder that is not a reparse point.
    param([string]$Path, [string]$What)
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('reparse point in the ' + $What + ': ' + $Path) }
    if (-not $item.PSIsContainer) { throw ('not a folder in the ' + $What + ': ' + $Path) }
}

function Get-PerfyPathAclChain {
    <#
    .SYNOPSIS
    Validates a PATH ACL target and returns its chain: the target and its ancestors below the volume root, top
    folder first.
    .DESCRIPTION
    The target must be on the allow-list, an entry of the machine PATH, outside every profile and temporary
    folder, and no folder of the chain may be a reparse point. -TestRoot is for the non-elevated tests only (it
    is refused in an elevated process): the target must then lie under that folder, and the chain stops below it.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$Target,
        [string]$TestRoot = ''
    )
    if ($TestRoot) {
        if (Test-PerfyElevated) { throw 'TestRoot is for non-elevated tests only' }
        $stop = [System.IO.Path]::GetFullPath($TestRoot).TrimEnd('\')
        if (([System.IO.Path]::GetFullPath($Target) -cne $Target) -or
            -not $Target.StartsWith($stop + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
            throw 'the target is not a normalized path under the test root'
        }
        Assert-PerfyPlainFolder -Path $stop -What 'test root'
    }
    else {
        if ($script:PathAclAllowList -cnotcontains $Target) { throw 'the target is not on the allow-list' }
        $machinePath = @([System.Environment]::GetEnvironmentVariable('Path', 'Machine') -split ';')
        Assert-PerfyPathAclCandidate -Path $Target -MachinePath $machinePath -ProfileRoot @(Get-PerfyProfileRoot)
        $stop = [System.IO.Path]::GetPathRoot($Target).TrimEnd('\')
    }
    $chain = New-Object System.Collections.ArrayList
    $current = $Target
    while ($true) {
        $chain.Insert(0, $current)
        $parent = [System.IO.Path]::GetDirectoryName($current).TrimEnd('\')
        if ($parent -eq $stop) { break }
        $current = $parent
    }
    foreach ($folder in $chain) { Assert-PerfyPlainFolder -Path $folder -What 'target chain' }
    return [string[]]$chain.ToArray()
}

function Get-PerfyFileId {
    <#
    .SYNOPSIS
    Returns the 128-bit NTFS file ID of a file or folder (lower-case 0x + 32 hexadecimal digits), read with
    System32 fsutil.exe. The value is the only hexadecimal token of the output in every display language.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Path)
    $fsutil = Join-Path ([System.Environment]::SystemDirectory) 'fsutil.exe'
    $out = @(& $fsutil 'file' 'queryFileID' $Path)
    if ($LASTEXITCODE -ne 0) { throw ('cannot read the file ID of ' + $Path + ' (fsutil exit code ' + $LASTEXITCODE + ')') }
    $found = [regex]::Matches(($out -join "`n"), '0x[0-9A-Fa-f]{32}')
    if ($found.Count -ne 1) { throw ('unexpected fsutil output for the file ID of ' + $Path) }
    return $found[0].Value.ToLowerInvariant()
}

function Get-PerfyVolumeSerial {
    <#
    .SYNOPSIS
    Returns the serial number of the volume mounted at the drive letter of an absolute path (Win32_Volume).
    #>
    [CmdletBinding()]
    [OutputType([long])]
    param([Parameter(Mandatory)][string]$Path)
    $letter = [System.IO.Path]::GetPathRoot($Path).TrimEnd('\')
    if ($letter -cnotmatch '\A[A-Za-z]:\z') { throw ('not a drive-letter path: ' + $Path) }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $volumes = @(Get-CimInstance -ClassName Win32_Volume -Filter ("DriveLetter = '" + $letter.ToUpperInvariant() + "'") -ErrorAction Stop)
    if (($volumes.Count -ne 1) -or ($null -eq $volumes[0].SerialNumber)) { throw ('cannot read the serial number of volume ' + $letter) }
    return [int64]$volumes[0].SerialNumber
}

function Get-PerfyChainIdentity {
    <#
    .SYNOPSIS
    Returns the identity of a folder chain: the volume serial number and, per folder, its path and file ID.
    Throws when a folder of the chain is a reparse point.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][string[]]$Chain)
    $folders = New-Object System.Collections.ArrayList
    foreach ($folder in $Chain) {
        Assert-PerfyPlainFolder -Path $folder -What 'target chain'
        $null = $folders.Add([pscustomobject]@{ path = $folder; fileId = (Get-PerfyFileId -Path $folder) })
    }
    return [pscustomobject]@{ volumeSerial = (Get-PerfyVolumeSerial -Path $Chain[0]); folders = $folders.ToArray() }
}

function Assert-PerfyChainIdentity {
    <#
    .SYNOPSIS
    Throws unless every folder of the recorded chain identity is still a plain folder at its path with the same
    file ID on the same volume (SG1-F02).
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Identity,
        [Parameter(Mandatory)][string]$When
    )
    $paths = [string[]]@($Identity.folders | ForEach-Object { $_.path })
    $now = Get-PerfyChainIdentity -Chain $paths
    if ($now.volumeSerial -ne $Identity.volumeSerial) { throw ('the volume of the target chain changed ' + $When) }
    for ($i = 0; $i -lt $paths.Count; $i++) {
        if ($now.folders[$i].fileId -cne $Identity.folders[$i].fileId) {
            throw ('the folder at ' + $paths[$i] + ' was replaced ' + $When + ' (file ID ' + $Identity.folders[$i].fileId + ' became ' + $now.folders[$i].fileId + ')')
        }
    }
}

function Open-PerfyPathHold {
    <#
    .SYNOPSIS
    Opens the first regular file below the target (files of the shallowest folder first, by name) for reading
    with read-only sharing and returns the stream. While it is open, NTFS refuses to rename, move or delete the
    target and every folder above it (SG1-F02). The caller disposes the stream.
    #>
    [CmdletBinding()]
    [OutputType([System.IO.FileStream])]
    param([Parameter(Mandatory)][string]$Target)
    $queue = New-Object System.Collections.Queue
    $queue.Enqueue($Target)
    while ($queue.Count -gt 0) {
        $folder = [string]$queue.Dequeue()
        $children = @(Get-ChildItem -LiteralPath $folder -Force -ErrorAction Stop | Sort-Object -Property Name)
        foreach ($child in $children) {
            if ($child.PSIsContainer -or ($child.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { continue }
            $stream = New-Object System.IO.FileStream($child.FullName, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)
            if ((Get-Item -LiteralPath $child.FullName -Force -ErrorAction Stop).Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
                $stream.Dispose()
                throw ('the file held below the target became a reparse point: ' + $child.FullName)
            }
            return $stream
        }
        foreach ($child in $children) {
            if ($child.PSIsContainer -and -not ($child.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { $queue.Enqueue($child.FullName) }
        }
    }
    throw 'no regular file below the target: the target chain cannot be held against renames'
}

function Assert-PerfyNoTestSeam {
    # R6-F06 (BC-171): the named test seams, when passed, are refused in an elevated session: a seam changes what an
    # elevated step reads, judges or acts on, and no staged entry script passes one.
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Bound,
        [Parameter(Mandatory)][string[]]$Name
    )
    $used = @($Name | Where-Object { @($Bound.Keys) -ccontains $_ })
    if (($used.Count -gt 0) -and (Test-PerfyElevated)) {
        throw (($used -join ', ') + $(if ($used.Count -eq 1) { ' is' } else { ' are' }) + ' for non-elevated tests only')
    }
}

function Assert-PerfyTestHook {
    # A test hook runs test code inside a step: allowed only in a non-elevated process.
    param($Hook)
    if (($null -ne $Hook) -and (Test-PerfyElevated)) { throw 'TestHook is for non-elevated tests only' }
}

function Add-PerfyTreeItem {
    # Appends every file and folder under Folder (pre-order, by name) to List; throws on a reparse point.
    param([string]$Folder, [System.Collections.ArrayList]$List)
    foreach ($child in @(Get-ChildItem -LiteralPath $Folder -Force -ErrorAction Stop | Sort-Object -Property Name)) {
        if ($child.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            throw ('reparse point in the target tree: ' + $child.FullName)
        }
        $null = $List.Add([pscustomobject]@{ path = $child.FullName; folder = [bool]$child.PSIsContainer })
        if ($child.PSIsContainer) { Add-PerfyTreeItem -Folder $child.FullName -List $List }
    }
}

function Get-PerfyItemSecurity {
    # The DACL (SDDL) and owner SID of a file or folder that is not a reparse point.
    param([string]$Path)
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('reparse point: ' + $Path) }
    $acl = Get-Acl -LiteralPath $Path -ErrorAction Stop
    return [pscustomobject]@{
        sddl  = $acl.GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
        owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    }
}

function Get-PerfyPathAclPlan {
    <#
    .SYNOPSIS
    Reads the DACL of every folder of the target chain and every item of the target tree and returns what the
    PATH ACL fix would do to each: protect (top folder, write inherited from above the chain), rewrite (explicit
    write ACEs), inherit (fixed through inheritance) or none. Changes nothing.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Target,
        [string]$TestRoot = ''
    )
    $chain = @(Get-PerfyPathAclChain -Target $Target -TestRoot $TestRoot)
    $entries = New-Object System.Collections.ArrayList
    foreach ($folder in $chain) { $null = $entries.Add([pscustomobject]@{ path = $folder; folder = $true; role = 'chain' }) }
    $tree = New-Object System.Collections.ArrayList
    Add-PerfyTreeItem -Folder $Target -List $tree
    foreach ($t in $tree) { $null = $entries.Add([pscustomobject]@{ path = $t.path; folder = $t.folder; role = 'tree' }) }
    $items = New-Object System.Collections.ArrayList
    $top = $true
    foreach ($entry in $entries) {
        $security = Get-PerfyItemSecurity -Path $entry.path
        $writers = @(Get-PerfyDaclWriter -Sddl $security.sddl)
        $explicitWrite = @($writers | Where-Object { $_.nonAdmin -and -not $_.inherited }).Count -gt 0
        $inheritedWrite = @($writers | Where-Object { $_.nonAdmin -and $_.inherited }).Count -gt 0
        $action = 'none'
        $planned = ''
        if ($top -and $inheritedWrite) {
            $action = 'protect'
            $planned = ConvertTo-PerfyNoUserWriteSddl -Sddl $security.sddl -Protect
        }
        elseif ($explicitWrite) {
            $action = 'rewrite'
            $planned = ConvertTo-PerfyNoUserWriteSddl -Sddl $security.sddl
        }
        elseif ($inheritedWrite) {
            $action = 'inherit'
        }
        $top = $false
        $null = $items.Add([pscustomobject]@{
                path          = $entry.path
                folder        = $entry.folder
                role          = $entry.role
                owner         = $security.owner
                sddl          = $security.sddl
                action        = $action
                planned       = $planned
                nonAdminWrite = ($explicitWrite -or $inheritedWrite)
                writers       = @($writers | ForEach-Object {
                        $_.sid + ' ' + $_.mask + $(if ($_.inherited) { ' inherited' } else { '' }) + $(if ($_.inheritOnly) { ' inherit-only' } else { '' })
                    })
            })
    }
    return [pscustomobject]@{ target = $Target; chain = $chain; items = $items.ToArray() }
}

function Get-PerfyPathAclTrustedOwner {
    <#
    .SYNOPSIS
    Returns the owner SIDs the PATH ACL fix and restore accept: LocalSystem, Administrators and TrustedInstaller.
    With -TestRoot (non-elevated tests only) the current user is added, since it owns the test trees;
    -TestTrustedOwner (non-elevated tests with -TestRoot only) replaces the whole list.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [string]$TestRoot = '',
        [AllowEmptyCollection()][string[]]$TestTrustedOwner = @()
    )
    if (($TestRoot -or ($TestTrustedOwner.Count -gt 0)) -and (Test-PerfyElevated)) { throw 'TestRoot and TestTrustedOwner are for non-elevated tests only' }
    if ($TestTrustedOwner.Count -gt 0) {
        if (-not $TestRoot) { throw 'TestTrustedOwner needs TestRoot' }
        return [string[]]$TestTrustedOwner
    }
    $owners = $script:TrustedOwnerSids
    if ($TestRoot) { $owners = $owners + @([System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value) }
    return [string[]]$owners
}

function Get-PerfyPathAclRefusal {
    <#
    .SYNOPSIS
    Returns why a plan from Get-PerfyPathAclPlan must not be applied (empty when it may be): an item of the chain
    or of the target tree owned by a SID outside -TrustedOwner, or an item of the tree whose own DACL would have
    to be written (SG1A-F01).
    .DESCRIPTION
    Only the chain is held against renames while the fix writes (Open-PerfyPathHold); a tree folder that is not
    an ancestor of the held file can be renamed and replaced by a junction between a check and a write by path.
    So below the target only inheritance may change the DACLs, and an owner other than LocalSystem,
    Administrators or TrustedInstaller (one that could write its own DACL back, or an item planted by a standard
    user) stops the fix before the backup and before any write.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)]$Plan,
        [Parameter(Mandatory)][string[]]$TrustedOwner
    )
    $problems = New-Object System.Collections.ArrayList
    foreach ($item in $Plan.items) {
        if ($TrustedOwner -notcontains $item.owner) { $null = $problems.Add('owner ' + $item.owner + ' is not trusted: ' + $item.path) }
        if (($item.role -ne 'chain') -and ($item.action -ne 'none') -and ($item.action -ne 'inherit')) {
            $null = $problems.Add('a tree item would need its own DACL written (' + $item.action + '): ' + $item.path)
        }
    }
    return [string[]]$problems.ToArray()
}

function Save-PerfyPathAclBackup {
    <#
    .SYNOPSIS
    Writes the current DACL of every item the plan changes into a new backup file in the given folder, reads it
    back and returns its path ('' when nothing changes).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)]$Plan,
        [Parameter(Mandatory)][string]$Directory
    )
    $entries = @($Plan.items | Where-Object { ($_.action -eq 'protect') -or ($_.action -eq 'rewrite') } |
            ForEach-Object { [ordered]@{ path = $_.path; folder = $_.folder; sddl = $_.sddl } })
    if ($entries.Count -eq 0) { return '' }
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) { throw 'the backup folder does not exist' }
    $backup = [ordered]@{
        kind       = $script:PathAclBackupKind
        version    = 1
        target     = $Plan.target
        createdUtc = [DateTime]::UtcNow.ToString('o')
        items      = $entries
    }
    $stamp = Get-PerfyUtcStamp
    $path = Join-Path $Directory ('fix-path-acl-' + $stamp + '.backup.json')
    if ($PSCmdlet.ShouldProcess($path, 'write ACL backup')) {
        $json = ConvertTo-Json -InputObject $backup -Depth 5
        $bytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($json)
        # CreateNew: an existing file (or one planted under the name) is never reused.
        $stream = New-Object System.IO.FileStream($path, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
        try {
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush($true)
        }
        finally { $stream.Dispose() }
        if ([System.IO.File]::ReadAllText($path) -cne $json) { throw 'the ACL backup read back differs from the one written' }
    }
    return $path
}

function Set-PerfyItemDacl {
    <#
    .SYNOPSIS
    Writes the DACL (SDDL) of a file or folder that is not a reparse point. Owner and SACL are not touched.
    The system re-applies inheritance below a folder.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Sddl
    )
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('reparse point: ' + $Path) }
    if ($item.PSIsContainer) {
        $security = New-Object System.Security.AccessControl.DirectorySecurity
    }
    else {
        $security = New-Object System.Security.AccessControl.FileSecurity
    }
    $security.SetSecurityDescriptorSddlForm($Sddl, [System.Security.AccessControl.AccessControlSections]::Access)
    if ($PSCmdlet.ShouldProcess($Path, 'set DACL ' + $Sddl)) {
        if ($PSVersionTable.PSEdition -eq 'Core') {
            [System.IO.FileSystemAclExtensions]::SetAccessControl($item, $security)
        }
        else {
            $item.SetAccessControl($security)
        }
    }
}

function Invoke-PerfyPathAclFix {
    <#
    .SYNOPSIS
    Applies a plan from Get-PerfyPathAclPlan: protects or rewrites each listed DACL, top folder first, and appends
    {path, before, after} to -Change for each DACL written.
    .DESCRIPTION
    Each DACL is read again just before it is written; if its explicit part differs from the planned (backed-up)
    one, the fix stops. With -Identity (from Get-PerfyChainIdentity, taken while the chain is held), the chain
    identity is compared before and after every write and a difference stops the fix (SG1-F02). -TestHook is for
    the non-elevated tests only: it runs with the item just before each write.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Plan,
        [Parameter(Mandatory)][AllowEmptyCollection()][System.Collections.ArrayList]$Change,
        $Identity = $null,
        [scriptblock]$TestHook = $null
    )
    Assert-PerfyTestHook -Hook $TestHook
    foreach ($item in $Plan.items) {
        if (($item.action -ne 'protect') -and ($item.action -ne 'rewrite')) { continue }
        # Only the held chain is written by path (SG1A-F01).
        if ($item.role -ne 'chain') { throw ('refusing to write the DACL of an item below the target: ' + $item.path) }
        $current = (Get-PerfyItemSecurity -Path $item.path).sddl
        if ((Get-PerfyExplicitDacl -Sddl $current) -cne (Get-PerfyExplicitDacl -Sddl $item.sddl)) {
            throw ('the DACL changed since the backup: ' + $item.path)
        }
        $new = ConvertTo-PerfyNoUserWriteSddl -Sddl $current -Protect:($item.action -eq 'protect')
        if ($PSCmdlet.ShouldProcess($item.path, 'remove the write rights of non-admin principals')) {
            if ($null -ne $TestHook) { $null = & $TestHook $item }
            if ($null -ne $Identity) { Assert-PerfyChainIdentity -Identity $Identity -When ('before the DACL write of ' + $item.path) }
            Set-PerfyItemDacl -Path $item.path -Sddl $new
            if ($null -ne $Identity) { Assert-PerfyChainIdentity -Identity $Identity -When ('during the DACL write of ' + $item.path) }
            $after = (Get-PerfyItemSecurity -Path $item.path).sddl
            $null = $Change.Add([ordered]@{ path = $item.path; before = $current; after = $after })
        }
    }
}

function Invoke-PerfyPathAclFixStep {
    <#
    .SYNOPSIS
    The fix-path-acl step: validates the target, records the plan, backs up the DACLs that change into the results
    folder, applies the fix and verifies the result; adds its steps and a pathAcl record to the result.
    .DESCRIPTION
    With -WhatIf only the plan is recorded. Verification reads every DACL back: no write-type right for a
    non-admin principal, no write for any principal other than LocalSystem, Administrators, TrustedInstaller,
    CREATOR OWNER and OWNER RIGHTS, and owners among LocalSystem, Administrators and TrustedInstaller (plus the
    current user with -TestRoot, which is for the non-elevated tests only).
    A file below the target is held open from before the plan until after the read-back, so that no folder of
    the chain can be renamed meanwhile, and the chain identity is checked around every write (SG1-F02). The
    tree below the target is not held: before the backup and the first write, the fix stops when an item of the
    chain or tree has an owner other than LocalSystem, Administrators or TrustedInstaller, or when a tree item
    would need its own DACL written; only chain DACLs are written (SG1A-F01).
    -TestHook and -TestTrustedOwner are for the non-elevated tests only (see Invoke-PerfyPathAclFix and
    Get-PerfyPathAclTrustedOwner).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ResultFolder,
        [Parameter(Mandatory)][string]$Target,
        [string]$TestRoot = '',
        [scriptblock]$TestHook = $null,
        [AllowEmptyCollection()][string[]]$TestTrustedOwner = @()
    )
    Assert-PerfyTestHook -Hook $TestHook
    $owners = Get-PerfyPathAclTrustedOwner -TestRoot $TestRoot -TestTrustedOwner $TestTrustedOwner
    $record = [ordered]@{
        target      = $Target
        chain       = @()
        hold        = ''
        identity    = $null
        planned     = @()
        inheriting  = 0
        backup      = ''
        backupItems = @()
        changes     = New-Object System.Collections.ArrayList
        after       = @()
    }
    $Result['pathAcl'] = $record
    $chain = @(Get-PerfyPathAclChain -Target $Target -TestRoot $TestRoot)
    $hold = Open-PerfyPathHold -Target $Target
    try {
        $record.hold = $hold.Name
        $identity = Get-PerfyChainIdentity -Chain $chain
        $record.identity = $identity
        Add-PerfyStep -Result $Result -Name 'chain-held' -Ok $true -Detail ('holding ' + $hold.Name + '; volume ' + $identity.volumeSerial + '; ' + (($identity.folders | ForEach-Object { $_.path + '=' + $_.fileId }) -join ', '))
        Invoke-PerfyPathAclFixHeld -Result $Result -Record $record -ResultFolder $ResultFolder -Target $Target -TestRoot $TestRoot -Identity $identity -TestHook $TestHook -TrustedOwner $owners
        Assert-PerfyChainIdentity -Identity $identity -When 'after the read-back'
    }
    finally { $hold.Dispose() }
}

function Invoke-PerfyPathAclFixHeld {
    # The part of Invoke-PerfyPathAclFixStep that runs while the chain is held.
    [CmdletBinding(SupportsShouldProcess)]
    param($Result, $Record, [string]$ResultFolder, [string]$Target, [string]$TestRoot, $Identity, [scriptblock]$TestHook, [string[]]$TrustedOwner)
    $record = $Record
    $plan = Get-PerfyPathAclPlan -Target $Target -TestRoot $TestRoot
    Assert-PerfyChainIdentity -Identity $Identity -When 'while the plan was read'
    $record.chain = $plan.chain
    $record.planned = @($plan.items | Where-Object { ($_.action -eq 'protect') -or ($_.action -eq 'rewrite') } |
            ForEach-Object { [ordered]@{ path = $_.path; action = $_.action; sddl = $_.sddl; planned = $_.planned; writers = $_.writers } })
    $record.inheriting = @($plan.items | Where-Object { $_.action -eq 'inherit' }).Count
    Add-PerfyStep -Result $Result -Name 'target-validated' -Ok $true -Detail ('chain: ' + ($plan.chain -join ' | ') + '; items read: ' + $plan.items.Count)
    # SG1A-F01: untrusted owners and tree items that would need their own DACL written stop the fix here, before
    # the backup and before any write (also with -WhatIf, which reports what a real run would do).
    $refused = @(Get-PerfyPathAclRefusal -Plan $plan -TrustedOwner $TrustedOwner)
    Add-PerfyStep -Result $Result -Name 'plan-trusted' -Ok ($refused.Count -eq 0) -Detail $(if ($refused.Count -eq 0) { 'owners trusted; below the target only inheritance changes' } else { $refused -join '; ' })
    if ($refused.Count -gt 0) { throw ('the PATH ACL fix is refused, no DACL was written: ' + ($refused -join '; ')) }
    $todo = @($plan.items | Where-Object { ($_.action -eq 'protect') -or ($_.action -eq 'rewrite') })
    if (-not $PSCmdlet.ShouldProcess($Target, 'remove the write rights of non-admin principals (' + $todo.Count + ' DACLs)')) {
        Add-PerfyStep -Result $Result -Name 'whatif' -Ok $true -Detail 'no file and no DACL was written; see pathAcl.planned'
        return
    }
    if ($todo.Count -eq 0) {
        Add-PerfyStep -Result $Result -Name 'nothing-to-change' -Ok $true -Detail 'no write ACE of a non-admin principal to remove'
    }
    else {
        $record.backupItems = @($todo | ForEach-Object { [ordered]@{ path = $_.path; folder = $_.folder; sddl = $_.sddl } })
        $record.backup = Save-PerfyPathAclBackup -Plan $plan -Directory $ResultFolder
        Add-PerfyStep -Result $Result -Name 'backup-written' -Ok $true -Detail $record.backup
        Invoke-PerfyPathAclFix -Plan $plan -Change $record.changes -Identity $Identity -TestHook $TestHook
        Add-PerfyStep -Result $Result -Name 'acl-changed' -Ok $true -Detail ([string]$record.changes.Count + ' DACLs written')
    }
    $state = Get-PerfyPathAclPlan -Target $Target -TestRoot $TestRoot
    $record.after = @($state.items | Where-Object { $_.role -eq 'chain' } | ForEach-Object { [ordered]@{ path = $_.path; sddl = $_.sddl } })
    $nonAdmin = @($state.items | Where-Object { $_.nonAdminWrite } | ForEach-Object { $_.path + ': ' + ($_.writers -join ', ') })
    Add-PerfyStep -Result $Result -Name 'no-non-admin-write' -Ok ($nonAdmin.Count -eq 0) -Detail $(if ($nonAdmin.Count -eq 0) { [string]$state.items.Count + ' items checked' } else { $nonAdmin -join '; ' })
    $other = @($state.items | Where-Object { $_.writers.Count -gt 0 } | ForEach-Object { $_.path + ': ' + ($_.writers -join ', ') })
    Add-PerfyStep -Result $Result -Name 'no-other-writer' -Ok ($other.Count -eq 0) -Detail ($other -join '; ')
    $badOwner = @($state.items | Where-Object { $TrustedOwner -notcontains $_.owner } | ForEach-Object { $_.path + ': ' + $_.owner })
    Add-PerfyStep -Result $Result -Name 'owners-trusted' -Ok ($badOwner.Count -eq 0) -Detail ($badOwner -join '; ')
}

function Read-PerfyPathAclBackup {
    <#
    .SYNOPSIS
    Reads and validates a backup written by Save-PerfyPathAclBackup and returns {target, chain, items}.
    .DESCRIPTION
    The target is validated like the fix's target; every item must be a folder of the chain, listed once, with a
    well-formed DACL. An item below the target is refused: the fix writes no DACL there (SG1A-F01), and a write
    by path below the target could be redirected by a folder swap. -TestRoot is for the non-elevated tests only.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$TestRoot = ''
    )
    $file = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($file.PSIsContainer -or ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
        throw 'the backup is not a regular file'
    }
    if ($file.Length -gt 4MB) { throw 'the backup file is too large' }
    try { $data = ConvertFrom-Json -InputObject ([System.IO.File]::ReadAllText($file.FullName)) }
    catch { throw 'the backup is not valid JSON' }
    $field = {
        param($Object, [string]$Name)
        if (($null -eq $Object) -or ($Object -isnot [System.Management.Automation.PSCustomObject])) { throw ('the backup is malformed near ' + $Name) }
        $property = $Object.PSObject.Properties[$Name]
        if ($null -eq $property) { throw ('the backup has no ' + $Name) }
        return $property.Value
    }
    if ((& $field $data 'kind') -cne $script:PathAclBackupKind) { throw 'the file is not a path ACL backup' }
    if ((& $field $data 'version') -ne 1) { throw 'unsupported path ACL backup version' }
    $target = & $field $data 'target'
    if ($target -isnot [string]) { throw 'the backup target is not a string' }
    $chain = @(Get-PerfyPathAclChain -Target $target -TestRoot $TestRoot)
    $entries = @(& $field $data 'items')
    if ($entries.Count -eq 0) { throw 'the backup lists no item' }
    $seen = @{}
    $items = New-Object System.Collections.ArrayList
    foreach ($entry in $entries) {
        $itemPath = & $field $entry 'path'
        $folder = & $field $entry 'folder'
        $sddl = & $field $entry 'sddl'
        if (($itemPath -isnot [string]) -or ($folder -isnot [bool]) -or ($sddl -isnot [string])) {
            throw 'a backup item has a field of the wrong type'
        }
        $inChain = $chain -ccontains $itemPath
        $inTree = $itemPath.StartsWith($target + '\', [System.StringComparison]::Ordinal) -and
            ([System.IO.Path]::GetFullPath($itemPath) -ceq $itemPath) -and -not $itemPath.EndsWith('\')
        if ($inTree) { throw ('a backup item is below the target, only chain folders are restored: ' + $itemPath) }
        if (-not $inChain) { throw ('a backup item is outside the target chain: ' + $itemPath) }
        if ($seen.ContainsKey($itemPath)) { throw ('a backup item is listed twice: ' + $itemPath) }
        $seen[$itemPath] = $true
        if ($sddl -cnotmatch $script:DaclPattern) { throw ('malformed DACL in the backup for ' + $itemPath) }
        $null = Get-PerfyDaclAce -Sddl $sddl
        $null = $items.Add([pscustomobject]@{ path = $itemPath; folder = $folder; sddl = $sddl; chain = $true })
    }
    return [pscustomobject]@{ target = $target; chain = $chain; items = $items.ToArray() }
}

function Restore-PerfyPathAcl {
    <#
    .SYNOPSIS
    Re-applies the DACLs of a validated backup (chain folders only, from the target up) and returns
    {path, status, expected, actual} per item, status being exact, equivalent or different.
    .DESCRIPTION
    Every item is checked (exists, same kind, not a reparse point) before the first write. Writing the top
    folder last re-applies inheritance below it once the explicit parts are back.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([object[]])]
    param(
        [Parameter(Mandatory)]$Backup,
        $Identity = $null
    )
    if (@($Backup.items | Where-Object { -not $_.chain }).Count -gt 0) { throw 'only chain folders are restored (SG1A-F01)' }
    $order = @($Backup.items | Sort-Object -Property @{ Expression = { $_.path.Length } } -Descending)
    foreach ($entry in $order) {
        $item = Get-Item -LiteralPath $entry.path -Force -ErrorAction Stop
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('reparse point: ' + $entry.path) }
        if ([bool]$item.PSIsContainer -ne $entry.folder) { throw ('the item kind differs from the backup: ' + $entry.path) }
    }
    $changed = $false
    foreach ($entry in $order) {
        if ($PSCmdlet.ShouldProcess($entry.path, 'restore the backed-up DACL')) {
            if ($null -ne $Identity) { Assert-PerfyChainIdentity -Identity $Identity -When ('before the DACL write of ' + $entry.path) }
            Set-PerfyItemDacl -Path $entry.path -Sddl $entry.sddl
            if ($null -ne $Identity) { Assert-PerfyChainIdentity -Identity $Identity -When ('during the DACL write of ' + $entry.path) }
            $changed = $true
        }
    }
    if (-not $changed) { return @() }
    $out = New-Object System.Collections.ArrayList
    foreach ($entry in $order) {
        $actual = (Get-PerfyItemSecurity -Path $entry.path).sddl
        $null = $out.Add([ordered]@{
                path     = $entry.path
                status   = (Compare-PerfyDacl -Expected $entry.sddl -Actual $actual)
                expected = $entry.sddl
                actual   = $actual
            })
    }
    return $out.ToArray()
}

function Invoke-PerfyPathAclRestoreStep {
    <#
    .SYNOPSIS
    The restore-path-acl step: validates a backup, refuses to run while the target chain grants write to a
    non-admin principal or while an item of the chain or tree has an untrusted owner or would need its own DACL
    written (SG1A-F01), re-applies the backed-up DACLs and compares them; adds its steps and a pathAcl record to
    the result. -TestRoot and -TestTrustedOwner are for the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$BackupPath,
        [string]$TestRoot = '',
        [AllowEmptyCollection()][string[]]$TestTrustedOwner = @()
    )
    $owners = Get-PerfyPathAclTrustedOwner -TestRoot $TestRoot -TestTrustedOwner $TestTrustedOwner
    $record = [ordered]@{ target = ''; before = @(); restored = @() }
    $Result['pathAcl'] = $record
    $backup = Read-PerfyPathAclBackup -Path $BackupPath -TestRoot $TestRoot
    $record.target = $backup.target
    Add-PerfyStep -Result $Result -Name 'backup-validated' -Ok $true -Detail ([string]$backup.items.Count + ' DACLs for ' + $backup.target)
    # The chain is held from before the state is read until after the read-back (SG1-F02).
    $hold = Open-PerfyPathHold -Target $backup.target
    try {
        $identity = Get-PerfyChainIdentity -Chain $backup.chain
        Add-PerfyStep -Result $Result -Name 'chain-held' -Ok $true -Detail ('holding ' + $hold.Name + '; volume ' + $identity.volumeSerial)
        Invoke-PerfyPathAclRestoreHeld -Result $Result -Record $record -Backup $backup -TestRoot $TestRoot -Identity $identity -TrustedOwner $owners
        Assert-PerfyChainIdentity -Identity $identity -When 'after the read-back'
    }
    finally { $hold.Dispose() }
}

function Invoke-PerfyPathAclRestoreHeld {
    # The part of Invoke-PerfyPathAclRestoreStep that runs while the chain is held.
    [CmdletBinding(SupportsShouldProcess)]
    param($Result, $Record, $Backup, [string]$TestRoot, $Identity, [string[]]$TrustedOwner)
    $record = $Record
    $backup = $Backup
    $state = Get-PerfyPathAclPlan -Target $backup.target -TestRoot $TestRoot
    $record.before = @($backup.items | ForEach-Object { $p = $_.path; [ordered]@{ path = $p; sddl = (@($state.items | Where-Object { $_.path -ceq $p })[0]).sddl } })
    $writable = @($state.items | Where-Object { ($_.role -eq 'chain') -and $_.nonAdminWrite } | ForEach-Object { $_.path })
    if ($writable.Count -gt 0) {
        throw ('the target chain is user-writable, restore refused (a folder could be swapped during the restore): ' + ($writable -join ', '))
    }
    $refused = @(Get-PerfyPathAclRefusal -Plan $state -TrustedOwner $TrustedOwner)
    Add-PerfyStep -Result $Result -Name 'plan-trusted' -Ok ($refused.Count -eq 0) -Detail $(if ($refused.Count -eq 0) { 'owners trusted; below the target only inheritance changes' } else { $refused -join '; ' })
    if ($refused.Count -gt 0) { throw ('the restore is refused, no DACL was written: ' + ($refused -join '; ')) }
    if (-not $PSCmdlet.ShouldProcess($backup.target, 'restore ' + $backup.items.Count + ' backed-up DACLs')) {
        Add-PerfyStep -Result $Result -Name 'whatif' -Ok $true -Detail 'no DACL was written'
        return
    }
    $restored = @(Restore-PerfyPathAcl -Backup $backup -Identity $Identity)
    $record.restored = $restored
    $different = @($restored | Where-Object { $_.status -eq 'different' } | ForEach-Object { $_.path })
    $equivalent = @($restored | Where-Object { $_.status -eq 'equivalent' }).Count
    Add-PerfyStep -Result $Result -Name 'restored' -Ok ($different.Count -eq 0) -Detail ([string]$restored.Count + ' DACLs written, ' + $equivalent + ' equivalent in another ACE order; different: ' + ($different -join ', '))
}

# --- M0b.5 probe batch (SG1-F01): probe folder, image, temporary service, groups, staged tasks ------------
#
# Choices where the specification leaves room, all the most restrictive option (docs/design/security-
# architecture.md section 8.1, for the SG1 addendum):
# - The service account is written as 'NT SERVICE\Perfy' (the SCM has no SID form for it); its SID is computed
#   (S-1-5-80 + SHA-1 of the upper-case name) and compared with the threat model value before anything else.
# - An existing C:\ProgramData\Perfy is always moved aside (quarantine by rename, contents untouched, at most 3
#   times); it is not taken over first, because the rename needs only FILE_DELETE_CHILD on ProgramData and
#   taking ownership would need SeTakeOwnershipPrivilege enabled in the elevated session. The cleanup renames the
#   item found there back once the step's own folders are removed (BC-2620: it may be the data root of an
#   installed or uninstalled Perfy). An existing C:\Program Files\Perfy stops the step (Program Files is
#   admin-only: it would be an install).
# - One service per run: created, started once, deleted, so each run gets a fresh token and no binPath is
#   ever changed in place. The service is created with New-Service (the binary path goes to CreateServiceW
#   as one string, with no command-line quoting by PowerShell), then sc.exe sets the account, the SID type
#   and the required privileges with arguments that contain no quote. The configuration is read back from
#   the registry (locale-free), never from sc.exe output.
# - Group membership by SID: the localized group name is resolved from the well-known SID and the account
#   name (NT SERVICE\Perfy) from the service SID; net.exe localgroup adds and removes the member with them,
#   on an explicit command line. Removal falls back to ADSI by SID (WinNT://<SID>) only when the member is
#   still listed after net.exe or the name no longer resolves, and the service is deleted only once the
#   removal worked (SG1A-F06, SG1S-F01). Membership is read back by SID through CIM and through the ADSI
#   member list; a read that fails counts as a member.
# - Staged tasks use the Task Scheduler COM API (no module import): principal S-1-5-18 (or S-1-5-19) by
#   SID, no trigger, the staging folder as working folder, a time limit, created with TASK_CREATE (an
#   existing name fails) and deleted in all cases.

$script:PerfyServiceName = 'Perfy'
$script:PerfyServiceAccount = 'NT SERVICE\Perfy'
$script:PerfyServiceSid = 'S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743'
$script:PerformanceMonitorUsersSid = 'S-1-5-32-558'
$script:PerformanceLogUsersSid = 'S-1-5-32-559'
$script:ProbeFileMaxBytes = 16MB

function Get-PerfyServiceSid {
    <#
    .SYNOPSIS
    Returns the service SID of a service name: S-1-5-80- followed by the SHA-1 of the upper-case name
    (UTF-16LE) read as five little-endian 32-bit numbers. No lookup: the service need not exist.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Name)
    $sha = [System.Security.Cryptography.SHA1]::Create()
    try { $bytes = $sha.ComputeHash([System.Text.Encoding]::Unicode.GetBytes($Name.ToUpperInvariant())) }
    finally { $sha.Dispose() }
    $parts = for ($i = 0; $i -lt 20; $i += 4) { [System.BitConverter]::ToUInt32($bytes, $i) }
    return 'S-1-5-80-' + ($parts -join '-')
}

function Get-PerfyReaderName {
    <#
    .SYNOPSIS
    Returns the names the probe must redact for the reader (the interactive user): account name, domain or
    computer name and profile folder leaf, from the reader SID (SG1-F14). Never written to a file by the module.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][string]$ReaderSid)
    if (-not (Test-PerfySid -Sid $ReaderSid)) { throw 'ReaderSid is not a local or domain account SID' }
    $names = New-Object System.Collections.ArrayList
    $account = (New-Object System.Security.Principal.SecurityIdentifier($ReaderSid)).Translate([System.Security.Principal.NTAccount]).Value
    foreach ($part in $account.Split('\')) { if ($part) { $null = $names.Add($part) } }
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\' + $ReaderSid)
    if ($null -ne $key) {
        try {
            $profilePath = [string]$key.GetValue('ProfileImagePath')
            if ($profilePath) { $null = $names.Add([System.IO.Path]::GetFileName($profilePath.TrimEnd('\'))) }
        }
        finally { $key.Close() }
    }
    return [string[]]@($names | Where-Object { $_ -and ($_ -cmatch '\A[^"\x00-\x1f]{1,128}\z') } | Select-Object -Unique)
}

function Get-PerfyFolderProblem {
    <#
    .SYNOPSIS
    Returns why an existing folder is not safe to reuse ('' when it is): reparse point, owner other than
    Administrators or LocalSystem, or a DACL different from the expected one.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Sddl
    )
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { return 'reparse point' }
    if (-not $item.PSIsContainer) { return 'not a folder' }
    $acl = Get-Acl -LiteralPath $Path -ErrorAction Stop
    $expected = New-Object System.Security.AccessControl.DirectorySecurity
    $expected.SetSecurityDescriptorSddlForm($Sddl)
    $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if ($owner -ne $expected.GetOwner([System.Security.Principal.SecurityIdentifier]).Value) { return ('owner ' + $owner) }
    if ($acl.GetSecurityDescriptorSddlForm('Access') -cne $expected.GetSecurityDescriptorSddlForm('Access')) { return 'DACL differs' }
    return ''
}

function Move-PerfyQuarantine {
    <#
    .SYNOPSIS
    Moves an existing folder (or junction, or file) aside by renaming it to <name>.quarantine-<UTC>-<16 hex>
    in the same parent, without reading, changing or following its content, and returns the new path.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path).TrimEnd('\')
    $parent = [System.IO.Path]::GetDirectoryName($full)
    $random = [guid]::NewGuid().ToString('N').Substring(0, 16)
    $target = Join-Path $parent ([System.IO.Path]::GetFileName($full) + '.quarantine-' + (Get-PerfyUtcStamp) + '-' + $random)
    if ($PSCmdlet.ShouldProcess($full, 'move aside to ' + $target)) {
        if ([System.IO.File]::Exists($full)) { [System.IO.File]::Move($full, $target) }
        else { [System.IO.Directory]::Move($full, $target) }
    }
    return $target
}

function Test-PerfyNameTaken {
    # Whether a file, folder or link of that name exists, read from the name's own attributes (a junction or a link
    # whose target is gone still takes the name).
    [OutputType([bool])]
    param([Parameter(Mandatory)][string]$Path)
    try { $null = [System.IO.File]::GetAttributes($Path); return $true }
    catch [System.IO.FileNotFoundException] { return $false }
    catch [System.IO.DirectoryNotFoundException] { return $false }
}

function Restore-PerfyQuarantine {
    <#
    .SYNOPSIS
    BC-2620: renames an item that Move-PerfyQuarantine moved aside back to its original path, without reading,
    changing or following it (a rename moves a junction itself), and only while that path is free: an item at the
    path is never replaced; the moved item then stays where it is and the call fails with both names.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Destination
    )
    if (Test-PerfyNameTaken -Path $Destination) { throw ($Destination + ' exists again, so ' + $Path + ' stays where it is') }
    if (-not (Test-PerfyNameTaken -Path $Path)) { throw ('the item moved aside is gone: ' + $Path) }
    if ($PSCmdlet.ShouldProcess($Path, 'rename back to ' + $Destination)) {
        if ([System.IO.File]::Exists($Path)) { [System.IO.File]::Move($Path, $Destination) }
        else { [System.IO.Directory]::Move($Path, $Destination) }
    }
}

function Get-PerfyQuarantineRestoreAction {
    <#
    .SYNOPSIS
    BC-2620: the Invoke-PerfyCleanup action that puts back the item Initialize-PerfyProbeFolder found at -Path and
    moved aside (the first one of -Quarantined; any later one appeared while the step ran and stays moved aside). It
    runs after the step's own folders were removed ('after' the removal of -Path) and renames the item back with
    Restore-PerfyQuarantine; its restored field is then set from a read-back (the item at -Path again, nothing left
    moved aside), so the leftover check that follows knows what is at -Path (Invoke-PerfyProbeFolderCleanup,
    N4-PS-05). No action when nothing was moved aside.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [AllowEmptyCollection()][object[]]$Quarantined = @()
    )
    if (@($Quarantined).Count -eq 0) { return @() }
    $block = {
        param($action)
        Restore-PerfyQuarantine -Path $action.from -Destination $action.path
        $action.restored = (Test-PerfyNameTaken -Path $action.path) -and -not (Test-PerfyNameTaken -Path $action.from)
    }
    return @(@{ name = ('restore ' + $Path); after = ('remove ' + $Path); path = $Path; from = [string]@($Quarantined)[0]; restored = $false; block = $block })
}

function Initialize-PerfyProbeFolder {
    <#
    .SYNOPSIS
    Creates <Root>\Perfy (O:BA, SYSTEM and Administrators full control, the service SID read) and
    <Root>\Perfy\probe (the service SID may also modify, without WRITE_DAC or WRITE_OWNER), both with
    protected descriptors at creation (SG1-09). An existing <Root>\Perfy is moved aside first (threat model
    section 9.3 quarantine rule; at most 3 times). Returns {root, probe, quarantined}. #149 (BC-2908): refused,
    before anything is moved or created, while Perfy is installed (its collector service exists): <ProgramData>\Perfy
    is then the collector's live data folder, not a probe leftover.
    .DESCRIPTION
    -Root defaults to ProgramData. -AdminSid (owner, full control in place of Administrators) is for the
    non-elevated tests only: a standard user cannot make Administrators the owner nor act as one. Each folder
    is appended to -Created ({path, sddl}) as soon as it exists, so that a failure after the first one still
    lets the caller remove it (SG1A-F07), and each item moved aside to -Quarantined as soon as it is moved, so
    that the caller's cleanup puts the first one back (Get-PerfyQuarantineRestoreAction, BC-2620).
    -InstalledService (the name of the service whose presence means Perfy is installed) is for the non-elevated
    tests only; the guard applies to the real ProgramData, a test -Root is never the collector's folder.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [string]$ServiceSid = $script:PerfyServiceSid,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$InstalledService = $script:PerfyServiceName,
        [string]$AdminSid = $script:AdministratorsSid,
        [AllowEmptyCollection()][System.Collections.ArrayList]$Created = (New-Object System.Collections.ArrayList),
        [AllowEmptyCollection()][System.Collections.ArrayList]$Quarantined = (New-Object System.Collections.ArrayList)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'ServiceSid', 'InstalledService'
    if (($Root -ne (Get-PerfyKnownFolder -Name ProgramData)) -and (Test-PerfyElevated)) { throw 'Root is for non-elevated tests only' }
    if (($AdminSid -ne $script:AdministratorsSid) -and (Test-PerfyElevated)) { throw 'AdminSid is for non-elevated tests only' }
    if ($ServiceSid -cnotmatch '\AS-1-5-80(-[0-9]+){5}\z') { throw 'ServiceSid is not a service SID' }
    $perfy = Join-Path $Root 'Perfy'
    # #149 (BC-2908): with Perfy installed, <ProgramData>\Perfy is the collector's live data folder (its store and
    # logs): it is never moved aside, even under -WhatIf, and nothing is created.
    # Review L1: the broker's service key counts too (an install whose collector key is gone, a partial uninstall).
    if ($Root -eq (Get-PerfyKnownFolder -Name ProgramData)) {
        $names = if ($PSBoundParameters.ContainsKey('InstalledService')) { @($InstalledService) } else { @($script:PerfyServiceName, 'PerfyBroker') }
        foreach ($name in $names) {
            $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SYSTEM\CurrentControlSet\Services\' + $name)
            if ($null -ne $key) {
                $key.Dispose()
                throw ('Perfy is installed (service ' + $name + '): ' + $perfy + ' is its data folder and is not moved aside; nothing was changed')
            }
        }
    }
    $probe = Join-Path $perfy 'probe'
    $rootSddl = 'O:' + $AdminSid + 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $AdminSid + ')(A;;0x1200a9;;;' + $ServiceSid + ')'
    $probeSddl = 'O:' + $AdminSid + 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $AdminSid + ')(A;OICI;0x1301bf;;;' + $ServiceSid + ')'
    # The moves of this call (a planned one under -WhatIf); -Quarantined gets the real ones only (PowerShell names are
    # case-insensitive, so the two lists need different names).
    $moves = New-Object System.Collections.ArrayList
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        if (-not (Test-Path -LiteralPath $perfy)) { break }
        $moved = Move-PerfyQuarantine -Path $perfy
        $null = $moves.Add($moved)
        if ($WhatIfPreference) { break }
        $null = $Quarantined.Add($moved)
    }
    if (-not $WhatIfPreference) {
        if (Test-Path -LiteralPath $perfy) { throw ('cannot move aside ' + $perfy + ' after 3 attempts') }
        $null = New-PerfyProtectedFolder -Path $perfy -Sddl $rootSddl
        $null = $Created.Add([pscustomobject]@{ path = $perfy; sddl = $rootSddl })
        $null = New-PerfyProtectedFolder -Path $probe -Sddl $probeSddl
        $null = $Created.Add([pscustomobject]@{ path = $probe; sddl = $probeSddl })
    }
    return [pscustomobject]@{ root = $perfy; probe = $probe; quarantined = $moves.ToArray(); rootSddl = $rootSddl; probeSddl = $probeSddl }
}

function Remove-PerfyCreatedFolder {
    <#
    .SYNOPSIS
    Removes a folder created by this module: only if it still has the expected owner and DACL; its direct
    files are deleted one by one (no recursion, no reparse point, no subfolder), then the folder.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Sddl
    )
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $problem = Get-PerfyFolderProblem -Path $Path -Sddl $Sddl
    if ($problem) { throw ('refusing to remove ' + $Path + ': ' + $problem) }
    foreach ($child in @(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop)) {
        if ($child.PSIsContainer -or ($child.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
            throw ('refusing to remove ' + $Path + ': it holds ' + $child.Name)
        }
    }
    if ($PSCmdlet.ShouldProcess($Path, 'delete its files and the folder')) {
        foreach ($child in @(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop)) { [System.IO.File]::Delete($child.FullName) }
        [System.IO.Directory]::Delete($Path)
    }
}

function Copy-PerfyFileNew {
    <#
    .SYNOPSIS
    Copies a regular file (not a reparse point, at most 16 MiB by default) into a new file that must not exist
    (CreateNew) and returns the SHA-256 of the bytes written.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$Destination,
        [long]$MaxBytes = $script:ProbeFileMaxBytes
    )
    if (-not $PSCmdlet.ShouldProcess($Destination, 'write a new copy of ' + $Source)) { return '' }
    $item = Get-Item -LiteralPath $Source -Force -ErrorAction Stop
    if ($item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { throw ('not a regular file: ' + $Source) }
    if ($item.Length -gt $MaxBytes) { throw ('file too large: ' + $Source) }
    $bytes = [System.IO.File]::ReadAllBytes($item.FullName)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $hash = -join ($sha.ComputeHash($bytes) | ForEach-Object { $_.ToString('X2') }) }
    finally { $sha.Dispose() }
    $stream = New-Object System.IO.FileStream($Destination, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
    try { $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) }
    finally { $stream.Dispose() }
    return $hash
}

function Install-PerfyProbeImage {
    <#
    .SYNOPSIS
    Copies the staged probe executable to <ProgramFiles>\Perfy\probe\perfy-probe.exe in folders created with
    protected descriptors (the service SID may read and execute) and checks the copy's SHA-256 against
    STAGE.txt. An existing <ProgramFiles>\Perfy stops the step. Returns {root, folder, image}. Each folder is
    appended to -Created ({path, sddl}) as soon as it exists (SG1A-F07): a hash mismatch or a failed copy
    leaves folders the caller must remove.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$ExpectedSha256,
        [ValidateNotNullOrEmpty()][string]$ProgramFiles = (Get-PerfyKnownFolder -Name ProgramFiles),
        [string]$ServiceSid = $script:PerfyServiceSid,
        [string]$AdminSid = $script:AdministratorsSid,
        [AllowEmptyCollection()][System.Collections.ArrayList]$Created = (New-Object System.Collections.ArrayList)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'ServiceSid'
    if (($ProgramFiles -ne (Get-PerfyKnownFolder -Name ProgramFiles)) -and (Test-PerfyElevated)) { throw 'ProgramFiles is for non-elevated tests only' }
    if (($AdminSid -ne $script:AdministratorsSid) -and (Test-PerfyElevated)) { throw 'AdminSid is for non-elevated tests only' }
    if ($ExpectedSha256 -cnotmatch '\A[0-9A-F]{64}\z') { throw 'the expected SHA-256 is malformed' }
    $root = Join-Path $ProgramFiles 'Perfy'
    $folder = Join-Path $root 'probe'
    $image = Join-Path $folder 'perfy-probe.exe'
    $sddl = 'O:' + $AdminSid + 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $AdminSid + ')(A;OICI;0x1200a9;;;' + $ServiceSid + ')'
    if (Test-Path -LiteralPath $root) { throw ($root + ' already exists: refusing to install over it') }
    $record = [pscustomobject]@{ root = $root; folder = $folder; image = $image; sddl = $sddl }
    if (-not $PSCmdlet.ShouldProcess($image, 'install the staged probe')) { return $record }
    $null = New-PerfyProtectedFolder -Path $root -Sddl $sddl
    $null = $Created.Add([pscustomobject]@{ path = $root; sddl = $sddl })
    $null = New-PerfyProtectedFolder -Path $folder -Sddl $sddl
    $null = $Created.Add([pscustomobject]@{ path = $folder; sddl = $sddl })
    $hash = Copy-PerfyFileNew -Source $Source -Destination $image -MaxBytes 64MB
    if ($hash -cne $ExpectedSha256) { throw 'the staged probe does not have the SHA-256 listed in STAGE.txt' }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $image -ErrorAction Stop).Hash -cne $ExpectedSha256) { throw 'the installed probe differs from the staged one' }
    return $record
}

function Get-PerfyStageHash {
    # The SHA-256 that STAGE.txt lists for a bundle member (for example 'payload/perfy-probe.exe').
    [OutputType([string])]
    param([string]$Bundle, [string]$Member)
    foreach ($line in [System.IO.File]::ReadAllLines((Join-Path $Bundle 'STAGE.txt'))) {
        if ($line -cmatch '\A([0-9A-F]{64})  ([A-Za-z0-9._/-]+)\z' -and ($Matches[2] -ceq $Member)) { return $Matches[1] }
    }
    throw ('STAGE.txt does not list ' + $Member)
}

function ConvertTo-PerfyCommandLine {
    <#
    .SYNOPSIS
    Joins an executable path and arguments into one command line: the path and every argument containing a
    space are quoted. An empty argument, a control character, a double quote or a trailing backslash is
    refused, so that no argument can end a quoted one or start another. With -Expanding (a service ImagePath,
    stored as REG_EXPAND_SZ, or scheduled task arguments, both expanded by Windows) a percent sign is refused
    too, so that no %VAR% is expanded in a value such as a --redact name (SG1A-F13).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [AllowEmptyCollection()][string[]]$Arguments = @(),
        [switch]$Expanding
    )
    $parts = New-Object System.Collections.ArrayList
    foreach ($value in @($Path) + @($Arguments)) {
        if ($value -cnotmatch '\A[^"\x00-\x1f\x7f]+\z' -or $value.EndsWith('\')) {
            throw 'a command-line argument is empty, holds a control character or a double quote, or ends with a backslash'
        }
        if ($Expanding -and $value.Contains('%')) { throw 'a command-line argument holds a percent sign, which Windows would expand' }
        if ($value.Contains(' ')) { $null = $parts.Add('"' + $value + '"') } else { $null = $parts.Add($value) }
    }
    return ($parts -join ' ')
}

function Get-PerfyServiceConfig {
    <#
    .SYNOPSIS
    Reads a service's configuration from the registry (locale-free): image path, account, type, start,
    SID type, required privileges, failure actions present. Returns $null when the service does not exist.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([string]$Name = $script:PerfyServiceName)
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Name'
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SYSTEM\CurrentControlSet\Services\' + $Name)
    if ($null -eq $key) { return $null }
    try {
        return [pscustomobject]@{
            imagePath          = [string]$key.GetValue('ImagePath', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            objectName         = [string]$key.GetValue('ObjectName')
            type               = [int]$key.GetValue('Type', -1)
            start              = [int]$key.GetValue('Start', -1)
            sidType            = [int]$key.GetValue('ServiceSidType', 0)
            requiredPrivileges = [string[]]@($key.GetValue('RequiredPrivileges', [string[]]@()))
            failureActions     = ($null -ne $key.GetValue('FailureActions'))
        }
    }
    finally { $key.Close() }
}

function Test-PerfyProbeServiceConfig {
    <#
    .SYNOPSIS
    Returns the differences between a service configuration (Get-PerfyServiceConfig) and the probe service
    contract (SG1-07): own process, demand start, NT SERVICE\Perfy, SID type unrestricted, required
    privileges exactly SeChangeNotifyPrivilege, no failure actions, the expected image path.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][AllowNull()]$Config,
        [Parameter(Mandatory)][string]$ImagePath
    )
    if ($null -eq $Config) { return [string[]]@('the service does not exist') }
    $problems = New-Object System.Collections.ArrayList
    if ($Config.imagePath -cne $ImagePath) { $null = $problems.Add('image path differs') }
    if ($Config.objectName -ne $script:PerfyServiceAccount) { $null = $problems.Add('account is not NT SERVICE\Perfy') }
    if ($Config.type -ne 0x10) { $null = $problems.Add('type is not own process') }
    if ($Config.start -ne 3) { $null = $problems.Add('start is not demand') }
    if ($Config.sidType -ne 1) { $null = $problems.Add('SID type is not unrestricted') }
    if ((@($Config.requiredPrivileges) -join ',') -cne 'SeChangeNotifyPrivilege') { $null = $problems.Add('required privileges are not exactly SeChangeNotifyPrivilege') }
    if ($Config.failureActions) { $null = $problems.Add('failure actions are set') }
    return [string[]]$problems.ToArray()
}

function Invoke-PerfySc {
    # Runs System32 sc.exe with arguments that contain no quote; throws on a non-zero exit code.
    [CmdletBinding(SupportsShouldProcess)]
    param([Parameter(Mandatory)][string[]]$Arguments)
    foreach ($a in $Arguments) { if ($a.Contains('"')) { throw 'sc.exe arguments must not contain a double quote' } }
    if ($PSCmdlet.ShouldProcess('sc.exe ' + ($Arguments -join ' '), 'run')) {
        $sc = Join-Path ([System.Environment]::SystemDirectory) 'sc.exe'
        $null = & $sc @Arguments
        if ($LASTEXITCODE -ne 0) { throw ('sc.exe ' + $Arguments[0] + ' failed with exit code ' + $LASTEXITCODE) }
    }
}

function New-PerfyProbeService {
    <#
    .SYNOPSIS
    Creates the temporary demand-start service Perfy (NT SERVICE\Perfy, SID type unrestricted, required
    privileges SeChangeNotifyPrivilege only, no failure actions) for one probe run and checks its
    configuration from the registry. Refuses when a service of that name exists.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Image,
        [Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Arguments,
        [string]$Display = ''
    )
    if ((Get-PerfyServiceSid -Name $script:PerfyServiceName) -ne $script:PerfyServiceSid) { throw 'the service SID differs from the threat model' }
    $commandLine = ConvertTo-PerfyCommandLine -Path $Image -Arguments $Arguments -Expanding
    if ($null -ne (Get-PerfyServiceConfig)) { throw 'a service named Perfy already exists' }
    if ($PSCmdlet.ShouldProcess($script:PerfyServiceName, 'create the probe service: ' + $Display)) {
        $null = New-Service -Name $script:PerfyServiceName -BinaryPathName $commandLine -StartupType Manual -DisplayName 'Perfy probe (M0b.5, temporary)' -ErrorAction Stop
        Invoke-PerfySc -Arguments @('config', $script:PerfyServiceName, 'obj=', $script:PerfyServiceAccount, 'type=', 'own')
        Invoke-PerfySc -Arguments @('sidtype', $script:PerfyServiceName, 'unrestricted')
        Invoke-PerfySc -Arguments @('privs', $script:PerfyServiceName, 'SeChangeNotifyPrivilege')
        $problems = @(Test-PerfyProbeServiceConfig -Config (Get-PerfyServiceConfig) -ImagePath $commandLine)
        if ($problems.Count -gt 0) { throw ('the probe service configuration is wrong: ' + ($problems -join '; ')) }
    }
    return $commandLine
}

function Wait-PerfyServiceStopped {
    <#
    .SYNOPSIS
    Starts the service once and waits until it stopped (at most -TimeoutSeconds); returns {state, exitCode,
    serviceExitCode}. A service still running at the timeout is stopped and reported.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [string]$Name = $script:PerfyServiceName,
        [int]$TimeoutSeconds = 180
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Name'
    $result = [pscustomobject]@{ state = 'not started'; exitCode = -1; serviceExitCode = -1 }
    if (-not $PSCmdlet.ShouldProcess($Name, 'start once and wait')) { return $result }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    Invoke-PerfySc -Arguments @('start', $Name)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    do {
        Start-Sleep -Milliseconds 500
        $svc = Get-CimInstance -ClassName Win32_Service -Filter ("Name = '" + $Name + "'") -ErrorAction Stop
    } while (($svc.State -ne 'Stopped') -and ([DateTime]::UtcNow -lt $deadline))
    if ($svc.State -ne 'Stopped') {
        Invoke-PerfySc -Arguments @('stop', $Name)
        $result.state = 'timeout'
    }
    else { $result.state = 'stopped' }
    $result.exitCode = [int64]$svc.ExitCode
    $result.serviceExitCode = [int64]$svc.ServiceSpecificExitCode
    return $result
}

function Remove-PerfyProbeService {
    <#
    .SYNOPSIS
    Deletes the service Perfy and waits until its registry key is gone (at most 30 s).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param()
    if ($null -eq (Get-PerfyServiceConfig)) { return }
    if ($PSCmdlet.ShouldProcess($script:PerfyServiceName, 'delete the service')) {
        Invoke-PerfySc -Arguments @('delete', $script:PerfyServiceName)
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while (($null -ne (Get-PerfyServiceConfig)) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Milliseconds 250 }
        if ($null -ne (Get-PerfyServiceConfig)) { throw 'the service Perfy is still registered 30 s after its deletion' }
    }
}

function Get-PerfyGroupName {
    # The (localized) name of a group the probe step may change, from its well-known SID; never a hard-coded name.
    [OutputType([string])]
    param([string]$GroupSid)
    if ($GroupSid -notin @($script:PerformanceMonitorUsersSid, $script:PerformanceLogUsersSid)) { throw 'only the Performance Monitor Users and Performance Log Users groups are handled' }
    return Get-PerfyLocalGroupName -GroupSid $GroupSid
}

function Get-PerfyLocalGroupName {
    # The (localized) name of a built-in local group (S-1-5-32-<RID>), resolved from its SID.
    [OutputType([string])]
    param([string]$GroupSid)
    if ($GroupSid -cnotmatch '\AS-1-5-32-[0-9]{3}\z') { throw 'not a built-in local group SID' }
    $account = (New-Object System.Security.Principal.SecurityIdentifier($GroupSid)).Translate([System.Security.Principal.NTAccount]).Value
    return $account.Split('\')[-1]
}

function Get-PerfyGroupMemberSid {
    <#
    .SYNOPSIS
    Returns the member SIDs of the built-in local group with the given SID: the objectSid of every member the
    ADSI WinNT provider lists, including members whose account no longer resolves. It never uses IsMember
    nor binds WinNT://<SID>, which the SG1 sign-off measured as unreliable (SG1S-F01).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][string]$GroupSid)
    $group = [ADSI]('WinNT://./' + (Get-PerfyLocalGroupName -GroupSid $GroupSid) + ',group')
    $sids = foreach ($member in @($group.Invoke('Members'))) {
        $bytes = [byte[]]$member.GetType().InvokeMember('objectSid', 'GetProperty', $null, $member, $null)
        (New-Object System.Security.Principal.SecurityIdentifier($bytes, 0)).Value
    }
    return [string[]]@($sids)
}

function Get-PerfyGroupMemberSidCim {
    <#
    .SYNOPSIS
    Returns the member SIDs of the built-in local group with the given SID through CIM (the Win32_Group
    found by SID, the SID property of its Win32_GroupUser members); no name is compared. A member whose
    account does not resolve may be missing from this read (unverified), so Test-PerfyGroupMember combines
    it with Get-PerfyGroupMemberSid (SG1S-F01).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][string]$GroupSid)
    if ($GroupSid -cnotmatch '\AS-1-5-32-[0-9]{3}\z') { throw 'not a built-in local group SID' }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $groups = @(Get-CimInstance -ClassName Win32_Group -Filter ("LocalAccount = TRUE AND SID = '" + $GroupSid + "'") -ErrorAction Stop)
    if ($groups.Count -ne 1) { throw ('the local group ' + $GroupSid + ' was found ' + $groups.Count + ' times') }
    $sids = foreach ($member in @(Get-CimAssociatedInstance -InputObject $groups[0] -Association Win32_GroupUser -ErrorAction Stop)) { [string]$member.SID }
    return [string[]]@($sids)
}

function Get-PerfyAccountName {
    <#
    .SYNOPSIS
    Returns the account name of a SID (for the probe service SID: NT SERVICE\Perfy, while the service exists)
    and checks that the name maps back to the same SID. Throws when the SID does not resolve.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Sid)
    $name = (New-Object System.Security.Principal.SecurityIdentifier($Sid)).Translate([System.Security.Principal.NTAccount]).Value
    $back = (New-Object System.Security.Principal.NTAccount($name)).Translate([System.Security.Principal.SecurityIdentifier]).Value
    if ($back -cne $Sid) { throw 'the account name does not map back to the SID' }
    return $name
}

function Invoke-PerfyNet {
    <#
    .SYNOPSIS
    Runs System32 net.exe once with the given arguments, joined explicitly by ConvertTo-PerfyCommandLine (no
    quote, control character or trailing backslash; an argument with a space is quoted), and returns its exit
    code (-1 after 60 s, the process being ended with every process it started: net.exe runs net1.exe, BC-34).
    The output is localized text: it is read and discarded, never parsed.
    #>
    [CmdletBinding()]
    [OutputType([int])]
    param([Parameter(Mandatory)][string[]]$Arguments)
    $exe = Join-Path ([System.Environment]::SystemDirectory) 'net.exe'
    $line = ConvertTo-PerfyCommandLine -Path $exe -Arguments $Arguments
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $exe
    $info.Arguments = $line.Substring((ConvertTo-PerfyCommandLine -Path $exe).Length).TrimStart()
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    try {
        $null = $process.StandardOutput.ReadToEndAsync()
        $null = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(60000)) {
            try { $null = Stop-PerfyProcessTree -Process $process -WhatIf:$false } catch { $null = $_ }
            return -1
        }
        $process.WaitForExit()
        return $process.ExitCode
    }
    finally { $process.Dispose() }
}

# The commands Set-PerfyGroupMember and Test-PerfyGroupMember use; a non-elevated test replaces any of them
# through -TestSeam (Get-PerfyGroupCommand).
$script:GroupCommand = @{
    cim        = { param([string]$GroupSid) Get-PerfyGroupMemberSidCim -GroupSid $GroupSid }
    adsi       = { param([string]$GroupSid) Get-PerfyGroupMemberSid -GroupSid $GroupSid }
    account    = { param([string]$Sid) Get-PerfyAccountName -Sid $Sid }
    net        = { param([string[]]$Arguments) Invoke-PerfyNet -Arguments $Arguments }
    adsiRemove = {
        param([string]$GroupName, [string]$MemberPath)
        $group = [ADSI]('WinNT://./' + $GroupName + ',group')
        $null = $group.Invoke('Remove', $MemberPath)
    }
}

function Get-PerfyGroupCommand {
    # The group commands, with the entries of -TestSeam (non-elevated tests only) in place of the real ones.
    [OutputType([hashtable])]
    param([System.Collections.IDictionary]$TestSeam)
    Assert-PerfyTestHook -Hook $TestSeam
    $command = @{}
    foreach ($key in $script:GroupCommand.Keys) { $command[$key] = $script:GroupCommand[$key] }
    if ($null -ne $TestSeam) {
        foreach ($key in $TestSeam.Keys) {
            if (-not $command.ContainsKey($key)) { throw ('unknown group command: ' + $key) }
            $command[$key] = $TestSeam[$key]
        }
    }
    return $command
}

function Test-PerfyGroupMember {
    <#
    .SYNOPSIS
    Reads whether a SID is a member of a built-in local group, by SID, twice: through CIM and through the
    ADSI member list (objectSid). Returns {member, listed, failed, detail}: listed when either read lists
    the SID, failed when either read failed, member when listed or failed (a membership that cannot be read
    is never reported absent, SG1S-F01).
    .DESCRIPTION
    -TestSeam replaces the reads in the non-elevated tests only.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$GroupSid,
        [Parameter(Mandatory)][string]$MemberSid,
        [System.Collections.IDictionary]$TestSeam = $null
    )
    $command = Get-PerfyGroupCommand -TestSeam $TestSeam
    $listed = $false
    $failed = $false
    $parts = New-Object System.Collections.ArrayList
    foreach ($read in 'cim', 'adsi') {
        try {
            $found = @(& $command[$read] $GroupSid) -contains $MemberSid
            if ($found) { $listed = $true }
            $null = $parts.Add($read + ' ' + $(if ($found) { 'listed' } else { 'not listed' }))
        }
        catch {
            $failed = $true
            $null = $parts.Add($read + ' failed: ' + $_.Exception.Message)
        }
    }
    return [pscustomobject]@{ member = ($listed -or $failed); listed = $listed; failed = $failed; detail = ($parts -join ', ') }
}

function ConvertTo-PerfyAdsiSidPath {
    <#
    .SYNOPSIS
    Returns the ADSI WinNT path of a member SID (WinNT://<SID>), which names the member without resolving
    an account name, for the removal fallback once the service no longer exists (SG1A-F06). That Remove
    accepts it is an elevated assumption; it is never used to read membership (SG1S-F01).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Sid)
    if ($Sid -cnotmatch '\AS-1-5-(21|32|80)(-[0-9]+){1,14}\z') { throw 'not a local, built-in or service SID' }
    return 'WinNT://' + $Sid
}

function Set-PerfyGroupMember {
    <#
    .SYNOPSIS
    Adds the probe service account to (-Present) or removes it from the local group with the given
    well-known SID, checks the membership by SID afterwards (Test-PerfyGroupMember) and returns
    {group, present, by, attempts, plan, read}; by names the path that made the change ('net.exe', 'adsi',
    or '' when nothing had to change).
    .DESCRIPTION
    Both changes run net.exe localgroup with the localized group name (resolved from the group SID) and the
    account name resolved from the service SID (NT SERVICE\Perfy, which resolves while the service exists),
    the path proven before SG1A-F06. Removal falls back to ADSI by SID (WinNT://<SID>, an elevated
    assumption) only when the member is still listed after net.exe, or when the account name no longer
    resolves; a member still listed after both is reported as left over by an exception, so that the caller
    keeps the service (Invoke-PerfyCleanup 'after', SG1A-F06, SG1S-F01). -WhatIf returns the plan and
    changes nothing. -TestSeam (Get-PerfyGroupCommand) is for the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$GroupSid,
        [switch]$Present,
        [System.Collections.IDictionary]$TestSeam = $null
    )
    $name = Get-PerfyGroupName -GroupSid $GroupSid
    $command = Get-PerfyGroupCommand -TestSeam $TestSeam
    $sid = $script:PerfyServiceSid
    $verb = if ($Present) { '/add' } else { '/delete' }
    $record = [pscustomobject]@{ group = $GroupSid; present = [bool]$Present; by = ''; attempts = ''; plan = ''; read = '' }
    $attempts = New-Object System.Collections.ArrayList
    $state = Test-PerfyGroupMember -GroupSid $GroupSid -MemberSid $sid -TestSeam $TestSeam
    $record.read = $state.detail
    if ($Present) {
        if ($state.failed) { throw ('the membership of the service SID in ' + $GroupSid + ' cannot be read: ' + $state.detail) }
        if ($state.listed) { return $record }
        $record.plan = 'net.exe localgroup "' + $name + '" <account of ' + $sid + '> /add'
    }
    else {
        if (-not $state.member) { return $record }
        $record.plan = 'net.exe localgroup "' + $name + '" <account of ' + $sid + '> /delete, then ADSI Remove ' + (ConvertTo-PerfyAdsiSidPath -Sid $sid)
    }
    if (-not $PSCmdlet.ShouldProcess($GroupSid, $record.plan)) { return $record }
    # 1. net.exe with the account name, while it resolves.
    try {
        $account = [string](& $command.account $sid)
        $code = & $command.net @('localgroup', $name, $account, $verb)
        $null = $attempts.Add('net.exe: exit ' + $code)
    }
    catch { $null = $attempts.Add('net.exe: not run, ' + $_.Exception.Message) }
    $state = Test-PerfyGroupMember -GroupSid $GroupSid -MemberSid $sid -TestSeam $TestSeam
    $record.read = $state.detail
    $record.attempts = $attempts -join '; '
    if ($Present) {
        if (-not $state.listed) { throw ('the service SID was not added to ' + $GroupSid + ': ' + $record.attempts + '; ' + $state.detail) }
        $record.by = 'net.exe'
        return $record
    }
    if (-not $state.member) { $record.by = 'net.exe'; return $record }
    # 2. ADSI by SID, only when net.exe did not remove the member.
    try {
        & $command.adsiRemove $name (ConvertTo-PerfyAdsiSidPath -Sid $sid)
        $null = $attempts.Add('adsi: no error')
    }
    catch { $null = $attempts.Add('adsi: ' + $_.Exception.Message) }
    $state = Test-PerfyGroupMember -GroupSid $GroupSid -MemberSid $sid -TestSeam $TestSeam
    $record.read = $state.detail
    $record.attempts = $attempts -join '; '
    if (-not $state.member) { $record.by = 'adsi'; return $record }
    throw ('the service SID is left over as a member of ' + $GroupSid + ' (' + $record.attempts + '; ' + $state.detail + ')')
}

function Get-PerfyTaskDefinition {
    <#
    .SYNOPSIS
    Returns a Task Scheduler definition (COM) that runs one staged executable once as LocalSystem
    (S-1-5-18) or LocalService (S-1-5-19), with no trigger, the staging folder as working folder and a time
    limit (the scheduler's own stop, which ends only the task's direct process: Invoke-PerfyStagedTask sets it
    above its own wait, SG5-F02). Nothing is registered. With -OutputFile (M9.18) the action is System32
    cmd.exe /d /s /c running the same command line with standard output and error redirected into that file.
    The command line is built by ConvertTo-PerfyCommandLine -Expanding (no double quote, control character,
    percent sign or trailing backslash), the file must match a plain local .txt path, and neither may hold a
    cmd.exe metacharacter (& | < > ^ ( ) !), so nothing but the redirection is added (SG5-F20).
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Service,
        [Parameter(Mandatory)][string]$Exe,
        [AllowEmptyCollection()][string[]]$Arguments = @(),
        [Parameter(Mandatory)][string]$WorkingDirectory,
        [ValidateSet('S-1-5-18', 'S-1-5-19')][string]$AccountSid = 'S-1-5-18',
        [ValidateRange(10, 3800)][int]$TimeoutSeconds = 600,
        [string]$OutputFile = ''
    )
    $definition = $Service.NewTask(0)
    $definition.RegistrationInfo.Description = 'Perfy staged one-shot task (deleted after the run)'
    $definition.Principal.UserId = $AccountSid
    $definition.Principal.LogonType = 5
    $definition.Principal.RunLevel = 1
    $definition.Settings.Enabled = $true
    $definition.Settings.AllowDemandStart = $true
    $definition.Settings.StartWhenAvailable = $false
    $definition.Settings.DisallowStartIfOnBatteries = $false
    $definition.Settings.StopIfGoingOnBatteries = $false
    $definition.Settings.MultipleInstances = 2
    $definition.Settings.ExecutionTimeLimit = 'PT' + $TimeoutSeconds + 'S'
    $action = $definition.Actions.Create(0)
    $line = ConvertTo-PerfyCommandLine -Path $Exe -Arguments $Arguments -Expanding
    if ($OutputFile -eq '') {
        $action.Path = $Exe
        $action.Arguments = $line.Substring((ConvertTo-PerfyCommandLine -Path $Exe -Expanding).Length).TrimStart()
    }
    else {
        if ($OutputFile -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9 ._\\-]+\.txt\z') { throw 'the output file is not a plain local .txt path' }
        if (($line + $OutputFile) -cmatch '[&|<>^()!]') { throw 'the command line or the output file holds a cmd.exe metacharacter' }
        $exeText = if ($line.StartsWith('"')) { $line } else { '"' + $Exe + '"' + $line.Substring($Exe.Length) }
        $action.Path = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
        $action.Arguments = '/d /s /c "' + $exeText + ' 1>"' + $OutputFile + '" 2>&1"'
    }
    if ($WorkingDirectory.Contains('%')) { throw 'the working folder holds a percent sign, which Windows would expand' }
    $action.WorkingDirectory = $WorkingDirectory
    return $definition
}

function Wait-PerfyTaskRun {
    <#
    .SYNOPSIS
    Waits for a registered task (IRegisteredTask, or a test object with State, LastRunTime, LastTaskResult
    and Stop) that was just started: first until it has started (State running, 4, or a LastRunTime set)
    within -StartSeconds, then until it is no longer running within -TimeoutSeconds. A task that does not
    start or does not end in time is stopped and waited for during -StopSeconds. -Kill (it ends the task's
    processes and returns what it ended, '' when nothing was left) then runs whatever the task's state: the
    scheduler's own time limit, or a run that ends while a process it started still runs, ends only the task's
    direct process (SG5-F02, BC-34). Returns {state, exitCode, started, killed, while} with state finished, not
    started, timeout (SG1A-F05) or 'finished with processes left' when -Kill ended a process after a finished
    run (not a completed run). -While (M9.18) runs once while the task runs, -WhileAfterSeconds
    after its start was seen; its output (or 'failed: <message>') is returned as 'while' ($null when the task
    ended before).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)]$Task,
        [Parameter(Mandatory)][scriptblock]$Kill,
        [ValidateRange(1, 600)][int]$StartSeconds = 60,
        [ValidateRange(1, 3700)][int]$TimeoutSeconds = 630,
        [ValidateRange(1, 600)][int]$StopSeconds = 30,
        [ValidateRange(10, 5000)][int]$PollMilliseconds = 250,
        [scriptblock]$While = $null,
        [ValidateRange(0, 3600)][int]$WhileAfterSeconds = 0
    )
    $out = [pscustomobject]@{ state = 'not started'; exitCode = -1; started = $false; killed = ''; while = $null }
    # A failed read must not look like "not running": PowerShell may return $null for a property whose
    # getter failed, and [int]$null is 0 (SG1S-F02).
    $isRunning = {
        $state = $Task.State
        if ($null -eq $state) { throw 'the task state could not be read' }
        [int]$state -eq 4
    }
    $hasRun = { ([datetime]$Task.LastRunTime).Year -gt 2000 }
    $deadline = [DateTime]::UtcNow.AddSeconds($StartSeconds)
    while ($true) {
        if ((& $isRunning) -or (& $hasRun)) { $out.started = $true; break }
        if ([DateTime]::UtcNow -ge $deadline) { break }
        Start-Sleep -Milliseconds $PollMilliseconds
    }
    if ($out.started) {
        $startedAt = [DateTime]::UtcNow
        $deadline = $startedAt.AddSeconds($TimeoutSeconds)
        $whileDone = ($null -eq $While)
        while ((& $isRunning) -and ([DateTime]::UtcNow -lt $deadline)) {
            if ((-not $whileDone) -and (([DateTime]::UtcNow - $startedAt).TotalSeconds -ge $WhileAfterSeconds)) {
                $whileDone = $true
                try { $out.while = & $While } catch { $out.while = 'failed: ' + $_.Exception.Message }
                continue
            }
            Start-Sleep -Milliseconds $PollMilliseconds
        }
        if (& $isRunning) { $out.state = 'timeout' } else { $out.state = 'finished' }
    }
    if ($out.state -ne 'finished') {
        # Not started in time (queued) or still running: stop the instance, wait for its end, then end
        # whatever process of the task is left.
        try { $null = $Task.Stop(0) } catch { $out.killed = 'stop failed: ' + $_.Exception.Message + '; ' }
        $deadline = [DateTime]::UtcNow.AddSeconds($StopSeconds)
        while ((& $isRunning) -and ([DateTime]::UtcNow -lt $deadline)) { Start-Sleep -Milliseconds $PollMilliseconds }
        $out.killed = $out.killed + [string](& $Kill)
    }
    else {
        # Same rule as the state: a result that cannot be read is no exit code 0.
        $last = $Task.LastTaskResult
        if ($null -eq $last) { throw 'the task result could not be read' }
        $out.exitCode = [int64]$last
        # A finished task may have been ended by the scheduler's time limit, or its direct process may have
        # ended before a process it started: whatever is left of the task is ended too, and the run is then
        # not a completed one (SG5-F02).
        $left = [string](& $Kill)
        if ($left -ne '') {
            $out.killed = $left
            $out.state = 'finished with processes left'
        }
    }
    return $out
}

function Get-PerfyStagedProcessList {
    <#
    .SYNOPSIS
    The processes left of a staged task, read before anything is ended (Stop-PerfyListedProcess): {path, wrappers,
    staged}, each process as {id, parentId, name, created (UTC)}. wrappers are the System32 cmd.exe processes whose
    command line runs the staged executable (the -OutputFile wrapper of Get-PerfyTaskDefinition); staged are the
    processes whose image is the staged executable (the path is unique to the staging folder; for perfy-broker.exe
    the console broker and its helpers). Read-only (CIM, filtered by name and by image path).
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full.Contains("'")) { throw 'the executable path contains a quote' }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $cmd = Join-Path ([System.Environment]::SystemDirectory) 'cmd.exe'
    $quoted = '"' + $full + '"'
    $record = { param($p) [ordered]@{ id = [int]$p.ProcessId; parentId = [int]$p.ParentProcessId; name = [string]$p.Name; created = ([datetime]$p.CreationDate).ToUniversalTime() } }
    $wrappers = @(Get-CimInstance -ClassName Win32_Process -Filter "Name = 'cmd.exe'" -ErrorAction Stop | Where-Object {
            ([string]$_.ExecutablePath -ieq $cmd) -and ([string]$_.CommandLine).Contains($quoted)
        } | ForEach-Object { & $record $_ })
    $staged = @(Get-CimInstance -ClassName Win32_Process -Filter ("ExecutablePath = '" + $full.Replace('\', '\\') + "'") -ErrorAction Stop | ForEach-Object { & $record $_ })
    return [ordered]@{ path = $full; wrappers = $wrappers; staged = $staged }
}

function Stop-PerfyListedProcess {
    <#
    .SYNOPSIS
    Ends the processes of a Get-PerfyStagedProcessList listing, wrappers first, each with every process it started
    (Stop-PerfyProcessTree; SG5-F02, BC-34), and returns the process IDs it ended, as text ('' when none). Both
    lists are read before anything is ended, so a staged process ended with its wrapper's tree is still reported.
    A process gone by the time it is reached counts as ended only when the listing leads from it, through its
    parents, to a process whose tree this call ended; one that exited by itself is skipped, as a reused PID is
    (R4-F07, BC-148). -Path reads the listing (Get-PerfyStagedProcessList); -List is the test seam, refused in an
    elevated session (R6-F06: it would end any listed process ID).
    #>
    [CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Path')]
    [OutputType([string])]
    param(
        [Parameter(Mandatory, ParameterSetName = 'Path')][string]$Path,
        [Parameter(Mandatory, ParameterSetName = 'List')][System.Collections.IDictionary]$List
    )
    if ($PSCmdlet.ParameterSetName -ceq 'List') { Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'List' }
    else { $List = Get-PerfyStagedProcessList -Path $Path }
    $all = @(@($List.wrappers) + @($List.staged) | Where-Object { $null -ne $_ })
    # The parent of every listed process, and the processes whose tree this call ended (R4-F07).
    $parentOf = @{}
    foreach ($p in $all) { $parentOf[[int]$p.id] = [int]$p.parentId }
    $endedTrees = New-Object 'System.Collections.Generic.HashSet[int]'
    $reached = {
        param([int]$Child)
        $current = $Child
        # At most one step per listed process: a parent loop (PID reuse) ends the walk.
        for ($i = 0; ($i -le $parentOf.Count) -and $parentOf.ContainsKey($current); $i++) {
            $current = $parentOf[$current]
            if ($endedTrees.Contains($current)) { return $true }
        }
        return $false
    }
    $ended = New-Object System.Collections.ArrayList
    foreach ($p in $all) {
        $id = [int]$p.id
        if ($ended -contains [string]$id) { continue }
        if (-not $PSCmdlet.ShouldProcess([string]$id, 'end ' + [string]$p.name + ' (task of ' + [string]$List.path + ') and every process it started')) { continue }
        $process = $null
        try { $process = [System.Diagnostics.Process]::GetProcessById($id) } catch { $process = $null }
        # R4-F07: gone since the listing. It counts as ended by this call only when the listing reaches it from a
        # tree this call ended (a wrapper, or a staged process, and their children); a process that exited by itself
        # (a helper or the console broker ending after a finished run) is not "left".
        if ($null -eq $process) {
            if (& $reached $id) { $null = $ended.Add([string]$id) }
            continue
        }
        try {
            # A process ID reused since the listing is not followed.
            if ($process.StartTime.ToUniversalTime() -gt ([datetime]$p.created).ToUniversalTime().AddSeconds(1)) { continue }
            if ($process.HasExited) {
                if (& $reached $id) { $null = $ended.Add([string]$id) }
                continue
            }
            $null = Stop-PerfyProcessTree -Process $process -WhatIf:$false
            $null = $endedTrees.Add($id)
            $null = $process.WaitForExit(10000)
            $null = $ended.Add([string]$id)
        }
        catch { $null = $ended.Add([string]$id + ' (' + $_.Exception.Message + ')') }
        finally { $process.Dispose() }
    }
    if ($ended.Count -eq 0) { return '' }
    return 'ended ' + ($ended -join ', ')
}

function Stop-PerfyStagedProcess {
    <#
    .SYNOPSIS
    Ends what is left of a staged task's process tree and returns the process IDs it ended, as text ('' when none
    ran): the listing of Get-PerfyStagedProcessList (the System32 cmd.exe wrappers, then every process of the staged
    image) ended by Stop-PerfyListedProcess, each with every process it started (SG5-F02, BC-34; R4-F07).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Path)
    return (Stop-PerfyListedProcess -Path $Path -WhatIf:$WhatIfPreference)
}

function Invoke-PerfyStagedTask {
    <#
    .SYNOPSIS
    Runs one staged executable (<Staging>\bundle\payload\<name>.exe, already checked against STAGE.txt) once
    as LocalSystem or LocalService through a one-shot scheduled task with a random name, waits for it to
    start and to end (Wait-PerfyTaskRun: stopped on its time limit, and whatever is left of its process tree
    ended after every wait, SG5-F02), deletes the task in all cases and reads the deletion back. The
    scheduler's time limit (limitSeconds) is above the wait (waitSeconds) and its stop window. Returns {task,
    exitCode, state, deleted, killed, while, waitSeconds, limitSeconds}: only state finished with deleted true
    is a completed run (SG1A-F05). When the run or the wait throws after the task
    was registered, the task is stopped and every process of the staged image ended before the deletion, and
    an exception carrying the original message and the record is thrown after the deletion (SG1S-F02).
    .DESCRIPTION
    -TestScheduler (a stand-in for the Schedule.Service object), -TestKill (a stand-in for
    Stop-PerfyStagedProcess) and -StartSeconds below 10 are for the non-elevated tests only. -OutputFile (a new
    file directly in <Staging>\results) captures the executable's output through System32 cmd.exe
    (Get-PerfyTaskDefinition); -While and -WhileAfterSeconds go to Wait-PerfyTaskRun and its output is the
    record's 'while' (M9.18).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$Exe,
        [AllowEmptyCollection()][string[]]$Arguments = @(),
        [ValidateSet('S-1-5-18', 'S-1-5-19')][string]$AccountSid = 'S-1-5-18',
        [ValidateRange(10, 3600)][int]$TimeoutSeconds = 600,
        [ValidateRange(1, 600)][int]$StartSeconds = 60,
        $TestScheduler = $null,
        [scriptblock]$TestKill = $null,
        [string]$OutputFile = '',
        [scriptblock]$While = $null,
        [ValidateRange(0, 3600)][int]$WhileAfterSeconds = 0
    )
    if ((($null -ne $TestScheduler) -or ($null -ne $TestKill) -or ($StartSeconds -lt 10)) -and (Test-PerfyElevated)) { throw 'TestScheduler, TestKill and StartSeconds below 10 are for non-elevated tests only' }
    $payload = Join-Path (Join-Path $Staging 'bundle') 'payload'
    $full = [System.IO.Path]::GetFullPath($Exe)
    if (([System.IO.Path]::GetDirectoryName($full) -ne $payload) -or -not $full.EndsWith('.exe', [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'a staged task runs only an executable directly in <staging>\bundle\payload'
    }
    $item = Get-Item -LiteralPath $full -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw 'the staged executable is a reparse point' }
    if ($OutputFile -ne '') {
        $results = Join-Path $Staging 'results'
        if ([System.IO.Path]::GetDirectoryName([System.IO.Path]::GetFullPath($OutputFile)) -ne $results) { throw 'the output file must be directly in <staging>\results' }
        if (Test-Path -LiteralPath $OutputFile) { throw 'the output file exists already' }
    }
    $name = 'PerfyStaged-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
    # The step's own wait ends first, so that its stop and its cleanup of the whole process tree run: the
    # scheduler's time limit ends only the task's direct process (cmd.exe for -OutputFile) and leaves the
    # instance "finished" (SG5-F02). The limit covers the wait, the stop window and a margin.
    $waitSeconds = $TimeoutSeconds + 30
    $stopSeconds = 30
    $limitSeconds = $waitSeconds + $stopSeconds + 60
    $record = [pscustomobject]@{ task = $name; exitCode = -1; state = 'not run'; account = $AccountSid; deleted = $null; killed = ''; while = $null; waitSeconds = $waitSeconds; limitSeconds = $limitSeconds }
    if ($null -ne $TestScheduler) { $scheduler = $TestScheduler }
    else {
        $scheduler = New-Object -ComObject 'Schedule.Service'
        $scheduler.Connect()
    }
    $definition = Get-PerfyTaskDefinition -Service $scheduler -Exe $full -Arguments $Arguments -WorkingDirectory $Staging -AccountSid $AccountSid -TimeoutSeconds $limitSeconds -OutputFile $OutputFile
    if (-not $PSCmdlet.ShouldProcess($name, 'register, run once and delete a task running ' + $item.Name + ' as ' + $AccountSid)) { return $record }
    $folder = $scheduler.GetFolder('\')
    $kill = if ($null -ne $TestKill) { $TestKill } else { { Stop-PerfyStagedProcess -Path $full }.GetNewClosure() }
    $registered = $false
    $waited = $false
    $failure = ''
    try {
        # TASK_CREATE (2): fails if the name exists; TASK_LOGON_SERVICE_ACCOUNT (5).
        $task = $folder.RegisterTaskDefinition($name, $definition, 2, $null, $null, 5)
        $registered = $true
        $record.state = 'registered'
        $null = $task.Run($null)
        $wait = Wait-PerfyTaskRun -Task $task -Kill $kill -StartSeconds $StartSeconds -TimeoutSeconds $waitSeconds -StopSeconds $stopSeconds -While $While -WhileAfterSeconds $WhileAfterSeconds
        $waited = $true
        $record.state = $wait.state
        $record.exitCode = $wait.exitCode
        $record.killed = $wait.killed
        $record.while = $wait.while
    }
    catch {
        # Rethrown below, once the task is stopped, its processes ended and its deletion read back.
        $failure = $_.Exception.Message
        if (-not $registered) { throw }
    }
    finally {
        if ($registered -and -not $waited) {
            # The run or the wait threw (SG1S-F02): the instance may still run as SYSTEM. Stop it and end
            # the image's processes before the deletion, each attempt on its own.
            $record.state = $record.state + '; the run or the wait failed: ' + $failure
            try { $null = $task.Stop(0); $record.killed = 'stopped after the exception; ' }
            catch { $record.killed = 'stop after the exception failed: ' + $_.Exception.Message + '; ' }
            try { $record.killed = $record.killed + [string](& $kill) }
            catch { $record.killed = $record.killed + 'ending the processes failed: ' + $_.Exception.Message }
        }
        if ($registered) {
            try { $null = $folder.DeleteTask($name, 0) } catch { $record.state = $record.state + '; task deletion failed: ' + $_.Exception.Message }
            # Read the deletion back: GetTask must fail with "not found" (0x80070002).
            $record.deleted = $false
            try { $null = $folder.GetTask($name); $record.state = $record.state + '; the task is still registered' }
            catch {
                $hresult = $_.Exception.HResult
                if ($null -ne $_.Exception.InnerException) { $hresult = $_.Exception.InnerException.HResult }
                if (($hresult -eq -2147024894) -or ($_.Exception.Message -match '0x80070002')) { $record.deleted = $true }
                else { $record.state = $record.state + '; the task deletion could not be read back: ' + $_.Exception.Message }
            }
        }
    }
    if ($registered -and -not $waited) { throw ('the staged task failed after it was registered: ' + $failure + ' (record: ' + ($record | ConvertTo-Json -Compress) + ')') }
    return $record
}

function Test-PerfyStagedTaskRecord {
    <#
    .SYNOPSIS
    Returns $true when a record of Invoke-PerfyStagedTask is a completed run: finished, exit code 0, and the
    task deletion read back (SG1A-F05).
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param($Record)
    return (($Record.state -ceq 'finished') -and ($Record.exitCode -eq 0) -and ($Record.deleted -eq $true))
}

function Get-PerfyTaskStopReason {
    <#
    .SYNOPSIS
    Returns why a record of Invoke-PerfyStagedTask must stop the batch ('' when it need not): the task did
    not finish (not started, timeout) or its deletion was not read back, so its process may still run. A
    finished run with another exit code does not stop the batch; a -WhatIf record (deleted $null) neither
    (SG1A-F05, SG1S-F02).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)]$Record)
    if ($null -eq $Record.deleted) { return '' }
    if (($Record.state -cne 'finished') -or ($Record.deleted -ne $true)) { return ('did not complete cleanly: ' + $Record.state + '; deleted ' + $Record.deleted) }
    return ''
}

function Get-PerfyFolderCleanupAction {
    <#
    .SYNOPSIS
    Returns one Invoke-PerfyCleanup action per created folder ({path, sddl}), deepest (latest) first, each
    removing its folder with Remove-PerfyCreatedFolder (SG1A-F07).
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Created)
    $actions = New-Object System.Collections.ArrayList
    for ($i = $Created.Count - 1; $i -ge 0; $i--) {
        $entry = $Created[$i]
        $null = $actions.Add(@{ name = ('remove ' + $entry.path); path = $entry.path; sddl = $entry.sddl; block = { param($action) Remove-PerfyCreatedFolder -Path $action.path -Sddl $action.sddl } })
    }
    return $actions.ToArray()
}

function Get-PerfyLeftFolder {
    <#
    .SYNOPSIS
    Returns the paths of the created folders ({path, sddl}) that still exist (SG1A-F07), except those at or under a
    path of -Restored, where Restore-PerfyQuarantine put the item found before back once the folder created there was
    removed: what is there now is that item, not a folder of the step (Invoke-PerfyProbeFolderCleanup, N4-PS-05).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([AllowEmptyCollection()][object[]]$Created, [AllowEmptyCollection()][string[]]$Restored = @())
    $back = @($Restored | Where-Object { -not [string]::IsNullOrEmpty($_) } | ForEach-Object { $_.TrimEnd('\') })
    return [string[]]@($Created | Where-Object {
            $path = [string]$_.path
            $restoredThere = @($back | Where-Object { ($path -ieq $_) -or $path.StartsWith($_ + '\', [System.StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
            (-not $restoredThere) -and (Test-Path -LiteralPath $path)
        } | ForEach-Object { $_.path })
}

function Invoke-PerfyProbeFolderCleanup {
    <#
    .SYNOPSIS
    The end of the probe-service, rm-probe and wksta-system parts (SG1A-F07, BC-2620): runs -Before (the part's own
    cleanup actions), then removes the folders the part created (-Created, deepest first) and puts back the item it
    moved aside from -Path (-Quarantined, Get-PerfyQuarantineRestoreAction). Returns {cleanup, left}: one line per
    action (Invoke-PerfyCleanup) and the created folders still there, judged after the restore: a folder at or under
    -Path where the item found before was put back is not counted, since the restore ran only once the removal of the
    folder created there passed and found the name free (Get-PerfyLeftFolder -Restored, N4-PS-05).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [AllowEmptyCollection()][object[]]$Before = @(),
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Created,
        [Parameter(Mandatory)][string]$Path,
        [AllowEmptyCollection()][object[]]$Quarantined = @()
    )
    $restore = @(Get-PerfyQuarantineRestoreAction -Path $Path -Quarantined $Quarantined)
    $lines = @(Invoke-PerfyCleanup -Action (@($Before) + @(Get-PerfyFolderCleanupAction -Created $Created) + $restore))
    $restored = [string[]]@($restore | Where-Object { $_.restored } | ForEach-Object { [string]$_.path })
    return [pscustomobject]@{ cleanup = [string[]]$lines; left = [string[]]@(Get-PerfyLeftFolder -Created $Created -Restored $restored) }
}

function Invoke-PerfyCleanup {
    <#
    .SYNOPSIS
    Runs cleanup actions in order ({name; block; after}; the block gets the action as its argument) and
    returns one line per action: '<name>: ok',
    '<name>: <error>', or '<name>: skipped, <after> failed' when the action named in 'after' failed (for
    example the service is kept while a membership removal failed, SG1A-F06). Failures are recorded, never
    thrown, so every other action still runs.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Action)
    $failed = @{}
    $done = New-Object System.Collections.ArrayList
    foreach ($a in $Action) {
        if ($a.Contains('after') -and $failed.ContainsKey($a.after)) {
            $failed[$a.name] = $true
            $null = $done.Add($a.name + ': skipped, ' + $a.after + ' failed')
            continue
        }
        try { $null = & $a.block $a; $null = $done.Add($a.name + ': ok') }
        catch {
            $failed[$a.name] = $true
            $null = $done.Add($a.name + ': ' + $_.Exception.Message)
        }
    }
    return [string[]]$done.ToArray()
}

function Add-PerfyBatchStop {
    # Records why the batch must stop after the current part (Invoke-PerfyBatchPart); the first reason is kept.
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Result, [Parameter(Mandatory)][string]$Reason)
    if (-not $Result.Contains('stopBatch')) { $Result['stopBatch'] = $Reason }
}

function Invoke-PerfyProbeServiceStep {
    <#
    .SYNOPSIS
    The probe-service part of the M0b.5 batch (SG1-07 to SG1-09): installs the staged probe under Program
    Files, creates the probe folder, runs the probe as NT SERVICE\Perfy in three group states (none, +558,
    +559) and once from a SYSTEM task with --drop-privileges, copies each result JSON into results\, and
    removes the memberships, the service, the image and the folders, and puts back the folder it moved aside
    (BC-2620); then asserts that no member with the service SID remains and that the service is gone. Adds its
    steps and a probe record to the result.
    An exception, or a SYSTEM task that did not end cleanly, stops the batch (stopBatch, SG1S-F02).
    .DESCRIPTION
    -ProgramData and -ProgramFiles are for the non-elevated -WhatIf tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$ResultFolder,
        [ValidateNotNullOrEmpty()][string]$ProgramData = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$ProgramFiles = (Get-PerfyKnownFolder -Name ProgramFiles)
    )
    # This part starts services and a SYSTEM task: an exception in it stops the batch, then propagates.
    trap { Add-PerfyBatchStop -Result $Result -Reason ('probe-service failed: ' + $_.Exception.Message); break }
    if ((($ProgramData -ne (Get-PerfyKnownFolder -Name ProgramData)) -or ($ProgramFiles -ne (Get-PerfyKnownFolder -Name ProgramFiles))) -and (Test-PerfyElevated)) {
        throw 'ProgramData and ProgramFiles are for non-elevated tests only'
    }
    $bundle = Join-Path $Staging 'bundle'
    $source = Join-Path $bundle 'payload\perfy-probe.exe'
    $sha = Get-PerfyStageHash -Bundle $bundle -Member 'payload/perfy-probe.exe'
    $redact = @(Get-PerfyReaderName -ReaderSid $ReaderSid)
    $record = [ordered]@{ runs = New-Object System.Collections.ArrayList; quarantined = @(); memberships = New-Object System.Collections.ArrayList; cleanup = @() }
    $Result['probe'] = $record
    foreach ($groupSid in $script:PerformanceMonitorUsersSid, $script:PerformanceLogUsersSid) {
        $membership = Test-PerfyGroupMember -GroupSid $groupSid -MemberSid $script:PerfyServiceSid
        if ($membership.member) { throw ('the service SID is already a member of ' + $groupSid + ', or that cannot be read: ' + $membership.detail) }
    }
    if ($null -ne (Get-PerfyServiceConfig)) { throw 'a service named Perfy already exists' }
    # Every folder is recorded as soon as it exists and removed in finally, whatever failed (SG1A-F07); the folder found
    # at the root is recorded as soon as it is moved aside and put back in finally (BC-2620).
    $created = New-Object System.Collections.ArrayList
    $quarantined = New-Object System.Collections.ArrayList
    $record.quarantined = $quarantined
    try {
        $folders = Initialize-PerfyProbeFolder -Root $ProgramData -Created $created -Quarantined $quarantined
        Add-PerfyStep -Result $Result -Name 'probe-folder' -Ok $true -Detail ($folders.probe + '; moved aside: ' + ($folders.quarantined -join ', '))
        $image = Install-PerfyProbeImage -Source $source -ExpectedSha256 $sha -ProgramFiles $ProgramFiles -Created $created
        Add-PerfyStep -Result $Result -Name 'probe-image' -Ok $true -Detail $image.image
        $states = @(
            @{ label = 'vaccount-none'; groups = @() },
            @{ label = 'vaccount-558'; groups = @($script:PerformanceMonitorUsersSid) },
            @{ label = 'vaccount-559'; groups = @($script:PerformanceLogUsersSid) }
        )
        foreach ($state in $states) {
            $out = Join-Path $folders.probe ($state.label + '.json')
            $arguments = @('--service', '--out', $out, '--label', $state.label)
            foreach ($n in $redact) { $arguments += @('--redact', $n) }
            $display = ($arguments | Select-Object -First 5) -join ' '
            $run = [ordered]@{ label = $state.label; groups = $state.groups; service = $null; copied = ''; memberships = New-Object System.Collections.ArrayList; cleanup = @() }
            try {
                $null = New-PerfyProbeService -Image $image.image -Arguments $arguments -Display $display
                foreach ($g in $state.groups) { $null = $run.memberships.Add((Set-PerfyGroupMember -GroupSid $g -Present)) }
                $run.service = Wait-PerfyServiceStopped
                $run.copied = Copy-PerfyFileNew -Source $out -Destination (Join-Path $ResultFolder ('probe-' + $state.label + '.json'))
            }
            finally {
                # Memberships are removed first, by net.exe while the service exists (ADSI by SID as the
                # fallback), and read back by SID; the service is deleted only when that worked (SG1A-F06,
                # SG1S-F01), otherwise it stays for the step's cleanup and the next run refuses to start.
                $run.cleanup = @(Invoke-PerfyCleanup -Action @(
                    @{ name = 'memberships'; block = { foreach ($g in $state.groups) { $null = $run.memberships.Add((Set-PerfyGroupMember -GroupSid $g)) } } },
                    @{ name = 'service'; after = 'memberships'; block = { Remove-PerfyProbeService } }
                ))
                $null = $record.runs.Add($run)
            }
            $ok = ($null -ne $run.service) -and ($run.service.state -eq 'stopped') -and ($run.service.serviceExitCode -eq 0) -and [bool]$run.copied
            Add-PerfyStep -Result $Result -Name ('probe-' + $state.label) -Ok ($ok -or [bool]$WhatIfPreference) -Detail ('service: ' + ($run.service | ConvertTo-Json -Compress))
        }
        # SG1-08: the same probe from a SYSTEM task, with the production privilege set.
        $out = Join-Path $folders.probe 'system-dropped.json'
        $arguments = @('--drop-privileges', '--out', $out, '--label', 'system-dropped')
        foreach ($n in $redact) { $arguments += @('--redact', $n) }
        $task = Invoke-PerfyStagedTask -Staging $Staging -Exe $source -Arguments $arguments
        # A SYSTEM task that did not end cleanly (not finished, or its deletion not read back) may still run.
        $stop = Get-PerfyTaskStopReason -Record $task
        if ($stop) { Add-PerfyBatchStop -Result $Result -Reason ('the probe SYSTEM task ' + $stop) }
        $copied = Copy-PerfyFileNew -Source $out -Destination (Join-Path $ResultFolder 'probe-system-dropped.json')
        $null = $record.runs.Add([ordered]@{ label = 'system-dropped'; task = $task; copied = $copied })
        Add-PerfyStep -Result $Result -Name 'probe-system-dropped' -Ok ((Test-PerfyStagedTaskRecord -Record $task) -or [bool]$WhatIfPreference) -Detail ($task | ConvertTo-Json -Compress)
    }
    finally {
        # Every cleanup action runs, whatever failed before it; failures are recorded, not thrown. The
        # memberships are removed whether or not the service still exists: net.exe while its name
        # resolves, ADSI by SID otherwise (SG1A-F06, SG1S-F01).
        $actions = @(
            @{ name = 'memberships'; block = {
                    foreach ($g in $script:PerformanceMonitorUsersSid, $script:PerformanceLogUsersSid) { $null = $record.memberships.Add((Set-PerfyGroupMember -GroupSid $g)) }
                }
            },
            @{ name = 'service'; after = 'memberships'; block = { Remove-PerfyProbeService } }
        )
        # The folders and the folder found at the root go back last, and the leftovers are judged after that (N4-PS-05).
        $end = Invoke-PerfyProbeFolderCleanup -Before $actions -Created $created.ToArray() -Path (Join-Path $ProgramData 'Perfy') -Quarantined $quarantined.ToArray()
        $record.cleanup = @($end.cleanup)
        # The final assertions are recorded on the failure paths too (SG1A-F07).
        $left = @()
        foreach ($g in $script:PerformanceMonitorUsersSid, $script:PerformanceLogUsersSid) {
            $membership = Test-PerfyGroupMember -GroupSid $g -MemberSid $script:PerfyServiceSid
            if ($membership.member) { $left += ($g + ' (' + $membership.detail + ')') }
        }
        $failedCleanup = @($record.cleanup | Where-Object { -not $_.EndsWith(': ok') })
        $leftFolders = @($end.left)
        Add-PerfyStep -Result $Result -Name 'cleanup' -Ok ($failedCleanup.Count -eq 0) -Detail ($record.cleanup -join '; ')
        Add-PerfyStep -Result $Result -Name 'no-service-sid-member' -Ok ($left.Count -eq 0) -Detail ($left -join ', ')
        Add-PerfyStep -Result $Result -Name 'service-removed' -Ok ($null -eq (Get-PerfyServiceConfig))
        Add-PerfyStep -Result $Result -Name 'folders-removed' -Ok ($leftFolders.Count -eq 0) -Detail ('created: ' + (@($created | ForEach-Object { $_.path }) -join ', ') + '; left: ' + ($leftFolders -join ', '))
    }
}

# --- M0b.5 rm_probe (SG1-F01, SG1-08, SG1-12) ----------------------------------------------------------------

$script:RmProbePinNames = @('SdkDir', 'DriverService', 'DriverSha256', 'DeviceSha256', 'DeviceVersion', 'PlatformSha256', 'PlatformVersion', 'Signer')

function Test-PerfyRmProbePin {
    <#
    .SYNOPSIS
    Returns the problems of an rm_probe pin set (empty when every pin is present and well formed): the SDK
    folder, the driver service name and the SHA-256, version and signer of the SDK DLLs, all pinned in the
    audited step script, never read from the environment. SdkDir is the SDK's bin folder, which holds
    Device.dll and Platform.dll (SG1A-F02).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Pins)
    $problems = New-Object System.Collections.ArrayList
    foreach ($name in $script:RmProbePinNames) {
        if (-not $Pins.Contains($name) -or -not [string]$Pins[$name]) { $null = $problems.Add($name + ' is not set') }
    }
    if ($problems.Count -gt 0) { return [string[]]$problems.ToArray() }
    if ([string]$Pins.SdkDir -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9 ._()\\-]+\z' -or ([string]$Pins.SdkDir).EndsWith('\')) { $null = $problems.Add('SdkDir is not a plain absolute path') }
    elseif ([string]$Pins.SdkDir -notmatch '\\bin\z') { $null = $problems.Add('SdkDir is not the SDK bin folder (it must end with \bin)') }
    if ([string]$Pins.DriverService -cnotmatch '\A[A-Za-z0-9_-]{1,128}\z') { $null = $problems.Add('DriverService is malformed') }
    foreach ($name in 'DriverSha256', 'DeviceSha256', 'PlatformSha256') {
        if ([string]$Pins[$name] -cnotmatch '\A[0-9A-Fa-f]{64}\z') { $null = $problems.Add($name + ' is not 64 hexadecimal digits') }
    }
    foreach ($name in 'DeviceVersion', 'PlatformVersion') {
        if ([string]$Pins[$name] -cnotmatch '\A[0-9]{1,5}(\.[0-9]{1,5}){3}\z') { $null = $problems.Add($name + ' is not a.b.c.d') }
    }
    if ([string]$Pins.Signer -cnotmatch '\A[\x20-\x7e]{1,256}\z' -or ([string]$Pins.Signer).Contains('"')) { $null = $problems.Add('Signer is malformed') }
    return [string[]]$problems.ToArray()
}

# rm_probe helper variants (M0b.5b; preload since M0b.5c; rm_probe.rs VARIANTS): strict and dyncode are compatibility runs; the
# list must hold at least one diagnostic variant. The default is the batch-1 set.
$script:RmProbeVariants = @('enabled-set', 'strict', 'no-com-preset', 'base-priority', 'relaxed', 'dyncode', 'preload')
$script:RmProbeCompatVariants = @('strict', 'dyncode')
$script:RmProbeDefaultVariants = @('enabled-set', 'strict')

function Test-PerfyRmProbeVariant {
    <#
    .SYNOPSIS
    Returns the problems of an rm_probe variant list (empty when every name is known, none repeats and at
    least one is a diagnostic variant), the same rules as rm_probe's own --variants parser.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Variant)
    $problems = New-Object System.Collections.ArrayList
    $seen = @{}
    foreach ($name in $Variant) {
        if ($script:RmProbeVariants -cnotcontains $name) { $null = $problems.Add('unknown variant ' + $name); continue }
        if ($seen.ContainsKey($name)) { $null = $problems.Add('variant ' + $name + ' is given twice') }
        $seen[$name] = $true
    }
    if (@($Variant | Where-Object { $script:RmProbeCompatVariants -cnotcontains $_ }).Count -eq 0) {
        $null = $problems.Add('the list needs at least one diagnostic variant')
    }
    return [string[]]$problems.ToArray()
}

function Get-PerfyRmProbeResultFile {
    <#
    .SYNOPSIS
    The result files rm_probe can write for a variant list: rm-probe.json, helper-<variant>.json for each
    variant, rapl.csv.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][string[]]$Variant)
    return [string[]](@('rm-probe.json') + @($Variant | ForEach-Object { 'helper-' + $_ + '.json' }) + @('rapl.csv'))
}

function Get-PerfyRmProbePinBlock {
    <#
    .SYNOPSIS
    Reads the $Pins block of a step script through the PowerShell parser (nothing of the script runs) and
    returns it as an ordered dictionary. Throws unless the script assigns $Pins exactly once, to an
    [ordered]@{} literal with the eight pin names in order, each a single-quoted string constant.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Path)
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($Path, [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw ('parse errors in ' + $Path) }
    $assignments = @($ast.FindAll({
                param($n)
                ($n -is [System.Management.Automation.Language.AssignmentStatementAst]) -and
                ($n.Left -is [System.Management.Automation.Language.VariableExpressionAst]) -and
                ($n.Left.VariablePath.UserPath -ceq 'Pins')
            }, $true))
    if ($assignments.Count -ne 1) { throw ('the script must assign $Pins exactly once: ' + $Path) }
    $right = $assignments[0].Right
    if ($right.Extent.Text -cnotmatch '\A\[ordered\]@\{') { throw ('$Pins is not an [ordered]@{} literal: ' + $Path) }
    $table = $right.Find({ param($n) $n -is [System.Management.Automation.Language.HashtableAst] }, $true)
    $pins = [ordered]@{}
    foreach ($pair in $table.KeyValuePairs) {
        $key = $pair.Item1.Extent.Text
        $value = $pair.Item2.Extent.Text
        if ($value -cnotmatch "\A'([^']*)'\z") { throw ('the pin ' + $key + ' is not a single-quoted string constant: ' + $Path) }
        $pins[$key] = $Matches[1]
    }
    if ((@($pins.Keys) -join ',') -cne ($script:RmProbePinNames -join ',')) { throw ('the pin names differ from ' + ($script:RmProbePinNames -join ', ') + ': ' + $Path) }
    return $pins
}

function Get-PerfyRmProbeArgument {
    <#
    .SYNOPSIS
    Returns the rm_probe coordinator arguments for a validated pin set and an output folder, or with
    -CheckPins the arguments of the non-elevated pin check (rm_probe --check-pins, SG1A-F02).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Pins,
        [string]$OutDir = '',
        [int]$IdleSeconds = 60,
        [int]$LoadSeconds = 60,
        [string[]]$Variant = $script:RmProbeDefaultVariants,
        [switch]$CheckPins
    )
    $pinArguments = @(
        '--sdk-dir', $Pins.SdkDir, '--driver-service', $Pins.DriverService,
        '--driver-sha256', $Pins.DriverSha256, '--device-sha256', $Pins.DeviceSha256,
        '--device-version', $Pins.DeviceVersion, '--platform-sha256', $Pins.PlatformSha256,
        '--platform-version', $Pins.PlatformVersion, '--signer', $Pins.Signer
    )
    if ($CheckPins) { return [string[]](@('--check-pins') + $pinArguments) }
    $problems = @(Test-PerfyRmProbeVariant -Variant $Variant)
    if ($problems.Count -gt 0) { throw ('the rm_probe variants are not usable: ' + ($problems -join '; ')) }
    return [string[]](@('--out-dir', $OutDir) + $pinArguments + @('--idle-s', [string]$IdleSeconds, '--load-s', [string]$LoadSeconds, '--variants', ($Variant -join ',')))
}

function Invoke-PerfyRmProbeStep {
    <#
    .SYNOPSIS
    The rm_probe part of the M0b.5 batch: creates the probe folder, runs the staged rm_probe.exe once as
    SYSTEM from a one-shot task (it removes its privileges, checks the pinned driver, snapshots the services,
    runs its helpers in a job and reports side effects), copies its result files into results\, removes the
    folder and puts back the one it moved aside (BC-2620). Adds its steps and an rmProbe record to the result.
    .DESCRIPTION
    rm_probe exit codes: 0 ok (a diagnostic variant succeeded), 4 DriverNotRunning (DD1: the SDK was not
    loaded), 5 unexpected side effect (Disabled{UnexpectedSideEffect}), 6 no diagnostic variant succeeded.
    -Variant is the helper variant list (default: the batch-1 set enabled-set,strict; M0b.5b). The task
    time limit covers every variant at its own limit. -ProgramData is for the non-elevated -WhatIf tests.
    An exception stops the batch (stopBatch, SG1S-F02).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ResultFolder,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Pins,
        [ValidateRange(5, 600)][int]$IdleSeconds = 60,
        [ValidateRange(0, 600)][int]$LoadSeconds = 60,
        [string[]]$Variant = $script:RmProbeDefaultVariants,
        [ValidateNotNullOrEmpty()][string]$ProgramData = (Get-PerfyKnownFolder -Name ProgramData)
    )
    # This part starts a SYSTEM task: an exception in it stops the batch, then propagates.
    trap { Add-PerfyBatchStop -Result $Result -Reason ('rm-probe failed: ' + $_.Exception.Message); break }
    if (($ProgramData -ne (Get-PerfyKnownFolder -Name ProgramData)) -and (Test-PerfyElevated)) { throw 'ProgramData is for non-elevated tests only' }
    $problems = @(Test-PerfyRmProbePin -Pins $Pins)
    if ($problems.Count -gt 0) { throw ('the rm_probe pins are not usable: ' + ($problems -join '; ')) }
    $problems = @(Test-PerfyRmProbeVariant -Variant $Variant)
    if ($problems.Count -gt 0) { throw ('the rm_probe variants are not usable: ' + ($problems -join '; ')) }
    $exe = Join-Path $Staging 'bundle\payload\rm_probe.exe'
    $quarantined = New-Object System.Collections.ArrayList
    $record = [ordered]@{ task = $null; variants = @($Variant); copied = New-Object System.Collections.ArrayList; quarantined = $quarantined; cleanup = @() }
    $Result['rmProbe'] = $record
    $created = New-Object System.Collections.ArrayList
    try {
        $folders = Initialize-PerfyProbeFolder -Root $ProgramData -Created $created -Quarantined $quarantined
        Add-PerfyStep -Result $Result -Name 'rm-probe-folder' -Ok $true -Detail ($folders.probe + '; moved aside: ' + ($folders.quarantined -join ', '))
        $arguments = Get-PerfyRmProbeArgument -Pins $Pins -OutDir $folders.probe -IdleSeconds $IdleSeconds -LoadSeconds $LoadSeconds -Variant $Variant
        # rm_probe waits at most (its seconds + 60) for each helper.
        $timeout = [Math]::Min(3600, $Variant.Count * ($IdleSeconds + $LoadSeconds + 60) + 300)
        $task = Invoke-PerfyStagedTask -Staging $Staging -Exe $exe -Arguments $arguments -TimeoutSeconds $timeout
        $record.task = $task
        foreach ($name in (Get-PerfyRmProbeResultFile -Variant $Variant)) {
            $source = Join-Path $folders.probe $name
            if (-not $WhatIfPreference -and -not (Test-Path -LiteralPath $source -PathType Leaf)) { continue }
            $null = Copy-PerfyFileNew -Source $source -Destination (Join-Path $ResultFolder ('rm-probe-' + $name))
            $null = $record.copied.Add($name)
        }
        # SG1A-F03: an unexpected side effect of the SDK (or a task that may still run) stops the batch.
        $stop = Get-PerfyTaskStopReason -Record $task
        if ($task.exitCode -eq 5) { Add-PerfyBatchStop -Result $Result -Reason 'rm_probe reported an unexpected side effect (exit code 5)' }
        elseif ($stop) { Add-PerfyBatchStop -Result $Result -Reason ('the rm_probe task ' + $stop) }
        $meaning = @{ '0' = 'ok'; '4' = 'DriverNotRunning'; '5' = 'Disabled{UnexpectedSideEffect}'; '6' = 'no diagnostic variant succeeded' }
        $code = [string]$task.exitCode
        $text = if ($meaning.ContainsKey($code)) { $meaning[$code] } else { 'exit code ' + $code }
        Add-PerfyStep -Result $Result -Name 'rm-probe' -Ok ((Test-PerfyStagedTaskRecord -Record $task) -or [bool]$WhatIfPreference) -Detail ($text + '; ' + ($task | ConvertTo-Json -Compress))
    }
    finally {
        # Recorded on the failure paths too (SG1A-F07); the folder found at the root goes back (BC-2620), and the
        # leftovers are judged after that (N4-PS-05).
        $end = Invoke-PerfyProbeFolderCleanup -Created $created.ToArray() -Path (Join-Path $ProgramData 'Perfy') -Quarantined $quarantined.ToArray()
        $record.cleanup = @($end.cleanup)
        $leftFolders = @($end.left)
        Add-PerfyStep -Result $Result -Name 'rm-probe-cleanup' -Ok ((@($record.cleanup | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and ($leftFolders.Count -eq 0)) -Detail (($record.cleanup -join '; ') + '; left: ' + ($leftFolders -join ', '))
    }
}

function Get-PerfyProfileFolder {
    <#
    .SYNOPSIS
    R474-F4: the folders under which a path names an account: {root: the profiles folder (ProfileList
    ProfilesDirectory, expanded; %SystemDrive%\Users when it cannot be read), profiles: every ProfileImagePath of
    ProfileList (expanded) and the session's own profile}. HKLM, 64-bit view, read-only; a profile key that cannot be
    read is left out (the profiles folder still covers the profiles below it).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param()
    $root = ''
    $profiles = New-Object System.Collections.ArrayList
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList')
    if ($null -ne $key) {
        try {
            $root = [string]$key.GetValue('ProfilesDirectory', '')
            foreach ($sub in @($key.GetSubKeyNames())) {
                try {
                    $profileKey = $key.OpenSubKey($sub)
                    if ($null -eq $profileKey) { continue }
                    try {
                        $value = [string]$profileKey.GetValue('ProfileImagePath', '')
                        if ($value -ne '') { $null = $profiles.Add($value) }
                    }
                    finally { $profileKey.Dispose() }
                }
                catch { continue }
            }
        }
        finally { $key.Dispose() }
    }
    if ($root -eq '') { $root = [System.Environment]::GetEnvironmentVariable('SystemDrive') + '\Users' }
    $own = [Environment]::GetFolderPath('UserProfile')
    if ($own -ne '') { $null = $profiles.Add($own) }
    return [pscustomobject]@{ root = $root; profiles = [string[]]@($profiles) }
}

function ConvertTo-PerfyRedactedProfilePath {
    <#
    .SYNOPSIS
    R474-F4 (AGENTS.md section 8): -Path with the profile it lies in written %USERPROFILE%: under one of -ProfilePath
    (an account's profile folder, the longest first) that folder is replaced; under -ProfilesDirectory (C:\Users) the
    folder below it, which bears the account's name, is replaced too. Letter case is ignored; any other path is
    returned as it is. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [AllowEmptyString()][string]$Path = '',
        [AllowEmptyCollection()][AllowNull()][string[]]$ProfilePath = @(),
        [AllowEmptyString()][string]$ProfilesDirectory = ''
    )
    $ignoreCase = [System.StringComparison]::OrdinalIgnoreCase
    foreach ($p in @(@($ProfilePath) | Where-Object { -not [string]::IsNullOrEmpty($_) } | ForEach-Object { ([string]$_).TrimEnd('\') } | Sort-Object -Property Length -Descending)) {
        if (($p.Length -gt 3) -and $Path.StartsWith($p + '\', $ignoreCase)) { return '%USERPROFILE%' + $Path.Substring($p.Length) }
    }
    $root = $ProfilesDirectory.TrimEnd('\')
    if (($root.Length -gt 3) -and $Path.StartsWith($root + '\', $ignoreCase)) {
        $rest = $Path.Substring($root.Length + 1)
        $cut = $rest.IndexOf('\')
        return '%USERPROFILE%' + $(if ($cut -lt 0) { '' } else { $rest.Substring($cut) })
    }
    return $Path
}

function Get-PerfySdkClient {
    <#
    .SYNOPSIS
    The processes that have a Ryzen Master SDK DLL loaded (#148): Device.dll or Platform.dll from a folder under
    an AMD folder. Returns {clients, unreadable}: clients holds one {process, pid, module, version} per module
    found, sorted by process name, pid and module; unreadable counts the processes whose module list could not be
    read (protected, or ended meanwhile). Only the module paths are read for every process; the version only for
    a matching module (review L5), and a path under any account's profile (R474-F4: the profiles folder and every
    profile path of ProfileList, Get-PerfyProfileFolder; not only the elevated session's own) is recorded with
    %USERPROFILE% (ConvertTo-PerfyRedactedProfilePath). Nothing else of the process list is kept. Read-only.
    .DESCRIPTION
    -Read (a stand-in returning {name, id, modules} objects, modules $null when unreadable, else {path, version}
    objects) is for the non-elevated tests only.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([scriptblock]$Read = $null)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read'
    $pattern = '\\AMD\\(.+\\)?(Device|Platform)\.dll\z'
    $processes = if ($null -ne $Read) { @(& $Read) } else {
        @(Get-Process | ForEach-Object {
                $p = $_
                $paths = $null
                try { $paths = @($p.Modules | ForEach-Object { [string]$_.FileName }) } catch { $paths = $null }
                if ($null -eq $paths) { [pscustomobject]@{ name = [string]$p.ProcessName; id = [int]$p.Id; modules = $null } }
                else {
                    $kept = @($paths | Where-Object { $_ -match $pattern } | ForEach-Object {
                            $version = ''
                            try { $version = [string][System.Diagnostics.FileVersionInfo]::GetVersionInfo($_).FileVersion } catch { $version = 'unreadable' }
                            [pscustomobject]@{ path = $_; version = $version }
                        })
                    [pscustomobject]@{ name = [string]$p.ProcessName; id = [int]$p.Id; modules = $kept }
                }
            })
    }
    # R474-F4: every profile, not only the session's own: under Administrator protection the elevated session runs as a
    # separate account, so the reader's profile (and any other account's) is not [Environment]'s UserProfile.
    $profiles = Get-PerfyProfileFolder
    $clients = New-Object System.Collections.ArrayList
    $unreadable = 0
    foreach ($p in $processes) {
        if ($null -eq $p.modules) { $unreadable++; continue }
        foreach ($m in @($p.modules)) {
            $path = [string]$m.path
            if ($path -match $pattern) {
                $path = ConvertTo-PerfyRedactedProfilePath -Path $path -ProfilePath $profiles.profiles -ProfilesDirectory $profiles.root
                $null = $clients.Add([pscustomobject]@{ process = [string]$p.name; pid = [int]$p.id; module = $path; version = [string]$m.version })
            }
        }
    }
    return [pscustomobject]@{ clients = @($clients | Sort-Object process, pid, module); unreadable = $unreadable }
}

function Format-PerfySdkClient {
    <#
    .SYNOPSIS
    One line for a Get-PerfySdkClient result: 'none' or 'process (pid): module version; ...', then the count of
    unreadable processes.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)]$Clients)
    $list = @($Clients.clients | ForEach-Object { '{0} ({1}): {2} {3}' -f $_.process, $_.pid, $_.module, $_.version })
    $text = if ($list.Count -eq 0) { 'none' } else { $list -join '; ' }
    return ($text + '; unreadable processes: ' + [string]$Clients.unreadable)
}

function Invoke-PerfyRmsdkDiagStep {
    <#
    .SYNOPSIS
    #148: why the Ryzen Master SDK fails. Runs the staged rm_probe.exe once as SYSTEM from a one-shot task with
    the diagnostic variant preload (60 s idle, 60 s load; the broker helper's configuration: wkscli.dll preloaded
    from System32, BC-64; enabled-set, the M0b control, fails in Init with 87 by design): the CPU identity getters once, then
    GetCPUParameters at 1 Hz, the first three reads with the shim's diagnostics, each call while
    Global\Access_PCI is held. Its output folder is <Staging>\probe, never <ProgramData>\Perfy (the installed
    collector's data folder, which Invoke-PerfyRmProbeStep would move aside). Copies the result files into
    results\ and records the processes that load a Ryzen Master SDK DLL before and after (Get-PerfySdkClient).
    Adds the steps sdk-clients-before, rmsdk-diag-folder, broker-stop, rmsdk-diag, broker-restart and
    sdk-clients-after and an rmsdkDiag record. Review M1: the installed broker (PerfyBroker) is stopped for the
    run and started again in a finally block whatever happened, so its own SDK helper never runs at the same time
    (two SDK clients would confound the diagnosis, and either side-effect guard could blame the other's Init:
    the broker would then persist RmsdkDisabled). A broker that does not stop within 60 s ends the step before
    the probe runs. rm_probe creates Global\Access_PCI while the broker is stopped. The collector keeps running;
    it reports the broker's sources as unavailable for the run (about 3 minutes).
    .DESCRIPTION
    rm_probe exit codes: 0 ok, 4 DriverNotRunning, 5 unexpected side effect, 6 no diagnostic variant succeeded
    (expected while the SDK fails). The step passes when the task completed; the exit code is the finding.
    -ReadClients (a stand-in for Get-PerfySdkClient) and -BrokerName (a service of the test's own, for example
    one that does not exist) are for the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ResultFolder,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Pins,
        [scriptblock]$ReadClients = $null,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$BrokerName = 'PerfyBroker'
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'ReadClients', 'BrokerName'
    $problems = @(Test-PerfyRmProbePin -Pins $Pins)
    if ($problems.Count -gt 0) { throw ('the rm_probe pins are not usable: ' + ($problems -join '; ')) }
    $variant = @('preload')
    # Not $readClients: PowerShell names ignore case, so that would overwrite the parameter.
    $clientReader = if ($null -ne $ReadClients) { $ReadClients } else { { Get-PerfySdkClient } }
    $record = [ordered]@{ task = $null; variants = $variant; copied = New-Object System.Collections.ArrayList; clientsBefore = $null; clientsAfter = $null; brokerStop = $null; brokerStart = $null }
    $Result['rmsdkDiag'] = $record
    $record.clientsBefore = & $clientReader
    Add-PerfyStep -Result $Result -Name 'sdk-clients-before' -Ok $true -Detail (Format-PerfySdkClient -Clients $record.clientsBefore)
    $probe = Join-Path $Staging 'probe'
    if (Test-Path -LiteralPath $probe) { throw ('the probe folder already exists: ' + $probe) }
    if ($PSCmdlet.ShouldProcess($probe, 'create the rm_probe output folder (inherits the staging folder protection)')) {
        $null = New-Item -ItemType Directory -Path $probe -ErrorAction Stop
    }
    Add-PerfyStep -Result $Result -Name 'rmsdk-diag-folder' -Ok $true -Detail $probe
    $arguments = Get-PerfyRmProbeArgument -Pins $Pins -OutDir $probe -IdleSeconds 60 -LoadSeconds 60 -Variant $variant
    $exe = Join-Path $Staging 'bundle\payload\rm_probe.exe'
    $stopIt = $PSCmdlet.ShouldProcess($BrokerName, 'stop the service for the run, start it again afterwards')
    try {
        if ($stopIt) {
            $record.brokerStop = Stop-PerfyServiceBounded -Name $BrokerName -Seconds 60
            $stopped = [bool]$record.brokerStop.stopped -or ([string]$record.brokerStop.stopState -ceq 'absent')
            Add-PerfyStep -Result $Result -Name 'broker-stop' -Ok $stopped -Detail ([string]$record.brokerStop.stopState)
            if (-not $stopped) { throw ('the broker did not stop within 60 s (state ' + [string]$record.brokerStop.stopState + '): nothing was run') }
        }
        else { Add-PerfyStep -Result $Result -Name 'broker-stop' -Ok $true -Detail 'WhatIf' }
        # rm_probe waits at most (its seconds + 60) for its helper.
        $task = Invoke-PerfyStagedTask -Staging $Staging -Exe $exe -Arguments $arguments -TimeoutSeconds 600
        $record.task = $task
    }
    finally {
        # Whatever happened above, the broker is never left stopped by this step (an absent service stays absent).
        if ($stopIt -and ($null -ne $record.brokerStop) -and ([string]$record.brokerStop.stopState -cne 'absent')) {
            $record.brokerStart = Start-PerfyServiceBounded -Name $BrokerName -Seconds 120 -SettleSeconds 10
            Add-PerfyStep -Result $Result -Name 'broker-restart' -Ok ([bool]$record.brokerStart.restarted) -Detail $(if ($record.brokerStart.restarted) { 'Running' } else { [string]$record.brokerStart.restartError })
        }
        else { Add-PerfyStep -Result $Result -Name 'broker-restart' -Ok $true -Detail $(if ($stopIt) { 'absent: nothing to start' } else { 'WhatIf' }) }
    }
    foreach ($name in (Get-PerfyRmProbeResultFile -Variant $variant)) {
        $source = Join-Path $probe $name
        if (-not $WhatIfPreference -and -not (Test-Path -LiteralPath $source -PathType Leaf)) { continue }
        $null = Copy-PerfyFileNew -Source $source -Destination (Join-Path $ResultFolder ('rmsdk-diag-' + $name))
        $null = $record.copied.Add($name)
    }
    $meaning = @{ '0' = 'ok'; '4' = 'DriverNotRunning'; '5' = 'Disabled{UnexpectedSideEffect}'; '6' = 'no diagnostic variant succeeded' }
    $code = [string]$task.exitCode
    $text = if ($meaning.ContainsKey($code)) { $meaning[$code] } else { 'exit code ' + $code }
    Add-PerfyStep -Result $Result -Name 'rmsdk-diag' -Ok ((Test-PerfyStagedTaskRecord -Record $task) -or [bool]$WhatIfPreference) -Detail ($text + '; ' + ($task | ConvertTo-Json -Compress))
    $record.clientsAfter = & $clientReader
    Add-PerfyStep -Result $Result -Name 'sdk-clients-after' -Ok $true -Detail (Format-PerfySdkClient -Clients $record.clientsAfter)
}

function Assert-PerfyPathAclHeld {
    <#
    .SYNOPSIS
    Throws unless the PATH ACL fix still holds for the target (M0b.5b batch precondition): no folder of the
    chain and no item of the tree grants a non-admin write. Reads only (Get-PerfyPathAclPlan); -TestRoot is
    for the non-elevated tests only.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Target,
        [string]$TestRoot = ''
    )
    if ($TestRoot -and (Test-PerfyElevated)) { throw 'TestRoot is for non-elevated tests only' }
    $plan = Get-PerfyPathAclPlan -Target $Target -TestRoot $TestRoot
    $writable = @($plan.items | Where-Object { $_.nonAdminWrite })
    if ($writable.Count -gt 0) {
        throw ('the PATH ACL fix no longer holds: ' + $writable.Count + ' items grant a non-admin write, first ' + $writable[0].path)
    }
}

function Invoke-PerfyBatchPart {
    <#
    .SYNOPSIS
    Runs the parts of a batch in order ({name; block}). An exception of a part is recorded as a failed
    <name>-exception step and the next part runs, unless the part set $Result['stopBatch']: an unexpected
    side effect of rm_probe (SG1A-F03), a SYSTEM task that did not end cleanly, a failed elevated test
    (M0b5B-F01), or an exception in a part that starts tasks or elevated programs (every Invoke-Perfy*Step a step
    script runs as a part: probe-service, rm-probe and wksta, SG1S-F02; elevated-tests, N4-W2P-05) stops the
    batch: the remaining parts are skipped and recorded as one failed batch-stopped step.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [Parameter(Mandatory)][object[]]$Part
    )
    for ($i = 0; $i -lt $Part.Count; $i++) {
        if ($Result.Contains('stopBatch')) {
            $skipped = @($Part[$i..($Part.Count - 1)] | ForEach-Object { $_.name }) -join ', '
            Add-PerfyStep -Result $Result -Name 'batch-stopped' -Ok $false -Detail ([string]$Result['stopBatch'] + '; skipped: ' + $skipped)
            return
        }
        try { & $Part[$i].block }
        catch { Add-PerfyStep -Result $Result -Name ($Part[$i].name + '-exception') -Ok $false -Detail $_.Exception.Message }
    }
}

# --- M0b.5c workstation diagnostic (rm_probe --wksta-diag, BC-64) -----------------------------------------
#
# rm_probe --wksta-diag runs NetWkstaGetInfo (levels 100 and 102, version fields only) in one helper per
# configuration, no SDK code (rm_probe.rs, wksta_diag.rs). The SYSTEM part runs from a one-shot task, the
# administrator part directly from the elevated session. Configuration IDs: wksta_diag::table().

$script:WkstaSystemConfigs = @('C0', 'C1', 'C2', 'C3', 'C4', 'C5', 'P0', 'P1', 'P2', 'P3', 'P4', 'P5', 'U4')
$script:WkstaAdminConfigs = @('C7', 'C8', 'P7', 'P8')

function Test-PerfyWkstaConfig {
    <#
    .SYNOPSIS
    Returns the problems of a --wksta-diag configuration list for one part (empty when every ID belongs to
    the part, none repeats and the list is not empty): -Part System takes C0-C5, P0-P5 and U4, -Part Admin
    takes C7, C8, P7 and P8.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Config,
        [Parameter(Mandatory)][ValidateSet('System', 'Admin')][string]$Part
    )
    $known = if ($Part -ceq 'System') { $script:WkstaSystemConfigs } else { $script:WkstaAdminConfigs }
    $problems = New-Object System.Collections.ArrayList
    if ($Config.Count -eq 0) { $null = $problems.Add('the list is empty') }
    $seen = @{}
    foreach ($id in $Config) {
        if ($known -cnotcontains $id) { $null = $problems.Add('configuration ' + $id + ' is not a ' + $Part + ' configuration'); continue }
        if ($seen.ContainsKey($id)) { $null = $problems.Add('configuration ' + $id + ' is given twice') }
        $seen[$id] = $true
    }
    return [string[]]$problems.ToArray()
}

function Get-PerfyWkstaDiagArgument {
    <#
    .SYNOPSIS
    Returns the rm_probe --wksta-diag arguments for a result file and a validated configuration list.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$OutFile,
        [Parameter(Mandatory)][string[]]$Config,
        [Parameter(Mandatory)][ValidateSet('System', 'Admin')][string]$Part,
        [switch]$Sweep
    )
    $problems = @(Test-PerfyWkstaConfig -Config $Config -Part $Part)
    if ($problems.Count -gt 0) { throw ('the wksta configurations are not usable: ' + ($problems -join '; ')) }
    $arguments = @('--wksta-diag', $OutFile, '--configs', ($Config -join ','))
    if ($Sweep) { $arguments += '--sweep' }
    return [string[]]$arguments
}

function Invoke-PerfyWkstaSystemStep {
    <#
    .SYNOPSIS
    The SYSTEM part of batch 3 (M0b.5c): creates the probe folder, runs the staged rm_probe.exe once as SYSTEM
    from a one-shot task with --wksta-diag (the configurations, then with -Sweep one helper per privilege of the
    task's token), copies wksta-system.json into results\, removes the folder and puts back the one it moved
    aside (BC-2620). Adds its steps and a wkstaSystem record to the result.
    .DESCRIPTION
    rm_probe --wksta-diag exits 0 once its result is written, whatever the calls returned. A task that did not
    end cleanly and any exception stop the batch (stopBatch, SG1S-F02). -ProgramData is for the non-elevated
    -WhatIf tests.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ResultFolder,
        [string[]]$Config = $script:WkstaSystemConfigs,
        [switch]$Sweep,
        [ValidateNotNullOrEmpty()][string]$ProgramData = (Get-PerfyKnownFolder -Name ProgramData)
    )
    # This part starts a SYSTEM task: an exception in it stops the batch, then propagates.
    trap { Add-PerfyBatchStop -Result $Result -Reason ('wksta-system failed: ' + $_.Exception.Message); break }
    if (($ProgramData -ne (Get-PerfyKnownFolder -Name ProgramData)) -and (Test-PerfyElevated)) { throw 'ProgramData is for non-elevated tests only' }
    $problems = @(Test-PerfyWkstaConfig -Config $Config -Part System)
    if ($problems.Count -gt 0) { throw ('the wksta configurations are not usable: ' + ($problems -join '; ')) }
    $exe = Join-Path $Staging 'bundle\payload\rm_probe.exe'
    $quarantined = New-Object System.Collections.ArrayList
    $record = [ordered]@{ task = $null; configs = @($Config); sweep = [bool]$Sweep; copied = New-Object System.Collections.ArrayList; quarantined = $quarantined; cleanup = @() }
    $Result['wkstaSystem'] = $record
    $created = New-Object System.Collections.ArrayList
    try {
        $folders = Initialize-PerfyProbeFolder -Root $ProgramData -Created $created -Quarantined $quarantined
        Add-PerfyStep -Result $Result -Name 'wksta-system-folder' -Ok $true -Detail ($folders.probe + '; moved aside: ' + ($folders.quarantined -join ', '))
        $out = Join-Path $folders.probe 'wksta-system.json'
        $arguments = Get-PerfyWkstaDiagArgument -OutFile $out -Config $Config -Part System -Sweep:$Sweep
        # rm_probe waits at most 15 s per helper and starts no sweep helper after 120 s.
        $task = Invoke-PerfyStagedTask -Staging $Staging -Exe $exe -Arguments $arguments -TimeoutSeconds 600
        $record.task = $task
        if ($WhatIfPreference -or (Test-Path -LiteralPath $out -PathType Leaf)) {
            $null = Copy-PerfyFileNew -Source $out -Destination (Join-Path $ResultFolder 'wksta-system.json')
            $null = $record.copied.Add('wksta-system.json')
        }
        $stop = Get-PerfyTaskStopReason -Record $task
        if ($stop) { Add-PerfyBatchStop -Result $Result -Reason ('the wksta-system task ' + $stop) }
        $ok = ((Test-PerfyStagedTaskRecord -Record $task) -and ($record.copied.Count -eq 1)) -or [bool]$WhatIfPreference
        Add-PerfyStep -Result $Result -Name 'wksta-system' -Ok $ok -Detail ('exit code ' + $task.exitCode + '; ' + ($task | ConvertTo-Json -Compress))
    }
    finally {
        # Recorded on the failure paths too (SG1A-F07); the folder found at the root goes back (BC-2620), and the
        # leftovers are judged after that (N4-PS-05).
        $end = Invoke-PerfyProbeFolderCleanup -Created $created.ToArray() -Path (Join-Path $ProgramData 'Perfy') -Quarantined $quarantined.ToArray()
        $record.cleanup = @($end.cleanup)
        $leftFolders = @($end.left)
        Add-PerfyStep -Result $Result -Name 'wksta-system-cleanup' -Ok ((@($record.cleanup | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and ($leftFolders.Count -eq 0)) -Detail (($record.cleanup -join '; ') + '; left: ' + ($leftFolders -join ', '))
    }
}

function Get-PerfyWkstaEnvironment {
    <#
    .SYNOPSIS
    The environment of the administrator part of batch 3, built from scratch: SystemRoot, SystemDrive (BC-62)
    and a System32-only PATH. No variable of the elevated session reaches rm_probe.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param()
    $root = [System.Environment]::GetEnvironmentVariable('SystemRoot')
    if ($root -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9]+\z') { throw 'SystemRoot is not a plain local folder' }
    return [ordered]@{
        SystemRoot  = $root
        SystemDrive = $root.Substring(0, 2)
        PATH        = $root + '\System32;' + $root
    }
}

function Invoke-PerfyWkstaAdminStep {
    <#
    .SYNOPSIS
    The administrator part of batch 3 (M0b.5c): runs the staged rm_probe.exe directly from the elevated
    session (no task: the token is the elevated administrator's) with --wksta-diag, the result in a protected
    <staging>\wksta folder, copies wksta-admin.json into results\ and removes the folder. Adds its steps and a
    wkstaAdmin record to the result. -WhatIf runs and creates nothing. An exception stops the batch (M0b5C-F07).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ResultFolder,
        [string[]]$Config = $script:WkstaAdminConfigs,
        [switch]$Sweep,
        [ValidateRange(10, 3600)][int]$TimeoutSeconds = 600
    )
    # An exception in this part stops the batch (M0b5C-F07): the SDK part after it does not run.
    trap { Add-PerfyBatchStop -Result $Result -Reason ('wksta-admin failed: ' + $_.Exception.Message); break }
    $problems = @(Test-PerfyWkstaConfig -Config $Config -Part Admin)
    if ($problems.Count -gt 0) { throw ('the wksta configurations are not usable: ' + ($problems -join '; ')) }
    $exe = Join-Path $Staging 'bundle\payload\rm_probe.exe'
    $folder = Join-Path $Staging 'wksta'
    $out = Join-Path $folder 'wksta-admin.json'
    $arguments = Get-PerfyWkstaDiagArgument -OutFile $out -Config $Config -Part Admin -Sweep:$Sweep
    $record = [ordered]@{ arguments = @($arguments); exitCode = $null; timedOut = $null; copied = New-Object System.Collections.ArrayList; cleanup = @() }
    $Result['wkstaAdmin'] = $record
    if (-not $PSCmdlet.ShouldProcess($exe, 'run once as the elevated administrator: ' + ($arguments -join ' '))) {
        Add-PerfyStep -Result $Result -Name 'wksta-admin' -Ok $true -Detail 'whatif'
        return
    }
    $sddl = 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    $created = New-Object System.Collections.ArrayList
    try {
        $null = New-PerfyProtectedFolder -Path $folder -Sddl $sddl
        $null = $created.Add([pscustomobject]@{ path = $folder; sddl = $sddl })
        $run = Invoke-PerfyProcess -Exe $exe -Arguments $arguments -WorkingDirectory $Staging -Environment (Get-PerfyWkstaEnvironment) -TimeoutSeconds $TimeoutSeconds
        $record.exitCode = $run.exitCode
        $record.timedOut = $run.timedOut
        if (Test-Path -LiteralPath $out -PathType Leaf) {
            $null = Copy-PerfyFileNew -Source $out -Destination (Join-Path $ResultFolder 'wksta-admin.json')
            $null = $record.copied.Add('wksta-admin.json')
        }
        $ok = ($run.exitCode -eq 0) -and (-not $run.timedOut) -and ($record.copied.Count -eq 1)
        Add-PerfyStep -Result $Result -Name 'wksta-admin' -Ok $ok -Detail ('exit code ' + $run.exitCode + '; timed out ' + $run.timedOut + '; stderr ' + $run.stderr.Trim())
    }
    finally {
        $record.cleanup = @(Invoke-PerfyCleanup -Action @(Get-PerfyFolderCleanupAction -Created $created.ToArray()))
        $leftFolders = @(Get-PerfyLeftFolder -Created $created.ToArray())
        Add-PerfyStep -Result $Result -Name 'wksta-admin-cleanup' -Ok ((@($record.cleanup | Where-Object { -not $_.EndsWith(': ok') }).Count -eq 0) -and ($leftFolders.Count -eq 0)) -Detail (($record.cleanup -join '; ') + '; left: ' + ($leftFolders -join ', '))
    }
}

# --- Elevated test runner (SG1-06, V2) -------------------------------------------------------------------
#
# The elevated tests (crate perfy-elevated-tests, no dev-dependencies) are built and hashed by Claude
# non-elevated; the staged step runs each test binary from <staging>\bundle\payload directly with libtest
# --exact, one test at a time, never through cargo or nextest, with the staging folder as working folder and
# an environment built from scratch (no variable of the elevated session reaches the tests).

$script:ElevatedTestPattern = '\Aperfy_elevated_tests-[0-9a-f]{16}\.exe\z'

function Get-PerfyLibtestName {
    <#
    .SYNOPSIS
    Returns the test names of libtest `--list --format terse` output (lines '<name>: test'); benchmarks and
    anything else are ignored.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][AllowEmptyString()][string[]]$Line)
    $names = foreach ($l in $Line) {
        if ($l -cmatch '\A([A-Za-z0-9_]+(::[A-Za-z0-9_]+)*): test\z') { $Matches[1] }
    }
    return [string[]]@($names)
}

function Select-PerfyElevatedTestName {
    <#
    .SYNOPSIS
    The tests the staged runner runs: the v9_* tests only, chosen by an allow-list of the name's last
    segment, case-sensitive (N3F-F03). The user_* tests are written for a non-elevated session (they
    exercise test hooks that refuse to run elevated; M0b5B-F02), the pawnio_* tests start the staged
    broker's PawnIO helper on real hardware and belong to the PawnIO batch after its gate (N3B-F01), and a
    test with any other prefix is not run either. A batch that needs other tests selects them with a
    function of its own, after its gate; no step does today.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Name)
    return [string[]]@($Name | Where-Object { $_ -cmatch '(\A|::)v9_[A-Za-z0-9_]*\z' })
}

function Stop-PerfyProcessTree {
    <#
    .SYNOPSIS
    Ends a process and every process it started, directly or not (SG1A-F08). With .NET Core 3.0 and later
    (pwsh, the host of the staged batch) this is Process.Kill($true); otherwise the descendants are found
    level by level through Win32_Process (ParentProcessId, created after their parent so that a reused
    process ID is not followed) and ended deepest first, then the process. Returns the number of
    descendants found ($null with Kill($true), which ends them itself).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param([Parameter(Mandatory)][System.Diagnostics.Process]$Process)
    if (-not $PSCmdlet.ShouldProcess([string]$Process.Id, 'end the process tree')) { return $null }
    if ($null -ne $Process.GetType().GetMethod('Kill', [type[]]@([bool]))) {
        $Process.Kill($true)
        return $null
    }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $found = New-Object System.Collections.ArrayList
    $level = @(Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + [int]$Process.Id) -ErrorAction Stop)
    while ($level.Count -gt 0) {
        $next = @()
        foreach ($parent in $level) {
            foreach ($child in @(Get-CimInstance -ClassName Win32_Process -Filter ('ParentProcessId = ' + [int]$parent.ProcessId) -ErrorAction Stop)) {
                if ($child.CreationDate -ge $parent.CreationDate) { $next += $child; $null = $found.Add($child) }
            }
        }
        $level = $next
    }
    for ($i = $found.Count - 1; $i -ge 0; $i--) {
        try {
            $p = [System.Diagnostics.Process]::GetProcessById([int]$found[$i].ProcessId)
            try { $p.Kill() } finally { $p.Dispose() }
        }
        catch { $null = $_ }
    }
    try { $Process.Kill() } catch { $null = $_ }
    return $found.Count
}

function Invoke-PerfyProcess {
    <#
    .SYNOPSIS
    Runs an executable with exactly the given environment (nothing inherited), working folder, arguments
    (joined by ConvertTo-PerfyCommandLine) and time limit; returns {exitCode, timedOut, stdout, stderr}. A
    process still running at the limit is ended with every process it started (Stop-PerfyProcessTree,
    SG1A-F08), and so is a process still running when the call throws (M0b5C-F07). -ArgumentLine replaces
    -Arguments with a line already rendered by ConvertTo-PerfyMsiexecArgumentLine (msiexec's own property
    syntax, NAME="value with spaces").
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Exe,
        [AllowEmptyCollection()][string[]]$Arguments = @(),
        [string]$ArgumentLine = '',
        [Parameter(Mandatory)][string]$WorkingDirectory,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Environment,
        [ValidateRange(1, 3600)][int]$TimeoutSeconds = 600
    )
    if (($ArgumentLine -ne '') -and (@($Arguments).Count -gt 0)) { throw 'pass -Arguments or -ArgumentLine, not both' }
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $Exe
    if ($ArgumentLine -ne '') {
        $null = ConvertTo-PerfyCommandLine -Path $Exe
        $info.Arguments = $ArgumentLine
    }
    else {
        $line = ConvertTo-PerfyCommandLine -Path $Exe -Arguments $Arguments
        $info.Arguments = $line.Substring((ConvertTo-PerfyCommandLine -Path $Exe).Length).TrimStart()
    }
    $info.WorkingDirectory = $WorkingDirectory
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.EnvironmentVariables.Clear()
    foreach ($key in $Environment.Keys) { $info.EnvironmentVariables[[string]$key] = [string]$Environment[$key] }
    $process = [System.Diagnostics.Process]::Start($info)
    try {
        $out = $process.StandardOutput.ReadToEndAsync()
        $err = $process.StandardError.ReadToEndAsync()
        $timedOut = -not $process.WaitForExit($TimeoutSeconds * 1000)
        if ($timedOut) { $null = Stop-PerfyProcessTree -Process $process; $null = $process.WaitForExit(10000) }
        # The wait without an argument (it also waits for the redirected output) only once the process has ended:
        # a process the tree stop could not end would hold the step without any limit (R6-F02, BC-170).
        if (-not $process.HasExited) {
            return [pscustomobject]@{ exitCode = -1; timedOut = $timedOut; stdout = ''; stderr = 'the process still ran 10 s after it was ended at the time limit' }
        }
        $process.WaitForExit()
        # A process the test started and left running would keep the output pipes open: the reads are
        # bounded, and such a leftover is reported as a failure (exit code -1) instead of a hang.
        $closed = [System.Threading.Tasks.Task]::WaitAll([System.Threading.Tasks.Task[]]@($out, $err), 30000)
        if (-not $closed) {
            return [pscustomobject]@{ exitCode = -1; timedOut = $timedOut; stdout = ''; stderr = 'the output stayed open 30 s after the process ended: a process it started still runs' }
        }
        return [pscustomobject]@{ exitCode = $process.ExitCode; timedOut = $timedOut; stdout = $out.Result; stderr = $err.Result }
    }
    finally {
        # A process still running here means the wait or a read threw: it does not outlive the call (M0b5C-F07).
        try { if (-not $process.HasExited) { $null = Stop-PerfyProcessTree -Process $process -WhatIf:$false } }
        catch { $null = $_ }
        $process.Dispose()
    }
}

function Get-PerfyElevatedTestEnvironment {
    <#
    .SYNOPSIS
    The environment of the elevated tests, built from scratch: SystemRoot, SystemDrive (Windows expands the
    ProgramData known folder from it; without it the folder resolves to an empty string, BC-62), a
    System32-only PATH, TEMP and TMP in -Tmp, PERFY_STAGING and PERFY_READER_SID. No variable of the elevated
    session reaches the tests.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$Tmp
    )
    $root = [System.Environment]::GetEnvironmentVariable('SystemRoot')
    if ($root -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9]+\z') { throw 'SystemRoot is not a plain local folder' }
    return [ordered]@{
        SystemRoot       = $root
        SystemDrive      = $root.Substring(0, 2)
        PATH             = $root + '\System32;' + $root
        TEMP             = $Tmp
        TMP              = $Tmp
        PERFY_STAGING    = $Staging
        PERFY_READER_SID = $ReaderSid
    }
}

# N4-DSR-B-01 (BC-1190): the file names the elevated-test step refuses in its payload whatever its calling step names:
# the broker and the M0b SDK probe, which a v9_ test could start as SYSTEM (compared without case).
$script:ElevatedTestRefusedName = @('perfy-broker.exe', 'rm_probe.exe')
# The first bytes of a compound file: an MSI package, which installs the broker and starts its service.
$script:CompoundFileSignature = 'D0-CF-11-E0-A1-B1-1A-E1'

function Assert-PerfyElevatedTestPayload {
    <#
    .SYNOPSIS
    N4-DSR-B-01 (BC-1190): throws, before any test is listed or run, unless every file of the payload folder is a test
    binary (perfy_elevated_tests-<hash>.exe, directly in the folder) or a file the calling step names in -OtherFile
    (its path under the payload as STAGE.txt lists it, '/' between folders); and whatever -OtherFile names, when the
    payload holds perfy-broker.exe or rm_probe.exe (in any folder), a PawnIO module (a .bin file, a folder named
    pawnio, or a file with the SHA-256 of a pinned module), an MSI package (a .msi file, or a file that starts with
    the compound-file signature), a reparse point, or a name that Windows would change (a trailing dot or space).
    Names compare without case, as Windows opens them; folders are walked one level at a time and a reparse point is
    never followed. A folder it cannot list or a file it cannot hash or read stops it with that error, whatever the
    caller's error preference (N4-W2P-02). A v9_ test can then start as SYSTEM no executable its step did not name,
    and never the broker or the SDK probe: a batch that needs them runs the elevated tests from a bundle of their own
    first. -PinnedSha256 is the test seam (default: the PawnIO module pins).
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Payload,
        [AllowEmptyCollection()][string[]]$OtherFile = @(),
        [AllowEmptyCollection()][string[]]$PinnedSha256 = @($script:PerfyPawnioModules.Values)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'PinnedSha256'
    $named = @{}
    foreach ($n in $OtherFile) {
        if ($n -cnotmatch '\A[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*\z') { throw ('the step names a payload file in another form than STAGE.txt: ' + $n) }
        $named[$n.ToLowerInvariant()] = $true
    }
    $pinned = @{}
    foreach ($h in $PinnedSha256) { $pinned[([string]$h).ToUpperInvariant()] = $true }
    $refuse = 'the elevated tests refuse a payload that holds '
    $root = [System.IO.Path]::GetFullPath($Payload).TrimEnd('\')
    if ((Get-Item -LiteralPath $root -Force -ErrorAction Stop).Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ($refuse + 'a reparse point: the payload folder') }
    $folders = New-Object System.Collections.Stack
    $folders.Push($root)
    while ($folders.Count -gt 0) {
        foreach ($item in @(Get-ChildItem -LiteralPath ([string]$folders.Pop()) -Force -ErrorAction Stop)) {
            $relative = $item.FullName.Substring($root.Length + 1).Replace('\', '/')
            if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ($refuse + 'a reparse point: ' + $relative) }
            if ($item.Name -cne $item.Name.TrimEnd('. ')) { throw ($refuse + 'a name with a trailing dot or space: ' + $relative) }
            if ($item.PSIsContainer) {
                if ($item.Name -ieq 'pawnio') { throw ($refuse + 'a PawnIO module folder: ' + $relative) }
                $folders.Push($item.FullName)
                continue
            }
            if ($script:ElevatedTestRefusedName -icontains $item.Name) { throw ($refuse + $item.Name + ', which a v9_ test could start as SYSTEM: ' + $relative) }
            if ($item.Extension -ieq '.bin') { throw ($refuse + 'a PawnIO module: ' + $relative) }
            if ($item.Extension -ieq '.msi') { throw ($refuse + 'an MSI package: ' + $relative) }
            if ($pinned.ContainsKey((Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName -ErrorAction Stop).Hash)) { throw ($refuse + 'a PawnIO module under another name: ' + $relative) }
            $head = New-Object byte[] 8
            $stream = [System.IO.File]::OpenRead($item.FullName)
            try { $read = $stream.Read($head, 0, 8) } finally { $stream.Dispose() }
            if (($read -eq 8) -and ([System.BitConverter]::ToString($head) -ceq $script:CompoundFileSignature)) { throw ($refuse + 'an MSI package under another name: ' + $relative) }
            $isTest = ($relative -cnotmatch '/') -and ($item.Name -cmatch $script:ElevatedTestPattern)
            if ($isTest -or $named.ContainsKey($relative.ToLowerInvariant())) { continue }
            throw ($refuse + 'a file its step does not name: ' + $relative)
        }
    }
}

function Invoke-PerfyElevatedTestStep {
    <#
    .SYNOPSIS
    Runs the v9_* tests (Select-PerfyElevatedTestName) of every staged perfy_elevated_tests-<hash>.exe with
    libtest --exact, one at a time, and writes each test's output into results\ (CreateNew). The tests get the
    environment of Get-PerfyElevatedTestEnvironment, TEMP/TMP in <staging>\tmp (created protected). Adds its steps
    and an elevatedTests record to the result. -WhatIf runs nothing. First, also with -WhatIf, the payload must
    hold only the test binaries and the files the calling step names in -OtherFile, and never the broker, the SDK
    probe, a PawnIO module or an MSI package (Assert-PerfyElevatedTestPayload, N4-DSR-B-01). An exception, a refused
    payload included, stops the batch (stopBatch, N4-W2P-05), as a failed test does (M0b5B-F01).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$ResultFolder,
        [AllowEmptyCollection()][string[]]$OtherFile = @(),
        [ValidateRange(10, 3600)][int]$TimeoutSeconds = 600
    )
    # This part runs programs elevated, as the other batch parts do: an exception in it stops the batch, then
    # propagates, so no later part (m0b5b runs rm_probe next) runs as SYSTEM after tests that did not run (BC-146).
    trap { Add-PerfyBatchStop -Result $Result -Reason ('elevated-tests failed: ' + $_.Exception.Message); break }
    if (-not (Test-PerfySid -Sid $ReaderSid)) { throw 'ReaderSid is not a local or domain account SID' }
    $payload = Join-Path $Staging 'bundle\payload'
    Assert-PerfyElevatedTestPayload -Payload $payload -OtherFile $OtherFile
    $exes = @(Get-ChildItem -LiteralPath $payload -File -Force -ErrorAction Stop | Where-Object { $_.Name -cmatch $script:ElevatedTestPattern } | Sort-Object -Property Name)
    if ($exes.Count -eq 0) { throw 'the bundle carries no perfy_elevated_tests-<hash>.exe' }
    $record = [ordered]@{ tests = New-Object System.Collections.ArrayList; tmp = '' }
    $Result['elevatedTests'] = $record
    if (-not $PSCmdlet.ShouldProcess($payload, 'run ' + $exes.Count + ' elevated test binaries')) {
        Add-PerfyStep -Result $Result -Name 'whatif' -Ok $true -Detail (($exes | ForEach-Object { $_.Name }) -join ', ')
        return
    }
    $tmp = New-PerfyProtectedFolder -Path (Join-Path $Staging 'tmp') -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    $record.tmp = $tmp
    $environment = Get-PerfyElevatedTestEnvironment -Staging $Staging -ReaderSid $ReaderSid -Tmp $tmp
    $failed = 0
    foreach ($exe in $exes) {
        $list = Invoke-PerfyProcess -Exe $exe.FullName -Arguments @('--list', '--format', 'terse') -WorkingDirectory $Staging -Environment $environment -TimeoutSeconds 60
        $names = @(Select-PerfyElevatedTestName -Name @(Get-PerfyLibtestName -Line @($list.stdout -split "`r?`n")))
        if (($list.exitCode -ne 0) -or ($names.Count -eq 0)) {
            $failed++
            Add-PerfyStep -Result $Result -Name ('list ' + $exe.Name) -Ok $false -Detail ('exit ' + $list.exitCode + '; ' + $names.Count + ' tests')
            continue
        }
        $index = 0
        foreach ($name in $names) {
            $index++
            $run = Invoke-PerfyProcess -Exe $exe.FullName -Arguments @('--exact', $name, '--test-threads', '1', '--nocapture') -WorkingDirectory $Staging -Environment $environment -TimeoutSeconds $TimeoutSeconds
            $outFile = Join-Path $ResultFolder ($exe.BaseName + '-' + $index.ToString('000') + '.txt')
            $bytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($name + "`n--- stdout`n" + $run.stdout + "`n--- stderr`n" + $run.stderr)
            $stream = New-Object System.IO.FileStream($outFile, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
            try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
            $ok = ($run.exitCode -eq 0) -and -not $run.timedOut
            if (-not $ok) { $failed++ }
            $null = $record.tests.Add([ordered]@{ binary = $exe.Name; test = $name; exitCode = $run.exitCode; timedOut = $run.timedOut; output = [System.IO.Path]::GetFileName($outFile) })
        }
    }
    $left = @(Get-ChildItem -LiteralPath $tmp -Force -ErrorAction Stop)
    Add-PerfyStep -Result $Result -Name 'elevated-tests' -Ok ($failed -eq 0) -Detail ([string]$record.tests.Count + ' tests run, ' + $failed + ' failed')
    # M0b5B-F01: a failed elevated test (staging protections, planted DLL, swapped payload) stops the batch, so no
    # later part runs as SYSTEM from a staging folder whose protections did not hold.
    if ($failed -ne 0) { Add-PerfyBatchStop -Result $Result -Reason ('elevated tests failed: ' + $failed) }
    Add-PerfyStep -Result $Result -Name 'tmp-left-clean' -Ok ($left.Count -eq 0) -Detail (($left | ForEach-Object { $_.Name }) -join ', ')
}

#region MSI install and uninstall (M3b.7; SG2-39, SG2-40, SG2-43 to SG2-53; architecture.md 7.7)
# Staged steps msi-install, msi-uninstall and msi-uninstall-purge. The package is the staged payload
# payload/perfy-<version>-x64.msi with its lint record payload/<package>.lint.json (both listed in STAGE.txt;
# `cargo xtask stage` adds the record, D-F01). Every read below is filtered to Perfy's own objects.

$script:PerfyUpgradeCode = '{C369DA8C-23C8-403C-84DD-C049264E65D2}'
$script:InstallerPolicyPath = 'Software\Policies\Microsoft\Windows\Installer'
# SG2-39 / MSI-C1: any of these values, with any data, aborts the step.
$script:InstallerPolicyNames = @('AlwaysInstallElevated', 'EnableUserControl', 'DisableLUAInRepair', 'SecureRepairPolicy',
    'SecureRepairAllowlist', 'SecureRepairWhitelist', 'AllowLockdownBrowse', 'AllowLockdownMedia', 'AllowLockdownPatch',
    'DisableRollback', 'Logging')
$script:PerfyInstallFolder = 'C:\Program Files\Perfy'
$script:PerfyDataRoot = 'C:\ProgramData\Perfy'
$script:PerfyRunValue = '"C:\Program Files\Perfy\perfy-agent.exe" --supervise'
# The arguments of the window's agent starts (Start Perfy agent, and the start when a window opens, DEC-180): the Run
# value's and --replace (item 207); `crates/perfy/src/ui/local.rs` AGENT_START_ARGS, checked against this line by a test.
$script:PerfyAgentStartArguments = '--supervise --replace'
$script:PerfyEventSourceKey = 'SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy'
$script:PerfyRunKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Run'
$script:PerfyKey = 'SOFTWARE\Perfy'
# 484 (R475-F4): the broker's safety marks, which a real uninstall keeps in HKLM\SOFTWARE\Perfy (perfy-broker
# setup::plan::SAFETY_MARKS, tied by its test the_safety_marks_are_kept_by_the_admin_checks).
$script:PerfySafetyMarks = @('RmsdkDisabled', 'PawnioDisabled')
# The design strings (setup/plan.rs SERVICE_SDDL and key_sddl, perfy_model::datatree); MsiStep.Tests.ps1 pins
# them to the same literals as the Rust tests (BC-72).
$script:PerfyServiceDacl = 'D:(A;;CCLCSWRPWPDTLOCRRC;;;S-1-5-18)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;S-1-5-32-544)(A;;CCLCLORC;;;S-1-5-4)(A;;CCLCLORC;;;S-1-5-6)'
$script:PerfyKeyDacl = 'D:P(A;CI;KA;;;S-1-5-18)(A;CI;KA;;;S-1-5-32-544)(A;CI;KR;;;S-1-5-32-545)(A;CI;KR;;;S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743)'
$script:MsiexecTimeoutSeconds = 1800
# M4b.9: the Broker feature. The one SDK folder the custom action accepts (setup/plan.rs RMSDK_DIR, the SdkDir pin of
# rm-probe.ps1; MsiStep.Tests.ps1 pins the three equal), the broker's event source, pipe and expected mitigations.
$script:PerfyRmsdkDir = 'C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin'
# M9.14 (DEC-105 Q1): the one PawnIO folder PAWNIO_DIR may name (setup/plan.rs PAWNIO_DIR) and the pinned PawnIO
# module files the Broker feature installs into <install folder>\pawnio (xtask/src/pawnio.rs FILES, upper-case);
# MsiUpgrade.Tests.ps1 pins both to the Rust literals (BC-72).
$script:PerfyPawnioDir = 'C:\Program Files\PawnIO'
$script:PerfyPawnioSubfolder = 'pawnio'
$script:PerfyPawnioModules = [ordered]@{
    'LpcIO.bin'       = 'B3896A1CAB0D808FCA31FE2EBCAE045D59DAC690DA87B17C858BB8DA357EB45E'
    'AMDFamily17.bin' = 'DAE74615761B78BDF064DFB3E136252DDCC6FC727D88F14738D0E5800D427A91'
    'SmbusPIIX4.bin'  = '91F9B4B1C39E3D399CE48477A89D8F6BD3E58A2241064A4DAEC3A1513DFF56E5'
    'COPYING'         = '1E7E6BAE5A5BDE32F1AE5A7C37A082D1AB03CF89354F7F936AC40BE9E39A6531'
}
$script:PerfyBrokerEventSourceKey = 'SYSTEM\CurrentControlSet\Services\EventLog\Application\PerfyBroker'
$script:PerfyBrokerPipe = 'Perfy.Broker.v1'
$script:PerfyRmsdkDriverService = 'AMDRyzenMasterDriverV32'
# Get-ProcessMitigation names (Group.Setting) that must read ON: the broker's own set (perfy_win::process
# BROKER_MITIGATIONS; RedirectionTrust is not reported by the cmdlet) and the rmsdk helper's creation set
# (security-architecture.md section 5); and those that must never be ON for the helper (the AMD DLLs lack CFG and CET).
$script:BrokerMitigationsOn = @('BinarySignature.MicrosoftSignedOnly', 'DynamicCode.BlockDynamicCode', 'ExtensionPoint.DisableExtensionPoints',
    'ImageLoad.BlockRemoteImageLoads', 'ImageLoad.BlockLowLabelImageLoads', 'ImageLoad.PreferSystem32', 'StrictHandle.Enable',
    'FontDisable.DisableNonSystemFonts')
$script:HelperMitigationsOn = @('ExtensionPoint.DisableExtensionPoints', 'ImageLoad.BlockRemoteImageLoads', 'ImageLoad.BlockLowLabelImageLoads',
    'ImageLoad.PreferSystem32', 'StrictHandle.Enable', 'FontDisable.DisableNonSystemFonts', 'ChildProcess.DisallowChildProcessCreation',
    'ASLR.BottomUp', 'ASLR.HighEntropy', 'UserShadowStack.UserShadowStack')
$script:HelperMitigationsNever = @('CFG.StrictControlFlowGuard', 'UserShadowStack.UserShadowStackStrictMode', 'UserShadowStack.BlockNonCetBinaries',
    'BinarySignature.MicrosoftSignedOnly', 'SystemCall.DisableWin32kSystemCalls')
# M9.18: the PawnIO helper (Launch::pawnio) adds these to the helper set and never has the strict settings.
$script:PawnioHelperMitigationsExtra = @('DynamicCode.BlockDynamicCode', 'SystemCall.DisableWin32kSystemCalls')
$script:PawnioHelperMitigationsNever = @('CFG.StrictControlFlowGuard', 'UserShadowStack.UserShadowStackStrictMode', 'UserShadowStack.BlockNonCetBinaries',
    'BinarySignature.MicrosoftSignedOnly')
# SG6D-F05 (SG6-05): the collector applies the broker's set (perfy_win::process COLLECTOR_MITIGATIONS equals
# BROKER_MITIGATIONS; security-architecture.md section 5). The agent (supervisor and worker, AGENT_MITIGATIONS) has
# the same set; it and the window also read ON what their images ask (CFG, NX, high-entropy ASLR, CET shadow stacks in
# compatibility mode), as measured on 0.1.361 on 2026-10-16 (scripts/dev/process-mitigations.ps1). The
# agent and the window have windows: never the Win32k disable.
$script:CollectorMitigationsOn = $script:BrokerMitigationsOn
$script:ImageMitigationsOn = @('CFG.Enable', 'DEP.Enable', 'ASLR.HighEntropy', 'UserShadowStack.UserShadowStack')
$script:AgentMitigationsOn = $script:BrokerMitigationsOn + $script:ImageMitigationsOn
$script:WindowMitigationsNever = @('SystemCall.DisableWin32kSystemCalls')

function Test-PerfyReaderSidShape {
    <#
    .SYNOPSIS
    Returns $true for S-1-5-21-<a>-<b>-<c>-<rid> or S-1-12-1-<a>-<b>-<c>-<d> (Microsoft Entra ID, item 211) with four
    canonical 32-bit decimal parts (no leading zero), the shape the custom action accepts (setup/jobs.rs
    valid_reader_shape), so a bad SID fails before msiexec. Both prefixes have 9 characters.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Sid)
    if ([string]::IsNullOrEmpty($Sid) -or -not (Test-PerfySid -Sid $Sid)) { return $false }
    foreach ($part in $Sid.Substring(9).Split('-')) {
        if ($part.Length -gt 10 -or ($part.Length -gt 1 -and $part.StartsWith('0'))) { return $false }
        if ([decimal]::Parse($part, [System.Globalization.CultureInfo]::InvariantCulture) -gt [decimal][uint32]::MaxValue) { return $false }
    }
    return $true
}

function Get-PerfyInstallerPolicyLocation {
    <#
    .SYNOPSIS
    The registry locations of the Windows Installer policy that SG2-39 re-reads: HKLM, the elevated session's
    HKCU (under Administrator protection the system-managed admin account's hive, TM-06) and the reader's own
    hive HKU\<ReaderSid>. Each entry: name, root (a RegistryKey) and path.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][string]$ReaderSid)
    if (-not (Test-PerfySid -Sid $ReaderSid)) { throw 'ReaderSid is not a local or domain account SID' }
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $cu = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Registry64)
    $users = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::Users, [Microsoft.Win32.RegistryView]::Registry64)
    return @(
        [pscustomobject]@{ name = 'HKLM'; root = $lm; path = $script:InstallerPolicyPath; needsHive = $false },
        [pscustomobject]@{ name = 'HKCU'; root = $cu; path = $script:InstallerPolicyPath; needsHive = $false },
        [pscustomobject]@{ name = ('HKU\' + $ReaderSid); root = $users; path = ($ReaderSid + '\' + $script:InstallerPolicyPath); needsHive = $true }
    )
}

function Get-PerfyInstallerPolicy {
    <#
    .SYNOPSIS
    Reads the SG2-39 values at each location. Returns {found, notes}: found lists '<location>\<value>' for every
    listed value present (any type, any data); notes record a reader hive that is not loaded. A location that
    cannot be read is reported as found ('<location>: unreadable'), so it aborts the step too.
    .DESCRIPTION
    -Location takes the output of Get-PerfyInstallerPolicyLocation; the tests pass HKCU scratch keys instead.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][object[]]$Location)
    $found = New-Object System.Collections.ArrayList
    $notes = New-Object System.Collections.ArrayList
    foreach ($l in $Location) {
        try {
            if ($l.needsHive) {
                $hiveName = $l.path.Split('\')[0]
                $hive = $l.root.OpenSubKey($hiveName)
                if ($null -eq $hive) { $null = $notes.Add($l.name + ': hive not loaded'); continue }
                $hive.Dispose()
            }
            $key = $l.root.OpenSubKey($l.path)
            if ($null -eq $key) { continue }
            try {
                foreach ($value in $key.GetValueNames()) {
                    foreach ($name in $script:InstallerPolicyNames) {
                        if ($value -eq $name) { $null = $found.Add($l.name + '\' + $name) }
                    }
                }
            }
            finally { $key.Dispose() }
        }
        catch { $null = $found.Add($l.name + ': unreadable: ' + $_.Exception.Message) }
    }
    return [pscustomobject]@{ found = [string[]]@($found); notes = [string[]]@($notes) }
}

function Get-PerfyMsiexecArgument {
    <#
    .SYNOPSIS
    The msiexec arguments of a staged run (SG2-40, architecture.md 7.7). Install: /i <package> /qn /norestart
    /l*vx <log> READER_SID=<sid> ADDLOCAL=Core[,<features>] (Core named explicitly, so an ADDLOCAL list never
    leaves it out), and with Broker RMSDK_DIR=<dir> (the one folder the custom action accepts, SG3b-10) when
    -RmsdkDir is given, PAWNIO_DIR=<dir> (the pinned PawnIO folder only, M9.14) when -PawnioDir is given, and at
    least one of them (item 211: PawnIO alone, without the AMD SDK). Uninstall: /x <ProductCode> /qn /norestart
    /l*vx <log> [PERFY_PURGE=1].
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][ValidateSet('Install', 'Uninstall')][string]$Operation,
        [Parameter(Mandatory)][string]$Log,
        [string]$Package = '',
        [string]$ReaderSid = '',
        [string[]]$Features = @(),
        [string]$RmsdkDir = '',
        [string]$PawnioDir = '',
        [string]$ProductCode = '',
        [switch]$Purge
    )
    if ($Log -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9 ._\\-]+\.log\z') { throw 'the log path is not a plain local .log path' }
    if ($Operation -ceq 'Install') {
        if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'READER_SID is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
        if ($Package -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9 ._\\-]+\.msi\z') { throw 'the package path is not a plain local .msi path' }
        foreach ($f in $Features) {
            if (@('FrameTiming', 'Broker') -cnotcontains $f) { throw ('unknown feature ' + $f) }
        }
        $list = (@('Core') + @($Features | Select-Object -Unique)) -join ','
        $arguments = @('/i', $Package, '/qn', '/norestart', '/l*vx', $Log, ('READER_SID=' + $ReaderSid), ('ADDLOCAL=' + $list))
        if ($Features -ccontains 'Broker') {
            if (($RmsdkDir -eq '') -and ($PawnioDir -eq '')) { throw ('the Broker feature needs RMSDK_DIR=' + $script:PerfyRmsdkDir + ' or PAWNIO_DIR=' + $script:PerfyPawnioDir) }
            if (($RmsdkDir -ne '') -and ($RmsdkDir -cne $script:PerfyRmsdkDir)) { throw ('RMSDK_DIR may only be ' + $script:PerfyRmsdkDir + ', the folder the custom action accepts') }
            if ($RmsdkDir -ne '') { $arguments += ('RMSDK_DIR=' + $RmsdkDir) }
            if ($PawnioDir -ne '') {
                if ($PawnioDir -cne $script:PerfyPawnioDir) { throw ('PAWNIO_DIR may only be ' + $script:PerfyPawnioDir + ', the folder the custom action accepts') }
                $arguments += ('PAWNIO_DIR=' + $PawnioDir)
            }
        }
        elseif ($RmsdkDir -ne '' -or $PawnioDir -ne '') {
            throw 'RMSDK_DIR and PAWNIO_DIR are passed only with the Broker feature'
        }
        return [string[]]$arguments
    }
    if ($ProductCode -cnotmatch '\A\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}\z') { throw 'the ProductCode is not a braced upper-case GUID' }
    $arguments = @('/x', $ProductCode, '/qn', '/norestart', '/l*vx', $Log)
    if ($Purge) { $arguments += 'PERFY_PURGE=1' }
    return [string[]]$arguments
}

function ConvertTo-PerfyMsiexecArgumentLine {
    <#
    .SYNOPSIS
    The argument part of an msiexec command line in msiexec's documented syntax: a property assignment whose
    value holds a space is written NAME="value" (RMSDK_DIR under Program Files), another argument with a space is
    quoted whole. The checks of ConvertTo-PerfyCommandLine apply to every argument (no double quote, control
    character, empty argument or trailing backslash), so no value can end its quotes or add a property.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string[]]$Arguments)
    $parts = New-Object System.Collections.ArrayList
    foreach ($value in $Arguments) {
        $null = ConvertTo-PerfyCommandLine -Path $value
        if ($value -cmatch '\A([A-Z][A-Z0-9_]*)=(.*)\z' -and $Matches[2].Contains(' ')) {
            $null = $parts.Add($Matches[1] + '="' + $Matches[2] + '"')
        }
        elseif ($value.Contains(' ')) { $null = $parts.Add('"' + $value + '"') }
        else { $null = $parts.Add($value) }
    }
    return ($parts -join ' ')
}

function Get-PerfyMsiexecOutcome {
    <#
    .SYNOPSIS
    Maps an msiexec exit code: 0 success, 3010 success with a reboot required; every other code is a failure.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][int]$ExitCode)
    $meaning = @{ 0 = 'success'; 3010 = 'success, reboot required'; 1602 = 'cancelled'; 1603 = 'fatal error'; 1605 = 'product not installed'; 1618 = 'another installation is in progress'; 1619 = 'package could not be opened'; 1625 = 'refused by policy'; 1638 = 'another version is installed' }
    $text = if ($meaning.ContainsKey($ExitCode)) { $meaning[$ExitCode] } else { 'failure' }
    return [pscustomobject]@{ ok = (($ExitCode -eq 0) -or ($ExitCode -eq 3010)); reboot = ($ExitCode -eq 3010); exitCode = $ExitCode; meaning = $text }
}

function ConvertTo-PerfyPackedGuid {
    <#
    .SYNOPSIS
    The packed form Windows Installer uses in registry key names: the first three groups reversed, then each
    byte of the last two groups with its two hex digits swapped.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Guid)
    if ($Guid -cnotmatch '\A\{([0-9A-F]{8})-([0-9A-F]{4})-([0-9A-F]{4})-([0-9A-F]{4})-([0-9A-F]{12})\}\z') { throw 'not a braced upper-case GUID' }
    $reverse = { param($s) $c = $s.ToCharArray(); [Array]::Reverse($c); -join $c }
    $swap = { param($s) $out = ''; for ($i = 0; $i -lt $s.Length; $i += 2) { $out += $s[$i + 1] + [string]$s[$i] }; $out }
    return (& $reverse $Matches[1]) + (& $reverse $Matches[2]) + (& $reverse $Matches[3]) + (& $swap ($Matches[4] + $Matches[5]))
}

function ConvertFrom-PerfyPackedGuid {
    <#
    .SYNOPSIS
    The braced GUID of a packed GUID (the inverse of ConvertTo-PerfyPackedGuid).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Packed)
    if ($Packed -cnotmatch '\A[0-9A-F]{32}\z') { throw 'not a packed GUID' }
    $reverse = { param($s) $c = $s.ToCharArray(); [Array]::Reverse($c); -join $c }
    $swap = { param($s) $out = ''; for ($i = 0; $i -lt $s.Length; $i += 2) { $out += $s[$i + 1] + [string]$s[$i] }; $out }
    $tail = & $swap $Packed.Substring(16)
    return '{' + (& $reverse $Packed.Substring(0, 8)) + '-' + (& $reverse $Packed.Substring(8, 4)) + '-' + (& $reverse $Packed.Substring(12, 4)) + '-' + $tail.Substring(0, 4) + '-' + $tail.Substring(4) + '}'
}

function Get-PerfyRelatedProduct {
    <#
    .SYNOPSIS
    The ProductCodes registered for Perfy's UpgradeCode, from the two per-machine UpgradeCodes keys (HKLM,
    admin-only). -Root and -Path are the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Microsoft.Win32.RegistryKey]$Root = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64),
        [string[]]$Path = @('SOFTWARE\Classes\Installer\UpgradeCodes', 'SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UpgradeCodes'),
        [string]$UpgradeCode = $script:PerfyUpgradeCode
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Path', 'UpgradeCode'
    $packed = ConvertTo-PerfyPackedGuid -Guid $UpgradeCode
    $codes = New-Object System.Collections.ArrayList
    foreach ($p in $Path) {
        $key = $Root.OpenSubKey($p + '\' + $packed)
        if ($null -eq $key) { continue }
        try {
            foreach ($name in $key.GetValueNames()) {
                if ($name -cmatch '\A[0-9A-F]{32}\z') {
                    $code = ConvertFrom-PerfyPackedGuid -Packed $name
                    if ($codes -cnotcontains $code) { $null = $codes.Add($code) }
                }
            }
        }
        finally { $key.Dispose() }
    }
    return [string[]]@($codes)
}

function Get-PerfyInstalledFeature {
    <#
    .SYNOPSIS
    The features of the installed Perfy products that are installed locally (MsiQueryFeatureState through the
    Windows Installer automation object, read-only; INSTALLSTATE_LOCAL = 3). Unknown products and features
    report nothing. -Products is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct))
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $local = New-Object System.Collections.ArrayList
    foreach ($code in @($Products)) {
        foreach ($feature in 'Core', 'FrameTiming', 'Broker') {
            if (($installer.FeatureState($code, $feature) -eq 3) -and ($local -cnotcontains $feature)) { $null = $local.Add($feature) }
        }
    }
    return [string[]]@($local)
}

function Get-PerfyFeatureDropProblem {
    <#
    .SYNOPSIS
    SG3B-F15: with an explicit ADDLOCAL, MigrateFeatureStates does not carry the installed features over, so an
    upgrade that does not name Broker removes an installed broker and leaves RmsdkDir behind (no Perfy action runs
    on that removal). Returns '' or the refusal; -DropBroker is the explicit choice to remove it.
    R4-F03: an install or major upgrade whose ADDLOCAL omits an installed FrameTiming ran neither FrameTimingOn
    nor FrameTimingOff in a package built before SG4-F08 was fixed, so NT SERVICE\Perfy would stay in Performance
    Log Users without the feature. Dropping an installed FrameTiming is accepted only when the staged package runs
    FrameTimingOff for a new product without FrameTiming (-PackageRemovesFrameTiming, from
    Test-PerfyPackageRemovesFrameTiming); otherwise it is refused with no override (-RemoveFrameTiming included).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [AllowEmptyCollection()][string[]]$Installed = @(),
        [AllowEmptyCollection()][string[]]$Features = @(),
        [switch]$DropBroker,
        [switch]$PackageRemovesFrameTiming
    )
    if (($Installed -ccontains 'Broker') -and ($Features -cnotcontains 'Broker') -and -not $DropBroker) {
        return 'the installed Broker feature would be removed: ADDLOCAL=' + ((@('Core') + $Features) -join ',') + ' does not name it (an explicit ADDLOCAL does not carry installed features over, and RmsdkDir would stay behind). Use msi-upgrade to keep the broker, or -DropBroker to remove it on purpose'
    }
    if (($Installed -ccontains 'FrameTiming') -and ($Features -cnotcontains 'FrameTiming') -and -not $PackageRemovesFrameTiming) {
        return 'the installed FrameTiming feature would be removed: ADDLOCAL=' + ((@('Core') + $Features) -join ',') + ' does not name it, and this package runs neither FrameTimingOn nor FrameTimingOff for a new product without FrameTiming, so NT SERVICE\Perfy would stay in S-1-5-32-559 (built before the SG4-F08 fix). -RemoveFrameTiming needs a package with the fix'
    }
    return ''
}

# SG4-F08: the InstallExecuteSequence condition of PerfyFrameTimingOff (and its rollback twin) in a package that
# removes the service SID from 559 for a new product without FrameTiming (perfy-msi-lint condition_of).
$script:PerfyFrameTimingOffCondition = '(NOT Installed AND NOT (&FrameTiming=3)) OR ((&FrameTiming=2) AND (!FrameTiming=3) AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL")'

function Test-PerfyPackageRemovesFrameTiming {
    <#
    .SYNOPSIS
    SG4-F08: whether the package runs PerfyFrameTimingOff and PerfyFrameTimingOffRollback for a new product without
    FrameTiming: both InstallExecuteSequence conditions are exactly $script:PerfyFrameTimingOffCondition. Read-only
    (msiOpenDatabaseModeReadOnly); a package without the table or the rows gives $false.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][string]$Package)
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $null
    try {
        $db = $installer.OpenDatabase($Package, 0)
        foreach ($action in 'PerfyFrameTimingOff', 'PerfyFrameTimingOffRollback') {
            $view = $null
            try { $view = $db.OpenView("SELECT ``Condition`` FROM ``InstallExecuteSequence`` WHERE ``Action`` = '" + $action + "'") }
            catch { return $false }
            try {
                $null = $view.Execute()
                $record = $view.Fetch()
                if (($null -eq $record) -or ($record.StringData(1) -cne $script:PerfyFrameTimingOffCondition)) { return $false }
                $null = $view.Close()
            }
            finally { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
        }
        return $true
    }
    finally {
        if ($null -ne $db) { $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) }
        $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer)
    }
}

function Get-PerfyFeatureReadProblem {
    <#
    .SYNOPSIS
    SG4-F10, R4-F04: '' or the refusal when a Perfy product is installed but its features cannot be read (Core is
    not reported, for example on a damaged registration). Resolve-PerfyFrameTimingFeature would take the empty list
    for a machine without Perfy and add FrameTiming, reversing an administrator's opt-out, and
    Get-PerfyFeatureDropProblem could not see an installed FrameTiming or Broker. Only -AddFrameTiming in a step
    that names Broker (-BrokerNamed: the upgrade steps, whose ADDLOCAL always holds Broker) names a change that
    needs no read; -RemoveFrameTiming is refused too, as it could drop an installed FrameTiming unseen (R4-F03).
    The install step names no Broker, so over an unreadable state it is refused whatever the switches: its
    ADDLOCAL would drop an installed Broker that the drop check cannot see (R6-F01, SG3B-F15). The one rule of the
    install and upgrade steps (BC-146).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [AllowEmptyCollection()][string[]]$Products = @(),
        [AllowEmptyCollection()][string[]]$Installed = @(),
        [switch]$AddFrameTiming,
        [switch]$BrokerNamed
    )
    if ((@($Products).Count -gt 0) -and ($Installed -cnotcontains 'Core')) {
        $unread = 'the installed features of ' + (@($Products) -join ', ') + ' could not be read (Core is not reported): '
        if (-not $BrokerNamed) {
            return $unread + 'the install step names no Broker and could drop an installed one unseen (SG3B-F15), so it stops whatever the switches; use msi-upgrade, which keeps the broker (with -AddFrameTiming)'
        }
        if (-not $AddFrameTiming) { return $unread + 'only -AddFrameTiming names a FrameTiming change that needs no read' }
    }
    return ''
}

function Get-PerfyMsiProperty {
    <#
    .SYNOPSIS
    Reads Property-table values of a package through the Windows Installer automation object, read-only
    (msiOpenDatabaseModeReadOnly); nothing is installed. Returns an ordered dictionary of the names asked.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][string]$Package,
        [Parameter(Mandatory)][string[]]$Name
    )
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($Package, 0)
    $out = [ordered]@{}
    foreach ($n in $Name) {
        if ($n -cnotmatch '\A[A-Za-z_][A-Za-z0-9_.]*\z') { throw ('not a property name: ' + $n) }
        $view = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = '" + $n + "'")
        $null = $view.Execute()
        $record = $view.Fetch()
        $out[$n] = if ($null -ne $record) { $record.StringData(1) } else { $null }
        $null = $view.Close()
    }
    return $out
}

function Get-PerfyInstallerPlatform {
    <#
    .SYNOPSIS
    The System32 msi.dll file version and the OS build and UBR, in the invariant culture (SG2-39).
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param()
    $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo((Join-Path ([System.Environment]::SystemDirectory) 'msi.dll'))
    $nt = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64).OpenSubKey('SOFTWARE\Microsoft\Windows NT\CurrentVersion')
    $inv = [System.Globalization.CultureInfo]::InvariantCulture
    return [ordered]@{
        msiDll       = [string]::Format($inv, '{0}.{1}.{2}.{3}', $info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart)
        currentBuild = [string]$nt.GetValue('CurrentBuild')
        ubr          = [string]::Format($inv, '{0}', $nt.GetValue('UBR'))
    }
}

function Read-PerfyLintRecord {
    <#
    .SYNOPSIS
    Reads the lint record of `cargo xtask msi` (a flat JSON object of strings) into an ordered dictionary.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Path)
    $object = [System.IO.File]::ReadAllText($Path) | ConvertFrom-Json
    $out = [ordered]@{}
    foreach ($p in $object.PSObject.Properties) { $out[$p.Name] = [string]$p.Value }
    return $out
}

function Get-PerfyStagedPackage {
    <#
    .SYNOPSIS
    The staged package and its lint record: exactly one payload/*.msi and payload/<package>.lint.json, the
    record for that file (same SHA-256), linted (lint ok) from a clean tree. Returns {package, record, sha256}.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][string]$Bundle)
    $payload = Join-Path $Bundle 'payload'
    $msis = @(Get-ChildItem -LiteralPath $payload -Filter '*.msi' -File -Force -ErrorAction Stop)
    if ($msis.Count -ne 1) { throw ('the bundle must carry exactly one payload .msi, found ' + $msis.Count) }
    $package = $msis[0].FullName
    if ($msis[0].Name -cnotmatch '\Aperfy-[0-9]+\.[0-9]+\.[0-9]+-x64\.msi\z') { throw 'the payload package name is not perfy-<version>-x64.msi' }
    $recordPath = $package + '.lint.json'
    if (-not (Test-Path -LiteralPath $recordPath -PathType Leaf)) { throw 'the bundle carries no lint record for the package' }
    $record = Read-PerfyLintRecord -Path $recordPath
    $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $package -ErrorAction Stop).Hash
    foreach ($check in @(
            @('sha256', $sha), @('lint', 'ok'), @('tree', 'clean'), @('package', $msis[0].Name))) {
        if (-not $record.Contains($check[0]) -or ($record[$check[0]] -ne $check[1])) {
            throw ('the lint record does not match the package (' + $check[0] + ')')
        }
    }
    return [pscustomobject]@{ package = $package; record = $record; sha256 = $sha }
}

function Get-PerfyExpectedFile {
    <#
    .SYNOPSIS
    The files the install folder must hold, with their SHA-256 from the lint record: perfy-collector.exe,
    perfy-agent.exe, perfy.exe and THIRD-PARTY-NOTICES.txt (Core; the notices since item 713), the bundled
    PresentMon-2.6.0-x64.exe and PresentMon-LICENSE.txt only with the FrameTiming feature (M8), perfy-broker.exe
    and pawnio\<module> (the pinned PawnIO modules and COPYING, M9.14) only with the Broker feature.
    perfy_setup.dll is never installed (it runs from the Binary table). A record whose module hash differs from the
    pin is refused, whatever the lint said.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Record,
        [string[]]$Features = @()
    )
    $names = @('perfy-collector.exe', 'perfy-agent.exe', 'perfy.exe', 'THIRD-PARTY-NOTICES.txt')
    if ($Features -ccontains 'FrameTiming') { $names += @('PresentMon-2.6.0-x64.exe', 'PresentMon-LICENSE.txt') }
    if ($Features -ccontains 'Broker') { $names += 'perfy-broker.exe' }
    $out = [ordered]@{}
    foreach ($n in $names) {
        $key = 'payload ' + $n
        if (-not $Record.Contains($key)) { throw ('the lint record has no hash for ' + $n) }
        $out[$n] = $Record[$key]
    }
    if ($Features -ccontains 'Broker') {
        foreach ($n in $script:PerfyPawnioModules.Keys) {
            $key = 'payload ' + $n
            if (-not $Record.Contains($key)) { throw ('the lint record has no hash for ' + $n) }
            if ([string]$Record[$key] -cne $script:PerfyPawnioModules[$n]) { throw ('the lint record hash of ' + $n + ' is not the pinned PawnIO module') }
            $out[$script:PerfyPawnioSubfolder + '\' + $n] = $Record[$key]
        }
    }
    return $out
}

function Get-PerfyFileProblem {
    <#
    .SYNOPSIS
    Problems of a folder against the expected files: exactly these names (no other file or folder, no reparse
    point) and each with the expected SHA-256. An expected name '<sub>\<file>' makes <sub> an expected folder,
    checked the same way (one level: the pawnio folder of the Broker feature). With -HelperImageHash (the audited
    perfy-broker.exe, Broker feature), a top-level 'helpers' folder is the broker's own (item 217, BC-2942) and is
    checked by Get-PerfyHelperCopyProblem instead of being reported.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$Folder,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Expected,
        [AllowEmptyString()][string]$HelperImageHash = ''
    )
    $out = New-Object System.Collections.ArrayList
    if (-not (Test-Path -LiteralPath $Folder -PathType Container)) { return [string[]]@('the folder ' + $Folder + ' does not exist') }
    $subfolders = @{}
    foreach ($n in $Expected.Keys) {
        $i = ([string]$n).IndexOf('\')
        if ($i -gt 0) { $subfolders[([string]$n).Substring(0, $i)] = $true }
    }
    $seen = @{}
    $queue = New-Object System.Collections.ArrayList
    $null = $queue.Add([pscustomobject]@{ path = $Folder; prefix = '' })
    for ($q = 0; $q -lt $queue.Count; $q++) {
        $prefix = $queue[$q].prefix
        foreach ($item in (Get-ChildItem -LiteralPath $queue[$q].path -Force -ErrorAction Stop)) {
            $name = $prefix + $item.Name
            if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { $null = $out.Add('reparse point ' + $name); continue }
            if ($item.PSIsContainer -and ($prefix -eq '') -and $subfolders.ContainsKey($item.Name)) {
                $null = $queue.Add([pscustomobject]@{ path = $item.FullName; prefix = ($item.Name + '\') })
                continue
            }
            if ($item.PSIsContainer -and ($prefix -eq '') -and ($HelperImageHash -ne '') -and ($item.Name -ceq $script:PerfyHelperFolder)) {
                foreach ($p in @(Get-PerfyHelperCopyProblem -Folder $item.FullName -Hash $HelperImageHash)) { $null = $out.Add($p) }
                continue
            }
            if ($item.PSIsContainer -or -not $Expected.Contains($name)) { $null = $out.Add('unexpected ' + $name); continue }
            $seen[$name] = $true
            $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName -ErrorAction Stop).Hash
            if ($hash -ne $Expected[$name]) { $null = $out.Add($name + ' has SHA-256 ' + $hash + ', the audited build ' + $Expected[$name]) }
        }
    }
    foreach ($n in $Expected.Keys) {
        if (-not $seen.ContainsKey($n)) { $null = $out.Add('missing ' + $n) }
    }
    return [string[]]@($out)
}

function Get-PerfyHelperCopyProblem {
    <#
    .SYNOPSIS
    BC-2942: problems of the broker's helpers folder (item 217, DEC-197), reported as 'helpers\<name>'. The broker
    creates and empties it, so it may be empty (the helpers then run from perfy-broker.exe); every entry must be a
    file, not a reparse point, named perfy-broker-<16 hex digits>.exe, whose SHA-256 is the audited perfy-broker.exe
    (-Hash): a copy is byte for byte the image.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$Folder,
        [Parameter(Mandatory)][ValidatePattern('\A[0-9A-Fa-f]{64}\z')][string]$Hash
    )
    $out = New-Object System.Collections.ArrayList
    foreach ($item in (Get-ChildItem -LiteralPath $Folder -Force -ErrorAction Stop)) {
        $name = $script:PerfyHelperFolder + '\' + $item.Name
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { $null = $out.Add('reparse point ' + $name); continue }
        if ($item.PSIsContainer -or ($item.Name -cnotmatch $script:PerfyHelperCopyPattern)) { $null = $out.Add('unexpected ' + $name); continue }
        $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName -ErrorAction Stop).Hash
        if ($h -ne $Hash) { $null = $out.Add($name + ' has SHA-256 ' + $h + ', the audited perfy-broker.exe ' + $Hash) }
    }
    return [string[]]@($out)
}

function Get-PerfyInstallFolderProblem {
    <#
    .SYNOPSIS
    The 'files' step of a staged install or upgrade: Get-PerfyFileProblem on the install folder against
    Get-PerfyExpectedFile, with the broker's helpers folder checked against the audited perfy-broker.exe when the
    Broker feature is installed (BC-2942). -Folder is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Record,
        [string[]]$Features = @(),
        [string]$Folder = $script:PerfyInstallFolder
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Folder'
    $expected = Get-PerfyExpectedFile -Record $Record -Features $Features
    $helper = if ($expected.Contains('perfy-broker.exe')) { [string]$expected['perfy-broker.exe'] } else { '' }
    return [string[]]@(Get-PerfyFileProblem -Folder $Folder -Expected $expected -HelperImageHash $helper)
}

function ConvertTo-PerfyCanonicalDacl {
    <#
    .SYNOPSIS
    The DACL part of an SDDL text in .NET's canonical form (aliases for well-known SIDs, so 'SY' and 'S-1-5-18'
    compare equal), for comparing a read descriptor with a design string. Of the DACL control flags only P
    (protected) is kept: AI and AR record how inheritance was last propagated and grant nothing. An object with no
    DACL at all (a NULL DACL: everyone has full access) reads back as an empty access section; it is returned as
    'D:NO_ACCESS_CONTROL', which never equals a design DACL (BC-275: the bus mutexes other monitoring tools create
    have NULL DACLs, and the empty text made the staged PawnIO batch throw before it started). The explicit form
    'D:NO_ACCESS_CONTROL' (with any control flags) gives the same value, 'D:PNO_ACCESS_CONTROL' when protected
    (R16-F02: the flag pattern took 'NO' for flags).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Sddl)
    if ($Sddl.Trim() -eq '') { return 'D:NO_ACCESS_CONTROL' }
    $sd = New-Object System.Security.AccessControl.RawSecurityDescriptor($Sddl)
    if ($null -eq $sd.DiscretionaryAcl) {
        $protected = [System.Security.AccessControl.ControlFlags]::DiscretionaryAclProtected
        if (($sd.ControlFlags -band $protected) -eq $protected) { return 'D:PNO_ACCESS_CONTROL' }
        return 'D:NO_ACCESS_CONTROL'
    }
    $text = $sd.GetSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
    if ($text -eq '') { return 'D:NO_ACCESS_CONTROL' }
    if ($text -cmatch '\AD:([A-Z]*)(.*)\z') {
        $flags = if ($Matches[1].Contains('P')) { 'P' } else { '' }
        $text = 'D:' + $flags + $Matches[2]
    }
    return $text
}

function Get-PerfyDataTreeDacl {
    <#
    .SYNOPSIS
    The protected DACL of one data-tree entry (perfy_model::datatree, architecture.md section 4): full control
    for each admin SID (inherited by folders), then the service's ACE.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][ValidateSet('Root', 'Sub', 'Config')][string]$Entry,
        [string[]]$Admins = @('S-1-5-18', $script:AdministratorsSid),
        [string]$Service = $script:PerfyServiceSid
    )
    $flags = if ($Entry -ceq 'Config') { '' } else { 'OICI' }
    $ace = switch ($Entry) {
        'Root' { '(A;;0x001200A9;;;' + $Service + ')' }
        'Sub' { '(A;OICI;0x001301BF;;;' + $Service + ')' }
        'Config' { '(A;;0x00120089;;;' + $Service + ')' }
    }
    $text = 'D:P'
    foreach ($a in $Admins) { $text += '(A;' + $flags + ';FA;;;' + $a + ')' }
    return $text + $ace
}

function Get-PerfyDataTreeProblem {
    <#
    .SYNOPSIS
    Problems of the data tree (SG2-43, SG2-14): root, data, logs and config.toml exist, are no reparse points,
    are owned by one of -Owners (SYSTEM or Administrators) and carry exactly their DACL. -Owners, -Admins and
    -Service are the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [string]$Root = $script:PerfyDataRoot,
        [string[]]$Owners = @('S-1-5-18', $script:AdministratorsSid),
        [string[]]$Admins = @('S-1-5-18', $script:AdministratorsSid),
        [string]$Service = $script:PerfyServiceSid
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Owners', 'Admins', 'Service'
    $out = New-Object System.Collections.ArrayList
    foreach ($entry in @(@($Root, 'Root'), @((Join-Path $Root 'data'), 'Sub'), @((Join-Path $Root 'logs'), 'Sub'), @((Join-Path $Root 'config.toml'), 'Config'))) {
        $path = $entry[0]
        $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        if ($null -eq $item) { $null = $out.Add('missing ' + $path); continue }
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { $null = $out.Add('reparse point ' + $path); continue }
        if ($item.PSIsContainer -ne ($entry[1] -cne 'Config')) { $null = $out.Add('wrong kind of object ' + $path); continue }
        $acl = Get-Acl -LiteralPath $path -ErrorAction Stop
        $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        if ($Owners -notcontains $owner) { $null = $out.Add($path + ' is owned by ' + $owner) }
        $want = ConvertTo-PerfyCanonicalDacl -Sddl (Get-PerfyDataTreeDacl -Entry $entry[1] -Admins $Admins -Service $Service)
        $got = ConvertTo-PerfyCanonicalDacl -Sddl $acl.GetSecurityDescriptorSddlForm('Access')
        if ($got -cne $want) { $null = $out.Add($path + ' has ' + $got + ', not ' + $want) }
    }
    return [string[]]@($out)
}

function ConvertFrom-PerfyFailureActionList {
    <#
    .SYNOPSIS
    Decodes a service's FailureActions registry value (SERVICE_FAILURE_ACTIONS in its 32-bit registry layout:
    reset period, two unused offsets, the action count and offset, then type and delay per action).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][byte[]]$Bytes)
    if ($Bytes.Length -lt 20) { throw 'FailureActions is shorter than its header' }
    $count = [BitConverter]::ToUInt32($Bytes, 12)
    $offset = [BitConverter]::ToUInt32($Bytes, 16)
    if ($count -gt 16 -or ($offset -ne 0 -and $offset -ne 20) -or $Bytes.Length -lt (20 + 8 * $count)) { throw 'FailureActions is malformed' }
    $actions = for ($i = 0; $i -lt $count; $i++) {
        [pscustomobject]@{ type = [BitConverter]::ToUInt32($Bytes, 20 + 8 * $i); delayMs = [BitConverter]::ToUInt32($Bytes, 24 + 8 * $i) }
    }
    return [pscustomobject]@{ resetSeconds = [BitConverter]::ToUInt32($Bytes, 0); actions = @($actions) }
}

function Read-PerfyServiceRegistry {
    <#
    .SYNOPSIS
    The configuration values of a service from HKLM\SYSTEM\CurrentControlSet\Services\<name> (read-only), as
    an ordered dictionary; $null when the service does not exist.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Name)
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey('SYSTEM\CurrentControlSet\Services\' + $Name)
    if ($null -eq $key) { return $null }
    try {
        $out = [ordered]@{}
        foreach ($v in 'Type', 'Start', 'ErrorControl', 'ImagePath', 'ObjectName', 'ServiceSidType', 'RequiredPrivileges',
            'PreshutdownTimeout', 'FailureActions', 'FailureActionsOnNonCrashFailures', 'FailureCommand', 'RebootMessage', 'DelayedAutostart') {
            $out[$v] = $key.GetValue($v, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        }
        return $out
    }
    finally { $key.Dispose() }
}

function Get-PerfyServiceRegistryProblem {
    <#
    .SYNOPSIS
    Problems of a service's configuration values against the design (SG2-48 to SG2-50, SG3b-03, setup/plan.rs):
    own process, automatic start, normal error control, the quoted image path with --service, the account
    (NT SERVICE\Perfy for Perfy, LocalSystem for PerfyBroker), SID type unrestricted, SeChangeNotifyPrivilege
    only, preshutdown 10 s, RESTART after 5, 30 and 60 s with a one-day reset, failure actions on non-crash
    failures, no command, no reboot message, no delayed start.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][System.Collections.IDictionary]$Values,
        [ValidateSet('Perfy', 'PerfyBroker')][string]$Name = 'Perfy'
    )
    if ($null -eq $Values) { return [string[]]@('the service ' + $Name + ' does not exist') }
    $out = New-Object System.Collections.ArrayList
    $image = if ($Name -ceq 'Perfy') { 'perfy-collector.exe' } else { 'perfy-broker.exe' }
    $account = if ($Name -ceq 'Perfy') { 'NT SERVICE\Perfy' } else { 'LocalSystem' }
    $want = [ordered]@{
        Type                             = 16
        Start                            = 2
        ErrorControl                     = 1
        ImagePath                        = ('"C:\Program Files\Perfy\' + $image + '" --service')
        ObjectName                       = $account
        ServiceSidType                   = 1
        PreshutdownTimeout               = 10000
        FailureActionsOnNonCrashFailures = 1
    }
    foreach ($k in $want.Keys) {
        $got = $Values[$k]
        if ($null -eq $got -or ([string]$got -cne [string]$want[$k])) { $null = $out.Add($k + ' is ' + [string]$got + ', not ' + [string]$want[$k]) }
    }
    $privileges = @($Values['RequiredPrivileges'])
    if (($privileges.Count -ne 1) -or ($privileges[0] -cne 'SeChangeNotifyPrivilege')) { $null = $out.Add('RequiredPrivileges is ' + ($privileges -join ',')) }
    foreach ($k in 'FailureCommand', 'RebootMessage') {
        if (-not [string]::IsNullOrEmpty([string]$Values[$k])) { $null = $out.Add($k + ' is set') }
    }
    if (($null -ne $Values['DelayedAutostart']) -and ([int]$Values['DelayedAutostart'] -ne 0)) { $null = $out.Add('DelayedAutostart is set') }
    if ($null -eq $Values['FailureActions']) {
        $null = $out.Add('FailureActions is not set')
    }
    else {
        try {
            $fa = ConvertFrom-PerfyFailureActionList -Bytes ([byte[]]$Values['FailureActions'])
            $text = ($fa.actions | ForEach-Object { [string]$_.type + ':' + [string]$_.delayMs }) -join ','
            if ($fa.resetSeconds -ne 86400 -or $text -cne '1:5000,1:30000,1:60000') {
                $null = $out.Add('FailureActions are reset ' + $fa.resetSeconds + ' s, ' + $text)
            }
        }
        catch { $null = $out.Add('FailureActions: ' + $_.Exception.Message) }
    }
    return [string[]]@($out)
}

function Get-PerfyMachineState {
    <#
    .SYNOPSIS
    A snapshot of Perfy's objects on the machine, filtered to them (architecture.md 7.8, MSI-T pre/post state):
    the Perfy* services, the service SID's membership in 544, 558 and 559, HKLM\SOFTWARE\Perfy (ReaderSid, Setup
    subkey), the Run value, the event-source key, the install folder, the C:\ProgramData\Perfy* entries and the
    ProductCodes of Perfy's UpgradeCode; and for SG6-06 (SG6D-F06) the staging folders, the Exploit-protection
    entries of Perfy's images, the Perfy. pipes, the Perfy_PM ETW session, the Add/Remove Programs entries, the cached
    packages of the products, and which of -KnownPackage (the cached packages of a state read before) are still on disk.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([AllowEmptyCollection()][string[]]$KnownPackage = @())
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $state = [ordered]@{}
    $state.services = [string[]]@(Get-Service -Name 'Perfy*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name } | Sort-Object)
    $groups = [ordered]@{}
    foreach ($g in $script:AdministratorsSid, $script:PerformanceMonitorUsersSid, $script:PerformanceLogUsersSid) {
        $m = Test-PerfyGroupMember -GroupSid $g -MemberSid $script:PerfyServiceSid
        $groups[$g] = [ordered]@{ member = $m.member; detail = $m.detail }
    }
    $state.memberships = $groups
    $key = $lm.OpenSubKey($script:PerfyKey)
    if ($null -eq $key) {
        $state.perfyKey = $null
    }
    else {
        try {
            $state.perfyKey = [ordered]@{
                values  = [string[]]@($key.GetValueNames() | Sort-Object)
                subkeys = [string[]]@($key.GetSubKeyNames() | Sort-Object)
                reader  = [string]$key.GetValue('ReaderSid', '')
                rmsdkDir = [string]$key.GetValue('RmsdkDir', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
                pawnioDir = [string]$key.GetValue('PawnioDir', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
                # From the opened handle: same key, same 64-bit view (a provider path can resolve elsewhere).
                dacl    = ConvertTo-PerfyCanonicalDacl -Sddl $key.GetAccessControl([System.Security.AccessControl.AccessControlSections]::Access).GetSecurityDescriptorSddlForm('Access')
            }
        }
        finally { $key.Dispose() }
    }
    $run = $lm.OpenSubKey($script:PerfyRunKey)
    $state.runValue = if ($null -ne $run) { $run.GetValue('Perfy', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) } else { $null }
    $source = $lm.OpenSubKey($script:PerfyEventSourceKey)
    $state.eventSource = if ($null -ne $source) { [ordered]@{ messageFile = [string]$source.GetValue('EventMessageFile', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); types = $source.GetValue('TypesSupported') } } else { $null }
    $brokerSource = $lm.OpenSubKey($script:PerfyBrokerEventSourceKey)
    $state.brokerEventSource = if ($null -ne $brokerSource) { [ordered]@{ messageFile = [string]$brokerSource.GetValue('EventMessageFile', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); types = $brokerSource.GetValue('TypesSupported') } } else { $null }
    # R474-F8 (BC-2711): a listing that fails for another reason than a missing folder is recorded in readErrors, which
    # the state checks fail on, instead of reading as an empty folder.
    $readErrors = New-Object System.Collections.ArrayList
    # The names in Perfy's own data folder (MSI-T4: an upgrade keeps them); names only, filtered to that folder.
    $listing = Get-PerfyStateListing -Path (Join-Path $script:PerfyDataRoot 'data')
    $state.dataFiles = $listing.names
    if ($listing.error -ne '') { $null = $readErrors.Add($listing.error) }
    $listing = Get-PerfyStateListing -Path $script:PerfyInstallFolder
    $state.installFolder = $listing.names
    if ($listing.error -ne '') { $null = $readErrors.Add($listing.error) }
    $state.installFolderExists = Test-Path -LiteralPath $script:PerfyInstallFolder
    $listing = Get-PerfyStateListing -Path (Get-PerfyKnownFolder -Name ProgramData) -Like 'Perfy*'
    $state.dataEntries = [string[]]@($listing.names | Where-Object { $_ -cnotmatch $script:StagingPattern })
    if ($listing.error -ne '') { $null = $readErrors.Add($listing.error) }
    $state.products = [string[]]@(Get-PerfyRelatedProduct)
    # SG6D-F06 (SG6-06): the other objects an uninstall must leave behind none of, each read filtered to Perfy's names.
    # R474-F2: the staging folders by the cleanup's rule; the others (foreign) are recorded, never judged.
    try {
        $staging = Get-PerfyStagingFolderState
        $state.stagingFolders = $staging.folders
        $state.stagingCreated = $staging.created
        $state.foreignStagingFolders = $staging.foreign
    }
    catch {
        $null = $readErrors.Add('the staging folders: ' + $_.Exception.Message)
        $state.stagingFolders = [string[]]@()
        $state.stagingCreated = [ordered]@{}
        $state.foreignStagingFolders = [string[]]@()
    }
    $state.exploitProtection = [string[]]@(Get-PerfyExploitProtectionEntry)
    $state.pipes = [string[]]@(Get-PerfyPipeName)
    $state.etw = Get-PerfyEtwPerfyPmState
    $state.arpEntries = [string[]]@(Get-PerfyUninstallEntry -ProductCode $state.products)
    $state.localPackages = [string[]]@(Get-PerfyLocalPackage -ProductCode $state.products)
    # The cached packages a state read before an uninstall named (MSI-T12): those still on disk.
    $state.knownPackagesLeft = [string[]]@(@($KnownPackage) | Where-Object { ([string]$_ -ne '') -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Sort-Object)
    $state.readErrors = [string[]]@($readErrors)
    return $state
}

function Get-PerfyStateListing {
    <#
    .SYNOPSIS
    R474-F8 (BC-2711): the names of the entries of the folder -Path that are -Like the pattern (hidden ones included)
    for Get-PerfyMachineState, sorted: {names, error}. No name and no error when the folder does not exist; a listing
    that fails for another reason gives no name and error '<path>: <message>', which the state checks fail on instead
    of reading an empty folder. The pattern is applied after the listing: in PowerShell 7 a Get-ChildItem with -Filter
    reads a folder it may not list as empty, without an error, even with -ErrorAction Stop (measured 2026-12-06).
    Read-only.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$Like = '*'
    )
    try { return [pscustomobject]@{ names = [string[]]@(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop | Where-Object { $_.Name -like $Like } | ForEach-Object { $_.Name } | Sort-Object); error = '' } }
    catch [System.Management.Automation.ItemNotFoundException] { return [pscustomobject]@{ names = [string[]]@(); error = '' } }
    catch { return [pscustomobject]@{ names = [string[]]@(); error = ($Path + ': ' + $_.Exception.Message) } }
}

# SG6D-F06: the image names whose Exploit-protection settings (Image File Execution Options) an uninstall must not
# leave; Perfy writes none (it applies its mitigations itself, security-architecture.md section 5).
$script:PerfyImageNames = @('perfy-collector.exe', 'perfy-broker.exe', 'perfy-agent.exe', 'perfy.exe', 'PresentMon-2.6.0-x64.exe')
$script:PerfyIfeoKey = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options'
$script:PerfyUninstallKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall'

function Get-PerfyExploitProtectionEntry {
    <#
    .SYNOPSIS
    SG6D-F06: the Perfy image names that have an Image File Execution Options key (where Exploit protection keeps its
    per-program settings) in the 64-bit or the 32-bit view, as '<view>:<name>'. Only Perfy's names are opened.
    -Root, -Key and -Image are the test seams.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Microsoft.Win32.RegistryHive]$Root = [Microsoft.Win32.RegistryHive]::LocalMachine,
        [string]$Key = $script:PerfyIfeoKey,
        [string[]]$Image = $script:PerfyImageNames
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Key', 'Image'
    $out = New-Object System.Collections.ArrayList
    foreach ($view in [Microsoft.Win32.RegistryView]::Registry64, [Microsoft.Win32.RegistryView]::Registry32) {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($Root, $view)
        try {
            foreach ($name in $Image) {
                $k = $base.OpenSubKey($Key + '\' + $name)
                if ($null -ne $k) {
                    $k.Dispose()
                    $null = $out.Add([string]$view + ':' + $name)
                }
            }
        }
        finally { $base.Dispose() }
    }
    return [string[]]@($out)
}

function Get-PerfyPipeName {
    <#
    .SYNOPSIS
    SG6D-F06: the named pipes of the Perfy services and agent (names starting with 'Perfy.', which tests never use),
    sorted; the listing is filtered to that prefix before anything keeps it. -Prefix is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([string]$Prefix = 'Perfy.')
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Prefix'
    $names = @([System.IO.Directory]::GetFiles('\\.\pipe\') | ForEach-Object { [System.IO.Path]::GetFileName($_) } | Where-Object { $_.StartsWith($Prefix, [System.StringComparison]::OrdinalIgnoreCase) })
    return [string[]]@($names | Sort-Object)
}

function Get-PerfyEtwPerfyPmState {
    <#
    .SYNOPSIS
    SG6D-F06: whether the collector's PresentMon session Perfy_PM runs: {read, perfyPm, detail}. Reading the session
    list needs the elevated session; a refused read gives read = $false with the reason, never a guess.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param()
    try {
        $presence = Get-PerfyEtwSessionPresence -Names (Get-PerfyEtwSessionName)
        return [ordered]@{ read = $true; perfyPm = [bool]$presence.perfyPm; detail = '' }
    }
    catch { return [ordered]@{ read = $false; perfyPm = $false; detail = $_.Exception.Message } }
}

function Get-PerfyUninstallEntry {
    <#
    .SYNOPSIS
    SG6D-F06: the Add/Remove Programs entries of Perfy in the 64-bit and the 32-bit view, as '<view>:<key name>': the
    keys of the given ProductCodes, and any entry whose DisplayName starts with 'Perfy' (the enumeration keeps only
    those names). -Root and -Key are the test seams.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowEmptyCollection()][string[]]$ProductCode = @(),
        [Microsoft.Win32.RegistryHive]$Root = [Microsoft.Win32.RegistryHive]::LocalMachine,
        [string]$Key = $script:PerfyUninstallKey
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Key'
    $out = New-Object System.Collections.ArrayList
    foreach ($view in [Microsoft.Win32.RegistryView]::Registry64, [Microsoft.Win32.RegistryView]::Registry32) {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($Root, $view)
        try {
            $list = $base.OpenSubKey($Key)
            if ($null -eq $list) { continue }
            try {
                foreach ($name in $list.GetSubKeyNames()) {
                    $known = @($ProductCode) -contains $name
                    $entry = $list.OpenSubKey($name)
                    if ($null -eq $entry) { continue }
                    try { $display = [string]$entry.GetValue('DisplayName', '') }
                    finally { $entry.Dispose() }
                    if ($known -or $display.StartsWith('Perfy', [System.StringComparison]::OrdinalIgnoreCase)) { $null = $out.Add([string]$view + ':' + $name) }
                }
            }
            finally { $list.Dispose() }
        }
        finally { $base.Dispose() }
    }
    return [string[]]@($out | Sort-Object -Unique)
}

function Get-PerfyLocalPackage {
    <#
    .SYNOPSIS
    SG6D-F06: the cached package (LocalPackage, under C:\Windows\Installer) of each given per-machine ProductCode, from
    Windows Installer's UserData key of S-1-5-18. A value outside C:\Windows\Installer is returned as read, so the
    check names it. -Root and -Key are the test seams.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowEmptyCollection()][string[]]$ProductCode = @(),
        [Microsoft.Win32.RegistryKey]$Root = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64),
        [string]$Key = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products'
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Key'
    $out = New-Object System.Collections.ArrayList
    foreach ($code in @($ProductCode)) {
        if ([string]$code -eq '') { continue }
        $k = $Root.OpenSubKey($Key + '\' + (ConvertTo-PerfyPackedGuid -Guid $code) + '\InstallProperties')
        if ($null -eq $k) { continue }
        try {
            $path = [string]$k.GetValue('LocalPackage', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ($path -ne '') { $null = $out.Add($path) }
        }
        finally { $k.Dispose() }
    }
    return [string[]]@($out)
}

function Get-PerfyInstalledStateProblem {
    <#
    .SYNOPSIS
    Problems of a machine state after an install (SG2-43, SG2-49 to SG2-51, architecture.md 7.8 MSI-T1): only the
    Perfy service (PerfyBroker only with Broker), 558 always, 559 with FrameTiming only, 544 never, ReaderSid the
    reader, no Setup subkey, the key's protected DACL, the Run value, the event source, one product. With Broker:
    RmsdkDir exactly -RmsdkDir (the pinned SDK folder by default, '' = absent: item 211, PawnIO alone on a CPU
    that is not AMD's), PawnioDir exactly -PawnioDir ('' = absent; M9.14), no RmsdkDisabled and no
    PawnioDisabled, except a mark named in -PriorMarks (set before the step: a recorded prior state with its own
    step prior-<mark>, Add-PerfyPriorMarkStep, not a side effect of this step; UPGRADE-PRIOR-OFF, BC-2860). Without
    Broker: no PerfyBroker event source, and RmsdkDir and PawnioDir absent (SG5-F14; RmsdkDisabled and
    PawnioDisabled, an administrator's record of a side effect, may stay).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$State,
        [Parameter(Mandatory)][string]$ReaderSid,
        [string[]]$Features = @(),
        [string]$RmsdkDir = $script:PerfyRmsdkDir,
        [string]$PawnioDir = '',
        [AllowEmptyCollection()][string[]]$PriorMarks = @()
    )
    $out = New-Object System.Collections.ArrayList
    $services = @('Perfy')
    if ($Features -ccontains 'Broker') { $services += 'PerfyBroker' }
    if ((@($State.services) -join ',') -cne ($services -join ',')) { $null = $out.Add('services are ' + (@($State.services) -join ',')) }
    $wantMember = @{ 'S-1-5-32-544' = $false; 'S-1-5-32-558' = $true; 'S-1-5-32-559' = ($Features -ccontains 'FrameTiming') }
    foreach ($g in $wantMember.Keys) {
        $m = $State.memberships[$g]
        if ($null -eq $m -or [bool]$m.member -ne $wantMember[$g]) { $null = $out.Add('membership in ' + $g + ' is not ' + $wantMember[$g]) }
    }
    $key = $State.perfyKey
    if ($null -eq $key) {
        $null = $out.Add('HKLM\SOFTWARE\Perfy does not exist')
    }
    else {
        if ($key.reader -cne $ReaderSid) { $null = $out.Add('ReaderSid is ' + $key.reader) }
        if (@($key.subkeys).Count -ne 0) { $null = $out.Add('HKLM\SOFTWARE\Perfy has subkeys ' + (@($key.subkeys) -join ',')) }
        $want = ConvertTo-PerfyCanonicalDacl -Sddl $script:PerfyKeyDacl
        if ($key.dacl -cne $want) { $null = $out.Add('HKLM\SOFTWARE\Perfy has ' + $key.dacl + ', not ' + $want) }
    }
    if ($State.runValue -cne $script:PerfyRunValue) { $null = $out.Add('the Run value is ' + [string]$State.runValue) }
    # #145: both sources name .NET's message file, read unexpanded (perfy_win::eventlog::MESSAGE_FILE_IN_WINDOWS).
    if ($null -eq $State.eventSource -or $State.eventSource.messageFile -cne $script:PerfyEventMessageFile -or [int]$State.eventSource.types -ne 7) {
        $null = $out.Add('the event source is not as designed')
    }
    if ($Features -ccontains 'Broker') {
        $b = if ($State.Contains('brokerEventSource')) { $State.brokerEventSource } else { $null }
        if ($null -eq $b -or $b.messageFile -cne $script:PerfyEventMessageFile -or [int]$b.types -ne 7) {
            $null = $out.Add('the PerfyBroker event source is not as designed')
        }
        if ($null -ne $key) {
            $rmsdk = if ($key.Contains('rmsdkDir')) { [string]$key.rmsdkDir } else { '' }
            if ($rmsdk -cne $RmsdkDir) {
                $have = if ($rmsdk -eq '') { 'absent' } else { $rmsdk }
                $want = if ($RmsdkDir -eq '') { 'absent' } else { $RmsdkDir }
                $null = $out.Add('RmsdkDir is ' + $have + ', not ' + $want)
            }
            # SG3b-07: an SDK side effect makes the broker write RmsdkDisabled.
            if ((@($key.values) -ccontains 'RmsdkDisabled') -and (@($PriorMarks) -cnotcontains 'RmsdkDisabled')) { $null = $out.Add('RmsdkDisabled is set: the broker disabled the SDK after a side effect') }
            $pawnio = if ($key.Contains('pawnioDir')) { [string]$key.pawnioDir } else { '' }
            if ($pawnio -cne $PawnioDir) {
                $have = if ($pawnio -eq '') { 'absent' } else { $pawnio }
                $want = if ($PawnioDir -eq '') { 'absent' } else { $PawnioDir }
                $null = $out.Add('PawnioDir is ' + $have + ', not ' + $want)
            }
            if ((@($key.values) -ccontains 'PawnioDisabled') -and (@($PriorMarks) -cnotcontains 'PawnioDisabled')) { $null = $out.Add('PawnioDisabled is set: the broker disabled PawnIO after a side effect') }
        }
    }
    else {
        if ($State.Contains('brokerEventSource') -and $null -ne $State.brokerEventSource) {
            $null = $out.Add('the PerfyBroker event source exists without the Broker feature')
        }
        # SG5-F14: a product without Broker keeps no SDK or PawnIO folder (PerfyBrokerOff removes them).
        if ($null -ne $key) {
            foreach ($name in 'RmsdkDir', 'PawnioDir') {
                if (@($key.values) -ccontains $name) { $null = $out.Add($name + ' is set without the Broker feature') }
            }
        }
    }
    if (@($State.products).Count -ne 1) { $null = $out.Add('products for the UpgradeCode: ' + (@($State.products) -join ',')) }
    # R474-F8 (BC-2711): a listing that failed is not an empty folder.
    if ($State.Contains('readErrors') -and (@($State.readErrors).Count -ne 0)) { $null = $out.Add('the machine state could not be read fully: ' + (@($State.readErrors) -join '; ')) }
    return [string[]]@($out)
}

function Get-PerfyRemovedStateProblem {
    <#
    .SYNOPSIS
    Problems of a machine state after an uninstall (SG2-53, MSI-T12/T13, SG6-06): no Perfy service, no membership of
    the service SID, no HKLM\SOFTWARE\Perfy (reader setting and setup journal included; 484: a key holding only
    the broker's safety marks RmsdkDisabled or PawnioDisabled is the uninstall's design), Run value, event source
    (Perfy or PerfyBroker), install folder or product; no Exploit-protection entry of a Perfy image, Perfy. pipe,
    Perfy_PM ETW session, Add/Remove Programs entry, registered or left cached package, or staging folder older than
    the 7 days a staged run keeps them (SG6D-F06); the data root kept, or gone after a purge. R474-F2: the staging
    folders are those the cleanup removes (stagingFolders, Get-PerfyStagingFolderState), judged by their creation time
    as the cleanup is (stagingCreated; a name without one by its stamp); foreignStagingFolders (a folder with a
    staging name that a standard user can create in ProgramData) is recorded, not judged. R474-F8: a listing that failed
    (readErrors) is a problem. A state read before SG6D-F06 lacks those keys and is judged without them. -Now is the
    time the staging folders are aged from: the staging cleanup's own (stagingCleanupUtc, R474b-4) in the uninstall
    step, so a folder that turns 7 days old during msiexec is not judged; now by default.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$State,
        [switch]$Purged,
        [DateTime]$Now = [DateTime]::UtcNow
    )
    $out = New-Object System.Collections.ArrayList
    if (@($State.services).Count -ne 0) { $null = $out.Add('services remain: ' + (@($State.services) -join ',')) }
    foreach ($g in $State.memberships.Keys) {
        if ([bool]$State.memberships[$g].member) { $null = $out.Add('the service SID is still a member of ' + $g) }
    }
    if ($null -ne $State.perfyKey) {
        $values = @($State.perfyKey['values'])
        $others = @($values | Where-Object { $script:PerfySafetyMarks -notcontains $_ })
        if (($values.Count -eq 0) -or ($others.Count -ne 0) -or (@($State.perfyKey['subkeys']).Count -ne 0)) {
            $null = $out.Add('HKLM\SOFTWARE\Perfy remains')
        }
    }
    if ($null -ne $State.runValue) { $null = $out.Add('the Run value remains') }
    if ($null -ne $State.eventSource) { $null = $out.Add('the event source remains') }
    if ($State.Contains('brokerEventSource') -and ($null -ne $State.brokerEventSource)) { $null = $out.Add('the PerfyBroker event source remains') }
    if ($State.installFolderExists) { $null = $out.Add('the install folder remains') }
    if (@($State.products).Count -ne 0) { $null = $out.Add('products remain: ' + (@($State.products) -join ',')) }
    $lists = [ordered]@{
        exploitProtection = 'Exploit-protection entries remain: '
        pipes             = 'pipes remain: '
        arpEntries        = 'Add/Remove Programs entries remain: '
        localPackages     = 'cached packages are still registered: '
        knownPackagesLeft = 'cached packages remain: '
    }
    foreach ($k in $lists.Keys) {
        if ($State.Contains($k) -and (@($State[$k]).Count -ne 0)) { $null = $out.Add($lists[$k] + (@($State[$k]) -join ',')) }
    }
    if ($State.Contains('etw')) {
        if (-not [bool]$State.etw.read) { $null = $out.Add('the ETW sessions could not be read: ' + [string]$State.etw.detail) }
        elseif ([bool]$State.etw.perfyPm) { $null = $out.Add('the Perfy_PM ETW session remains') }
    }
    if ($State.Contains('stagingFolders')) {
        # R474-F2: the cleanup's age rule (Remove-PerfyOldStaging removes a folder created 7 days ago or earlier).
        $created = if ($State.Contains('stagingCreated') -and ($State.stagingCreated -is [System.Collections.IDictionary])) { $State.stagingCreated } else { $null }
        $limit = $Now.ToUniversalTime().AddDays(-$script:StagingKeepDays)
        $old = @(@($State.stagingFolders) | Where-Object {
                $at = [DateTime]::MinValue
                $ok = if (($null -ne $created) -and $created.Contains([string]$_)) {
                    [DateTime]::TryParse([string]$created[[string]$_], [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::RoundtripKind, [ref]$at)
                }
                else {
                    # R474-F3: the name's stamp, read in the invariant culture.
                    $stamp = if ($_ -cmatch $script:StagingPattern) { ConvertFrom-PerfyUtcStamp -Stamp $_.Substring(11, 16) } else { $null }
                    if ($null -ne $stamp) { $at = $stamp }
                    $null -ne $stamp
                }
                (-not $ok) -or ($at.ToUniversalTime() -le $limit)
            })
        if ($old.Count -ne 0) { $null = $out.Add('staging folders older than 7 days remain: ' + ($old -join ',')) }
    }
    # R474-F8 (BC-2711): a listing that failed is not an empty folder.
    if ($State.Contains('readErrors') -and (@($State.readErrors).Count -ne 0)) { $null = $out.Add('the machine state could not be read fully: ' + (@($State.readErrors) -join '; ')) }
    $hasRoot = @($State.dataEntries) -ccontains 'Perfy'
    if ($Purged -and $hasRoot) { $null = $out.Add('the data root remains after the purge') }
    if (-not $Purged -and -not $hasRoot) { $null = $out.Add('the data root was removed without a purge') }
    return [string[]]@($out)
}

function Get-PerfyMsiexecEnvironment {
    <#
    .SYNOPSIS
    The environment of the msiexec client: the elevated session's own (the system-managed admin account's,
    admin-only), with PATH limited to System32 and TEMP/TMP in the staging folder's tmp\. Windows Installer's
    server runs as SYSTEM with its own environment either way.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Tmp)
    $out = [ordered]@{}
    foreach ($entry in [System.Environment]::GetEnvironmentVariables().GetEnumerator()) { $out[[string]$entry.Key] = [string]$entry.Value }
    $root = [System.Environment]::GetEnvironmentVariable('SystemRoot')
    if ($root -cnotmatch '\A[A-Za-z]:\\[A-Za-z0-9]+\z') { throw 'SystemRoot is not a plain local folder' }
    foreach ($k in @($out.Keys)) {
        if (@('PATH', 'TEMP', 'TMP') -contains $k) { $out.Remove($k) }
    }
    $out['PATH'] = $root + '\System32;' + $root
    $out['TEMP'] = $Tmp
    $out['TMP'] = $Tmp
    return $out
}

function Invoke-PerfyScQuery {
    <#
    .SYNOPSIS
    The raw output of System32 sc.exe queries of a Perfy service, recorded for the review (SG2-48 to SG2-50,
    SG3b-03); the checks themselves read the registry, not this localized text.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][string]$Tmp,
        [ValidateSet('Perfy', 'PerfyBroker')][string]$Name = 'Perfy'
    )
    $sc = Join-Path ([System.Environment]::SystemDirectory) 'sc.exe'
    $out = [ordered]@{}
    foreach ($query in 'qc', 'qsidtype', 'qprivs', 'qfailure', 'qfailureflag', 'sdshow', 'showsid') {
        $r = Invoke-PerfyProcess -Exe $sc -Arguments @($query, $Name) -WorkingDirectory $Tmp -Environment (Get-PerfyMsiexecEnvironment -Tmp $Tmp) -TimeoutSeconds 30
        $out[$query] = ($r.stdout + $r.stderr).Trim()
    }
    return $out
}

function Get-PerfyServiceRuntime {
    <#
    .SYNOPSIS
    A service's state some seconds after the install (B2-F06: RUNNING is reported before the start checks, so a
    refused start shows only later): state, exit codes, the account and the process id, from CIM, filtered by
    name (the collector by default).
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [ValidateRange(0, 120)][int]$SettleSeconds = 20,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name = 'Perfy'
    )
    Start-Sleep -Seconds $SettleSeconds
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $s = Get-CimInstance -ClassName Win32_Service -Filter ("Name='" + $Name + "'") -ErrorAction Stop
    if ($null -eq $s) { return [ordered]@{ exists = $false } }
    return [ordered]@{ exists = $true; state = [string]$s.State; exitCode = [int]$s.ExitCode; serviceExitCode = [int]$s.ServiceSpecificExitCode; startName = [string]$s.StartName; processId = [int]$s.ProcessId }
}

function Get-PerfyMsiexecCommandLine {
    <#
    .SYNOPSIS
    The full System32 msiexec command line that Invoke-PerfyMsiexec runs for these arguments (for the result).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string[]]$Arguments)
    $msiexec = Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe'
    return (ConvertTo-PerfyCommandLine -Path $msiexec) + ' ' + (ConvertTo-PerfyMsiexecArgumentLine -Arguments $Arguments)
}

function Invoke-PerfyMsiexec {
    <#
    .SYNOPSIS
    Runs System32 msiexec.exe with the given arguments from the staging folder and returns its outcome; with
    -WhatIf it starts nothing and returns $null.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$Tmp
    )
    $msiexec = Join-Path ([System.Environment]::SystemDirectory) 'msiexec.exe'
    $argumentLine = ConvertTo-PerfyMsiexecArgumentLine -Arguments $Arguments
    $line = (ConvertTo-PerfyCommandLine -Path $msiexec) + ' ' + $argumentLine
    if (-not $PSCmdlet.ShouldProcess($line, 'run')) { return $null }
    $r = Invoke-PerfyProcess -Exe $msiexec -ArgumentLine $argumentLine -WorkingDirectory $Staging -Environment (Get-PerfyMsiexecEnvironment -Tmp $Tmp) -TimeoutSeconds $script:MsiexecTimeoutSeconds
    return Get-PerfyMsiexecOutcome -ExitCode $r.exitCode
}

function Assert-PerfyInstallerPolicyClear {
    <#
    .SYNOPSIS
    Reads the Windows Installer policy (SG2-39), records it and the platform in the result, and throws when a
    listed value is present.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ReaderSid,
        [object[]]$Location = $null
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if (($null -ne $Location) -and (Test-PerfyElevated)) { throw 'Location is for non-elevated tests only' }
    if ($null -eq $Location) { $Location = Get-PerfyInstallerPolicyLocation -ReaderSid $ReaderSid }
    $policy = Get-PerfyInstallerPolicy -Location $Location
    $Result.installerPolicy = $policy
    $Result.platform = Get-PerfyInstallerPlatform
    Add-PerfyStep -Result $Result -Name 'installer-policy' -Ok ($policy.found.Count -eq 0) -Detail (($policy.found + $policy.notes) -join '; ')
    if ($policy.found.Count -gt 0) { throw ('Windows Installer policy values are set: ' + ($policy.found -join ', ')) }
}

function Resolve-PerfyFrameTimingFeature {
    <#
    .SYNOPSIS
    SG4-F10, DEC-106 D3: whether a staged install or upgrade names the FrameTiming feature. Without a switch the
    installed state is kept (an administrator's opt-out of DEC-95 survives upgrades); a machine without Perfy
    gets FrameTiming (the DEC-95 default). -Add or -Remove is the step's explicit change; both together are refused.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param(
        [AllowEmptyCollection()][string[]]$Installed = @(),
        [switch]$Add,
        [switch]$Remove
    )
    if ($Add -and $Remove) { throw 'AddFrameTiming and RemoveFrameTiming exclude each other' }
    if ($Add) { return $true }
    if ($Remove) { return $false }
    if (@($Installed).Count -eq 0) { return $true }
    return ($Installed -ccontains 'FrameTiming')
}

function Invoke-PerfyMsiInstallStep {
    <#
    .SYNOPSIS
    The staged install (M3b.7, MSI-T1): policy re-read, the staged package and its lint record, msiexec /i with
    READER_SID and ADDLOCAL=Core[,features], exit codes 0 and 3010 only, then the scripted post-install checks
    (files against the audited hashes, service configuration, data tree, memberships, HKLM key, Run value,
    event source, service state) and the raw sc.exe output in the result. -WhatIf runs nothing. An install over
    a product with the Broker feature that does not name Broker is refused unless -DropBroker is given (SG3B-F15).
    Without -Features, FrameTiming follows Resolve-PerfyFrameTimingFeature (kept as installed; -AddFrameTiming or
    -RemoveFrameTiming changes it; SG4-F10); an installed FrameTiming is dropped only by a package with the SG4-F08
    fix (R4-F03, Test-PerfyPackageRemovesFrameTiming).
    Over an installed product whose features cannot be read, the step stops whatever the switches (R4-F04,
    R6-F01, Get-PerfyFeatureReadProblem without -BrokerNamed: an unseen Broker would be dropped).
    -PolicyLocation, -Products and -InstalledFeatures are the test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$ResultFolder,
        [AllowEmptyCollection()][string[]]$Features = $null,
        [object[]]$PolicyLocation = $null,
        [AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct),
        [AllowEmptyCollection()][string[]]$InstalledFeatures = @(Get-PerfyInstalledFeature -Products $Products),
        [switch]$DropBroker,
        [switch]$AddFrameTiming,
        [switch]$RemoveFrameTiming
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'PolicyLocation', 'Products', 'InstalledFeatures'
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    # R4-F04, R6-F01: the unreadable-feature-state rule, before the features are chosen; this step names no Broker.
    $unread = Get-PerfyFeatureReadProblem -Products $Products -Installed $InstalledFeatures -AddFrameTiming:$AddFrameTiming
    if ($unread -ne '') { throw $unread }
    if ($null -eq $Features) {
        $Features = [string[]]@(if (Resolve-PerfyFrameTimingFeature -Installed $InstalledFeatures -Add:$AddFrameTiming -Remove:$RemoveFrameTiming) { 'FrameTiming' })
    }
    Assert-PerfyInstallerPolicyClear -Result $Result -ReaderSid $ReaderSid -Location $PolicyLocation
    $staged = Get-PerfyStagedPackage -Bundle (Join-Path $Staging 'bundle')
    # Never a package outside the verified staging folder: Windows Installer would register its folder as the
    # repair source (architecture.md 7.7).
    $payload = [System.IO.Path]::GetFullPath((Join-Path $Staging 'bundle\payload')).TrimEnd('\') + '\'
    if (-not [System.IO.Path]::GetFullPath($staged.package).StartsWith($payload, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'the package is not in the staging folder'
    }
    $Result.package = [ordered]@{ file = (Split-Path -Leaf $staged.package); sha256 = $staged.sha256; commit = $staged.record['commit'] }
    $Result.package.properties = Get-PerfyMsiProperty -Package $staged.package -Name @('ProductCode', 'ProductVersion', 'UpgradeCode')
    if ($Result.package.properties['UpgradeCode'] -cne $script:PerfyUpgradeCode) { throw 'the package is not Perfy (UpgradeCode)' }
    $Result.features = @('Core') + $Features
    $Result.installedFeatures = [string[]]@($InstalledFeatures)
    $Result.package.removesFrameTiming = Test-PerfyPackageRemovesFrameTiming -Package $staged.package
    $drop = Get-PerfyFeatureDropProblem -Installed $InstalledFeatures -Features $Features -DropBroker:$DropBroker -PackageRemovesFrameTiming:($Result.package.removesFrameTiming)
    if ($drop -ne '') { throw $drop }
    $Result.before = Get-PerfyMachineState
    $tmp = Join-Path $Staging 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) { $null = New-PerfyProtectedFolder -Path $tmp -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference }
    $arguments = Get-PerfyMsiexecArgument -Operation Install -Package $staged.package -Log (Join-Path $ResultFolder 'msi-install.log') -ReaderSid $ReaderSid -Features $Features
    $Result.command = Get-PerfyMsiexecCommandLine -Arguments $arguments
    $outcome = Invoke-PerfyMsiexec -Arguments $arguments -Staging $Staging -Tmp $tmp -WhatIf:$WhatIfPreference
    if ($null -eq $outcome) {
        Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $true -Detail ('WhatIf: ' + $Result.command)
        return
    }
    $Result.msiexec = $outcome
    Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $outcome.ok -Detail ([string]$outcome.exitCode + ' ' + $outcome.meaning)
    if (-not $outcome.ok) {
        $Result.after = Get-PerfyMachineState
        return
    }
    $Result.service = Get-PerfyServiceRuntime
    Add-PerfyStep -Result $Result -Name 'service-running' -Ok (($Result.service.exists) -and ($Result.service.state -ceq 'Running')) -Detail ($Result.service | ConvertTo-Json -Compress)
    Add-PerfyCollectorMitigationStep -Result $Result -Service $Result.service
    $Result.after = Get-PerfyMachineState
    $files = @(Get-PerfyInstallFolderProblem -Record $staged.record -Features $Features)
    Add-PerfyStep -Result $Result -Name 'files' -Ok ($files.Count -eq 0) -Detail ($files -join '; ')
    $config = @(Get-PerfyServiceRegistryProblem -Values (Read-PerfyServiceRegistry -Name 'Perfy'))
    Add-PerfyStep -Result $Result -Name 'service-configuration' -Ok ($config.Count -eq 0) -Detail ($config -join '; ')
    $Result.sc = Invoke-PerfyScQuery -Tmp $tmp
    $sdshow = [string]$Result.sc['sdshow']
    $dacl = Get-PerfySddlDacl -Sddl $sdshow
    $wantDacl = ConvertTo-PerfyCanonicalDacl -Sddl $script:PerfyServiceDacl
    Add-PerfyStep -Result $Result -Name 'service-dacl' -Ok ($dacl -ceq $wantDacl) -Detail $dacl
    $tree = @(Get-PerfyDataTreeProblem)
    Add-PerfyStep -Result $Result -Name 'data-tree' -Ok ($tree.Count -eq 0) -Detail ($tree -join '; ')
    $state = @(Get-PerfyInstalledStateProblem -State $Result.after -ReaderSid $ReaderSid -Features $Features)
    Add-PerfyStep -Result $Result -Name 'machine-state' -Ok ($state.Count -eq 0) -Detail ($state -join '; ')
}

function Get-PerfyServiceControl {
    <#
    .SYNOPSIS
    The controls a running service announces to the SCM (dwControlsAccepted, filtered by name), decoded: stop,
    pause, shutdown, preshutdown, power events (SERVICE_ACCEPT_POWEREVENT: without it the broker never sees a
    resume), session change and parameter change. ServiceController keeps the value in a private field
    (_commandsAccepted in PowerShell 7, commandsAccepted in Windows PowerShell 5.1; neither public API exposes
    the power-event and preshutdown bits in PowerShell 7); it is cross-checked with the public CanStop and
    CanShutdown. $null when the service does not exist.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string]$Name)
    $s = Get-Service -Name $Name -ErrorAction SilentlyContinue
    if ($null -eq $s) { return $null }
    try {
        $canStop = [bool]$s.CanStop
        $canShutdown = [bool]$s.CanShutdown
        $flags = [System.Reflection.BindingFlags]'NonPublic,Instance'
        $field = $s.GetType().GetField('_commandsAccepted', $flags)
        if ($null -eq $field) { $field = $s.GetType().GetField('commandsAccepted', $flags) }
        if ($null -eq $field) { throw 'the accepted controls of a service cannot be read in this PowerShell' }
        $accepted = [int]$field.GetValue($s)
        if ((($accepted -band 0x1) -ne 0) -ne $canStop -or (($accepted -band 0x4) -ne 0) -ne $canShutdown) {
            throw 'the accepted controls read do not match CanStop and CanShutdown'
        }
        return [ordered]@{
            status              = [string]$s.Status
            controlsAccepted    = $accepted
            canStop             = (($accepted -band 0x1) -ne 0)
            canPauseAndContinue = (($accepted -band 0x2) -ne 0)
            canShutdown         = (($accepted -band 0x4) -ne 0)
            canParamChange      = (($accepted -band 0x8) -ne 0)
            canHandlePowerEvent = (($accepted -band 0x40) -ne 0)
            canSessionChange    = (($accepted -band 0x80) -ne 0)
            canPreshutdown      = (($accepted -band 0x100) -ne 0)
        }
    }
    finally { $s.Dispose() }
}

function Get-PerfyBrokerRuntimeProblem {
    <#
    .SYNOPSIS
    Problems of the running broker (SG3b-03, M4b.9): the service runs, as LocalSystem, and announces exactly
    stop, shutdown, preshutdown and power events (perfy-broker host::ACCEPTED_CONTROLS): no pause, parameter or
    session change. -Runtime is Get-PerfyServiceRuntime's record, -Control
    Get-PerfyServiceControl's.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][System.Collections.IDictionary]$Runtime,
        [AllowNull()][System.Collections.IDictionary]$Control
    )
    $out = New-Object System.Collections.ArrayList
    if ($null -eq $Runtime -or -not $Runtime.exists) { return [string[]]@('the service PerfyBroker does not exist') }
    if ($Runtime.state -cne 'Running') { $null = $out.Add('PerfyBroker is ' + $Runtime.state + ' (exit ' + $Runtime.exitCode + ', service exit ' + $Runtime.serviceExitCode + ')') }
    if ($Runtime.startName -cne 'LocalSystem') { $null = $out.Add('PerfyBroker runs as ' + $Runtime.startName) }
    if ($null -eq $Control) {
        $null = $out.Add('the controls of PerfyBroker cannot be read')
    }
    else {
        if (-not $Control.canHandlePowerEvent) { $null = $out.Add('PerfyBroker does not accept power events (SERVICE_ACCEPT_POWEREVENT)') }
        if (-not $Control.canStop) { $null = $out.Add('PerfyBroker does not accept stop') }
        if (-not $Control.canShutdown) { $null = $out.Add('PerfyBroker does not accept shutdown') }
        if (-not $Control.canPreshutdown) { $null = $out.Add('PerfyBroker does not accept preshutdown') }
        foreach ($k in 'canPauseAndContinue', 'canParamChange', 'canSessionChange') {
            if ($Control[$k]) { $null = $out.Add('PerfyBroker accepts ' + $k.Substring(3)) }
        }
    }
    return [string[]]@($out)
}

function Get-PerfyProcessMitigation {
    <#
    .SYNOPSIS
    The mitigation policies of one process as Group.Setting = ON/OFF/NOTSET, through Get-ProcessMitigation of
    the Microsoft ProcessMitigations module in System32 (compatible with Windows PowerShell 5.1 and PowerShell 7;
    it is not under $PSHOME of PowerShell 7). Reading a SYSTEM process needs the elevated session.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][int]$Id)
    Import-Module ([System.Environment]::SystemDirectory + '\WindowsPowerShell\v1.0\Modules\ProcessMitigations\ProcessMitigations.psd1')
    $m = Get-ProcessMitigation -Id $Id -ErrorAction Stop
    $out = [ordered]@{}
    foreach ($group in 'BinarySignature', 'DynamicCode', 'ExtensionPoint', 'ImageLoad', 'StrictHandle', 'FontDisable', 'SystemCall', 'ChildProcess', 'ASLR', 'UserShadowStack', 'CFG', 'DEP') {
        $o = $m.$group
        if ($null -eq $o) { continue }
        foreach ($p in $o.PSObject.Properties) {
            if ([string]::IsNullOrEmpty($p.Name)) { continue }
            $out[$group + '.' + $p.Name] = [string]$p.Value
        }
    }
    return $out
}

function Get-PerfyMitigationProblem {
    <#
    .SYNOPSIS
    Problems of a mitigation record (Get-PerfyProcessMitigation) for -Role Broker (its own set, SG3b-05),
    Helper (the creation set of the rmsdk helper and the settings it must never have, SG3b-04), PawnioHelper
    (the helper set plus the dynamic-code prohibition and the Win32k disable, Launch::pawnio; never strict CFG,
    CET strict mode or Microsoft-signed-only, which PawnIOLib.dll cannot run under; M9.18), PresentMon (the
    child's set of security-architecture 5, never the Win32k disable; SG4 C4), Collector (the broker's set,
    SG6D-F05), Agent (that set and the image's, never the Win32k disable) or Window (the image's, never the Win32k
    disable).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Mitigation,
        [Parameter(Mandatory)][ValidateSet('Broker', 'Helper', 'PawnioHelper', 'PresentMon', 'Collector', 'Agent', 'Window')][string]$Role
    )
    $out = New-Object System.Collections.ArrayList
    $on = switch -CaseSensitive ($Role) {
        'Broker' { $script:BrokerMitigationsOn }
        'Helper' { $script:HelperMitigationsOn }
        'PresentMon' { $script:PresentMonMitigationsOn }
        'Collector' { $script:CollectorMitigationsOn }
        'Agent' { $script:AgentMitigationsOn }
        'Window' { $script:ImageMitigationsOn }
        default { $script:HelperMitigationsOn + $script:PawnioHelperMitigationsExtra }
    }
    foreach ($name in $on) {
        if ([string]$Mitigation[$name] -cne 'ON') { $null = $out.Add($Role + ': ' + $name + ' is ' + [string]$Mitigation[$name] + ', not ON') }
    }
    if ($Role -ceq 'Helper') {
        foreach ($name in $script:HelperMitigationsNever) {
            if ([string]$Mitigation[$name] -ceq 'ON') { $null = $out.Add('Helper: ' + $name + ' is ON, which the AMD DLLs cannot run under') }
        }
    }
    if ($Role -ceq 'PresentMon') {
        foreach ($name in $script:PresentMonMitigationsNever) {
            if ([string]$Mitigation[$name] -ceq 'ON') { $null = $out.Add('PresentMon: ' + $name + ' is ON, which PresentMon cannot run under') }
        }
    }
    if ($Role -ceq 'PawnioHelper') {
        foreach ($name in $script:PawnioHelperMitigationsNever) {
            if ([string]$Mitigation[$name] -ceq 'ON') { $null = $out.Add('PawnioHelper: ' + $name + ' is ON, which PawnIOLib.dll cannot run under') }
        }
    }
    if (($Role -ceq 'Agent') -or ($Role -ceq 'Window')) {
        foreach ($name in $script:WindowMitigationsNever) {
            if ([string]$Mitigation[$name] -ceq 'ON') { $null = $out.Add($Role + ': ' + $name + ' is ON, which a process with windows cannot run under') }
        }
    }
    return [string[]]@($out)
}

function Add-PerfyCollectorMitigationStep {
    <#
    .SYNOPSIS
    SG6D-F05 (SG6-05): the step 'collector-mitigations' of a staged install or upgrade: the mitigations of the
    running collector (the process of its service runtime, Get-PerfyServiceRuntime) judged against the Collector
    role, recorded in $Result.collectorMitigations. A collector that does not run, or whose record cannot be read,
    fails the step. Reading a service process needs the elevated session.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [AllowNull()][System.Collections.IDictionary]$Service
    )
    $id = 0
    if (($null -ne $Service) -and $Service.Contains('processId')) { $id = [int]$Service['processId'] }
    if ($id -le 0) {
        Add-PerfyStep -Result $Result -Name 'collector-mitigations' -Ok $false -Detail 'the collector does not run, so its mitigations cannot be read'
        return
    }
    try {
        $Result.collectorMitigations = Get-PerfyProcessMitigation -Id $id
        $m = @(Get-PerfyMitigationProblem -Mitigation $Result.collectorMitigations -Role Collector)
        Add-PerfyStep -Result $Result -Name 'collector-mitigations' -Ok ($m.Count -eq 0) -Detail ($m -join '; ')
    }
    catch { Add-PerfyStep -Result $Result -Name 'collector-mitigations' -Ok $false -Detail $_.Exception.Message }
}

function Get-PerfyDriverState {
    <#
    .SYNOPSIS
    The state of one kernel driver service (CIM Win32_SystemDriver, filtered by name), for the review of the
    broker's driver pre-flight: {exists, state, startMode}. Read only; Perfy never starts a driver.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name)
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $d = Get-CimInstance -ClassName Win32_SystemDriver -Filter ("Name='" + $Name + "'") -ErrorAction Stop
    if ($null -eq $d) { return [ordered]@{ exists = $false } }
    return [ordered]@{ exists = $true; state = [string]$d.State; startMode = [string]$d.StartMode }
}

function Get-PerfyHelperRole {
    <#
    .SYNOPSIS
    The mitigation role (Get-PerfyMitigationProblem) of a broker helper from its command line: 'PawnioHelper' for
    --helper pawnio, 'Helper' for --helper rmsdk, '' for anything else (SG5-F11: each helper is judged against its
    own launch set).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$CommandLine)
    if ($CommandLine -cmatch '\s--helper\s+pawnio(\s|\z)') { return 'PawnioHelper' }
    if ($CommandLine -cmatch '\s--helper\s+rmsdk(\s|\z)') { return 'Helper' }
    return ''
}

# Item 217 (DEC-197, BC-2942): the broker service starts its helpers from a held copy of its image,
# <install folder>\helpers\perfy-broker-<16 hex digits>.exe, and from perfy-broker.exe itself when the copy fails
# (and in console mode). The copy is byte for byte the image.
$script:PerfyHelperFolder = 'helpers'
$script:PerfyHelperCopyPattern = '\Aperfy-broker-[0-9a-f]{16}\.exe\z'

function Test-PerfyBrokerImageName {
    <#
    .SYNOPSIS
    BC-2942: whether a process image name is one a broker helper runs from: perfy-broker.exe, or a helper copy
    perfy-broker-<16 hex digits>.exe (item 217).
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Name)
    return (($Name -ceq 'perfy-broker.exe') -or ($Name -cmatch $script:PerfyHelperCopyPattern))
}

function Get-PerfyBrokerHelper {
    <#
    .SYNOPSIS
    The broker's helpers ({id, role}, role from Get-PerfyHelperRole): the processes whose parent is the broker and
    whose image name is like perfy-broker*.exe (CIM, filtered by parent and name, case-insensitive), kept by
    Select-PerfyBrokerHelper (owned by LocalSystem and created at or after the broker process, R474b-1). A name that is
    neither perfy-broker.exe nor a helper copy (Test-PerfyBrokerImageName) gets the role '' so that the mitigation
    check fails it rather than skipping it (BC-2942 review L1).
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][int]$BrokerId)
    if ($BrokerId -le 0) { return @() }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $broker = @(Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + [string]$BrokerId) -ErrorAction Stop)
    $brokerCreated = if ($broker.Count -eq 1) { $broker[0].CreationDate } else { $null }
    $filter = [string]::Format([System.Globalization.CultureInfo]::InvariantCulture, "ParentProcessId={0} AND Name LIKE 'perfy-broker%.exe'", $BrokerId)
    $candidates = @(Get-CimInstance -ClassName Win32_Process -Filter $filter -ErrorAction Stop | ForEach-Object {
            $sid = ''
            try {
                $owner = Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid -ErrorAction Stop
                if ([int]$owner.ReturnValue -eq 0) { $sid = [string]$owner.Sid }
            }
            catch { $sid = '' }
            [pscustomobject]@{ id = [int]$_.ProcessId; name = [string]$_.Name; commandLine = [string]$_.CommandLine; created = $_.CreationDate; ownerSid = $sid }
        })
    return @(Select-PerfyBrokerHelper -BrokerCreated $brokerCreated -Candidate $candidates)
}

function Select-PerfyBrokerHelper {
    <#
    .SYNOPSIS
    R474b-1: the broker's helpers among -Candidate (the perfy-broker*.exe processes that name the broker's PID as
    their parent: {id, name, commandLine, created, ownerSid}), as {id, role}: only those owned by LocalSystem
    (S-1-5-18), as the broker's helpers run, and created at or after the broker process (-BrokerCreated). A process ID
    is reused, so a process of another account whose parent ended (started suspended, for example) can name a later
    broker as its parent; with a forged Running event it would otherwise pass a re-enable step. None without the
    broker's creation time. Pure.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param(
        [AllowNull()][object]$BrokerCreated,
        [AllowEmptyCollection()][AllowNull()][object[]]$Candidate = @()
    )
    if ($null -eq $BrokerCreated) { return @() }
    $since = [datetime]$BrokerCreated
    return @(@($Candidate) | Where-Object { ($null -ne $_) -and ([string]$_.ownerSid -ceq 'S-1-5-18') -and ($null -ne $_.created) -and ([datetime]$_.created -ge $since) } | ForEach-Object {
            $role = if (Test-PerfyBrokerImageName -Name ([string]$_.name)) { Get-PerfyHelperRole -CommandLine ([string]$_.commandLine) } else { '' }
            [pscustomobject]@{ id = [int]$_.id; role = $role }
        })
}

function Get-PerfyBrokerHelperId {
    <#
    .SYNOPSIS
    The process ids of the broker's helpers (Get-PerfyBrokerHelper).
    #>
    [CmdletBinding()]
    [OutputType([int[]])]
    param([Parameter(Mandatory)][int]$BrokerId)
    return [int[]]@(Get-PerfyBrokerHelper -BrokerId $BrokerId | ForEach-Object { [int]$_.id })
}

function Get-PerfyHelperExpectation {
    <#
    .SYNOPSIS
    R25-F01: the helper roles whose process must be found and judged after an upgrade, each with the reason it is
    expected (an ordered role -> reason map, for the failure text of Invoke-PerfyHelperMitigationCheck): 'Helper' when
    the broker events show a verified rmsdk start whose newest state is still Running, 'PawnioHelper' likewise for the
    pawnio source (Get-PerfyRmsdkEvidence records). R25b-F01: 'PawnioHelper' also when -PawnioConfigured (PawnioDir is
    set after the upgrade) and -PawnioDriver (Get-PerfyDriverState) runs, whatever the events say, so a PawnIO helper
    whose event is not read yet, or hidden by a newer forged state event (TM-67), is still waited for and judged;
    UPGRADE-PRIOR-OFF (BC-2861): not when -PawnioDisabled (PawnioDisabled is set in the admin-only key after the
    upgrade, read from the registry, never from an event), since the broker then starts no PawnIO helper by design.
    A verified Running start in the events is expected whatever the mark says. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [AllowNull()][System.Collections.IDictionary]$Rmsdk,
        [AllowNull()][System.Collections.IDictionary]$Pawnio,
        [switch]$PawnioConfigured,
        [AllowNull()][System.Collections.IDictionary]$PawnioDriver = $null,
        [switch]$PawnioDisabled
    )
    $out = [ordered]@{}
    foreach ($pair in @(@($Rmsdk, 'rmsdk', 'Helper'), @($Pawnio, 'pawnio', 'PawnioHelper'))) {
        $e = $pair[0]
        if (($null -ne $e) -and [bool]$e['running'] -and ([string]$e['state']).StartsWith($pair[1] + ': Running', [System.StringComparison]::Ordinal)) {
            $out[$pair[2]] = 'the broker events show a verified ' + $pair[1] + ' helper start that is still Running'
        }
    }
    $driverRuns = ($null -ne $PawnioDriver) -and [bool]$PawnioDriver['exists'] -and ([string]$PawnioDriver['state'] -ceq 'Running')
    if ($PawnioConfigured -and $driverRuns -and (-not $PawnioDisabled) -and (-not $out.Contains('PawnioHelper'))) {
        $out['PawnioHelper'] = 'PawnioDir is set and the PawnIO driver runs (R25b-F01), whatever the broker events say'
    }
    return $out
}

function Get-PerfyExpectedHelperRole {
    <#
    .SYNOPSIS
    R25-F01: the roles of Get-PerfyHelperExpectation (same parameters), without their reasons. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][System.Collections.IDictionary]$Rmsdk,
        [AllowNull()][System.Collections.IDictionary]$Pawnio,
        [switch]$PawnioConfigured,
        [AllowNull()][System.Collections.IDictionary]$PawnioDriver = $null,
        [switch]$PawnioDisabled
    )
    $map = Get-PerfyHelperExpectation -Rmsdk $Rmsdk -Pawnio $Pawnio -PawnioConfigured:$PawnioConfigured -PawnioDriver $PawnioDriver -PawnioDisabled:$PawnioDisabled
    return [string[]]@($map.Keys)
}

function Get-PerfyBrokerEndProblem {
    <#
    .SYNOPSIS
    R25-F06 (BC-500): the problems of the broker's state read again at the end of the upgrade checks (-Last) against
    the read after msiexec (-First, both Get-PerfyServiceRuntime records): the broker still exists, runs, and is the
    same process (a broker that stopped after RUNNING and was restarted has another process ID). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][System.Collections.IDictionary]$First,
        [AllowNull()][System.Collections.IDictionary]$Last
    )
    if (($null -eq $Last) -or -not [bool]$Last['exists']) { return [string[]]@('the broker service does not exist at the end of the checks') }
    $out = New-Object System.Collections.ArrayList
    if ([string]$Last['state'] -cne 'Running') { $null = $out.Add('the broker is ' + [string]$Last['state'] + ' at the end of the checks, not Running') }
    $firstId = if (($null -ne $First) -and [bool]$First['exists']) { [int]$First['processId'] } else { 0 }
    if ([int]$Last['processId'] -ne $firstId) { $null = $out.Add('the broker process changed from PID ' + $firstId + ' to ' + [string]$Last['processId'] + ' during the checks') }
    return [string[]]@($out)
}

# R25-F01: the bound of the wait for the helper processes the broker events show Running (they exist already when
# the events were read; the wait covers the process listing only).
$script:HelperListSeconds = 10

function Invoke-PerfyHelperMitigationCheck {
    <#
    .SYNOPSIS
    R25-F01 (SG3b-04, SG5-F11): lists the broker's helpers (Get-PerfyBrokerHelper) until a process of each role in
    -ExpectedRoles is listed or -Seconds (10) pass, polling every -PollMilliseconds (500), then judges every listed
    helper's mitigations against its own role's set (step helper-mitigations-<id>; a helper whose command line names
    no known role fails). Each expected role without a listed process fails step helper-mitigations-<role>: a helper
    the step expects must not go unjudged; the detail names why it was expected (-Reason, role -> text from
    Get-PerfyHelperExpectation; without one, the events, BC-2861). Records $Result.helperRoles (every listed role,
    ADM-SR-02), $Result.helpers and
    $Result.helperWaitedSeconds, and $Result.helperNote when no helper runs and none is expected. -List (the helper
    listing), -Mitigation (the mitigation read) and -PollMilliseconds are the test seams; -Seconds other than 10 is
    refused in an elevated session.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][int]$BrokerId,
        [AllowEmptyCollection()][string[]]$ExpectedRoles = @(),
        [AllowNull()][System.Collections.IDictionary]$Reason = $null,
        [ValidateRange(0, 120)][int]$Seconds = $script:HelperListSeconds,
        [scriptblock]$List = $null,
        [scriptblock]$Mitigation = $null,
        [ValidateRange(10, 5000)][int]$PollMilliseconds = 500
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'List', 'Mitigation', 'PollMilliseconds'
    if ((Test-PerfyElevated) -and ($Seconds -ne $script:HelperListSeconds)) { throw 'Seconds other than 10 is for non-elevated tests only' }
    if ($null -eq $List) { $List = { param($Id) Get-PerfyBrokerHelper -BrokerId $Id } }
    if ($null -eq $Mitigation) { $Mitigation = { param($Id) Get-PerfyProcessMitigation -Id $Id } }
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $helpers = @()
    $missing = @($ExpectedRoles)
    # Without a broker process there is nothing to list; an expected role then fails below.
    if ($BrokerId -gt 0) {
        while ($true) {
            $helpers = @(& $List $BrokerId)
            $roles = @($helpers | ForEach-Object { [string]$_.role })
            $missing = @(@($ExpectedRoles) | Where-Object { $roles -cnotcontains $_ })
            if (($missing.Count -eq 0) -or ($clock.Elapsed.TotalSeconds -ge $Seconds)) { break }
            Start-Sleep -Milliseconds $PollMilliseconds
        }
    }
    $Result.helperWaitedSeconds = [int]$clock.Elapsed.TotalSeconds
    # ADM-SR-02: the roles of every listed helper, also one whose mitigations could not be read.
    $Result.helperRoles = [string[]]@($helpers | ForEach-Object { [string]$_.role })
    # R474b-3: the role of every listed helper by its ID, so a step can tell whether that role's helpers passed.
    $Result.helperIds = [ordered]@{}
    foreach ($h in $helpers) { $Result.helperIds[[string][int]$h.id] = [string]$h.role }
    $Result.helpers = [ordered]@{}
    foreach ($h in $helpers) {
        $id = [int]$h.id
        try {
            if ([string]$h.role -eq '') { throw 'the helper command line names no known helper' }
            $hm = & $Mitigation $id
            $Result.helpers[[string]$id] = [ordered]@{ role = [string]$h.role; mitigations = $hm }
            $m = @(Get-PerfyMitigationProblem -Mitigation $hm -Role ([string]$h.role))
            Add-PerfyStep -Result $Result -Name ('helper-mitigations-' + $id) -Ok ($m.Count -eq 0) -Detail ((@('role ' + [string]$h.role) + $m) -join '; ')
        }
        catch { Add-PerfyStep -Result $Result -Name ('helper-mitigations-' + $id) -Ok $false -Detail $_.Exception.Message }
    }
    foreach ($role in $missing) {
        # BC-2861: the detail names the rule that expected the helper (the events, or the configuration and driver).
        $why = if (($null -ne $Reason) -and $Reason.Contains($role) -and ([string]$Reason[$role] -ne '')) { [string]$Reason[$role] } else { 'the broker events show this helper Running' }
        Add-PerfyStep -Result $Result -Name ('helper-mitigations-' + $role) -Ok $false -Detail ('expected because ' + $why + ', but no ' + $role + ' process of the broker was listed within ' + $Seconds + ' s, so its mitigations were not judged')
    }
    if (($helpers.Count -eq 0) -and (@($ExpectedRoles).Count -eq 0)) { $Result.helperNote = 'no helper running and none expected (driver pre-flight, disabled state or restart backoff; see the broker events)' }
}

function Get-PerfyPipeInstanceCount {
    <#
    .SYNOPSIS
    The current instance count of a named pipe (0 when it does not exist), from the pipe namespace listing,
    filtered to that name (the file system reports the instance count as the entry's length). The broker
    always keeps one listening instance, so 2 or more means a client is connected; its DACL admits only
    NT SERVICE\Perfy.
    #>
    [CmdletBinding()]
    [OutputType([int])]
    param([Parameter(Mandatory)][string]$Name)
    $entry = @(Get-ChildItem -LiteralPath '\\.\pipe\' -Force -ErrorAction Stop | Where-Object { $_.Name -ceq $Name })
    if ($entry.Count -eq 0) { return 0 }
    return [int]$entry[0].Length
}

function Get-PerfyBrokerPipeProblem {
    <#
    .SYNOPSIS
    SG3B-F11 precondition of a broker install or upgrade: the broker pipe name must be free unless the installed
    broker service runs (then the pipe is its own: it creates the first instance and only SYSTEM may add one).
    Any process can create the name while no broker runs; the broker would then refuse its start ("pipe in
    use"), StartServices fail and the upgrade roll back. Returns '' or the problem with the instance count. The
    name is found in the pipe namespace listing and never opened: a pipe server can impersonate its clients, so
    the elevated session does not connect to a squatter to learn its process id or owner.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [string]$Name = $script:PerfyBrokerPipe,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$BrokerService = 'PerfyBroker'
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if ((($Name -cne $script:PerfyBrokerPipe) -or ($BrokerService -cne 'PerfyBroker')) -and (Test-PerfyElevated)) { throw 'Name and BrokerService are for non-elevated tests only' }
    $n = Get-PerfyPipeInstanceCount -Name $Name
    if ($n -eq 0) { return '' }
    $broker = Get-PerfyServiceRuntime -Name $BrokerService -SettleSeconds 0
    if ($broker.exists -and ([string]$broker.state -ceq 'Running')) { return '' }
    return [string]::Format([System.Globalization.CultureInfo]::InvariantCulture, '\\.\pipe\{0} already exists ({1} instance(s)) while {2} is not running: another process holds the broker pipe name and the new broker would refuse its start. Find the holder from a non-elevated session (for example Get-ChildItem \\.\pipe\ filtered to the name, then the process that created it) and end it before the upgrade', $Name, $n, $BrokerService)
}

function Wait-PerfyBrokerClient {
    <#
    .SYNOPSIS
    Waits up to -TimeoutSeconds for the collector's connection to the broker pipe (2 or more instances; the
    collector retries with a backoff of up to 30 s). Returns {connected, instances, waitedSeconds}.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [string]$Name = $script:PerfyBrokerPipe,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 90
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Name'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        $n = Get-PerfyPipeInstanceCount -Name $Name
        if ($n -ge 2) { return [pscustomobject]@{ connected = $true; instances = $n; waitedSeconds = [int]$sw.Elapsed.TotalSeconds } }
        if ($sw.Elapsed.TotalSeconds -ge $TimeoutSeconds) { break }
        # DEC-121: a pipe listing costs milliseconds, so a 0.5 s poll ends the wait within 0.5 s of the connection.
        Start-Sleep -Milliseconds 500
    } while ($true)
    return [pscustomobject]@{ connected = $false; instances = $n; waitedSeconds = [int]$sw.Elapsed.TotalSeconds }
}

# DEC-121: the record the collector writes once it serves (host.rs: after its start checks, which come before RUNNING,
# B2-F06, and after it created its UI pipe, the last point at which a running collector still stops with an error).
$script:CollectorStartedText = 'INFO  host: service started'
# The shape of a package ProductVersion and of the collector's version (perfy_model::build, digits and dots); the
# ValidatePattern attributes below repeat it, as attributes take constants only.
$script:ProductVersionPattern = '\A[0-9]+(\.[0-9]+){0,5}\z'

function Test-PerfyCollectorStartRecord {
    <#
    .SYNOPSIS
    Whether a collector log line is the start record of the given build (R25-F02, R25-F03): after its 24-character
    UTC time the line continues, compared ordinally, with ' INFO  host: service started version="<Version> (' (the
    record's first field is perfy_model::build::version_text, '<version> (<commit or dev>)', quoted because it holds a
    space). With -Commit (the staged lint record's commit, 7 to 40 lowercase hexadecimal digits) the record must also
    name its first 7 digits, '<Version> (<7 digits>)"', so two development packages of the same hour (one
    ProductVersion, ICE61 AllowSameVersionUpgrades) are told apart (R25b-F03). A line that only contains the text
    elsewhere, or a record of another build, is not it. Pure.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param(
        [AllowEmptyString()][AllowNull()][string]$Line,
        [Parameter(Mandatory)][ValidatePattern('\A[0-9]+(\.[0-9]+){0,5}\z')][string]$Version,
        [ValidatePattern('\A([0-9a-f]{7,40})?\z')][string]$Commit = ''
    )
    # ValidatePattern ignores case: the commit must be lowercase, as the record writes it.
    if ($Commit -cnotmatch '\A([0-9a-f]{7,40})?\z') { throw ('Commit is not 7 to 40 lowercase hexadecimal digits: ' + $Commit) }
    if ([string]::IsNullOrEmpty($Line) -or ($Line.Length -le 24) -or ($null -eq (Get-PerfyLogLineTime -Line $Line))) { return $false }
    $expected = ' ' + $script:CollectorStartedText + ' version="' + $Version + ' ('
    if ($Commit -ne '') { $expected = $expected + $Commit.Substring(0, 7) + ')"' }
    return $Line.Substring(24).StartsWith($expected, [System.StringComparison]::Ordinal)
}
# The bound of the wait for that record: the former fixed settle of the upgrade step.
$script:ServiceStartedSeconds = 20

function Wait-PerfyServiceStarted {
    <#
    .SYNOPSIS
    The collector's state after an upgrade without a fixed settle (DEC-121, B2-F06): reads the Perfy service (CIM)
    and its process start, waits up to -Seconds (20, the former fixed settle) for the collector's
    'INFO  host: service started' log record of build -Version (the staged ProductVersion) and, with -Commit, of the
    staged commit (R25b-F03), written at or after that start (Test-PerfyCollectorStartRecord, R25-F02, R25-F03),
    polling every -PollMilliseconds (500),
    and reads the service again as soon as the record is there. The collector writes the record after its start
    checks and after it created its UI pipe, so a service that still runs as the same process then has passed every
    point at which it can refuse its start. Returns {runtime (the second read), firstProcessId, processStart,
    startedRecord, waitedSeconds}; Get-PerfyServiceStartedProblem judges it. -Read (the service read), -StartOf
    (the process start read), -LogFolder and -PollMilliseconds are the test seams, and -Seconds other than 20 is
    refused in an elevated session.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][ValidatePattern('\A[0-9]+(\.[0-9]+){0,5}\z')][string]$Version,
        [ValidatePattern('\A([0-9a-f]{7,40})?\z')][string]$Commit = '',
        [ValidateRange(0, 120)][int]$Seconds = $script:ServiceStartedSeconds,
        [scriptblock]$Read = $null,
        [scriptblock]$StartOf = $null,
        [string]$LogFolder = $script:PerfyLogFolder,
        [ValidateRange(10, 5000)][int]$PollMilliseconds = 500
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read', 'StartOf', 'LogFolder', 'PollMilliseconds'
    # ValidatePattern ignores case: the commit must be lowercase, as the record writes it.
    if ($Commit -cnotmatch '\A([0-9a-f]{7,40})?\z') { throw ('Commit is not 7 to 40 lowercase hexadecimal digits: ' + $Commit) }
    if ((Test-PerfyElevated) -and ($Seconds -ne $script:ServiceStartedSeconds)) { throw 'Seconds other than 20 is for non-elevated tests only' }
    if ($null -eq $Read) { $Read = { Get-PerfyServiceRuntime -SettleSeconds 0 } }
    if ($null -eq $StartOf) { $StartOf = { param($Id) Get-PerfyProcessStartUtc -Id $Id } }
    $first = & $Read
    $id = if ([bool]$first['exists']) { [int]$first['processId'] } else { 0 }
    $startText = if ($id -gt 0) { [string](& $StartOf $id) } else { '' }
    $start = Get-PerfyLogLineTime -Line $startText
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $found = $false
    if ($null -ne $start) {
        $logArgument = @{ Since = $start; Text = $script:CollectorStartedText }
        if ($PSBoundParameters.ContainsKey('LogFolder')) { $logArgument.Folder = $LogFolder }
        while ($true) {
            if (@(Get-PerfyCollectorLogLine @logArgument | Where-Object { Test-PerfyCollectorStartRecord -Line $_ -Version $Version -Commit $Commit }).Count -gt 0) { $found = $true; break }
            if ($clock.Elapsed.TotalSeconds -ge $Seconds) { break }
            Start-Sleep -Milliseconds $PollMilliseconds
        }
    }
    $runtime = & $Read
    $build = if ($Commit -ne '') { $Version + ' (' + $Commit.Substring(0, 7) + ')' } else { $Version }
    return [ordered]@{ runtime = $runtime; firstProcessId = $id; processStart = $startText; version = $build; startedRecord = $found; waitedSeconds = [int]$clock.Elapsed.TotalSeconds; seconds = $Seconds }
}

function Get-PerfyServiceStartedProblem {
    <#
    .SYNOPSIS
    The problems of the collector's state after an upgrade (Wait-PerfyServiceStarted's record, DEC-121): the service
    exists, runs as NT SERVICE\Perfy, its process start was read, it logged 'host: service started' since that start
    within the bound, and it is still the same process (a collector that stopped after RUNNING and was restarted by
    the failure actions has another process ID). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Started)
    $out = New-Object System.Collections.ArrayList
    $r = $Started['runtime']
    if (($null -eq $r) -or -not [bool]$r['exists']) {
        $null = $out.Add('the Perfy service does not exist')
        return [string[]]@($out)
    }
    if ([string]$r['state'] -cne 'Running') { $null = $out.Add('the Perfy service is ' + [string]$r['state'] + ', not Running') }
    if ([string]$r['startName'] -cne 'NT SERVICE\Perfy') { $null = $out.Add('the Perfy service runs as ' + [string]$r['startName'] + ', not NT SERVICE\Perfy') }
    if ($null -eq (Get-PerfyLogLineTime -Line ([string]$Started['processStart']))) {
        $null = $out.Add('the start time of the collector process was not read, so its start record cannot be told from the old build''s')
    }
    elseif (-not [bool]$Started['startedRecord']) {
        $null = $out.Add('the collector logged no ''host: service started'' record of version ' + [string]$Started['version'] + ' within ' + [string]$Started['seconds'] + ' s of its start')
    }
    if ([int]$r['processId'] -ne [int]$Started['firstProcessId']) {
        $null = $out.Add('the collector process changed from PID ' + [string]$Started['firstProcessId'] + ' to ' + [string]$r['processId'] + ' (it stopped and was restarted)')
    }
    return [string[]]@($out)
}

function Get-PerfyUpgradeProblem {
    <#
    .SYNOPSIS
    MSI-T4 (architecture.md 7.6) on the pre- and post-state of a major upgrade: exactly one product before and
    one after, a different ProductCode (the new package's); the reader kept; the memberships of 558 and 559 as
    before (unless FrameTiming changed); every name in the data folder kept, except the FZ-6 rename:
    perfy.v0.db and its -wal, -shm and -journal may become perfy.db when perfy.db did not exist before.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Before,
        [Parameter(Mandatory)][System.Collections.IDictionary]$After,
        [Parameter(Mandatory)][string]$NewProductCode
    )
    $out = New-Object System.Collections.ArrayList
    if (@($Before.products).Count -ne 1) { $null = $out.Add('products before the upgrade: ' + (@($Before.products) -join ',')) }
    if ((@($After.products) -join ',') -cne $NewProductCode) { $null = $out.Add('products after the upgrade: ' + (@($After.products) -join ',') + ', not ' + $NewProductCode) }
    if (@($Before.products) -ccontains $NewProductCode) { $null = $out.Add('the package ProductCode was installed before: not a major upgrade') }
    $readerBefore = if ($null -ne $Before.perfyKey) { $Before.perfyKey.reader } else { '' }
    $readerAfter = if ($null -ne $After.perfyKey) { $After.perfyKey.reader } else { '' }
    if ($readerBefore -cne $readerAfter) { $null = $out.Add('ReaderSid changed from ' + $readerBefore + ' to ' + $readerAfter) }
    foreach ($g in 'S-1-5-32-558', 'S-1-5-32-559') {
        $b = $Before.memberships[$g]
        $a = $After.memberships[$g]
        if ($null -eq $a -or $null -eq $b -or [bool]$a.member -ne [bool]$b.member) { $null = $out.Add('the membership in ' + $g + ' changed') }
    }
    foreach ($name in @($Before.dataFiles)) {
        if (@($After.dataFiles) -ccontains $name) { continue }
        # FZ-6: the first v1 service renames perfy.v0.db (and its log files) to perfy.db at start, and only when
        # perfy.db was absent (N2 review L1); only the files that rename moves are accepted (L2).
        $moved = @('perfy.v0.db', 'perfy.v0.db-wal', 'perfy.v0.db-shm', 'perfy.v0.db-journal')
        if ($moved -ccontains $name -and @($Before.dataFiles) -cnotcontains 'perfy.db' -and @($After.dataFiles) -ccontains 'perfy.db') { continue }
        $null = $out.Add('the data file ' + $name + ' is gone')
    }
    return [string[]]@($out)
}

function Get-PerfyMsiLogProblem {
    <#
    .SYNOPSIS
    MSI-T4 and SG2-23 evidence from the verbose log of an upgrade (the removal of the old product logs into the
    same file): each of -Ran was started ("Doing action: <name>"), none of -NotRan was, and each of -NotRan was
    skipped at least once with a false condition.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][AllowEmptyString()][string]$Text,
        [string[]]$Ran = @('PerfyConfigure', 'PerfyFrameTimingOn', 'PerfyBrokerOn', 'PerfyCommit'),
        [string[]]$NotRan = @('PerfyUnconfigure', 'PerfyUnconfigureRollback', 'PerfyPurge')
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Ran', 'NotRan'
    $out = New-Object System.Collections.ArrayList
    foreach ($a in $Ran) {
        if (-not ([regex]::IsMatch($Text, ('Doing action: ' + [regex]::Escape($a) + '\r?$'), 'Multiline'))) { $null = $out.Add($a + ' did not run') }
    }
    foreach ($a in $NotRan) {
        if ([regex]::IsMatch($Text, ('Doing action: ' + [regex]::Escape($a) + '\r?$'), 'Multiline')) { $null = $out.Add($a + ' ran') }
        if (-not $Text.Contains('Skipping action: ' + $a + ' (condition is false)')) { $null = $out.Add($a + ' was not skipped by its condition') }
    }
    return [string[]]@($out)
}

# #145: the EventMessageFile both Perfy event sources register, as the installer writes it (REG_EXPAND_SZ, read
# unexpanded).
$script:PerfyEventMessageFile = '%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll'

# #145: the Application log's events of the Perfy sources, read raw. Windows cannot format them: the message files
# the sources register had no message table (error 1813, "The specified resource type cannot be found in the image
# file"), and Get-WinEvent, which formats every event, throws on them. The inserted strings and the numeric level need
# no formatting.
function Read-PerfyApplicationEvent {
    <#
    .SYNOPSIS
    The events of -LogName (the Application log; another only in tests) that match -XPath, newest first, at most
    -Max: id, level (as a word from its number), time (UTC, invariant) and the inserted strings joined by " | ". Read
    with EventLogReader, without message formatting. Throws when the log cannot be read, whatever the caller's
    error preference.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param(
        [Parameter(Mandatory)][string]$XPath,
        [Parameter(Mandatory)][ValidateRange(1, 10000)][int]$Max,
        [ValidateSet('Application', 'Security')][string]$LogName = 'Application'
    )
    # Review M2: a failed read throws whatever the caller's error preference (a .NET error in a statement would
    # otherwise end only that statement, and an empty list could clear a hold).
    try {
        $query = New-Object -TypeName System.Diagnostics.Eventing.Reader.EventLogQuery -ArgumentList $LogName, ([System.Diagnostics.Eventing.Reader.PathType]::LogName), $XPath -ErrorAction Stop
        $query.ReverseDirection = $true
        $reader = New-Object -TypeName System.Diagnostics.Eventing.Reader.EventLogReader -ArgumentList $query -ErrorAction Stop
    }
    catch { throw }
    $out = New-Object -TypeName System.Collections.ArrayList
    try {
        while ($out.Count -lt $Max) {
            $e = $reader.ReadEvent()
            if ($null -eq $e) { break }
            try {
                $level = switch ([int]$e.Level) { 1 { 'Critical' } 2 { 'Error' } 3 { 'Warning' } 4 { 'Information' } 5 { 'Verbose' } default { 'Level ' + [string]$e.Level } }
                $time = if ($null -eq $e.TimeCreated) { '' } else { $e.TimeCreated.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', [System.Globalization.CultureInfo]::InvariantCulture) }
                $null = $out.Add([ordered]@{ id = $e.Id; level = $level; timeUtc = $time; text = (@($e.Properties | ForEach-Object { [string]$_.Value }) -join ' | ') })
            }
            finally { $e.Dispose() }
        }
    }
    catch { throw }
    finally { $reader.Dispose() }
    return @($out.ToArray())
}

function Get-PerfyBrokerEvent {
    <#
    .SYNOPSIS
    The PerfyBroker events of the Application log written since -Since (filtered by provider and time, at
    most 50), for the review: id, level, time (UTC, invariant) and message text.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][datetime]$Since)
    # An XPath filter: a provider name in -FilterHashtable must be registered, which PerfyBroker is not before the install.
    $utc = $Since.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $xpath = "*[System[Provider[@Name='PerfyBroker'] and TimeCreated[@SystemTime>='" + $utc + "']]]"
    # #145: a read that fails is named in the review, not returned as no event (it was silent before).
    try { return @(Read-PerfyApplicationEvent -XPath $xpath -Max 50) }
    catch { return @([ordered]@{ id = 0; level = 'Error'; timeUtc = ''; text = 'the PerfyBroker events could not be read: ' + $_.Exception.Message }) }
}

# ADM-SR-07: the most error events Get-PerfyBrokerHoldEvent reads; a read that returns this many may have lost the
# broker's own event behind forged ones, so it counts as a hold (Get-PerfyUnwrittenHoldProblem).
$script:BrokerHoldEventCap = 200

function Get-PerfyBrokerHoldEvent {
    <#
    .SYNOPSIS
    ADM-SR-01: the PerfyBroker error events (id 3) of the running broker process, newest first, at most
    $script:BrokerHoldEventCap (200): those written since its start (CIM creation time; since the last boot when that
    cannot be read). They carry the evidence of a safety stop the broker holds in memory because it could not write
    its mark (Get-PerfyUnwrittenHoldProblem). Empty when the broker does not run. A log read that fails for another
    reason than "no event" stops the caller. The Application log is writable by interactive users, so these events
    can be forged (ADM-SR-07): they may only block a step, never clear a hold. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param()
    $runtime = Get-PerfyServiceRuntime -Name 'PerfyBroker' -SettleSeconds 0
    if ((-not [bool]$runtime['exists']) -or ([int]$runtime['processId'] -le 0)) { return @() }
    $since = Get-PerfyLogLineTime -Line (Get-PerfyProcessStartUtc -Id ([int]$runtime['processId']))
    if ($null -eq $since) {
        Import-Module ($PSHOME + '\Modules\CimCmdlets')
        $since = ([datetime](Get-CimInstance -ClassName Win32_OperatingSystem -ErrorAction Stop).LastBootUpTime).ToUniversalTime()
    }
    $utc = $since.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $xpath = "*[System[Provider[@Name='PerfyBroker'] and (EventID=3) and TimeCreated[@SystemTime>='" + $utc + "']]]"
    # #145: read raw (no message formatting); no matching event is an empty list, a failed read throws.
    return @(Read-PerfyApplicationEvent -XPath $xpath -Max $script:BrokerHoldEventCap)
}

function Get-PerfyUnwrittenHoldProblem {
    <#
    .SYNOPSIS
    ADM-SR-01, ADM-SR-07 (BC-2862): the safety stops the running broker may hold only in memory. A source (rmsdk,
    pawnio) with an error event "<source>: the disabled state could not be persisted ..." among -Events (the
    running broker's error events, Get-PerfyBrokerHoldEvent) is a hold unless its mark (RmsdkDisabled, PawnioDisabled)
    is in -Marks (Get-PerfyDisabledMark: HKLM\SOFTWARE\Perfy read now, admin-only). Whether the stop is recorded comes
    only from that key, never from an event: the Application log can be forged, so an event may block a step but never
    clear a hold. -Events of -Cap (200) or more is a hold too: the read may have lost the broker's own event behind
    forged ones. A broker restart would end a hold and start the helper whose side effect was detected, and deleting
    the mark cannot end it, so the upgrade and pawnio-reenable steps refuse to run; the events count from the broker's
    start, so a hold whose mark was deleted later keeps the steps blocked until the broker restarts (fail closed).
    -Source limits the sources judged (pawnio-reenable judges pawnio only). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][AllowEmptyCollection()][object[]]$Events = @(),
        [AllowNull()][System.Collections.IDictionary]$Marks = $null,
        [ValidateSet('rmsdk', 'pawnio')][string[]]$Source = @('rmsdk', 'pawnio'),
        [ValidateRange(1, 100000)][int]$Cap = $script:BrokerHoldEventCap
    )
    $out = New-Object System.Collections.ArrayList
    $blocked = 'this check stays failed until the broker restarts (its events count from its start). Make HKLM\SOFTWARE\Perfy writable for SYSTEM so that the broker records the mark (it retries at every recheck), then run the step again; or restart PerfyBroker yourself, knowing that the helper then starts again'
    $list = @(@($Events) | Where-Object { $null -ne $_ })
    if ($list.Count -ge $Cap) {
        $null = $out.Add('the broker''s error events since its start reach the read''s cap of ' + $Cap + ', so a safety stop it holds only in memory cannot be ruled out (ADM-SR-07); ' + $blocked)
    }
    foreach ($one in @($Source)) {
        $mark = @($script:PerfyDisabledMarks.Keys | Where-Object { [string]$script:PerfyDisabledMarks[$_]['source'] -ceq $one })[0]
        if (($null -ne $Marks) -and $Marks.Contains($mark)) { continue }
        foreach ($e in $list) {
            $text = [string]$e['text']
            if ($text.StartsWith($one + ': ', [System.StringComparison]::Ordinal) -and $text.Contains('the disabled state could not be persisted')) {
                $null = $out.Add('the broker may hold a ' + $one + ' safety stop in memory that it could not write (event of ' + [string]$e['timeUtc'] + ', and ' + $mark + ' is not in HKLM\SOFTWARE\Perfy): a broker restart would end it and start the helper again, and deleting the mark cannot end it; ' + $blocked)
                break
            }
        }
    }
    return [string[]]@($out)
}

function Assert-PerfyNoUnwrittenHold {
    <#
    .SYNOPSIS
    ADM-SR-01: throws the problems of Get-PerfyUnwrittenHoldProblem over -Events (the broker's error events) and
    -Marks (the marks in HKLM\SOFTWARE\Perfy now), so a step stops before it changes anything while the broker may
    hold a safety stop it could not record.
    #>
    [CmdletBinding()]
    param(
        [AllowNull()][AllowEmptyCollection()][object[]]$Events = @(),
        [AllowNull()][System.Collections.IDictionary]$Marks = $null
    )
    $problems = @(Get-PerfyUnwrittenHoldProblem -Events $Events -Marks $Marks)
    if ($problems.Count -gt 0) { throw ($problems -join '; ') }
}

function Get-PerfyRmsdkEvidence {
    <#
    .SYNOPSIS
    The broker's review evidence (SG3B-F05, Q4 option B) from its events (Get-PerfyBrokerEvent, newest first) for
    one helper source (-Source rmsdk, the default, or pawnio, SG5-F11): running (an event 1 "<source>: Running
    after a passed side-effect check (...)"), the helper's evidence of the newest one (modules, privileges), state
    (the text of the newest event 1 of that source: its last state; the two sources' events interleave),
    admitted (an event 2 "broker: client admitted (...)") and held (item 473, review R-2: the texts of the events 5
    "<source>: the <bus> is held after ..." newer than the newest verified start, newest first, at most 10: a bus the
    PawnIO helper holds after its failed cycles while the source stays Running), starts (the number of verified
    starts read) and startAt (the newest one's timeUtc): a wait restarts its hold window when they change (final
    review of items 472 and 473, finding 1). Evidence only: Perfy never reads its state from the log (AR8).
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [AllowEmptyCollection()][object[]]$Events = @(),
        [ValidateSet('rmsdk', 'pawnio')][string]$Source = 'rmsdk'
    )
    $out = [ordered]@{ source = $Source; running = $false; modules = $null; privileges = ''; state = ''; admitted = $false; held = New-Object System.Collections.ArrayList; starts = 0; startAt = '' }
    foreach ($e in @($Events)) {
        $text = [string]$e.text
        # Newest first: an event 5 before the newest verified start was found is newer than it.
        if (([int]$e.id -eq 5) -and (-not $out.running) -and ($out.held.Count -lt 10) -and $text.StartsWith($Source + ': ', [System.StringComparison]::Ordinal)) {
            $null = $out.held.Add($text)
        }
        if (([int]$e.id -eq 1) -and $text.StartsWith($Source + ': ', [System.StringComparison]::Ordinal)) {
            if ($out.state -eq '') { $out.state = $text }
            # The supervisor may append the foreign changes it ignored (BC-2512) and how many earlier state events its budget left out (SG5-F10).
            $m = [regex]::Match($text, '\A' + $Source + ': Running after a passed side-effect check \(modules=([0-9]{1,6}); privileges=([A-Za-z,]*)\)(; foreign changes ignored: .+)?( \([0-9]{1,6} earlier state events left out\))?\z')
            if ($m.Success) { $out.starts++ }
            if ($m.Success -and -not $out.running) {
                $out.running = $true
                # A dictionary without the key reads as '' (StrictMode refuses a missing property).
                $out.startAt = if ($e -is [System.Collections.IDictionary]) { [string]$e['timeUtc'] } else { [string]$e.timeUtc }
                $out.modules = [int]::Parse($m.Groups[1].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                $out.privileges = $m.Groups[2].Value
            }
        }
        if (([int]$e.id -eq 2) -and $text.StartsWith('broker: client admitted (', [System.StringComparison]::Ordinal)) { $out.admitted = $true }
    }
    return $out
}

function Get-PerfyPawnioHelperJudgement {
    <#
    .SYNOPSIS
    pawnio-helper-running of msi-upgrade: {ok, detail} from the problems of the PawnIO helper evidence
    (Get-PerfyHelperRunningProblem). With -Routine (an upgrade without -WithPawnio, PawnIO configured and its driver
    running) a held bus is recorded in the detail, not failed: a bus that fails at every start (item 472) would
    fail every routine upgrade although the upgrade changed nothing (review R472 of the fix of finding 2); the
    PawnIO steps (-WithPawnio, pawnio-reenable) still fail on it.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Evidence,
        [AllowNull()][System.Collections.IDictionary]$Driver,
        [switch]$Routine,
        [switch]$ContendedSeen
    )
    $held = 'the pawnio helper holds a bus'
    $problems = @(Get-PerfyHelperRunningProblem -Evidence $Evidence -Driver $Driver)
    $holds = @(if ($Routine) { $problems | Where-Object { ([string]$_).StartsWith($held, [System.StringComparison]::Ordinal) } })
    $p = @($problems | Where-Object { -not ($Routine -and ([string]$_).StartsWith($held, [System.StringComparison]::Ordinal)) })
    $detail = if ($p.Count -gt 0) { $p -join '; ' } else { Get-PerfyHelperRunningDetail -Evidence $Evidence }
    if (($p.Count -eq 0) -and $ContendedSeen) { $detail += '; a contended state was seen and recovered (BC-350)' }
    if ($holds.Count -gt 0) { $detail += '; recorded, not judged in a routine upgrade: ' + ($holds -join '; ') }
    return [ordered]@{ ok = ($p.Count -eq 0); detail = $detail }
}

function Get-PerfyHelperRunningProblem {
    <#
    .SYNOPSIS
    SG3B-F05: problems of the helper evidence (Get-PerfyRmsdkEvidence, of either source: the rmsdk helper with
    the Ryzen Master driver, the PawnIO helper with the PawnIO driver, SG5-F11). While the pinned driver runs, the
    helper must have reached Running
    after a passed side-effect check, holding SeChangeNotifyPrivilege only (SG3b-03), and the newest state event
    must still be Running (SG5-F10: a later Unavailable or Disabled state is not hidden by the verified start),
    except an outside read failure (Test-PerfyEvidenceOutside, HELPER-OUTSIDE) and the records of zeros of the rmsdk
    helper (Test-PerfyEvidenceUnfilled, item 292): the helper started, passed its check and retries, and the state
    is recorded with a note that says what it proves (Get-PerfyHelperRunningDetail). With the driver not running
    the broker reports DriverNotRunning and starts no helper: no problem, the state is recorded. Item 473, review
    R-2: a bus the PawnIO helper holds after the verified start (an event 5 in held) is a problem too, the source
    staying Running: since item 472 a bus that fails at every start no longer keeps the helper from Running, and the
    hold is the only trace of it besides its earlier Unavailable states.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Evidence,
        [AllowNull()][System.Collections.IDictionary]$Driver
    )
    $out = New-Object System.Collections.ArrayList
    $source = if ($Evidence.Contains('source')) { [string]$Evidence.source } else { 'rmsdk' }
    $driverRuns = ($null -ne $Driver) -and [bool]$Driver['exists'] -and ([string]$Driver['state'] -ceq 'Running')
    if ($driverRuns -and -not $Evidence.running) {
        $last = if ([string]$Evidence.state -ne '') { [string]$Evidence.state } else { 'no ' + $source + ' event' }
        $null = $out.Add('the ' + $source + ' helper never reached Running while the driver ran; last state: ' + $last)
    }
    if ($Evidence.running -and ([string]$Evidence.privileges -cne 'SeChangeNotifyPrivilege')) {
        $null = $out.Add('the helper holds privileges ' + [string]$Evidence.privileges + ', not SeChangeNotifyPrivilege only')
    }
    if ($Evidence.running -and -not ([string]$Evidence.state).StartsWith($source + ': Running', [System.StringComparison]::Ordinal) -and -not (Test-PerfyEvidenceOutside -Evidence $Evidence) -and -not (Test-PerfyEvidenceUnfilled -Evidence $Evidence)) {
        $null = $out.Add('the newest ' + $source + ' state after the verified start is not Running: ' + [string]$Evidence.state)
    }
    $held = @(if ($Evidence.Contains('held')) { $Evidence.held | Where-Object { $null -ne $_ } })
    if ($Evidence.running -and ($held.Count -gt 0)) {
        $more = if ($held.Count -gt 1) { ' (and ' + ($held.Count - 1).ToString([System.Globalization.CultureInfo]::InvariantCulture) + ' more)' } else { '' }
        $null = $out.Add('the ' + $source + ' helper holds a bus after the verified start: ' + [string]$held[0] + $more)
    }
    return [string[]]@($out)
}

function Test-PerfyEvidenceOutside {
    <#
    .SYNOPSIS
    HELPER-OUTSIDE (BC-2911): whether the newest state event of a helper source (Get-PerfyRmsdkEvidence) is a read
    failure caused outside the installation, after a verified start. An allow-list, because Unavailable (Transient)
    is also the broker's reason for a helper that crashed or broke the protocol (review M1 of #154): only
    "<source>: Unavailable (Contended)" (another tool holds the bus, DEC-118) and the two non-fatal read failures of
    the rmsdk helper, "rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(" (the SDK returned an error status) and
    "...: GetCPUParameters: not readings (" (a record with limits no CPU has beside readings, #152), both seen while
    AMD Software's CPUMetricsServer.exe holds the SDK. That prefix starts every refusal of the helper's judge
    (rmsdk_helper::NOT_READINGS; a test of that module checks this list for it). It also starts the statuses of the
    records the helper skips, whose cause is not established: the records of zeros (item 292; the #152 record itself,
    its every value 0, is one) and the records with a value outside its range (item 301). Those are
    Test-PerfyEvidenceUnfilled's, not outside failures (item 292 follow-up review L-2). The helper is alive and retries, so an install or re-enable step
    records the state instead of failing. A structured exception (Seh), an exit, a protocol breach, every other
    Transient detail, Disabled, CrashLoop, Hung and Panicked still fail (SG5-F10). Pure.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([AllowNull()][System.Collections.IDictionary]$Evidence)
    if (($null -eq $Evidence) -or -not [bool]$Evidence.running) { return $false }
    if (Test-PerfyEvidenceUnfilled -Evidence $Evidence) { return $false }
    $source = if ($Evidence.Contains('source')) { [string]$Evidence.source } else { 'rmsdk' }
    $state = [string]$Evidence.state
    $allowed = @($source + ': Unavailable (Contended)')
    if ($source -ceq 'rmsdk') {
        $allowed += 'rmsdk: Unavailable (Transient): GetCPUParameters: Sdk('
        $allowed += 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings ('
    }
    foreach ($prefix in $allowed) {
        if ($state.StartsWith($prefix, [System.StringComparison]::Ordinal)) { return $true }
    }
    return $false
}

# Item 292 (follow-up review L-2): the start of the state events of the records of zeros the rmsdk helper skips, a
# record ("...(every reading 0)") and the end of a run of them at its bound ("...(every reading 0 for 1800 s)"):
# "rmsdk: Unavailable (Transient): " and the helper's rmsdk_helper::ZEROS, which a test of that module and the
# upgrade behaviour test compare with this text.
$script:PerfyZerosState = 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0'
# Item 301: the start of the state event of the end of a run of skipped records whose last one held a value outside its
# range ("...(values out of range for 1800 s)"), "rmsdk: Unavailable (Transient): " and the helper's
# rmsdk_helper::OUT_OF_RANGE; and the start of every refusal's state event, rmsdk_helper::NOT_READINGS. The same
# tests compare these texts.
$script:PerfyOutOfRangeState = 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings (values out of range'
$script:PerfyNotReadingsState = 'rmsdk: Unavailable (Transient): GetCPUParameters: not readings ('
# Item 301: what follows PerfyNotReadingsState in the state event of a record the helper skips for a value outside its
# range: a reading or clock setting (a name without " limit ", its value, one of the judgement's units; item 304: a
# reading of 0 in a field the CPU reports has this form, "Tctl 0 C"), or a limit
# above its ceiling (its name, value and unit, then "too high") or a single TDC, EDC or cHTC limit below 0 (then
# "below 0", item 305; a PPT limit below 0 is a failed read). A limit below 1 beside readings (#152), a name with
# " limit " and neither mark, is a failed read
# (Test-PerfyEvidenceOutside). A test of the rmsdk helper checks the helper's texts against this form.
# Item 306: the start of the state event of a source held after two runs ended on records refused for the same field
# (DEC-222): "rmsdk: Unavailable (NotSupported): " and the refused record's detail without "GetCPUParameters: ",
# then the daily start, supervisor::HOLD_SUFFIX ("...(SoC voltage 2.3 V); retried in 24 h"). A test of the
# supervisor compares these texts.
$script:PerfyHoldState = 'rmsdk: Unavailable (NotSupported): not readings ('
$script:PerfyHoldSuffix = '; retried in 24 h'
$script:PerfyOutOfRangeRecord = '(?:(?![A-Za-z ]* limit )[A-Za-z][A-Za-z ]* [^ ()]+ (?:C|W|A|V|MHz)|[A-Za-z]+ limit [^ ()]+ [A-Za-z]+ too high|(?:TDC|EDC|HTC) limit [^ ()]+ [A-Za-z]+ below 0)\)'

function Test-PerfyEvidenceUnfilled {
    <#
    .SYNOPSIS
    Item 292 (follow-up review L-2) and item 301: whether the newest state event of the rmsdk source
    (Get-PerfyRmsdkEvidence) says that the helper's newest records were records it skips, which are not readings: the
    SDK returned success without filling its record ("rmsdk: Unavailable (Transient): GetCPUParameters: not readings
    (every reading 0)"), or with a value outside its range ("...(SoC voltage 2.3 V)", "...(EDC limit 1.8e6 A too
    high)", "...(TDC limit -2.0 A below 0)", item 305) or a reading of 0 in a field the CPU reports ("...(Tctl 0 C)",
    item 304), or a run of them reached its
    bound and the helper ends to initialise the SDK again ("...(every reading 0
    for 1800 s)", "...(values out of range for 1800 s)"), or two such runs ended on the same field and the broker
    holds the source until a resume, its next start or its daily start ("rmsdk: Unavailable (NotSupported): not
    readings (SoC voltage 2.3 V); retried in 24 h", item 306); each may carry the event budget's count. Runs of records of
    zeros ended on their own after up to 21 minutes, and the cause of such records is not established, so the state
    proves no reading and says nothing about the installation. Another source, or any other text, is not. Pure.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([AllowNull()][System.Collections.IDictionary]$Evidence)
    if ($null -eq $Evidence) { return $false }
    $source = if ($Evidence.Contains('source')) { [string]$Evidence.source } else { 'rmsdk' }
    if ($source -cne 'rmsdk') { return $false }
    $budget = '( \([0-9]{1,6} earlier state events left out\))?\z'
    $patterns = @(
        ('\A' + [regex]::Escape($script:PerfyZerosState) + '(\)| for [0-9]{1,6} s\))' + $budget),
        ('\A' + [regex]::Escape($script:PerfyOutOfRangeState) + ' for [0-9]{1,6} s\)' + $budget),
        ('\A' + [regex]::Escape($script:PerfyNotReadingsState) + $script:PerfyOutOfRangeRecord + $budget),
        ('\A' + [regex]::Escape($script:PerfyHoldState) + '(?:' + $script:PerfyOutOfRangeRecord + '|values out of range for [0-9]{1,6} s\))' + [regex]::Escape($script:PerfyHoldSuffix) + $budget)
    )
    $state = [string]$Evidence.state
    foreach ($pattern in $patterns) {
        if ([regex]::IsMatch($state, $pattern)) { return $true }
    }
    return $false
}

function Get-PerfyHelperRunningDetail {
    <#
    .SYNOPSIS
    The detail of a passed helper-running step: "last state: <state>", and the note that the state is recorded, not
    failed, so the result still says that the readings are missing: for an outside read failure
    (Test-PerfyEvidenceOutside) that its cause is outside the installation, for skipped records after a verified
    start (records of zeros or with a value outside its range, Test-PerfyEvidenceUnfilled, item 292 follow-up review
    L-2, item 301) that no reading is proven and the cause is not established. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Evidence)
    $detail = 'last state: ' + [string]$Evidence.state
    if ([bool]$Evidence.running -and (Test-PerfyEvidenceUnfilled -Evidence $Evidence)) {
        $detail += '; recorded, not failed: the helper started and passed its check, but its newest records are not readings (records of zeros, or a value outside its range), which it skips (items 292 and 301), so no reading is proven; their cause is not established'
    }
    elseif (Test-PerfyEvidenceOutside -Evidence $Evidence) {
        $detail += '; recorded, not failed: the helper started and passed its check, and its reads fail for a reason outside the installation (HELPER-OUTSIDE)'
    }
    return $detail
}

function Get-PerfyReadingsProof {
    <#
    .SYNOPSIS
    Integration security review I5: whether a helper's readings are proven by its broker events
    (Get-PerfyRmsdkEvidence): a verified start and a newest state that is a Running one, confirmed by the wait that
    read them (-Confirmed: the newest state was a Running one at every poll for two read periods, Wait-PerfyBrokerEvidence
    and Wait-PerfyHelperEvidence; integration follow-up review SR-01: the rmsdk helper reports Running before its first
    read, so the poll that first sees it proves no reading). A step that records a newest state of records the rmsdk
    helper skips (Test-PerfyEvidenceUnfilled) or of a read failure outside the installation (Test-PerfyEvidenceOutside)
    passes with a note, so its result also carries {proven, newestState}, which the reader of the result JSON checks:
    proven false with the newest state says that the step proved no reading. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([AllowNull()][System.Collections.IDictionary]$Evidence, [switch]$Confirmed)
    if ($null -eq $Evidence) { return [ordered]@{ proven = $false; newestState = '' } }
    $source = if ($Evidence.Contains('source')) { [string]$Evidence.source } else { 'rmsdk' }
    $state = [string]$Evidence.state
    $proven = [bool]$Confirmed -and [bool]$Evidence.running -and $state.StartsWith($source + ': Running', [System.StringComparison]::Ordinal)
    return [ordered]@{ proven = $proven; newestState = $state }
}

function Test-PerfyEvidenceContended {
    <#
    .SYNOPSIS
    BC-350: whether the newest state event of a helper source (Get-PerfyRmsdkEvidence) is the transient
    "<source>: Unavailable (Contended)": another monitoring tool holds the bus, and the helper retries and returns
    to Running (DEC-118). Any other Unavailable reason, or any other state, is not contended.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([AllowNull()][System.Collections.IDictionary]$Evidence)
    if ($null -eq $Evidence) { return $false }
    $source = if ($Evidence.Contains('source')) { [string]$Evidence.source } else { 'rmsdk' }
    return ([string]$Evidence.state).StartsWith($source + ': Unavailable (Contended)', [System.StringComparison]::Ordinal)
}

# Item 473, review R-2: how long the PawnIO helper's newest Running state must last before a wait ends, so that a bus
# held after the start is read. A bus whose detection fails at the start is held at its fourth failed cycle after it
# (MAX_FAILED_CYCLES 5, the start's failure included): the CPU after 4 s, the Super I/O after 8 s, the DIMMs after
# 20 s (periods 1, 2 and 5 s), and the helper's line that names it follows a quiet second later (RESUME_QUIET), which
# the broker writes as event 5; 25 s leaves a margin. Item 480: the perfy-broker test
# the_admin_scripts_hold_window_covers_the_latest_held_bus_line ties this value to those constants.
$script:PawnioHoldMilliseconds = 25000

function Wait-PerfyBrokerEvidence {
    <#
    .SYNOPSIS
    Waits up to -TimeoutSeconds for the broker events of a verified rmsdk helper start and an admitted collector
    (Get-PerfyRmsdkEvidence), and with -Pawnio for the verified PawnIO helper start too (SG5-F11), polling the
    Application log; returns {events, evidence, pawnio, waitedSeconds, contendedSeen, zerosSeen, confirmed} (pawnio
    $null without -Pawnio; contendedSeen the sources whose newest state was Unavailable (Contended) at some poll;
    zerosSeen whether the newest rmsdk state was one of skipped records at some poll). BC-350: while the newest
    state of a source is Unavailable (Contended) (transient, DEC-118), or the newest rmsdk state is one of skipped
    records (records of zeros or with a value outside its range, Test-PerfyEvidenceUnfilled, item 292 follow-up
    review L-2, item 301), the wait goes on for at most
    -ContendedSeconds more (5) from the first such poll, ends as soon as a newer Running state is the newest, and
    leaves a persisting state to Get-PerfyHelperRunningProblem and Get-PerfyHelperRunningDetail. Integration follow-up
    review SR-01: the rmsdk helper reports Running right after its Init and audit, before its first read, so a newest
    rmsdk state that is a Running one ends the wait only once it was the newest at every poll for -ConfirmMilliseconds
    (2000: two read periods of the helper, whose MIN_PERIOD is 1 s); the wait polls again then, past its timeout too,
    and confirmed says whether it was (Get-PerfyReadingsProof -Confirmed). A record refused meanwhile is the newest
    state at that poll. Item 473, review R-2: with -Pawnio, a newest PawnIO Running state also ends the wait only
    once it lasted the helper's hold window ($script:PawnioHoldMilliseconds, 25 s, or -ConfirmMilliseconds when it
    is passed), past the timeout too, so that the event 5 of a bus held after the start is among the events read.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][datetime]$Since,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 60,
        [switch]$Pawnio,
        [ValidateRange(0, 5)][int]$ContendedSeconds = 5,
        [scriptblock]$Read,
        [ValidateRange(1, 1000)][int]$PollMilliseconds = 1000,
        [ValidateRange(0, 10000)][int]$ConfirmMilliseconds = 2000
    )
    # BC-171: test seams only.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read', 'PollMilliseconds', 'ContendedSeconds', 'ConfirmMilliseconds'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $pawnioEvidence = $null
    $contendedSince = $null
    $seen = New-Object System.Collections.ArrayList
    $zerosSeen = $false
    $runningSince = $null
    $confirmed = $false
    $pawnioSince = $null
    $pawnioStart = ''
    $pawnioConfirm = if ($PSBoundParameters.ContainsKey('ConfirmMilliseconds')) { $ConfirmMilliseconds } else { $script:PawnioHoldMilliseconds }
    do {
        $events = @(if ($null -ne $Read) { & $Read $Since } else { Get-PerfyBrokerEvent -Since $Since })
        $evidence = Get-PerfyRmsdkEvidence -Events $events
        if ($Pawnio) { $pawnioEvidence = Get-PerfyRmsdkEvidence -Events $events -Source pawnio }
        # Item 473, review R-2: a newest PawnIO Running state lasts the hold window before the wait ends.
        $pawnioRunning = $Pawnio -and [bool]$pawnioEvidence.running -and ([string]$pawnioEvidence.state).StartsWith('pawnio: Running', [System.StringComparison]::Ordinal)
        # Final review of items 472 and 473, finding 1: a helper restarted inside the window (a new verified start)
        # restarts it, so that the new start's hold is read; the evidence judges the newest start only.
        $start = if ($Pawnio) { [string]$pawnioEvidence.startAt + '#' + [string]$pawnioEvidence.starts } else { '' }
        if (-not $pawnioRunning) { $pawnioSince = $null }
        # Review R472 of the fix: a new start restarts the window only until -TimeoutSeconds plus two windows, so that
        # start events written again and again (forged in the Application log, ADM-SR-07) cannot keep the step waiting.
        elseif (($null -eq $pawnioSince) -or (($start -cne $pawnioStart) -and ($sw.Elapsed.TotalMilliseconds -lt ($TimeoutSeconds * 1000.0 + 2 * $pawnioConfirm)))) { $pawnioSince = $sw.Elapsed.TotalMilliseconds }
        $pawnioStart = $start
        $pawnioHolding = $pawnioRunning -and (($sw.Elapsed.TotalMilliseconds - $pawnioSince) -lt $pawnioConfirm)
        $rmsdkContended = Test-PerfyEvidenceContended -Evidence $evidence
        $pawnioContended = $Pawnio -and (Test-PerfyEvidenceContended -Evidence $pawnioEvidence)
        $zeros = Test-PerfyEvidenceUnfilled -Evidence $evidence
        if ($rmsdkContended -and ($seen -notcontains 'rmsdk')) { $null = $seen.Add('rmsdk') }
        if ($pawnioContended -and ($seen -notcontains 'pawnio')) { $null = $seen.Add('pawnio') }
        if ($zeros) { $zerosSeen = $true }
        $contended = $rmsdkContended -or $pawnioContended -or $zeros
        if ($contended -and ($null -eq $contendedSince)) { $contendedSince = $sw.Elapsed.TotalSeconds }
        # Integration follow-up review SR-01: a newest Running state counts once it lasted -ConfirmMilliseconds.
        $running = [bool]$evidence.running -and ([string]$evidence.state).StartsWith('rmsdk: Running', [System.StringComparison]::Ordinal)
        if (-not $running) { $runningSince = $null }
        elseif ($null -eq $runningSince) { $runningSince = $sw.Elapsed.TotalMilliseconds }
        $confirmed = $running -and (($sw.Elapsed.TotalMilliseconds - $runningSince) -ge $ConfirmMilliseconds)
        $stop = (-not $contended) -and $evidence.running -and $evidence.admitted -and ((-not $Pawnio) -or $pawnioEvidence.running)
        if ($stop -and ($confirmed -or -not $running) -and -not $pawnioHolding) { break }
        $confirming = $stop -and ($running -or $pawnioHolding)
        if ((-not $confirming) -and ($sw.Elapsed.TotalSeconds -ge $TimeoutSeconds)) {
            if ((-not $contended) -or ($sw.Elapsed.TotalSeconds -ge ($contendedSince + $ContendedSeconds))) { break }
        }
        # DEC-121: one Application-log read takes about 0.2 s, so a 1 s poll ends the wait within 1 s of the events.
        # While confirming, the next poll comes when the first pending window (rmsdk's, PawnIO's) ends.
        $left = New-Object System.Collections.ArrayList
        if ($running -and -not $confirmed) { $null = $left.Add($runningSince + $ConfirmMilliseconds - $sw.Elapsed.TotalMilliseconds) }
        if ($pawnioHolding) { $null = $left.Add($pawnioSince + $pawnioConfirm - $sw.Elapsed.TotalMilliseconds) }
        $pause = if ($confirming -and ($left.Count -gt 0)) { [Math]::Max(1, [int][Math]::Ceiling(($left | Measure-Object -Minimum).Minimum)) } else { $PollMilliseconds }
        Start-Sleep -Milliseconds $pause
    } while ($true)
    return [pscustomobject]@{ events = $events; evidence = $evidence; pawnio = $pawnioEvidence; waitedSeconds = [int]$sw.Elapsed.TotalSeconds; contendedSeen = [string[]]@($seen); zerosSeen = $zerosSeen; confirmed = $confirmed }
}

function Get-PerfyHelperDisabledState {
    <#
    .SYNOPSIS
    The parts of HKLM\SOFTWARE\Perfy (SOFTWARE\Perfy, 64-bit view, read-only) for the re-enable step of -Source
    (DEC-154, DEC-176): {keyExists, <pawnioDir|rmsdkDir>, disabledPresent, disabledText}. The mark (PawnioDisabled,
    RmsdkDisabled) is the broker's record of a side effect (broker::settings): its text alone keeps the helper off
    until an administrator deletes the value.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][ValidateSet('pawnio', 'rmsdk')][string]$Source)
    # Review L2: ValidateSet ignores case, the comparisons downstream do not.
    $Source = $Source.ToLowerInvariant()
    $t = $script:PerfyHelperReenable[$Source]
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey($script:PerfyKey)
    $out = [ordered]@{ keyExists = $false }
    if ($null -eq $key) {
        $out[$t.dirKey] = ''
        $out.disabledPresent = $false
        $out.disabledText = ''
        return $out
    }
    try {
        $out.keyExists = $true
        $out[$t.dirKey] = [string]$key.GetValue($t.dirValue, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $out.disabledPresent = (@($key.GetValueNames()) -ccontains $t.mark)
        $out.disabledText = [string]$key.GetValue($t.mark, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        return $out
    }
    finally { $key.Dispose() }
}

function Get-PerfyPawnioDisabledState {
    <#
    .SYNOPSIS
    Get-PerfyHelperDisabledState -Source pawnio: {keyExists, pawnioDir, disabledPresent, disabledText}.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param()
    return Get-PerfyHelperDisabledState -Source pawnio
}

# UPGRADE-PRIOR-OFF (BC-2860): the broker's side-effect marks in HKLM\SOFTWARE\Perfy (broker::settings), the helper
# source each one keeps off, the upgrade step that judges that helper, and how the mark is cleared.
$script:PerfyDisabledMarks = [ordered]@{
    RmsdkDisabled  = [ordered]@{ source = 'rmsdk'; step = 'helper-running'; clear = 'run the staged step rmsdk-reenable to turn the Ryzen Master SDK back on' }
    PawnioDisabled = [ordered]@{ source = 'pawnio'; step = 'pawnio-helper-running'; clear = 'run the staged step pawnio-reenable to turn PawnIO back on' }
}

# DEC-154, DEC-176 (3): what the re-enable step of each helper source clears, checks and waits for: the mark, the folder
# setting and its pinned value, the result step names, the pinned driver whose state the running judgement reads, and
# the role (Get-PerfyHelperRole) of the helper process the broker must then run (R474-F1).
$script:PerfyHelperReenable = [ordered]@{
    pawnio = [ordered]@{ mark = 'PawnioDisabled'; dirValue = 'PawnioDir'; dirKey = 'pawnioDir'; dir = $script:PerfyPawnioDir; step = 'pawnio-reenable'; dirStep = 'pawnio-dir'; running = 'pawnio-helper-running'; driver = 'PawnIO'; firstStep = 'msi-upgrade-pawnio'; role = 'PawnioHelper' }
    rmsdk  = [ordered]@{ mark = 'RmsdkDisabled'; dirValue = 'RmsdkDir'; dirKey = 'rmsdkDir'; dir = $script:PerfyRmsdkDir; step = 'rmsdk-reenable'; dirStep = 'rmsdk-dir'; running = 'rmsdk-helper-running'; driver = $script:PerfyRmsdkDriverService; firstStep = 'msi-upgrade'; role = 'Helper' }
}

function Get-PerfyDisabledMark {
    <#
    .SYNOPSIS
    UPGRADE-PRIOR-OFF: the broker's side-effect marks set in HKLM\SOFTWARE\Perfy (64-bit view, read-only): an ordered
    map of each present mark (RmsdkDisabled, PawnioDisabled) to its text, '' for a value that is not a string. Empty
    when the key does not exist.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param()
    $out = [ordered]@{}
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey($script:PerfyKey)
    if ($null -eq $key) { return $out }
    try {
        $names = @($key.GetValueNames())
        foreach ($name in @($script:PerfyDisabledMarks.Keys)) {
            if ($names -cnotcontains $name) { continue }
            $value = $key.GetValue($name, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $out[$name] = if ($value -is [string]) { $value } else { '' }
        }
    }
    finally { $key.Dispose() }
    return $out
}

function Add-PerfyPriorMarkStep {
    <#
    .SYNOPSIS
    UPGRADE-PRIOR-OFF (BC-2860): records the side-effect marks set before a step (-Marks, Get-PerfyDisabledMark) in
    $Result.priorMarks and adds one passed step prior-<mark> for each: a prior state, not a side effect of the step,
    with the helper it keeps off, the check that records instead of judging it, and how to clear it (pawnio-reenable
    for PawnioDisabled). Names other than RmsdkDisabled and PawnioDisabled are ignored. Returns the recorded names.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [AllowNull()][System.Collections.IDictionary]$Marks
    )
    $Result.priorMarks = [ordered]@{}
    if ($null -eq $Marks) { return [string[]]@() }
    foreach ($name in @($script:PerfyDisabledMarks.Keys)) {
        if (-not $Marks.Contains($name)) { continue }
        $text = [string]$Marks[$name]
        $Result.priorMarks[$name] = $text
        $info = $script:PerfyDisabledMarks[$name]
        $shown = if ($text -ne '') { $text } else { 'no text' }
        Add-PerfyStep -Result $Result -Name ('prior-' + $name) -Ok $true -Detail ($name + ' was set before this step (' + $shown + '): a prior state, not a side effect of this step. The ' + $info.source + ' helper stays off by design while it is set, so ' + $info.step + ' records its state instead of judging it and machine-state does not count the mark; ' + $info.clear + '.')
    }
    return [string[]]@($Result.priorMarks.Keys)
}

function Get-PerfyPriorMarkHelperJudgement {
    <#
    .SYNOPSIS
    UPGRADE-PRIOR-OFF (BC-2860): the judgement of a helper whose side-effect mark (-Mark) was set before the step
    (-PriorMarks) and is still set after it (-AfterValues, the value names of HKLM\SOFTWARE\Perfy read after the
    upgrade): {ok, detail}, passed with its last state recorded, failed when the events (-Evidence,
    Get-PerfyRmsdkEvidence) show a verified start of that helper although the mark held it off. $null when the mark
    was not set before or is gone after: the helper is judged as usual (Get-PerfyHelperRunningProblem). Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Evidence,
        [Parameter(Mandatory)][ValidateSet('RmsdkDisabled', 'PawnioDisabled')][string]$Mark,
        [AllowEmptyCollection()][string[]]$PriorMarks = @(),
        [AllowEmptyCollection()][string[]]$AfterValues = @()
    )
    if ((@($PriorMarks) -cnotcontains $Mark) -or (@($AfterValues) -cnotcontains $Mark)) { return $null }
    $info = $script:PerfyDisabledMarks[$Mark]
    $state = if ([string]$Evidence['state'] -ne '') { [string]$Evidence['state'] } else { 'no ' + $info.source + ' event' }
    if ([bool]$Evidence['running']) {
        return [ordered]@{ ok = $false; detail = ('the ' + $info.source + ' helper started although ' + $Mark + ' was set before and after the upgrade; last state: ' + $state) }
    }
    return [ordered]@{ ok = $true; detail = ('recorded, not judged: ' + $Mark + ' was set before the upgrade and is still set (step prior-' + $Mark + '); last state: ' + $state) }
}

function Add-PerfyMarkedHelperProblem {
    <#
    .SYNOPSIS
    ADM-SR-02 (BC-2860): after the helper listing (Invoke-PerfyHelperMitigationCheck), fails helper-running when a
    Helper process of the broker is listed (-Roles, $Result.helperRoles) while RmsdkDisabled was set before and after
    the upgrade, and pawnio-helper-running likewise for PawnioHelper and PawnioDisabled: the broker starts no helper of
    a marked source, so such a process is a defect even when no Running event was read. The step is added when the
    step did not judge that helper (pawnio-helper-running without -WithPawnio). Returns the problems.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [AllowNull()][AllowEmptyCollection()][string[]]$Roles = @(),
        [AllowEmptyCollection()][string[]]$PriorMarks = @(),
        [AllowEmptyCollection()][string[]]$AfterValues = @()
    )
    $out = New-Object System.Collections.ArrayList
    foreach ($rule in @(@('Helper', 'RmsdkDisabled', 'helper-running'), @('PawnioHelper', 'PawnioDisabled', 'pawnio-helper-running'))) {
        $role = $rule[0]; $mark = $rule[1]; $name = $rule[2]
        if ((@($PriorMarks) -cnotcontains $mark) -or (@($AfterValues) -cnotcontains $mark) -or (@($Roles) -cnotcontains $role)) { continue }
        $problem = 'a ' + $role + ' process of the broker is listed although ' + $mark + ' was set before and after the upgrade (ADM-SR-02)'
        $null = $out.Add($problem)
        $step = @($Result.steps | Where-Object { [string]$_['name'] -ceq $name }) | Select-Object -First 1
        if ($null -eq $step) {
            Add-PerfyStep -Result $Result -Name $name -Ok $false -Detail $problem
        }
        else {
            $step['ok'] = $false
            $step['detail'] = $(if ([string]$step['detail'] -ne '') { [string]$step['detail'] + '; ' + $problem } else { $problem })
        }
    }
    return [string[]]@($out)
}
function Add-PerfyLateMarkedHelperProblem {
    <#
    .SYNOPSIS
    ADM-SR-08: at the end of the upgrade checks, when a side-effect mark was set before the upgrade (-PriorMarks), lists
    the broker's helpers once more (Get-PerfyBrokerHelper; -List is the test seam, refused in an elevated session),
    records their roles in $Result.helperRolesEnd and applies Add-PerfyMarkedHelperProblem to them, so a helper of a
    marked source that started after the first listing is seen too. A listing that fails is a failed step
    helper-list-end. Nothing is listed without a prior mark or a broker process.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [Parameter(Mandatory)][int]$BrokerId,
        [AllowEmptyCollection()][string[]]$PriorMarks = @(),
        [AllowEmptyCollection()][string[]]$AfterValues = @(),
        [scriptblock]$List = $null
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'List'
    if ((@($PriorMarks).Count -eq 0) -or ($BrokerId -le 0)) { return }
    if ($null -eq $List) { $List = { param($Id) Get-PerfyBrokerHelper -BrokerId $Id } }
    try { $roles = [string[]]@(@(& $List $BrokerId) | ForEach-Object { [string]$_.role }) }
    catch {
        Add-PerfyStep -Result $Result -Name 'helper-list-end' -Ok $false -Detail ('the helpers could not be listed again: ' + $_.Exception.Message)
        return
    }
    $Result.helperRolesEnd = $roles
    $null = Add-PerfyMarkedHelperProblem -Result $Result -Roles $roles -PriorMarks $PriorMarks -AfterValues $AfterValues
}
function Clear-PerfyHelperDisabled {
    <#
    .SYNOPSIS
    Deletes the mark of -Source (PawnioDisabled, RmsdkDisabled) from HKLM\SOFTWARE\Perfy (64-bit view) and reads back
    that it is gone: the one write of the re-enable steps (DEC-154, DEC-176). Returns whether the value is absent
    afterwards. -WhatIf deletes nothing and returns $false.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([bool])]
    param([Parameter(Mandatory)][ValidateSet('pawnio', 'rmsdk')][string]$Source)
    # Review L2: ValidateSet ignores case, the comparisons downstream do not.
    $Source = $Source.ToLowerInvariant()
    $mark = [string]$script:PerfyHelperReenable[$Source].mark
    if (-not $PSCmdlet.ShouldProcess('HKLM\' + $script:PerfyKey + '\' + $mark, 'delete the value (re-enable the ' + $Source + ' helper)')) { return $false }
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey($script:PerfyKey, $true)
    if ($null -eq $key) { throw ('HKLM\' + $script:PerfyKey + ' does not exist') }
    try { $key.DeleteValue($mark, $false) }
    finally { $key.Dispose() }
    return (-not (Get-PerfyHelperDisabledState -Source $Source).disabledPresent)
}

function Clear-PerfyPawnioDisabled {
    <#
    .SYNOPSIS
    Clear-PerfyHelperDisabled -Source pawnio.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([bool])]
    param()
    return Clear-PerfyHelperDisabled -Source pawnio -WhatIf:$WhatIfPreference
}

function Wait-PerfyHelperEvidence {
    <#
    .SYNOPSIS
    Waits up to -TimeoutSeconds for the broker events of a verified helper start of -Source (Get-PerfyRmsdkEvidence:
    running, and the newest state of that source still a Running one), polling the Application log since -Since;
    returns {events, <source>, waitedSeconds, confirmed}. A transient Contended state (BC-350), or records the rmsdk
    helper skips (Test-PerfyEvidenceUnfilled), are waited through like any other not-yet-Running state; the final
    judgement is Get-PerfyHelperRunningProblem's, and Get-PerfyHelperRunningDetail's note says what a persisting one
    proves. Integration follow-up review SR-01: a newest Running state ends the wait only once it was the newest at
    every poll for -ConfirmMilliseconds (2000: two read periods of the rmsdk helper, which reports Running before its
    first read; the PawnIO helper reports it after its first detection cycle, so there the confirmation only takes
    two seconds), past the timeout too; confirmed says whether it was (Get-PerfyReadingsProof -Confirmed). Item 473,
    review R-2: for the PawnIO helper the newest Running state must last its hold window instead
    ($script:PawnioHoldMilliseconds, 25 s, unless -ConfirmMilliseconds is passed), so that the event 5 of a bus that
    fails at every start, held about 4 to 21 s after the start, is among the events read.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][ValidateSet('pawnio', 'rmsdk')][string]$Source,
        [Parameter(Mandatory)][datetime]$Since,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 120,
        [scriptblock]$Read,
        [ValidateRange(1, 1000)][int]$PollMilliseconds = 1000,
        [ValidateRange(0, 10000)][int]$ConfirmMilliseconds = 2000
    )
    # BC-171: test seams only.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read', 'PollMilliseconds', 'ConfirmMilliseconds'
    # Review L2: ValidateSet ignores case, the comparisons downstream do not.
    $Source = $Source.ToLowerInvariant()
    # Item 473, review R-2: the PawnIO helper's Running lasts its hold window, so that a bus held after the start is read.
    $confirm = if (($Source -ceq 'pawnio') -and -not $PSBoundParameters.ContainsKey('ConfirmMilliseconds')) { $script:PawnioHoldMilliseconds } else { $ConfirmMilliseconds }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $runningSince = $null
    $runningStart = ''
    $confirmed = $false
    do {
        $events = @(if ($null -ne $Read) { & $Read $Since } else { Get-PerfyBrokerEvent -Since $Since })
        $evidence = Get-PerfyRmsdkEvidence -Events $events -Source $Source
        $running = [bool]$evidence.running -and ([string]$evidence.state).StartsWith($Source + ': Running', [System.StringComparison]::Ordinal)
        # Final review of items 472 and 473, finding 1: a new verified start inside the window restarts it.
        $start = [string]$evidence.startAt + '#' + [string]$evidence.starts
        if (-not $running) { $runningSince = $null }
        # Review R472 of the fix: restarts end at -TimeoutSeconds plus two windows, as in Wait-PerfyBrokerEvidence.
        elseif (($null -eq $runningSince) -or (($start -cne $runningStart) -and ($sw.Elapsed.TotalMilliseconds -lt ($TimeoutSeconds * 1000.0 + 2 * $confirm)))) { $runningSince = $sw.Elapsed.TotalMilliseconds }
        $runningStart = $start
        $confirmed = $running -and (($sw.Elapsed.TotalMilliseconds - $runningSince) -ge $confirm)
        if ($confirmed) { break }
        if ((-not $running) -and ($sw.Elapsed.TotalSeconds -ge $TimeoutSeconds)) { break }
        $pause = if ($running) { [Math]::Max(1, [int][Math]::Ceiling($runningSince + $confirm - $sw.Elapsed.TotalMilliseconds)) } else { $PollMilliseconds }
        Start-Sleep -Milliseconds $pause
    } while ($true)
    $out = [ordered]@{ events = $events }
    $out[$Source] = $evidence
    $out.waitedSeconds = [int]$sw.Elapsed.TotalSeconds
    $out.confirmed = $confirmed
    return [pscustomobject]$out
}

function Wait-PerfyPawnioEvidence {
    <#
    .SYNOPSIS
    Wait-PerfyHelperEvidence -Source pawnio: {events, pawnio, waitedSeconds, confirmed}.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][datetime]$Since,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 120,
        [scriptblock]$Read,
        [ValidateRange(1, 1000)][int]$PollMilliseconds = 1000,
        [ValidateRange(0, 10000)][int]$ConfirmMilliseconds = 2000
    )
    return Wait-PerfyHelperEvidence -Source pawnio @PSBoundParameters
}

function Invoke-PerfyHelperReenableStep {
    <#
    .SYNOPSIS
    The re-enable step of -Source (pawnio: pawnio-reenable, DEC-154, BC-2512; rmsdk: rmsdk-reenable, DEC-176), here
    described for PawnIO: clears PawnioDisabled - the broker's admin record of a
    side effect, deleted by an administrator to re-enable the source (supervisor gate 1) - and proves the
    broker then starts its PawnIO helper to a verified Running, without restarting the broker: the
    supervisor re-reads the value on its recheck cycle. Steps: settings-before (the key, PawnioDir and the
    recorded reason), pawnio-reenable (the delete, read back; "not set" when there is nothing to clear),
    pawnio-helper-running (Wait-PerfyPawnioEvidence from just before the delete, judged by
    Get-PerfyHelperRunningProblem against the PawnIO driver state), settings-after (the value still absent:
    the broker did not disable it again; PawnioDir unchanged). A PawnioDir that is not the pinned folder
    ends the step before any delete (nothing is re-enabled into a folder the broker refuses). Records
    before, clearedAtUtc, evidence {pawnio, events, waitedSeconds} and after in -Result. -WhatIf deletes
    nothing and waits for nothing (a 'whatif' step records that). ADM-SR-01: a PawnIO stop the broker holds only in
    memory (Get-PerfyUnwrittenHoldProblem over -ReadHold, Get-PerfyBrokerHoldEvent) fails step unwritten-hold before
    any delete. R474-F1 (ADM-SR-07, BC-2862): the events are forgeable, so after them the broker's helpers are listed
    and judged as msi-upgrade does (Invoke-PerfyHelperMitigationCheck under the running PerfyBroker process, steps
    helper-mitigations-<id>): a helper the events show Running (Get-PerfyHelperExpectation; for PawnIO also when its
    driver runs and the mark stays absent) must be listed with the source's role (PawnioHelper, Helper), or the
    running step and helper-mitigations-<role> fail; readings.proven needs that process too (readings.helperListed)
    and its helper-mitigations step passed (readings.helperJudged, R474b-3). The settings are read right after the
    wait (afterWait, for that expectation) and again after the listing for settings-after (R474b-2).
    -ReadState, -ClearMark, -WaitEvidence, -ReadDriver, -ReadHold, -ReadBroker (the broker's service runtime),
    -ListHelpers, -ReadMitigation and -HelperSeconds (Invoke-PerfyHelperMitigationCheck's -List, -Mitigation and
    -Seconds) are the test seams (refused in an elevated session).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][ValidateSet('pawnio', 'rmsdk')][string]$Source,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 120,
        [scriptblock]$ReadState,
        [scriptblock]$ClearMark,
        [scriptblock]$WaitEvidence,
        [scriptblock]$ReadDriver,
        [scriptblock]$ReadHold,
        [scriptblock]$ReadBroker,
        [scriptblock]$ListHelpers,
        [scriptblock]$ReadMitigation,
        [ValidateRange(0, 120)][int]$HelperSeconds = $script:HelperListSeconds
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'ReadState', 'ClearMark', 'WaitEvidence', 'ReadDriver', 'ReadHold', 'ReadBroker', 'ListHelpers', 'ReadMitigation', 'HelperSeconds'
    if ($null -eq $ReadHold) { $ReadHold = { Get-PerfyBrokerHoldEvent } }
    if ($null -eq $ReadBroker) { $ReadBroker = { Get-PerfyServiceRuntime -Name 'PerfyBroker' -SettleSeconds 0 } }
    # Review L2: ValidateSet ignores case, the comparisons downstream do not.
    $Source = $Source.ToLowerInvariant()
    $t = $script:PerfyHelperReenable[$Source]
    if ($null -eq $ReadState) { $ReadState = { Get-PerfyHelperDisabledState -Source $Source } }
    if ($null -eq $ClearMark) { $ClearMark = { Clear-PerfyHelperDisabled -Source $Source } }
    if ($null -eq $WaitEvidence) { $WaitEvidence = { param($since) Wait-PerfyHelperEvidence -Source $Source -Since $since -TimeoutSeconds $TimeoutSeconds } }
    if ($null -eq $ReadDriver) { $ReadDriver = { Get-PerfyDriverState -Name $t.driver } }
    $before = & $ReadState
    $Result.before = $before
    $beforeDetail = if (-not [bool]$before.keyExists) { 'HKLM\' + $script:PerfyKey + ' does not exist' }
    elseif ([bool]$before.disabledPresent) { $t.dirValue + '=' + [string]$before[$t.dirKey] + '; ' + $t.mark + '=' + [string]$before.disabledText }
    else { $t.dirValue + '=' + [string]$before[$t.dirKey] + '; ' + $t.mark + ' absent' }
    Add-PerfyStep -Result $Result -Name 'settings-before' -Ok ([bool]$before.keyExists) -Detail $beforeDetail
    if (-not [bool]$before.keyExists) { return }
    if ([string]$before[$t.dirKey] -cne [string]$t.dir) {
        Add-PerfyStep -Result $Result -Name $t.dirStep -Ok $false -Detail ($t.dirValue + ' is ' + [string]$before[$t.dirKey] + ', not ' + [string]$t.dir + ': nothing was cleared; run ' + $t.firstStep + ' first')
        return
    }
    # ADM-SR-01: a PawnIO stop the broker holds only in memory is not ended by deleting the mark; nothing is cleared.
    # ADM-SR-07: whether the stop is recorded comes from the key read above, never from an event.
    $present = [ordered]@{}
    if ([bool]$before.disabledPresent) { $present[$t.mark] = [string]$before.disabledText }
    $hold = @(Get-PerfyUnwrittenHoldProblem -Events @(& $ReadHold) -Marks $present -Source $Source)
    if ($hold.Count -gt 0) {
        Add-PerfyStep -Result $Result -Name 'unwritten-hold' -Ok $false -Detail (($hold -join '; ') + '; nothing was cleared')
        return
    }
    $clearedAt = [DateTime]::UtcNow.AddSeconds(-5)
    $Result.clearedAtUtc = $clearedAt.ToString('yyyy-MM-ddTHH:mm:ssZ', [System.Globalization.CultureInfo]::InvariantCulture)
    if ([bool]$before.disabledPresent) {
        if ($WhatIfPreference) {
            Add-PerfyStep -Result $Result -Name $t.step -Ok $true -Detail ($t.mark + ' would be deleted')
            Add-PerfyStep -Result $Result -Name 'whatif' -Ok $true -Detail 'no registry value was deleted and nothing was waited for'
            return
        }
        $cleared = [bool](& $ClearMark)
        Add-PerfyStep -Result $Result -Name $t.step -Ok $cleared -Detail $(if ($cleared) { $t.mark + ' deleted and read back absent' } else { $t.mark + ' is still set after the delete' })
        if (-not $cleared) { return }
    }
    else {
        Add-PerfyStep -Result $Result -Name $t.step -Ok $true -Detail ($t.mark + ' is not set; nothing to clear')
        if ($WhatIfPreference) {
            Add-PerfyStep -Result $Result -Name 'whatif' -Ok $true -Detail 'nothing was waited for'
            return
        }
    }
    $wait = & $WaitEvidence $clearedAt
    $evidence = $wait.$Source
    $Result.evidence = [ordered]@{}
    $Result.evidence[$Source] = $evidence
    $Result.evidence.events = @($wait.events)
    $Result.evidence.waitedSeconds = [int]$wait.waitedSeconds
    $driver = & $ReadDriver
    # The settings right after the wait, for the helpers the broker should run now (settings-after reads them again).
    $afterWait = & $ReadState
    $Result.afterWait = $afterWait
    $problems = @(Get-PerfyHelperRunningProblem -Evidence $evidence -Driver $driver)
    # Review L1: with the driver not running the broker starts no helper; the step says the start is not proven.
    $runningDetail = if ($problems.Count -gt 0) { $problems -join '; ' }
    elseif (-not [bool]$evidence.running) { 'not proven: the ' + [string]$t.driver + ' driver is ' + $(if ([bool]$driver.exists) { [string]$driver.state } else { 'not installed' }) + ', so the broker starts no helper' }
    else { Get-PerfyHelperRunningDetail -Evidence $evidence }
    Add-PerfyStep -Result $Result -Name $t.running -Ok ($problems.Count -eq 0) -Detail $runningDetail
    # R474-F1 (ADM-SR-07): the events alone are forgeable. The helper they show Running (and for PawnIO the helper its
    # running driver implies while the mark stays absent, R25b-F01) must be a process of the running broker with the
    # source's role, listed and judged after the events as in msi-upgrade.
    $expectation = if ($Source -ceq 'pawnio') {
        Get-PerfyHelperExpectation -Pawnio $evidence -PawnioConfigured:([string]$afterWait[$t.dirKey] -ceq [string]$t.dir) -PawnioDriver $driver -PawnioDisabled:([bool]$afterWait.disabledPresent)
    }
    else { Get-PerfyHelperExpectation -Rmsdk $evidence }
    $broker = & $ReadBroker
    $Result.broker = $broker
    $brokerId = if (($null -ne $broker) -and [bool]$broker['exists']) { [int]$broker['processId'] } else { 0 }
    $check = @{ Result = $Result; BrokerId = $brokerId; ExpectedRoles = [string[]]@($expectation.Keys); Reason = $expectation }
    if ($null -ne $ListHelpers) { $check.List = $ListHelpers }
    if ($null -ne $ReadMitigation) { $check.Mitigation = $ReadMitigation }
    if ($PSBoundParameters.ContainsKey('HelperSeconds')) { $check.Seconds = $HelperSeconds }
    Invoke-PerfyHelperMitigationCheck @check
    $listed = @($Result['helperRoles']) -ccontains [string]$t.role
    if ($expectation.Contains([string]$t.role) -and -not $listed) {
        $step = @($Result.steps | Where-Object { [string]$_['name'] -ceq [string]$t.running })[0]
        $step['ok'] = $false
        $step['detail'] = [string]$step['detail'] + '; but no ' + [string]$t.role + ' process of the running broker was listed (step helper-mitigations-' + [string]$t.role + '), so the start rests on Application-log events alone, which interactive users can write (ADM-SR-07, R474-F1)'
    }
    # Integration security review I5: whether a reading is proven, and the newest state when it is not; a Running state
    # proves one only as confirmed by the wait (integration follow-up review SR-01; a wait without the field, none) and,
    # R474-F1, with a helper process of the source's role listed under the running broker.
    $confirmed = ($null -ne $wait.PSObject.Properties['confirmed']) -and [bool]$wait.confirmed
    $Result.readings = Get-PerfyReadingsProof -Evidence $evidence -Confirmed:$confirmed
    $Result.readings.helperListed = $listed
    # R474b-3: and every listed helper of that role passed its helper-mitigations step.
    $roleIds = @(if ($Result.Contains('helperIds')) { @($Result.helperIds.Keys) | Where-Object { [string]$Result.helperIds[$_] -ceq [string]$t.role } })
    $judged = ($roleIds.Count -gt 0) -and (@($roleIds | Where-Object { $name = 'helper-mitigations-' + $_; @($Result.steps | Where-Object { ([string]$_['name'] -ceq $name) -and [bool]$_['ok'] }).Count -eq 0 }).Count -eq 0)
    $Result.readings.helperJudged = $judged
    if (-not ($listed -and $judged)) { $Result.readings.proven = $false }
    # R474b-2: the settings are read again for settings-after, once the helper listing (up to 10 s) is done, so the
    # step sees a mark the broker wrote again meanwhile.
    $after = & $ReadState
    $Result.after = $after
    $afterOk = [bool]$after.keyExists -and (-not [bool]$after.disabledPresent) -and ([string]$after[$t.dirKey] -ceq [string]$t.dir)
    $afterDetail = if ([bool]$after.disabledPresent) { $t.mark + ' is set again: ' + [string]$after.disabledText } else { $t.mark + ' absent; ' + $t.dirValue + '=' + [string]$after[$t.dirKey] }
    Add-PerfyStep -Result $Result -Name 'settings-after' -Ok $afterOk -Detail $afterDetail
}

function Invoke-PerfyPawnioReenableStep {
    <#
    .SYNOPSIS
    The pawnio-reenable step: Invoke-PerfyHelperReenableStep -Source pawnio (DEC-154, BC-2512).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 120,
        [scriptblock]$ReadState,
        [scriptblock]$ClearMark,
        [scriptblock]$WaitEvidence,
        [scriptblock]$ReadDriver,
        [scriptblock]$ReadHold,
        [scriptblock]$ReadBroker,
        [scriptblock]$ListHelpers,
        [scriptblock]$ReadMitigation,
        [ValidateRange(0, 120)][int]$HelperSeconds = $script:HelperListSeconds
    )
    Invoke-PerfyHelperReenableStep -Source pawnio @PSBoundParameters
}

function Invoke-PerfyRmsdkReenableStep {
    <#
    .SYNOPSIS
    The rmsdk-reenable step (DEC-176 (3)): Invoke-PerfyHelperReenableStep -Source rmsdk. Clears RmsdkDisabled, the
    broker's admin record of an SDK side effect, and proves the broker then starts its Ryzen Master helper to a
    verified Running (step rmsdk-helper-running, judged against the Ryzen Master driver's state), without a broker
    restart. Steps: settings-before, rmsdk-reenable, rmsdk-helper-running, helper-mitigations-<id or role> (R474-F1:
    the Helper process of the running broker, listed and judged after the events), settings-after; rmsdk-dir when
    RmsdkDir is not the pinned folder, unwritten-hold when the broker may hold an SDK stop only in memory (nothing is
    cleared then).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Result,
        [ValidateRange(0, 300)][int]$TimeoutSeconds = 120,
        [scriptblock]$ReadState,
        [scriptblock]$ClearMark,
        [scriptblock]$WaitEvidence,
        [scriptblock]$ReadDriver,
        [scriptblock]$ReadHold,
        [scriptblock]$ReadBroker,
        [scriptblock]$ListHelpers,
        [scriptblock]$ReadMitigation,
        [ValidateRange(0, 120)][int]$HelperSeconds = $script:HelperListSeconds
    )
    Invoke-PerfyHelperReenableStep -Source rmsdk @PSBoundParameters
}

function Test-PerfyRmsdkFolder {
    <#
    .SYNOPSIS
    Whether the pinned SDK folder holds Device.dll and Platform.dll (a read-only precondition of the Broker
    feature: the broker verifies both files at every load; the step only refuses to install a broker that has
    nothing to load).
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([string]$Folder = $script:PerfyRmsdkDir)
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Folder'
    foreach ($f in 'Device.dll', 'Platform.dll') {
        if (-not (Test-Path -LiteralPath (Join-Path $Folder $f) -PathType Leaf)) { return $false }
    }
    return $true
}

function Test-PerfyPawnioFolder {
    <#
    .SYNOPSIS
    Whether the pinned PawnIO folder holds PawnIOLib.dll (a read-only precondition of msi-upgrade-pawnio: the
    broker verifies the file's version and signer at every helper start; the step only refuses to point the broker
    at a folder that has nothing to load). Nothing of PawnIO is loaded or opened.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([string]$Folder = $script:PerfyPawnioDir)
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Folder'
    return (Test-Path -LiteralPath (Join-Path $Folder 'PawnIOLib.dll') -PathType Leaf)
}

function Get-PerfyCpuVendor {
    <#
    .SYNOPSIS
    The CPU vendor string of processor 0 (VendorIdentifier under HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0,
    the value the package's own search PERFY_CPU_VENDOR reads; item 211), '' when it cannot be read. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param()
    try {
        $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('HARDWARE\DESCRIPTION\System\CentralProcessor\0')
        if ($null -eq $key) { return '' }
        try { return [string]$key.GetValue('VendorIdentifier', '') }
        finally { $key.Dispose() }
    }
    catch { return '' }
}

# SG4 C4: the frame-timing evidence, step frame-timing-evidence (DEC-121; gate-checklists.md SG4-01 to SG4-04; sensors.md 8). The
# service runs PresentMon for a 3D foreground app of the reader's session; the step asks the user to bring one to
# the front, then records what only the installed service shows: the ETW session names before, during and after a
# service stop, the child's command line, parent and mitigations, its job limits and the frame rates the service
# wrote (both from the collector's own log, SG4 C4 notes), the CPU of the collector and of PresentMon over at least
# 60 s, no PresentMon process after the stop, and the members of Performance Log Users by SID.
$script:PresentMonImage = 'PresentMon-2.6.0-x64.exe'
$script:PresentMonCommandPattern = '\A"C:\\Program Files\\Perfy\\PresentMon-2\.6\.0-x64\.exe" --process_id [0-9]{1,10} --output_stdout --session_name Perfy_PM --stop_existing_session --qpc_time\z'
$script:PresentMonMitigationsOn = @('BinarySignature.MicrosoftSignedOnly', 'DynamicCode.BlockDynamicCode',
    'ExtensionPoint.DisableExtensionPoints', 'ImageLoad.BlockRemoteImageLoads', 'ImageLoad.BlockLowLabelImageLoads',
    'ImageLoad.PreferSystem32', 'StrictHandle.Enable', 'FontDisable.DisableNonSystemFonts',
    'ChildProcess.DisallowChildProcessCreation', 'ASLR.BottomUp', 'ASLR.HighEntropy', 'UserShadowStack.UserShadowStack')
# PresentMon delay-loads user32 and ends with 0xC06D007E under the Win32k disable (measured, child.rs NEVER).
$script:PresentMonMitigationsNever = @('SystemCall.DisableWin32kSystemCalls', 'UserShadowStack.UserShadowStackStrictMode')
# The child's job as the collector logs it (supervisor.rs adopt; child.rs job_limits): kill on close, one process,
# the memory limit and die on unhandled exception (0x2508), 256 MiB, an enabled hard CPU cap (0x5) of 1 % (100).
$script:PresentMonJobLimits = 'job limits flags 0x2508, 1 active process(es), 268435456 B per process, CPU rate control 0x5, rate 100'
# DEC-95: the capture's budget, in percent of one core.
$script:PresentMonCpuBudget = 1.5
$script:PerfyLogFolder = 'C:\ProgramData\Perfy\logs'
# R474-F6: the most bytes read from the end of each collector log (NT SERVICE\Perfy can write the folder, so a file
# can be made of many GiB). The collector closes a file at 4 MiB (perfy_model::log::MAX_FILE_BYTES), so a genuine file
# is read whole.
$script:CollectorLogTailBytes = 16MB

function Get-PerfyEtwSessionName {
    <#
    .SYNOPSIS
    The names of the running ETW trace sessions, sorted: the sessions `logman query -ets` lists, read from CIM
    (MSFT_EtwTraceSession) so that no localized text is parsed. Read-only. The list stays in memory: a result
    records only Get-PerfyEtwSessionPresence and Compare-PerfyEtwSessionName (R4-F06, BC-147).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param()
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $names = @(Get-CimInstance -Namespace 'root/Microsoft/Windows/EventTracingManagement' -ClassName 'MSFT_EtwTraceSession' -ErrorAction Stop | ForEach-Object { [string]$_.Name })
    return [string[]]@($names | Sort-Object)
}

function Get-PerfyEtwSessionPresence {
    <#
    .SYNOPSIS
    R4-F06: what SG4 C4 needs from a list of ETW session names, and nothing else of it: {perfyPm, rsxTraceSession},
    whether Perfy_PM (the collector's PresentMon session) and RSXTraceSession (AMD's own capture) run. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([AllowEmptyCollection()][string[]]$Names = @())
    return [ordered]@{ perfyPm = (@($Names) -ccontains 'Perfy_PM'); rsxTraceSession = (@($Names) -ccontains 'RSXTraceSession') }
}

function Compare-PerfyEtwSessionName {
    <#
    .SYNOPSIS
    R4-F06: the ETW session names added and removed between two lists, {added, removed}, each sorted (as
    Compare-PerfyServiceDigest does for services); the lists themselves never go into a result. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [AllowEmptyCollection()][string[]]$Before = @(),
        [AllowEmptyCollection()][string[]]$After = @()
    )
    $added = @(@($After) | Where-Object { @($Before) -cnotcontains $_ } | Sort-Object -Unique)
    $removed = @(@($Before) | Where-Object { @($After) -cnotcontains $_ } | Sort-Object -Unique)
    return [ordered]@{ added = [string[]]$added; removed = [string[]]$removed }
}

function Get-PerfyPresentMonProcess {
    <#
    .SYNOPSIS
    The running PresentMon children (the pinned image name), each with its process id, parent process id, command
    line, creation time (createdTicks, UTC ticks; 0 when not read) and CPU time so far (cpuTicks, user plus kernel
    time in 100 ns ticks; -1 when not read), from one CIM query filtered by that name. Item 361 (BC-3068, review M3): the
    identity and the CPU time come from the same row, so a CPU time is never read from another process that took
    the ID since. -Name is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([ValidatePattern('\A[A-Za-z0-9._-]+\z')][string]$Name = $script:PresentMonImage)
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Name'
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $found = foreach ($p in @(Get-CimInstance -ClassName Win32_Process -Filter ("Name = '" + $Name + "'") -ErrorAction Stop)) {
        $created = [long]0
        try { if ($null -ne $p.CreationDate) { $created = ([datetime]$p.CreationDate).ToUniversalTime().Ticks } }
        catch { $created = [long]0 }
        $cpuTicks = [long]-1
        try { if (($null -ne $p.KernelModeTime) -and ($null -ne $p.UserModeTime)) { $cpuTicks = [long]([decimal]$p.KernelModeTime + [decimal]$p.UserModeTime) } }
        catch { $cpuTicks = [long]-1 }
        [ordered]@{ id = [int]$p.ProcessId; parentId = [int]$p.ParentProcessId; commandLine = ([string]$p.CommandLine).Trim(); createdTicks = $created; cpuTicks = $cpuTicks }
    }
    return @($found)
}

function Read-PerfySharedText {
    <#
    .SYNOPSIS
    Reads a whole text file that another process may still hold open for writing, appending or deletion (a live
    log, a redirected console output, an msiexec log): opened read-only with read, write and delete sharing, so
    the writer's handle neither refuses the open nor is refused. The encoding is detected from a byte-order mark
    (UTF-8 without one), as File.ReadAllText does. BC-128. R474-F6: with -TailBytes (above 0) a longer file is read
    from that many bytes before its end, as UTF-8, and the first, cut line is left out, so a file that its writer made
    huge is not read whole into an elevated step's memory.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [ValidateRange(0, [long]::MaxValue)][long]$TailBytes = 0
    )
    $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
    $stream = New-Object System.IO.FileStream($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, $share)
    try {
        $tail = ($TailBytes -gt 0) -and ($stream.Length -gt $TailBytes)
        if ($tail) { $null = $stream.Seek(-$TailBytes, [System.IO.SeekOrigin]::End) }
        $reader = New-Object System.IO.StreamReader($stream, (New-Object System.Text.UTF8Encoding($false)), (-not $tail))
        try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
        if (-not $tail) { return $text }
        $cut = $text.IndexOf([char]10)
        return $(if ($cut -lt 0) { '' } else { $text.Substring($cut + 1) })
    }
    finally { $stream.Dispose() }
}

function Get-PerfyLogLineTime {
    <#
    .SYNOPSIS
    The UTC time a collector log record starts with (yyyy-MM-ddTHH:mm:ss.fffZ, parsed in the invariant culture),
    or $null when the line has none. Pure.
    #>
    [CmdletBinding()]
    [OutputType([object])]
    param([AllowEmptyString()][AllowNull()][string]$Line)
    if ([string]::IsNullOrEmpty($Line) -or $Line.Length -lt 24) { return $null }
    $at = [DateTime]::MinValue
    $styles = [System.Globalization.DateTimeStyles]::AssumeUniversal -bor [System.Globalization.DateTimeStyles]::AdjustToUniversal
    if (-not [DateTime]::TryParseExact($Line.Substring(0, 24), 'yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture, $styles, [ref]$at)) { return $null }
    return $at
}

function Get-PerfyLogRecordBody {
    <#
    .SYNOPSIS
    R25-F02 (BC-73): the text of a collector log record after its 24-character UTC time (' INFO  <key>: <message>
    <fields>'), or '' when the line does not start with a time, so that evidence is matched by position (the level,
    the key and the start of the message) and never as text inside another record. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowEmptyString()][AllowNull()][string]$Line)
    if ($null -eq (Get-PerfyLogLineTime -Line $Line)) { return '' }
    return $Line.Substring(24)
}

function Get-PerfyProcessStartUtc {
    <#
    .SYNOPSIS
    The creation time of a process in UTC, truncated to the millisecond and written like a log record's time
    (yyyy-MM-ddTHH:mm:ss.fffZ, invariant culture), from CIM Win32_Process filtered by the process ID; '' when the
    process is not found or the read fails. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][int]$Id)
    if ($Id -le 0) { return '' }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    try { $p = @(Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + $Id) -ErrorAction Stop) }
    catch { return '' }
    if ($p.Count -ne 1 -or $null -eq $p[0].CreationDate) { return '' }
    $utc = ([datetime]$p[0].CreationDate).ToUniversalTime()
    $utc = New-Object DateTime(($utc.Ticks - ($utc.Ticks % [TimeSpan]::TicksPerMillisecond)), ([System.DateTimeKind]::Utc))
    return $utc.ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
}

function Get-PerfyBrokerStartProblem {
    <#
    .SYNOPSIS
    R6-F03 (BC-73): '' or the problem when the start time of the new broker process (the brokerStart record of the
    upgrade step, from Get-PerfyProcessStartUtc) is missing or not a log time. The broker events would then count
    from before msiexec, so the old broker's helper-start and admission events could pass for the new build's
    (helper-running, collector-admitted): the evidence cannot be bound, as on the collector side
    (Get-PerfyFrameTimingProblem). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowEmptyString()][AllowNull()][string]$Start)
    if ($null -eq (Get-PerfyLogLineTime -Line $Start)) {
        return 'the start time of the new broker process was not read (it ended or restarted after the service read, or the CIM read failed), so its events cannot be told from the old broker''s'
    }
    return ''
}

function Get-PerfyCollectorLogLine {
    <#
    .SYNOPSIS
    The collector's log records written at or after -Since (UTC) that contain -Text, oldest first, from the
    perfy-collector-*.log files of -Folder (C:\ProgramData\Perfy\logs; read-only). A record starts with its UTC
    time (yyyy-MM-ddTHH:mm:ss.fffZ), parsed in the invariant culture; a line without one is skipped. R474-F6: the
    service can write that folder, so each file is read only in its last $script:CollectorLogTailBytes (16 MiB,
    Read-PerfySharedText -TailBytes; a genuine file has at most 4 MiB).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][DateTime]$Since,
        [Parameter(Mandatory)][string]$Text,
        [string]$Folder = $script:PerfyLogFolder
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Folder'
    $since = $Since.ToUniversalTime()
    $out = New-Object System.Collections.ArrayList
    $files = @(Get-ChildItem -LiteralPath $Folder -Filter 'perfy-collector-*.log' -File -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTimeUtc -ge $since.AddMinutes(-1) } | Sort-Object -Property Name)
    foreach ($f in $files) {
        # R4-F01: the running collector holds its current log open for appending (read-only sharing), so the
        # log is opened with read, write and delete sharing; a file pruned since the listing is skipped.
        try { $content = Read-PerfySharedText -Path $f.FullName -TailBytes $script:CollectorLogTailBytes }
        catch {
            if (-not (Test-Path -LiteralPath $f.FullName -PathType Leaf)) { continue }
            throw
        }
        foreach ($line in ($content -split "\r\n|\n|\r")) {
            if (-not $line.Contains($Text)) { continue }
            $at = Get-PerfyLogLineTime -Line $line
            if (($null -ne $at) -and ($at -ge $since)) { $null = $out.Add($line) }
        }
    }
    return [string[]]@($out)
}

function Get-PerfyProcessCpuTime {
    <#
    .SYNOPSIS
    The user plus kernel time of a process so far, in 100 ns ticks, or -1 when it cannot be read (it ended). Item 361
    (BC-3068, review M3): with -CreatedTicks (UTC ticks of the creation of the process meant), -1 also when the process that
    has the ID now was created at another time (1 ms apart or more), so a reused ID is never read as that process.
    #>
    [CmdletBinding()]
    [OutputType([long])]
    param(
        [Parameter(Mandatory)][int]$Id,
        [long]$CreatedTicks = 0
    )
    try {
        $p = Get-Process -Id $Id -ErrorAction Stop
        if ($CreatedTicks -gt 0) {
            $started = $p.StartTime.ToUniversalTime().Ticks
            if ([Math]::Abs($started - $CreatedTicks) -ge [TimeSpan]::TicksPerMillisecond) { return [long]-1 }
        }
        return [long]$p.TotalProcessorTime.Ticks
    }
    catch { return [long]-1 }
}

# Item 361 (BC-3068): the collector stops its PresentMon child when the target leaves the foreground for a few seconds
# and starts a new one when it comes back, so the step follows every child of its window, not the first one only.
$script:PresentMonPollMilliseconds = 1000
# DEC-95: the capture's CPU is judged over at least this many seconds of PresentMon running.
$script:PresentMonCoveredSeconds = 60

function Get-PerfyLogTimeText {
    <#
    .SYNOPSIS
    A time written like a collector log record's (yyyy-MM-ddTHH:mm:ss.fffZ, UTC, invariant culture); the current
    time without -At. Pure apart from reading the clock.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowNull()]$At = $null)
    $utc = if ($null -eq $At) { [DateTime]::UtcNow } else { ([DateTime]$At).ToUniversalTime() }
    return $utc.ToString('yyyy-MM-ddTHH:mm:ss.fffZ', [System.Globalization.CultureInfo]::InvariantCulture)
}

function Measure-PerfyPresentMonChild {
    <#
    .SYNOPSIS
    Item 361 (BC-3068): the CPU of the collector and of every PresentMon child it runs during -Seconds. Every
    -PollMilliseconds (1000) one CIM query lists the collector's children with their creation time and CPU time
    (-List: Get-PerfyPresentMonProcess), so a child the collector stops (its target left the foreground) is followed
    to its last reading and the next one from its creation. Review M3: a child is its process ID and creation time, so a
    reused ID is a new child, and a reading lower than the last one of the same child is ignored; without a
    creation time, a lower reading is a new child. Review M1: when a listing fails, the children read at the previous poll
    are read by ID and creation time (-CpuTime: Get-PerfyProcessCpuTime -CreatedTicks), and the failure is counted
    (pollErrors, pollError), which the judgement reports. Review L4: a child created before the window counts from its
    first reading, a child created in the window from its creation, whichever listing saw it first. The time a
    child is counted runs from that point (startSecond) to its last reading (lastSecond); CPU after the last reading
    is counted neither as CPU nor as time. Review M2: the CPU of the children is judged over the union of those times
    (coveredSeconds, Get-PerfyPresentMonCoverage), not over the window. A child that starts and ends between two
    listings is not seen; the judgement finds it in the collector's log (Get-PerfyFrameTimingProblem). The
    collector's own CPU is read at both ends by its ID and -CollectorCreatedTicks.
    Returns {cpu = {seconds (the window), collectorPercent, coveredSeconds, presentmonPercent (the children's CPU over
    coveredSeconds, in % of one core; -1 when nothing was read), windowPercent (the same CPU over the window),
    presentmonId (-First), startUtc, endUtc, polls, pollErrors[, pollError]}, children = [{id, parentId, commandLine,
    startUtc (its creation; '' when not read), cpuSeconds (-1 when never read), fromStart, firstSecond (first
    listed), startSecond, lastSecond, running (read at the last poll)}]}, with the seconds counted from the window's
    start. Read-only. -List, -CpuTime and -PollMilliseconds are the test seams; -Seconds below 60 is refused in an
    elevated session.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][int]$CollectorId,
        [Parameter(Mandatory)][System.Collections.IDictionary]$First,
        [long]$CollectorCreatedTicks = 0,
        [ValidateRange(1, 600)][int]$Seconds = 75,
        [scriptblock]$List = $null,
        [scriptblock]$CpuTime = $null,
        [ValidateRange(10, 5000)][int]$PollMilliseconds = $script:PresentMonPollMilliseconds
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'List', 'CpuTime', 'PollMilliseconds'
    if ((Test-PerfyElevated) -and ($Seconds -lt 60)) { throw 'Seconds below 60 is for non-elevated tests only' }
    if ($null -eq $List) { $List = { Get-PerfyPresentMonProcess } }
    if ($null -eq $CpuTime) { $CpuTime = { param($Id, $CreatedTicks) Get-PerfyProcessCpuTime -Id $Id -CreatedTicks $CreatedTicks } }
    # A CPU time that is missing or not a number is no reading (-1); a creation time that is missing is unknown (0).
    $cpuOf = { param($Value) if ($null -eq $Value) { [long]-1 } else { try { [long]$Value } catch { [long]-1 } } }
    $createdOf = { param($Value) $v = [long]0; if ($null -ne $Value) { try { $v = [long]$Value } catch { $v = [long]0 } }; [Math]::Max([long]0, $v) }
    $round = { param([double]$Value) [Math]::Round($Value, 3) }
    $windowStart = [DateTime]::UtcNow
    $windowTicks = $windowStart.Ticks
    # Per child (key: ID, creation time, order): its listing record, the reading it counts from (-1 until read; 0 for
    # a child created in the window), its last reading, when it was first listed, counted from and last read, and
    # whether it was read at the last poll.
    $state = @{}
    $order = New-Object System.Collections.ArrayList
    $byIdentity = @{}
    $byIdOnly = @{}
    $listed = $false
    $newChild = {
        param($Record, [long]$ChildId, [long]$Created, [double]$At, [bool]$Seeded)
        $fromStart = if ($Created -gt 0) { $Created -ge $windowTicks } else { (-not $Seeded) -and $listed }
        $startSecond = if ($fromStart -and ($Created -gt 0)) { & $round ([Math]::Max(0.0, ($Created - $windowTicks) / 1e7)) } else { $At }
        $key = [string]$ChildId + '/' + [string]$Created + '/' + [string]$order.Count
        $state[$key] = @{ id = $ChildId; created = $Created; record = $Record; base = $(if ($fromStart) { [long]0 } else { [long]-1 }); last = [long]-1; fromStart = $fromStart; firstSecond = $At; startSecond = $startSecond; lastSecond = -1.0; running = $Seeded }
        $null = $order.Add($key)
        if ($Created -gt 0) { $byIdentity[[string]$ChildId + '/' + [string]$Created] = $key } else { $byIdOnly[$ChildId] = $key }
        $key
    }
    $apply = {
        param($S, [long]$Ticks, [double]$At)
        if ($Ticks -lt 0) { return $false }
        if ($S.base -lt 0) { $S.base = $Ticks; $S.startSecond = $At }
        if ($Ticks -ge $S.last) {
            $S.last = $Ticks
            $S.lastSecond = $At
        }
        $true
    }
    $null = & $newChild $First ([long]$First['id']) (& $createdOf $First['createdTicks']) 0.0 $true
    $polls = 0
    $pollErrors = 0
    $pollError = ''
    $c0 = & $cpuOf (& $CpuTime $CollectorId $CollectorCreatedTicks)
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $at = & $round $clock.Elapsed.TotalSeconds
        $polls++
        $read = @{}
        $listing = $null
        try { $listing = @(& $List | Where-Object { ($_ -is [System.Collections.IDictionary]) -and ([long]$_['parentId'] -eq $CollectorId) }) }
        catch {
            $pollErrors++
            $pollError = $_.Exception.Message
        }
        if ($null -ne $listing) {
            foreach ($p in $listing) {
                $childId = [long]$p['id']
                $created = & $createdOf $p['createdTicks']
                $ticks = & $cpuOf $p['cpuTicks']
                if ($ticks -lt 0) { $ticks = & $cpuOf (& $CpuTime $childId $created) }
                $key = $null
                if ($created -gt 0) {
                    $key = $byIdentity[[string]$childId + '/' + [string]$created]
                    $unknown = $byIdOnly[$childId]
                    if (($null -eq $key) -and ($null -ne $unknown) -and ($state[$unknown].last -lt 0) -and ($state[$unknown].created -eq 0)) {
                        # A child known by its ID only and not read yet (-First without a creation time) gets its creation time.
                        $key = $unknown
                        $state[$key].created = $created
                        $byIdentity[[string]$childId + '/' + [string]$created] = $key
                        $byIdOnly.Remove($childId)
                    }
                }
                else {
                    $key = $byIdOnly[$childId]
                    # Without a creation time, a CPU time below the last reading is another process with the same ID.
                    if (($null -ne $key) -and ($ticks -ge 0) -and ($ticks -lt $state[$key].last)) { $key = $null }
                }
                if ($null -eq $key) { $key = & $newChild $p $childId $created $at $false }
                if (& $apply $state[$key] $ticks $at) { $read[$key] = $true }
            }
            $listed = $true
        }
        else {
            # Review M1: the listing failed; the children read at the previous poll are read by ID and creation time.
            foreach ($key in @($order)) {
                $s = $state[$key]
                if (-not $s.running) { continue }
                if (& $apply $s (& $cpuOf (& $CpuTime $s.id $s.created)) $at) { $read[$key] = $true }
            }
        }
        foreach ($key in $order) { $state[$key].running = $read.ContainsKey($key) }
        $elapsed = $clock.Elapsed.TotalSeconds
        if ($elapsed -ge $Seconds) { break }
        $left = [int][Math]::Ceiling(($Seconds - $elapsed) * 1000.0)
        Start-Sleep -Milliseconds ([Math]::Max(1, [Math]::Min($PollMilliseconds, $left)))
    }
    $c1 = & $cpuOf (& $CpuTime $CollectorId $CollectorCreatedTicks)
    # Review L1 (BC-2863): not $seconds, which is the parameter $Seconds under another case.
    $elapsedSeconds = $clock.Elapsed.TotalSeconds
    $children = New-Object System.Collections.ArrayList
    $total = 0.0
    $measured = 0
    foreach ($key in $order) {
        $s = $state[$key]
        $cpuSeconds = -1.0
        if (($s.base -ge 0) -and ($s.last -ge $s.base)) {
            $cpuSeconds = [double]($s.last - $s.base) / 1e7
            $total += $cpuSeconds
            $measured++
        }
        $startUtc = if ($s.created -gt 0) { Get-PerfyLogTimeText -At (New-Object DateTime($s.created, ([System.DateTimeKind]::Utc))) } else { '' }
        $null = $children.Add([ordered]@{ id = $s.id; parentId = [long]$s.record['parentId']; commandLine = [string]$s.record['commandLine']; startUtc = $startUtc; cpuSeconds = $cpuSeconds; fromStart = [bool]$s.fromStart; firstSecond = $s.firstSecond; startSecond = $s.startSecond; lastSecond = $s.lastSecond; running = [bool]$s.running })
    }
    $coverage = Get-PerfyPresentMonCoverage -Children ([object[]]@($children))
    $cpu = [ordered]@{
        seconds           = $elapsedSeconds
        collectorPercent  = $(if (($c0 -lt 0) -or ($c1 -lt $c0) -or ($elapsedSeconds -le 0)) { -1.0 } else { [double]($c1 - $c0) / 1e7 / $elapsedSeconds * 100.0 })
        coveredSeconds    = $coverage.coveredSeconds
        presentmonPercent = $coverage.percent
        windowPercent     = $(if (($measured -eq 0) -or ($elapsedSeconds -le 0)) { -1.0 } else { $total / $elapsedSeconds * 100.0 })
        presentmonId      = [long]$First['id']
        startUtc          = (Get-PerfyLogTimeText -At $windowStart)
        endUtc            = (Get-PerfyLogTimeText)
        polls             = $polls
        pollErrors        = $pollErrors
    }
    if ($pollError -ne '') { $cpu.pollError = $pollError }
    return [ordered]@{ cpu = $cpu; children = [object[]]@($children) }
}

function Get-PerfyPresentMonCoverage {
    <#
    .SYNOPSIS
    Item 361 (review M2): the time the PresentMon children of a measurement were counted, and their CPU over it: the union
    of the counted times (startSecond, or firstSecond in a record without it, to lastSecond) of every child whose CPU
    was read (cpuSeconds at least 0), their CPU in total, and that CPU in % of one core over the union (-1 when
    nothing was read or the union is empty). DEC-95 budgets the capture while it runs, so a child that ran for part
    of the window is judged over its own time, not over the window. Returns {coveredSeconds, cpuSeconds, percent}.
    Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([AllowNull()][AllowEmptyCollection()][object[]]$Children = @())
    $intervals = New-Object System.Collections.ArrayList
    $total = 0.0
    $measured = 0
    foreach ($c in @(@($Children) | Where-Object { $_ -is [System.Collections.IDictionary] })) {
        $cpuSeconds = [double]$c['cpuSeconds']
        if ($cpuSeconds -lt 0) { continue }
        $total += $cpuSeconds
        $measured++
        $from = if ($c.Contains('startSecond')) { [double]$c['startSecond'] } else { [double]$c['firstSecond'] }
        $to = [double]$c['lastSecond']
        if ($to -gt $from) { $null = $intervals.Add([pscustomobject]@{ from = [Math]::Max(0.0, $from); to = $to }) }
    }
    $covered = 0.0
    $end = -1.0
    foreach ($i in @($intervals | Sort-Object -Property from)) {
        if ($i.to -le $end) { continue }
        $covered += $i.to - [Math]::Max($i.from, $end)
        $end = $i.to
    }
    $covered = [Math]::Round($covered, 3)
    $percent = if (($measured -gt 0) -and ($covered -gt 0)) { $total / $covered * 100.0 } else { -1.0 }
    return [ordered]@{ coveredSeconds = $covered; cpuSeconds = $total; percent = $percent }
}

function Select-PerfyFpsSummary {
    <#
    .SYNOPSIS
    Item 361: the collector's frame-rate summaries among -Lines that are of one of -Targets (the PIDs the PresentMon
    children capture) and written at or after -Since (R4-F05: never a line of the old build), each matched from the
    record's start (R25-F02, BC-73): 'INFO  presentmon: frame.fps written for PID <target> of session <n>: <s> s above
    0, median <m>'. The collector writes one per target once 60 s of frames above 0 were written for it, over all of
    its children (provider.rs SUMMARY_SECONDS). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [AllowNull()][AllowEmptyCollection()][string[]]$Lines = @(),
        [AllowNull()][AllowEmptyCollection()][string[]]$Targets = @(),
        [AllowNull()]$Since = $null
    )
    $out = New-Object System.Collections.ArrayList
    if ($null -eq $Since) { return [string[]]@() }
    $from = ([DateTime]$Since).ToUniversalTime()
    $wanted = @(@($Targets) | Where-Object { -not [string]::IsNullOrEmpty($_) })
    foreach ($line in @($Lines)) {
        $at = Get-PerfyLogLineTime -Line $line
        if (($null -eq $at) -or ($at -lt $from)) { continue }
        $body = Get-PerfyLogRecordBody -Line $line
        if (($body -cmatch '\A INFO  presentmon: frame\.fps written for PID ([0-9]{1,10}) of session [1-9][0-9]*: [0-9]+ s above 0, median [0-9]+\.[0-9]+') -and ($wanted -ccontains $Matches[1])) {
            $null = $out.Add($line)
        }
    }
    return [string[]]@($out)
}

function Wait-PerfyFpsSummary {
    <#
    .SYNOPSIS
    Item 361: waits up to -Seconds for the collector's frame-rate summary of one of -Targets: reads the collector's
    'frame.fps written for PID' records at or after -Since every -PollMilliseconds (5000) and stops as soon as one is
    the summary of a target (Select-PerfyFpsSummary). BC-3069: the lines are kept in a local array and counted by their
    matches; before, an empty read stored in the evidence record became $null, which @() counts as one item, so the
    wait ended at its first read. A read that fails is retried at the next poll. Returns {lines (every record read,
    [string[]], empty when none), waitedSeconds, readError ('' or the last failure)}. Read-only. -LogFolder and
    -PollMilliseconds are the test seams.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][DateTime]$Since,
        [AllowEmptyCollection()][string[]]$Targets = @(),
        [ValidateRange(0, 300)][int]$Seconds = 60,
        [string]$LogFolder = $script:PerfyLogFolder,
        [ValidateRange(10, 10000)][int]$PollMilliseconds = 5000
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'LogFolder', 'PollMilliseconds'
    $read = @{ Since = $Since; Text = 'frame.fps written for PID ' }
    if ($PSBoundParameters.ContainsKey('LogFolder')) { $read.Folder = $LogFolder }
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $lines = [string[]]@()
    $readError = ''
    while ($true) {
        try { $lines = [string[]]@(Get-PerfyCollectorLogLine @read) }
        catch { $readError = $_.Exception.Message }
        if (@(Select-PerfyFpsSummary -Lines $lines -Targets $Targets -Since $Since).Count -gt 0) { break }
        $elapsed = $clock.Elapsed.TotalSeconds
        if ($elapsed -ge $Seconds) { break }
        $left = [int][Math]::Ceiling(($Seconds - $elapsed) * 1000.0)
        Start-Sleep -Milliseconds ([Math]::Max(1, [Math]::Min($PollMilliseconds, $left)))
    }
    return [ordered]@{ lines = $lines; waitedSeconds = [int]$clock.Elapsed.TotalSeconds; readError = $readError }
}

function Get-PerfyPresentMonStopCause {
    <#
    .SYNOPSIS
    Item 361 (review L2): the cause of a PresentMon child's stop from the collector's reason (supervisor.rs stop_child):
    'no target is named[: <why>]' or 'the target changed to PID <p>[: <why>]', where <why> is the reason the collector
    gave for dropping the target (analytics.rs). 'foreground' when it left the foreground for a few seconds or the
    rule named another app ('the classifier rule named PID <p>', or a target change without a reason); 'gone' when
    the target check found it gone or its PID belongs to another process (the app ended); 'other' for any other
    reason (the session check, a PresentMon failure, the capture stopping). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowEmptyString()][AllowNull()][string]$Why)
    $text = [string]$Why
    $changed = $false
    if ($text -cmatch '\Ano target is named(?:: (.*))?\z') { $text = [string]$Matches[1] }
    elseif ($text -cmatch '\Athe target changed to PID [0-9]{1,10}(?:: (.*))?\z') {
        $changed = $true
        $text = [string]$Matches[1]
    }
    if ($text -cmatch '\A(it left the foreground for [0-9]+ s|the classifier rule named PID [0-9]{1,10})') { return 'foreground' }
    if ($text -cmatch '\A(the target check found it gone|its PID belongs to another process)') { return 'gone' }
    if ($changed -and ($text -ceq '')) { return 'foreground' }
    return 'other'
}

function Get-PerfyPresentMonStopDetail {
    <#
    .SYNOPSIS
    Item 361 (BC-147): the part of a PresentMon child's stop reason that the result may name, for a stop of cause
    'other': one of the collector's fixed texts (PresentMon ended with an exit code or its output closed, an output
    flood, a reader thread that did not start, the session check, the capture or the online classifier stopping),
    else 'another reason (see the collector log)'. A reason can name other programs (the foreground's image, the app
    map's), so it is never copied whole. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowEmptyString()][AllowNull()][string]$Why)
    $text = [string]$Why
    if ($text -cmatch '\Ano target is named: (.*)\z') { $text = [string]$Matches[1] }
    elseif ($text -cmatch '\Athe target changed to PID [0-9]{1,10}: (.*)\z') { $text = [string]$Matches[1] }
    if ($text -cmatch '\A(PresentMon ended \((exit code -?[0-9]{1,10}|its output closed)\))') { return $Matches[1] }
    if ($text -cmatch '\A(PresentMon output flood \(over [0-9]{1,20} B/s for [0-9]{1,10} s\))') { return $Matches[1] }
    if ($text -cmatch '\Aa reader thread for the PresentMon child could not be started') { return 'a reader thread for the PresentMon child could not be started' }
    if ($text -cmatch '\Athe session check (failed|withheld it)') { return 'the session check failed' }
    if ($text -cmatch '\Athe capture stops') { return 'the capture stops' }
    if ($text -cmatch '\Athe online classifier stops') { return 'the online classifier stops' }
    return 'another reason (see the collector log)'
}

function ConvertFrom-PerfyPresentMonRecord {
    <#
    .SYNOPSIS
    Item 361: the collector's records of the key presentmon among -Lines, oldest first, each matched from the
    record's start (R25-F02, BC-73), reduced to the values the frame-timing judgement uses (BC-147: a record's text
    can name other programs, the foreground's image in a stop reason, so no text is kept). Every record has at (its
    UTC time, as the log writes it), kind and, when the collector left records of the key out of its log before it
    (its limit per key and minute), suppressed (their count). A start ('INFO  presentmon: PresentMon child PID <c>
    started for PID <t> of session <n>: <job limits>[; restarted for the same target: <why>]') adds child, target and
    limits (whether the job limits are the designed ones); a start whose limits were not read ('WARN  presentmon:
    PresentMon child PID <c> started; ...') has target '' and limits $false. A stop ('PresentMon child PID <c> for PID
    <t> of session <n> stopped after <s> s: <why>', INFO or WARN, supervisor.rs stop_child, BC-295) adds child,
    target, ran, cause (Get-PerfyPresentMonStopCause) and detail (Get-PerfyPresentMonStopDetail). A frame-rate
    summary ('frame.fps written for PID <t> of session <n>: <s> s above 0, median <m>[, min <a>, max <b>]') is kind
    'summary' with target, seconds and median. Any other record of the key is kind 'other'. A line without a time or
    of another key is skipped. Pure.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([AllowNull()][AllowEmptyCollection()][string[]]$Lines = @())
    $out = New-Object System.Collections.ArrayList
    $invariant = [System.Globalization.CultureInfo]::InvariantCulture
    $limitsPattern = '\A' + [regex]::Escape($script:PresentMonJobLimits) + '(\z| |;)'
    foreach ($line in @($Lines)) {
        $at = Get-PerfyLogLineTime -Line $line
        if ($null -eq $at) { continue }
        $body = Get-PerfyLogRecordBody -Line $line
        if ($body -cnotmatch '\A (INFO |WARN |ERROR) presentmon: ') { continue }
        $record = [ordered]@{ at = (Get-PerfyLogTimeText -At $at) }
        if ($body -cmatch '\A INFO  presentmon: PresentMon child PID ([1-9][0-9]{0,9}) started for PID ([0-9]{1,10}) of session [1-9][0-9]*: (.*)\z') {
            $child = [long]$Matches[1]
            $target = [string]$Matches[2]
            $rest = [string]$Matches[3]
            $record.kind = 'start'
            $record.child = $child
            $record.target = $target
            $record.limits = ($rest -cmatch $limitsPattern)
        }
        elseif ($body -cmatch '\A WARN  presentmon: PresentMon child PID ([1-9][0-9]{0,9}) started; ') {
            $record.kind = 'start'
            $record.child = [long]$Matches[1]
            $record.target = ''
            $record.limits = $false
        }
        elseif ($body -cmatch '\A (INFO|WARN)  presentmon: PresentMon child PID ([1-9][0-9]{0,9}) for PID ([0-9]{1,10}) of session [1-9][0-9]* stopped after ([0-9]{1,10}) s: (.*)\z') {
            $child = [long]$Matches[2]
            $target = [string]$Matches[3]
            $ran = [long]$Matches[4]
            $why = [string]$Matches[5]
            $record.kind = 'stop'
            $record.child = $child
            $record.target = $target
            $record.ran = $ran
            $record.cause = Get-PerfyPresentMonStopCause -Why $why
            $record.detail = Get-PerfyPresentMonStopDetail -Why $why
        }
        elseif ($body -cmatch '\A INFO  presentmon: frame\.fps written for PID ([0-9]{1,10}) of session [1-9][0-9]*: ([0-9]{1,10}) s above 0, median ([0-9]{1,10}\.[0-9]{1,10})') {
            $target = [string]$Matches[1]
            $seconds = [long]$Matches[2]
            $median = [double]::Parse($Matches[3], $invariant)
            $record.kind = 'summary'
            $record.target = $target
            $record.seconds = $seconds
            $record.median = $median
        }
        else { $record.kind = 'other' }
        # perfy-model log.rs: the count of the records left out is the last field of the next record of the key.
        if ($body -cmatch ' suppressed=([1-9][0-9]{0,9})\z') { $record.suppressed = [long]$Matches[1] }
        $null = $out.Add($record)
    }
    return [object[]]@($out)
}

function Get-PerfyPresentMonAfterStop {
    <#
    .SYNOPSIS
    Item 361 (BC-147): what the result keeps of the PresentMon processes found after the service stop: their process
    and parent IDs. The listing takes every process of the pinned image name, also one the user started with
    arguments that name a game (--process_name), so command lines are not kept; the judgement counts the processes.
    Pure.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([AllowNull()][AllowEmptyCollection()][object[]]$Processes = @())
    return [object[]]@(@($Processes) | Where-Object { $_ -is [System.Collections.IDictionary] } | ForEach-Object { [ordered]@{ id = [long]$_['id']; parentId = [long]$_['parentId'] } })
}

# The collector writes at most this many records per key and minute (perfy-model log.rs RateLimit::burst); the
# PresentMon records share the key presentmon.
$script:PerfyLogBurstPerMinute = 20

function Get-PerfyPresentMonLogGap {
    <#
    .SYNOPSIS
    Item 361 (review L3): why the collector's log may lack PresentMon records written from -From to -To, '' when
    nothing says so. The collector writes at most 20 records per key and minute and counts the others, so the next
    record of the key carries 'suppressed=<n>'; a start or stop record left out hides a child that lived between two
    listings. -Records are the records of the key presentmon (ConvertFrom-PerfyPresentMonRecord): one from -From on
    with a suppressed count, or 20 records within one minute that reaches into -From to -To, is a reason. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [AllowNull()][AllowEmptyCollection()][object[]]$Records = @(),
        [Parameter(Mandatory)][DateTime]$From,
        [AllowNull()]$To = $null
    )
    $times = New-Object System.Collections.ArrayList
    foreach ($r in @(@($Records) | Where-Object { $_ -is [System.Collections.IDictionary] })) {
        $at = Get-PerfyLogLineTime -Line ([string]$r['at'])
        if ($null -eq $at) { continue }
        $inside = ($at -ge $From) -and (($null -eq $To) -or ($at -le [DateTime]$To))
        if ($inside -and ([long]$r['suppressed'] -gt 0)) {
            return 'a record of the capture says that the collector left ' + [string][long]$r['suppressed'] + ' PresentMon record(s) out of its log'
        }
        $null = $times.Add($at)
    }
    $sorted = @($times | Sort-Object)
    for ($i = 0; $i -lt $sorted.Count; $i++) {
        $j = $i + $script:PerfyLogBurstPerMinute - 1
        if ($j -ge $sorted.Count) { break }
        $last = [DateTime]$sorted[$j]
        if ((($last - [DateTime]$sorted[$i]).TotalSeconds -lt 60) -and ($last -ge $From) -and (($null -eq $To) -or ([DateTime]$sorted[$i] -le [DateTime]$To))) {
            return 'the collector wrote ' + $script:PerfyLogBurstPerMinute + ' PresentMon records within one minute of the capture, its limit per minute, so it may have left others out of its log'
        }
    }
    return ''
}

function Get-PerfyFrameTimingGapProblem {
    <#
    .SYNOPSIS
    Item 361: the one problem that names why the evidence is incomplete when the PresentMon children of the window
    stopped (-Stops, ConvertFrom-PerfyPresentMonRecord stops) and parts of the evidence that those stops explain are
    missing (-Gaps): the 3D app left the foreground (the collector stopped PresentMon and started a new child when the
    app came back), the app ended, or a child stopped for another reason (its detail, one of the collector's fixed
    texts, Get-PerfyPresentMonStopDetail). No reason text of the collector is repeated: it can name other programs
    (BC-147). -Children is the number of children in the window. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][object[]]$Stops,
        [Parameter(Mandatory)][string[]]$Gaps,
        [int]$Children = 1
    )
    $invariant = [System.Globalization.CultureInfo]::InvariantCulture
    $ranText = { param($List) (@($List | ForEach-Object { 'PID ' + ([long]$_['child']).ToString($invariant) + ' after ' + ([long]$_['ran']).ToString($invariant) + ' s' }) -join ', ') }
    $foreground = @($Stops | Where-Object { [string]$_['cause'] -ceq 'foreground' })
    $gone = @($Stops | Where-Object { [string]$_['cause'] -ceq 'gone' })
    $other = @($Stops | Where-Object { [string]$_['cause'] -ceq 'other' })
    $causes = New-Object System.Collections.ArrayList
    if ($foreground.Count -gt 0) {
        $null = $causes.Add('the 3D app left the foreground ' + $foreground.Count + ' time(s) during the capture (the collector stopped PresentMon child ' + (& $ranText $foreground) + ')')
    }
    if ($gone.Count -gt 0) { $null = $causes.Add('the 3D app ended during the capture (the collector stopped PresentMon child ' + (& $ranText $gone) + ')') }
    foreach ($s in $other) { $null = $causes.Add('PresentMon child PID ' + ([long]$s['child']).ToString($invariant) + ' stopped after ' + ([long]$s['ran']).ToString($invariant) + ' s: ' + [string]$s['detail']) }
    $restarts = if ($Children -gt 1) { '; the collector started ' + ($Children - 1) + ' new child(ren) in the window' } else { '' }
    $advice = if ($foreground.Count -gt 0) { '. Keep the 3D app in front, without switching to another window, for the whole capture, and run the step again' } else { '' }
    return 'the evidence is incomplete because ' + ($causes -join ', and ') + $restarts + ': ' + ($Gaps -join ', and ') + $advice
}

function Get-PerfyFrameTimingProblem {
    <#
    .SYNOPSIS
    Problems of the frame-timing evidence (SG4 C4) the frame-timing step recorded: a capture started (when none did, the
    problem names the missing agent if the evidence's agent record says it was not connected, BC-185); the first
    child's mitigations are those of security-architecture 5 (never the Win32k disable). Item 361 (BC-3068): the
    children of the window are every child the step listed (children; the first one, child, in a record without
    that list), every child whose start the collector logged between captureStart and captureEnd that is not a
    listed one (the same ID and a start within 10 s of its creation, review M3), and every child whose stop it logged there
    without a known start (review L3). Each listed child has the fixed command line and the collector as parent; for each
    child of the window the collector logged its start with the designed job limits (its PID and its --process_id
    target); the collector logged the frame-rate summary of one of their targets; each child that ran during the
    CPU window had its CPU read; and PresentMon ran for at least 60 s of the CPU window, over which the children's
    CPU together is at most 1.5 % of one core (DEC-95; review M2: Get-PerfyPresentMonCoverage, over the time PresentMon ran,
    not over the window). The collector's records are presentmonRecords (ConvertFrom-PerfyPresentMonRecord: their
    judged values, never their text, BC-147); they count only after the start of the new collector process
    (R4-F05). Review L2: the gaps
    that the stops of the window explain (no summary, too little time covered, the CPU of a child that stopped) are
    named in one problem with the stops as the reason (Get-PerfyFrameTimingGapProblem); a child that was not read
    and did not stop, a failed listing (cpu.pollErrors), a failed log read and a log that may lack records (review L3,
    Get-PerfyPresentMonLogGap) are problems of their own. Perfy_PM ran during the capture and was gone after the
    stop, and a running RSXTraceSession stayed (presence records, R4-F06); no PresentMon process after the stop; the
    service runs again; NT SERVICE\Perfy is listed in Performance Log Users. Pure: it reads the record only.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Evidence)
    $out = New-Object System.Collections.ArrayList
    $e = $Evidence
    if ($null -eq $e['child']) {
        # BC-185: without a connected agent the collector learns no foreground app, so no capture can start; the
        # missing agent is named instead of the user's 3D app.
        $agent = $e['agent']
        if (($agent -is [System.Collections.IDictionary]) -and -not [bool]$agent['connected']) {
            $null = $out.Add('no PresentMon capture started within ' + [string]$e['waitedSeconds'] + ' s: the agent is not running or not connected in the reader session, so the collector knew no foreground app (' + [string]$agent['detail'] + ')')
        }
        elseif ($e.Contains('listError')) {
            $null = $out.Add('no PresentMon capture was seen within ' + [string]$e['waitedSeconds'] + ' s: the PresentMon processes were not listed (' + [string]$e['listError'] + ')')
        }
        else {
            $null = $out.Add('no PresentMon capture started within ' + [string]$e['waitedSeconds'] + ' s: no 3D app of the reader session was in front')
        }
        return [string[]]@($out)
    }
    $child = $e['child']
    $invariant = [System.Globalization.CultureInfo]::InvariantCulture
    $targetOf = { param($CommandLine) if ([string]$CommandLine -cmatch ' --process_id ([0-9]{1,10}) ') { $Matches[1] } else { '' } }
    # Item 361 (BC-3068): every child the step listed during its window; a record without the list has the first one.
    $hasList = $e.Contains('children') -and (@($e['children'] | Where-Object { $_ -is [System.Collections.IDictionary] }).Count -gt 0)
    $listedChildren = if ($hasList) { @($e['children'] | Where-Object { $_ -is [System.Collections.IDictionary] }) } else { @($child) }
    foreach ($c in $listedChildren) {
        $cid = ([long]$c['id']).ToString($invariant)
        if ([string]$c['commandLine'] -cnotmatch $script:PresentMonCommandPattern) { $null = $out.Add('the command line of PresentMon child PID ' + $cid + ' is ' + [string]$c['commandLine']) }
        if ([long]$c['parentId'] -ne [long]$e['collectorId']) { $null = $out.Add('the parent of PresentMon child PID ' + $cid + ' is ' + [string]$c['parentId'] + ', not the collector ' + [string]$e['collectorId']) }
    }
    if ($null -eq $e['mitigations']) {
        $null = $out.Add('the PresentMon mitigations were not read: ' + [string]$e['mitigationError'])
    }
    else {
        foreach ($p in @(Get-PerfyMitigationProblem -Mitigation $e['mitigations'] -Role PresentMon)) { $null = $out.Add($p) }
    }
    # Review L2: the reads that failed are named as such, never put down to the app's switches.
    $cpu = $e['cpu']
    $hasCpu = $cpu -is [System.Collections.IDictionary]
    if ($hasCpu -and ([int]$cpu['pollErrors'] -gt 0)) {
        $null = $out.Add('the PresentMon children were not listed ' + [string][int]$cpu['pollErrors'] + ' time(s) during the CPU window (' + [string]$cpu['pollError'] + '), so a child that started meanwhile may be missing from the measurement')
    }
    if ($e.Contains('logError')) { $null = $out.Add('the collector log was not read: ' + [string]$e['logError']) }
    if ($e.Contains('fpsReadError')) { $null = $out.Add('the collector log was not read while waiting for the frame-rate summary: ' + [string]$e['fpsReadError']) }
    # R4-F05: only records written after the new collector process started. R25-F02 (BC-73): each record was matched
    # from its start (level, key, message), never as text inside another (ConvertFrom-PerfyPresentMonRecord).
    $start = Get-PerfyLogLineTime -Line ([string]$e['collectorStart'])
    if ($null -eq $start) { $null = $out.Add('the start time of the collector process was not read, so its log lines cannot be told from the old build''s') }
    $records = @(if ($null -ne $start) {
            foreach ($r in @($e['presentmonRecords'] | Where-Object { $_ -is [System.Collections.IDictionary] })) {
                $recordAt = Get-PerfyLogLineTime -Line ([string]$r['at'])
                if (($null -eq $recordAt) -or ($recordAt -lt $start)) { continue }
                $copy = [ordered]@{}
                foreach ($k in @($r.Keys)) { $copy[$k] = $r[$k] }
                $copy['at'] = $recordAt
                $copy
            }
        })
    $from = Get-PerfyLogLineTime -Line ([string]$e['captureStart'])
    $to = Get-PerfyLogLineTime -Line ([string]$e['captureEnd'])
    $cpuEnd = if ($hasCpu) { Get-PerfyLogLineTime -Line ([string]$cpu['endUtc']) } else { $null }
    $inWindow = { param($At) ($null -ne $from) -and ($At -ge $from) -and (($null -eq $to) -or ($At -le $to)) }
    # Review M3: a start record is a listed child's when the ID is the same and the record follows its creation by at most
    # 10 s (the collector logs the start once the job and the readers are set up); without a creation time, the ID
    # alone decides.
    $sameStart = { param($Child, $At) ($null -eq $Child.startAt) -or (($At -ge $Child.startAt.AddSeconds(-1)) -and ($At -le $Child.startAt.AddSeconds(10))) }
    # The children of the window: the listed ones, those whose start the collector logged in the window, and those
    # whose stop it logged there without a known start.
    $window = New-Object System.Collections.ArrayList
    foreach ($c in $listedChildren) {
        $measured = if ($hasList) { [double]$c['cpuSeconds'] -ge 0 } else { $hasCpu -and ([double]$cpu['presentmonPercent'] -ge 0) }
        $null = $window.Add([ordered]@{ id = [long]$c['id']; target = (& $targetOf $c['commandLine']); startAt = (Get-PerfyLogLineTime -Line ([string]$c['startUtc'])); listed = $true; measured = $measured; needsCpu = $true; stop = $null })
    }
    foreach ($r in @($records | Where-Object { ([string]$_['kind'] -ceq 'start') -and (& $inWindow $_['at']) })) {
        $rid = [long]$r['child']
        $at = $r['at']
        if (@($window | Where-Object { ($_.id -eq $rid) -and (& $sameStart $_ $at) }).Count -gt 0) { continue }
        # A child that started after the CPU window needs no reading.
        $null = $window.Add([ordered]@{ id = $rid; target = [string]$r['target']; startAt = $at; listed = $false; measured = $false; needsCpu = (($null -eq $cpuEnd) -or ($at -le $cpuEnd)); stop = $null })
    }
    # Each stop belongs to the child of the window with its ID that started last before it. Review L3: a stop in the window of
    # a child the step neither listed nor saw start is a child whose start record is missing; it ran unmeasured.
    $stops = New-Object System.Collections.ArrayList
    foreach ($r in @($records | Where-Object { [string]$_['kind'] -ceq 'stop' })) {
        $rid = [long]$r['child']
        $at = $r['at']
        if (($null -ne $from) -and -not (& $inWindow $at)) { continue }
        $owners = @($window | Where-Object { ($_.id -eq $rid) -and ($null -eq $_.stop) -and (($null -eq $_.startAt) -or ($_.startAt -le $at)) } | Sort-Object -Property { if ($null -eq $_.startAt) { [DateTime]::MinValue } else { $_.startAt } } -Descending)
        if ($owners.Count -gt 0) { $owners[0].stop = $r }
        elseif ($null -ne $from) { $null = $window.Add([ordered]@{ id = $rid; target = [string]$r['target']; startAt = $null; listed = $false; measured = $false; needsCpu = $true; stop = $r }) }
        else { continue }
        $null = $stops.Add($r)
    }
    # BC-295, R25b-F02: the limits end the start record, or are followed by a field or by '; restarted for the same
    # target: <why>'.
    foreach ($w in $window) {
        $starts = @($records | Where-Object { ([string]$_['kind'] -ceq 'start') -and ([long]$_['child'] -eq $w.id) -and ([string]$_['target'] -ceq $w.target) -and [bool]$_['limits'] -and (& $sameStart $w $_['at']) })
        if (($w.target -eq '') -or ($starts.Count -eq 0)) { $null = $out.Add('the new collector logged no start of child PID ' + $w.id.ToString($invariant) + ' for PID ' + $w.target + ' with the designed job limits') }
    }
    # Review L2: the gaps the stops of the window explain go into one problem with them; the others stand alone.
    $explained = New-Object System.Collections.ArrayList
    $targets = [string[]]@($window | ForEach-Object { $_.target } | Where-Object { $_ -ne '' } | Select-Object -Unique)
    if (@($records | Where-Object { ([string]$_['kind'] -ceq 'summary') -and ($targets -ccontains [string]$_['target']) }).Count -eq 0) {
        $gap = 'no frame.fps summary for PID ' + ($targets -join ' or ') + ' (60 s of frames above 0)'
        if ($stops.Count -gt 0) { $null = $explained.Add($gap) } else { $null = $out.Add('the new collector logged ' + $gap) }
    }
    $windowSeconds = if ($hasCpu) { [double]$cpu['seconds'] } else { 0.0 }
    $covered = $windowSeconds
    $rate = if ($hasCpu) { [double]$cpu['presentmonPercent'] } else { -1.0 }
    if ($hasList) {
        $coverage = Get-PerfyPresentMonCoverage -Children ([object[]]$listedChildren)
        $covered = [double]$coverage.coveredSeconds
        $rate = [double]$coverage.percent
    }
    if ((-not $hasCpu) -or ($windowSeconds -lt 60)) {
        $null = $out.Add('no CPU measurement over at least 60 s')
    }
    elseif ($covered -lt $script:PresentMonCoveredSeconds) {
        $gap = 'PresentMon ran for ' + $covered.ToString('0.0', $invariant) + ' s of the ' + $windowSeconds.ToString('0.0', $invariant) + ' s CPU window (at least ' + $script:PresentMonCoveredSeconds + ' s are needed)'
        if ($stops.Count -gt 0) { $null = $explained.Add($gap) } else { $null = $out.Add('the CPU of PresentMon was measured for ' + $covered.ToString('0.0', $invariant) + ' s of the ' + $windowSeconds.ToString('0.0', $invariant) + ' s CPU window; at least ' + $script:PresentMonCoveredSeconds + ' s are needed') }
    }
    elseif ($rate -gt $script:PresentMonCpuBudget) {
        $null = $out.Add('PresentMon used ' + $rate.ToString('0.000', $invariant) + ' % of one core over the ' + $covered.ToString('0.0', $invariant) + ' s it ran, budget ' + $script:PresentMonCpuBudget)
    }
    $stoppedUnread = @($window | Where-Object { (-not $_.measured) -and $_.needsCpu -and ($null -ne $_.stop) } | ForEach-Object { $_.id.ToString($invariant) })
    $unread = @($window | Where-Object { (-not $_.measured) -and $_.needsCpu -and ($null -eq $_.stop) } | ForEach-Object { $_.id.ToString($invariant) })
    if ($stoppedUnread.Count -gt 0) { $null = $explained.Add('the CPU of PresentMon child PID ' + ($stoppedUnread -join ', ') + ' was not measured') }
    if ($unread.Count -gt 0) { $null = $out.Add('the CPU of PresentMon child PID ' + ($unread -join ', ') + ' was not read, and it did not stop during the capture') }
    if ($explained.Count -gt 0) { $null = $out.Add((Get-PerfyFrameTimingGapProblem -Stops ([object[]]@($stops)) -Gaps ([string[]]@($explained)) -Children $window.Count)) }
    # Review L3: records the collector may have left out of its log hide children that lived between two listings.
    if ($e.Contains('presentmonRecords') -and ($null -ne $from)) {
        $logGap = Get-PerfyPresentMonLogGap -Records ([object[]]@($e['presentmonRecords'] | Where-Object { $_ -is [System.Collections.IDictionary] })) -From $from -To $to
        if ($logGap -ne '') { $null = $out.Add($logGap + ', so a child that started and stopped between two listings may be missing from the measurement') }
    }
    # R4-F06: presence records ({perfyPm, rsxTraceSession}), never the session lists; a missing record fails.
    $runs = { param($record, [string]$key) ($record -is [System.Collections.IDictionary]) -and [bool]$record[$key] }
    $before = $e['etwBefore']
    $during = $e['etwDuring']
    $after = $e['etwAfter']
    if (-not ($after -is [System.Collections.IDictionary])) { $null = $out.Add('the ETW sessions after the stop were not read') }
    if ($e.Contains('etwDuringError')) { $null = $out.Add('the ETW sessions during the capture were not read: ' + [string]$e['etwDuringError']) }
    elseif (-not (& $runs $during 'perfyPm')) { $null = $out.Add('no Perfy_PM session during the capture') }
    if (& $runs $after 'perfyPm') { $null = $out.Add('Perfy_PM still runs after the service stop') }
    if ((& $runs $before 'rsxTraceSession') -and (-not (& $runs $during 'rsxTraceSession') -or -not (& $runs $after 'rsxTraceSession'))) {
        $null = $out.Add('RSXTraceSession ran before the upgrade and stopped during the capture or the stop')
    }
    # BC-3069: a missing record is not read as one process (@($null) counts one item).
    if (-not $e.Contains('presentmonAfterStop')) { $null = $out.Add('the PresentMon processes after the service stop were not read') }
    elseif (@($e['presentmonAfterStop'] | Where-Object { $null -ne $_ }).Count -ne 0) { $null = $out.Add('a PresentMon process remains after the service stop') }
    if (-not [bool]$e['stopped']) { $null = $out.Add('the service did not stop' + $(if ($e.Contains('stopState')) { ' (state ' + [string]$e['stopState'] + ')' } else { '' })) }
    if (-not [bool]$e['restarted']) { $null = $out.Add('the service did not run again after the restart' + $(if ($e.Contains('restartError')) { ': ' + [string]$e['restartError'] } else { '' })) }
    if (-not [bool]$e['serviceInLogUsers']) { $null = $out.Add('NT SERVICE\Perfy is not listed in S-1-5-32-559 (' + [string]$e['logUsersDetail'] + ')') }
    return [string[]]@($out)
}

function Read-PerfyStoppedServiceEvidence {
    <#
    .SYNOPSIS
    The SG4 C4 reads while the Perfy service is stopped (Invoke-PerfyServiceStopWindow): the presence of Perfy_PM
    and RSXTraceSession and the session names added or removed since -EtwBefore (the names before the upgrade,
    kept in memory only, R4-F06), the PresentMon processes (their IDs only, Get-PerfyPresentMonAfterStop: item 361,
    BC-147), and the service SID's membership of Performance Log Users (CIM and ADSI reads by SID, not the group's
    member list). Read-only; writes into -Evidence.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Evidence,
        [AllowEmptyCollection()][string[]]$EtwBefore = @()
    )
    $names = Get-PerfyEtwSessionName
    $Evidence.etwAfter = Get-PerfyEtwSessionPresence -Names $names
    $Evidence.etwChanged = Compare-PerfyEtwSessionName -Before $EtwBefore -After $names
    $Evidence.presentmonAfterStop = @(Get-PerfyPresentMonAfterStop -Processes @(Get-PerfyPresentMonProcess))
    $member = Test-PerfyGroupMember -GroupSid $script:PerformanceLogUsersSid -MemberSid $script:PerfyServiceSid
    $Evidence.serviceInLogUsers = [bool]$member.listed
    $Evidence.logUsersDetail = [string]$member.detail
}

function Invoke-PerfyServiceStopWindow {
    <#
    .SYNOPSIS
    Stops a service (the Perfy collector, through the SCM), waits up to -StopSeconds (60) for Stopped, runs -Read
    with the evidence record while it is stopped, and starts the service again in a finally block whatever the stop
    wait or -Read did (R4-F02, BC-145): an exception (a busy WMI service in a CIM read) is rethrown only after the
    start. Neither the stop nor the start waits on its own (R6-F02): Stop-Service runs with -NoWait and the start
    is the SCM's ServiceController.Start, so a service that stays StopPending or StartPending ends at this
    function's limits instead of holding the step without any. Records stopped, stopState, restartAttempted,
    restarted (Running within -StopSeconds and still after -SettleSeconds) and, when the start or its read failed
    (a service still StopPending cannot be started), restartError in -Evidence. The read while the service is
    stopped is Read-PerfyStoppedServiceEvidence (with -EtwBefore). -WhatIf stops, reads and records nothing.
    -Read, -Name and -StopSeconds are the test seams (refused in an elevated session unless they are absent,
    Perfy and 60; R6-F06).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Evidence,
        [AllowEmptyCollection()][string[]]$EtwBefore = @(),
        [scriptblock]$Read = $null,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name = 'Perfy',
        [ValidateRange(1, 60)][int]$StopSeconds = 60,
        [ValidateRange(0, 120)][int]$SettleSeconds = 10
    )
    # Test seams only: the real step always stops and restarts the installed Perfy service, with the 60 s limits.
    if (($Name -cne 'Perfy') -and (Test-PerfyElevated)) { throw 'Name is for non-elevated tests only' }
    if (($StopSeconds -ne 60) -and (Test-PerfyElevated)) { throw 'StopSeconds is for non-elevated tests only' }
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read'
    if (-not $PSCmdlet.ShouldProcess($Name, 'stop the service, read the evidence while it is stopped, start it again')) { return }
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.Management')
    $Evidence.stopped = $false
    $Evidence.restartAttempted = $false
    $Evidence.restarted = $false
    try {
        # R6-F02 (BC-170): -NoWait. Without it Stop-Service waits for Stopped for as long as the service stays
        # StopPending (a collector that hangs while it ends its PresentMon child), with no limit of its own, so
        # neither this function's limit nor the restart below would be reached.
        $stop = Stop-PerfyServiceBounded -Name $Name -Seconds $StopSeconds
        $Evidence.stopped = $stop.stopped
        $Evidence.stopState = $stop.stopState
        if ($null -ne $Read) { $null = & $Read $Evidence }
        else { Read-PerfyStoppedServiceEvidence -Evidence $Evidence -EtwBefore $EtwBefore }
    }
    finally {
        # Whatever happened above: the collector is never left stopped by this step.
        $Evidence.restartAttempted = $true
        $start = Start-PerfyServiceBounded -Name $Name -Seconds (2 * $StopSeconds) -SettleSeconds $SettleSeconds
        $Evidence.restarted = $start.restarted
        if ($null -ne $start.restartError) { $Evidence.restartError = $start.restartError }
    }
}

function Stop-PerfyServiceBounded {
    <#
    .SYNOPSIS
    Asks the SCM to stop a service and waits up to -Seconds for Stopped. Returns {stopped, stopState} (stopState
    'absent' for a service that does not exist). R6-F02 (BC-170): Stop-Service runs with -NoWait; without it,
    Stop-Service waits for Stopped for as long as the service stays StopPending, with no limit of its own, so
    neither this function's limit nor the caller's restart would be reached. Shared by
    Invoke-PerfyServiceStopWindow and Invoke-PerfyRmsdkDiagStep (#148).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name,
        [ValidateRange(1, 120)][int]$Seconds = 60
    )
    if (-not $PSCmdlet.ShouldProcess($Name, 'stop the service')) { return [pscustomobject]@{ stopped = $false; stopState = 'WhatIf' } }
    Stop-Service -Name $Name -NoWait -ErrorAction SilentlyContinue
    $stopClock = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        $state = Get-PerfyServiceRuntime -SettleSeconds 0 -Name $Name
        if ((-not [bool]$state['exists']) -or ([string]$state['state'] -ceq 'Stopped')) { break }
        Start-Sleep -Seconds 1
    } while ($stopClock.Elapsed.TotalSeconds -lt $Seconds)
    return [pscustomobject]@{
        stopped   = [bool]$state['exists'] -and ([string]$state['state'] -ceq 'Stopped')
        stopState = $(if ([bool]$state['exists']) { [string]$state['state'] } else { 'absent' })
    }
}

function Start-PerfyServiceBounded {
    <#
    .SYNOPSIS
    Starts a stopped service through the SCM and waits for Running within -Seconds, then checks it is still
    Running after -SettleSeconds. Returns {restarted, restartError} (restartError $null when it runs). Never
    throws: a failure is the record. ServiceController.Start asks the SCM and returns (Start-Service waits for
    Running without a limit of its own, R6-F02); it throws for a service that is absent or still StopPending.
    R7-F01 (BC-170): a service still StopPending is waited for and the start retried within -Seconds; a service
    already Running or StartPending is not started again. Shared by Invoke-PerfyServiceStopWindow and
    Invoke-PerfyRmsdkDiagStep (#148).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name,
        [ValidateRange(1, 240)][int]$Seconds = 120,
        [ValidateRange(0, 120)][int]$SettleSeconds = 10
    )
    if (-not $PSCmdlet.ShouldProcess($Name, 'start the service')) { return [pscustomobject]@{ restarted = $false; restartError = 'WhatIf' } }
    $restarted = $false
    $restartError = $null
    try {
        $startClock = [System.Diagnostics.Stopwatch]::StartNew()
        $startError = $null
        do {
            $running = Get-PerfyServiceRuntime -SettleSeconds 0 -Name $Name
            if ((-not [bool]$running['exists']) -or ([string]$running['state'] -ceq 'Running')) { break }
            if ([string]$running['state'] -ceq 'Stopped') {
                try {
                    $controller = Get-Service -Name $Name -ErrorAction Stop
                    try { $controller.Start() }
                    finally { $controller.Dispose() }
                    $startError = $null
                }
                catch { $startError = $_.Exception.Message }
            }
            Start-Sleep -Seconds 1
        } while ($startClock.Elapsed.TotalSeconds -lt $Seconds)
        $running = Get-PerfyServiceRuntime -SettleSeconds $SettleSeconds -Name $Name
        $restarted = [bool]$running['exists'] -and ([string]$running['state'] -ceq 'Running')
        if ((-not $restarted) -and ($null -ne $startError)) { $restartError = $startError }
        elseif (-not $restarted) {
            $restartError = 'the service did not reach Running (state ' + [string]$running['state'] + ')'
        }
    }
    catch { $restartError = $_.Exception.Message }
    return [pscustomobject]@{ restarted = $restarted; restartError = $restartError }
}

function Get-PerfyFrameTimingRequest {
    <#
    .SYNOPSIS
    The request the frame-timing step prints before its capture (item 361): bring a 3D app of the session to the
    front and keep it there, without switching to another window, until the step says the capture is done, with the
    step's own limits: up to -WaitSeconds for the capture to start, -CpuSeconds of capture, up to -SummarySeconds
    more for the collector's frame-rate summary. A switch of a few seconds makes the collector stop PresentMon
    (analytics.rs: the target is dropped 5 s after it leaves the foreground), and PresentMon must run for at least
    60 s of the capture ($script:PresentMonCoveredSeconds). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][int]$WaitSeconds,
        [Parameter(Mandatory)][int]$CpuSeconds,
        [Parameter(Mandatory)][int]$SummarySeconds
    )
    $capture = $CpuSeconds + $SummarySeconds
    $minutes = [int][Math]::Ceiling($capture / 60.0)
    return 'Frame timing (SG4 C4): bring a 3D app of your session to the front now (a game, or any window that uses the 3D engine at least 30 %) and keep it in front, without switching to another window, until this window says the capture is done. The step waits up to ' + $WaitSeconds + ' s for the capture to start; the capture then takes ' + $CpuSeconds + ' s, and up to ' + $SummarySeconds + ' s more for the collector''s frame-rate summary (at most ' + $capture + ' s, about ' + $minutes + ' minutes). Switching away for a few seconds makes the collector stop PresentMon, which can leave the evidence incomplete: PresentMon must run for at least ' + $script:PresentMonCoveredSeconds + ' s of the ' + $CpuSeconds + ' s. The step then stops and restarts the Perfy service.'
}

function Invoke-PerfyFrameTimingEvidence {
    <#
    .SYNOPSIS
    The SG4 C4 evidence of the frame-timing step (DEC-121), FrameTiming installed: asks the user (printed,
    Get-PerfyFrameTimingRequest) to bring a 3D app of the reader session to the front and keep it there for the whole
    capture, waits up to -WaitSeconds for the collector's PresentMon child, records its command line, parent and
    mitigations and whether Perfy_PM and RSXTraceSession run, measures the collector's CPU and that of every
    PresentMon child of the collector over -CpuSeconds (at least 60; item 361: Measure-PerfyPresentMonChild, so a
    child restarted after the app left the foreground is measured too), waits up to -SummarySeconds for the
    collector's frame-rate summary of one of their targets (Wait-PerfyFpsSummary), prints that the capture is done,
    reads the collector's log lines, stops the Perfy service (System32 sc.exe semantics through Stop-Service), records the two
    sessions' presence and the session names added or removed since -EtwBefore (the names before the upgrade, kept
    in memory only, R4-F06), the PresentMon processes and the service SID's membership of Performance Log Users
    after the stop, and starts the service again whatever those reads did (Invoke-PerfyServiceStopWindow, R4-F02).
    The record is in -Result from the start, so an exception leaves what was read and the restart state. Adds the
    'frame-timing' step (Get-PerfyFrameTimingProblem). Item 361 (review L5): a service that cannot be read fails the step
    before the request and stops nothing; the listings, the ETW and mitigation reads during the capture and the log
    reads record their failures and the step goes on to the service stop. -Agent is the agent step's record
    ($Result.agent, BC-185). -WhatIf records nothing and changes nothing.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][DateTime]$Since,
        [string[]]$EtwBefore = @(),
        [ValidateRange(10, 900)][int]$WaitSeconds = 180,
        [ValidateRange(60, 600)][int]$CpuSeconds = 75,
        [ValidateRange(0, 300)][int]$SummarySeconds = 60,
        [System.Collections.IDictionary]$Agent = $null
    )
    if (-not $PSCmdlet.ShouldProcess('Perfy', 'stop and start the service after the frame-timing evidence')) { return }
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.Management')
    # R4-F06: the session lists stay in memory; the record holds presence and the names added or removed.
    $e = [ordered]@{ etwBefore = Get-PerfyEtwSessionPresence -Names $EtwBefore }
    # BC-185: the agent step's record (connected, detail), so a capture that never starts names a missing agent.
    if ($null -ne $Agent) { $e.agent = [ordered]@{ connected = [bool]$Agent['connected']; detail = [string]$Agent['detail'] } }
    # R4-F02: the record is in the result from here on, so an exception still leaves what was read and the
    # restart state.
    $Result.frameTiming = $e
    # Item 361 (review L5): a service that cannot be read ends the step here, before the request and before anything is
    # stopped; every read after it is recorded when it fails, and the step goes on to the service stop.
    try { $service = Get-PerfyServiceRuntime -SettleSeconds 0 }
    catch {
        $e.serviceError = $_.Exception.Message
        Add-PerfyStep -Result $Result -Name 'frame-timing' -Ok $false -Detail ('the Perfy service was not read, so no capture was asked for and the service was not stopped: ' + $e.serviceError)
        return
    }
    $e.collectorId = [int]$service['processId']
    # R4-F05: the log lines read below start at the new collector process's start, not at the step's start, so
    # nothing the old build logged before its stop counts; the judgement checks it again.
    $e.collectorStart = Get-PerfyProcessStartUtc -Id $e.collectorId
    $collectorStartAt = Get-PerfyLogLineTime -Line $e.collectorStart
    $logSince = if ($null -ne $collectorStartAt) { $collectorStartAt } else { $Since }
    Write-Output (Get-PerfyFrameTimingRequest -WaitSeconds $WaitSeconds -CpuSeconds $CpuSeconds -SummarySeconds $SummarySeconds)
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $child = $null
    while ($clock.Elapsed.TotalSeconds -lt $WaitSeconds) {
        # A listing that fails is recorded and taken again (AGENTS.md 15).
        try { $child = @(Get-PerfyPresentMonProcess | Where-Object { [int]$_['parentId'] -eq $e.collectorId }) | Select-Object -First 1 }
        catch { $child = $null; $e.listError = $_.Exception.Message }
        if ($null -ne $child) { break }
        Start-Sleep -Seconds 2
    }
    $e.waitedSeconds = [int]$clock.Elapsed.TotalSeconds
    $e.child = $child
    if ($null -ne $child) {
        # Item 361: the window starts when the first child is seen; the children and stops the collector logs from
        # here to captureEnd are judged with it.
        $e.captureStart = Get-PerfyLogTimeText
        try { $e.etwDuring = Get-PerfyEtwSessionPresence -Names (Get-PerfyEtwSessionName) }
        catch { $e.etwDuring = $null; $e.etwDuringError = $_.Exception.Message }
        try { $e.mitigations = Get-PerfyProcessMitigation -Id ([int]$child['id']) }
        catch { $e.mitigations = $null; $e.mitigationError = $_.Exception.Message }
        # Item 361 (BC-3068): every child of the collector during the window, not only the first one; the
        # collector's own CPU is read by its ID and start time (review M3).
        $collectorCreated = if ($null -ne $collectorStartAt) { $collectorStartAt.Ticks } else { [long]0 }
        $measured = Measure-PerfyPresentMonChild -CollectorId $e.collectorId -CollectorCreatedTicks $collectorCreated -First $child -Seconds $CpuSeconds
        $e.cpu = $measured.cpu
        $e.children = $measured.children
        # The summary of a PID the children capture (their --process_id), not of any other target.
        $targets = [string[]]@($e.children | ForEach-Object { if ([string]$_['commandLine'] -cmatch ' --process_id ([0-9]{1,10}) ') { $Matches[1] } } | Select-Object -Unique)
        $summary = Wait-PerfyFpsSummary -Since $logSince -Targets $targets -Seconds $SummarySeconds
        if ($summary.readError -ne '') { $e.fpsReadError = $summary.readError }
        $e.captureEnd = Get-PerfyLogTimeText
        Write-Output 'Frame timing (SG4 C4): the capture is done; the 3D app may leave the front. The step now stops and restarts the Perfy service.'
    }
    # The collector's presentmon records since its start (children, stops, summaries, and for review L3 every record of
    # the key against the log's rate limit), kept as their judged values only: a record's text can name other
    # programs (the foreground's image in a stop reason), so no line is stored (item 361, BC-147). BC-3069: an empty
    # read is an empty list, never $null.
    try {
        $keyLines = [string[]]@(Get-PerfyCollectorLogLine -Since $logSince -Text ' presentmon: ')
        $e.presentmonRecords = [object[]]@(ConvertFrom-PerfyPresentMonRecord -Lines $keyLines)
    }
    catch { $e.logError = $_.Exception.Message }
    Invoke-PerfyServiceStopWindow -Evidence $e -EtwBefore $EtwBefore
    $problems = @(Get-PerfyFrameTimingProblem -Evidence $e)
    Add-PerfyStep -Result $Result -Name 'frame-timing' -Ok ($problems.Count -eq 0) -Detail ($problems -join '; ')
}

# --- BC-185: the agent after an upgrade (MSI-T14) ----------------------------------------------------------------
# Restart Manager closes the reader's agent to replace perfy-agent.exe and restarts it only when the running
# supervisor registered for a restart (on since BC-185) and Restart Manager may start it as the signed-in user. The
# routine upgrade reads once which happened and never waits (DEC-121): the user starts the agent from Now or at the
# next sign-in (DEC-111: nothing is started from the elevated session). The frame-timing step, which needs the
# agent, checks that the collector reports it connected and asks the user to start it when it does not run.

$script:PerfyAgentImage = 'perfy-agent.exe'

function Test-PerfyAgentImage {
    <#
    .SYNOPSIS
    Whether the image of a collector "agent connected" record is the installed agent (R9-F02). The collector writes
    the kernel's NT path of the connected process (NtQuerySystemInformation SystemProcessIdInformation, which the
    process cannot rewrite, unlike its command line or the path WMI reports), for example
    \Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe: one device, then the install folder without its drive,
    then the image, compared without case. Pure.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Image)
    $tail = $script:PerfyInstallFolder.Substring(2) + '\' + $script:PerfyAgentImage
    return ($Image -imatch ('\A\\Device\\[^\\]+' + [regex]::Escape($tail) + '\z'))
}

function Get-PerfyAgentProcess {
    <#
    .SYNOPSIS
    The running perfy-agent.exe processes (CIM, filtered by the image name), each {id, parentId, parentName,
    sessionId, path, commandLine, ownerSid}; ownerSid is '' when it cannot be read; parentName is the image name of
    the parent process (CIM, filtered by its PID), '' when it has ended, cannot be read or its PID now belongs to a
    process started after the agent (R9-F04: MSI-T14 evidence of who started a supervisor). Read-only. -Name is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([ValidatePattern('\A[A-Za-z0-9._-]+\z')][string]$Name = $script:PerfyAgentImage)
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Name'
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $found = foreach ($p in @(Get-CimInstance -ClassName Win32_Process -Filter ("Name = '" + $Name + "'") -ErrorAction Stop)) {
        $sid = ''
        try {
            $owner = Invoke-CimMethod -InputObject $p -MethodName GetOwnerSid -ErrorAction Stop
            if ([int]$owner.ReturnValue -eq 0) { $sid = [string]$owner.Sid }
        }
        catch { $sid = '' }
        $parentName = ''
        try {
            foreach ($q in @(Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + [string][int]$p.ParentProcessId) -ErrorAction Stop)) {
                if (($null -ne $q.CreationDate) -and ($null -ne $p.CreationDate) -and ($q.CreationDate -le $p.CreationDate)) { $parentName = [string]$q.Name }
            }
        }
        catch { $parentName = '' }
        [ordered]@{ id = [int]$p.ProcessId; parentId = [int]$p.ParentProcessId; parentName = $parentName; sessionId = [int]$p.SessionId; path = [string]$p.ExecutablePath; commandLine = ([string]$p.CommandLine).Trim(); ownerSid = $sid }
    }
    return @($found)
}

function Get-PerfyAgentArgument {
    <#
    .SYNOPSIS
    The arguments of an agent command line once its image (quoted or not) is removed, trimmed; $null when the line
    does not start with -Path. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowEmptyString()][Parameter(Mandatory)][string]$CommandLine, [Parameter(Mandatory)][string]$Path)
    foreach ($image in @(('"' + $Path + '"'), $Path)) {
        if ($CommandLine.StartsWith($image, [System.StringComparison]::OrdinalIgnoreCase)) {
            $rest = $CommandLine.Substring($image.Length)
            if (($rest -eq '') -or $rest.StartsWith(' ')) { return $rest.Trim() }
        }
    }
    return $null
}

function Get-PerfyInstalledReaderSid {
    <#
    .SYNOPSIS
    The reader SIDs of HKLM\SOFTWARE\Perfy ReaderSid: one REG_SZ as the installer writes it, or a REG_MULTI_SZ (the
    collector accepts up to 4 readers and the agent runs for any of them), trimmed, empty entries dropped; none when
    the key or the value is missing or unreadable. Read-only.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param()
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    try {
        $key = $lm.OpenSubKey($script:PerfyKey)
        if ($null -eq $key) { return [string[]]@() }
        try { $value = $key.GetValue('ReaderSid', $null) }
        finally { $key.Dispose() }
    }
    catch { return [string[]]@() }
    finally { $lm.Dispose() }
    return ConvertTo-PerfyReaderList -Value $value
}

function ConvertTo-PerfyReaderList {
    <#
    .SYNOPSIS
    The reader SIDs of a ReaderSid value as RegistryKey.GetValue returns it: a string (REG_SZ), a string array
    (REG_MULTI_SZ) or $null (a missing key or value); trimmed, blank entries dropped, order kept. Pure (R12-F01:
    the parsing of Get-PerfyInstalledReaderSid, tested without the machine's registry).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([AllowNull()][object]$Value)
    return [string[]]@(@($Value) | Where-Object { $null -ne $_ } | ForEach-Object { ([string]$_).Trim() } | Where-Object { $_ -ne '' })
}

function Get-PerfyAgentSummary {
    <#
    .SYNOPSIS
    Sorts agent processes (Get-PerfyAgentProcess records) into the installed image's supervisors of the reader
    (arguments exactly --supervise: the Run value, or Restart Manager's restart of it; or exactly --supervise --replace:
    the window's start, item 360), their workers (arguments
    exactly --worker, parent one of those supervisors) and foreign ones (the installed image running as an account
    that is neither -ReaderSid nor one of -Readers, the installed reader list, or with an unreadable owner: an agent
    restarted as another account, MSI-T14). Another configured reader's agent is neither (R9-F03). Images outside
    the install folder (a developer build) are ignored. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Processes,
        [Parameter(Mandatory)][string]$ReaderSid,
        [AllowEmptyCollection()][string[]]$Readers = @(),
        [string]$Path = (Join-Path $script:PerfyInstallFolder $script:PerfyAgentImage)
    )
    $known = @(@($ReaderSid) + @($Readers) | Where-Object { ([string]$_) -ne '' })
    $installed = @($Processes | Where-Object { ([string]$_['path']) -ieq $Path })
    $foreign = @($installed | Where-Object { (([string]$_['ownerSid']) -eq '') -or ($known -inotcontains ([string]$_['ownerSid'])) })
    $mine = @($installed | Where-Object { ([string]$_['ownerSid']) -ceq $ReaderSid })
    $supervisors = @($mine | Where-Object { @('--supervise', $script:PerfyAgentStartArguments) -ccontains (Get-PerfyAgentArgument -CommandLine ([string]$_['commandLine']) -Path $Path) })
    $ids = @($supervisors | ForEach-Object { [int]$_['id'] })
    $workers = @($mine | Where-Object { ((Get-PerfyAgentArgument -CommandLine ([string]$_['commandLine']) -Path $Path) -ceq '--worker') -and ($ids -contains [int]$_['parentId']) })
    return [ordered]@{ supervisors = $supervisors; workers = $workers; foreign = $foreign }
}

function Get-PerfyAgentProblem {
    <#
    .SYNOPSIS
    The problems of the reader's agent after an upgrade (empty when it runs and is connected): no installed agent
    runs as another account; a supervisor of the reader runs; a worker of it runs; and with -Lines (the collector's
    "agent" log records since the new collector process started) the collector logged "agent connected" for one of
    those workers in its session from the installed image (Test-PerfyAgentImage, R9-F02), with no later
    "disconnected" for it. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Summary,
        [AllowEmptyCollection()][string[]]$Lines = $null
    )
    $out = New-Object System.Collections.ArrayList
    foreach ($p in @($Summary['foreign'])) {
        $who = if ([string]$p['ownerSid'] -eq '') { 'an unreadable account' } else { [string]$p['ownerSid'] }
        $null = $out.Add('perfy-agent.exe PID ' + [string]$p['id'] + ' runs as ' + $who + ', not as the reader')
    }
    if (@($Summary['supervisors']).Count -eq 0) {
        $null = $out.Add('the agent is not running: no perfy-agent.exe --supervise of the reader from ' + $script:PerfyInstallFolder)
        return [string[]]@($out)
    }
    $workers = @($Summary['workers'])
    if ($workers.Count -eq 0) {
        $null = $out.Add('the agent supervisor PID ' + (@($Summary['supervisors'] | ForEach-Object { [string]$_['id'] }) -join ', ') + ' runs without a worker')
        return [string[]]@($out)
    }
    if ($null -eq $Lines) { return [string[]]@($out) }
    $connected = $false
    $otherImages = New-Object System.Collections.ArrayList
    foreach ($w in $workers) {
        # R25-F02 (BC-73): the records are matched from their start (level, key, message), never inside another record.
        $who = ' INFO  agent: agent connected: session ' + [string][int]$w['sessionId'] + ', PID ' + [string][int]$w['id'] + ','
        $gone = ' INFO  agent: agent of session ' + [string][int]$w['sessionId'] + ' (PID ' + [string][int]$w['id'] + ') disconnected'
        $last = ''
        foreach ($line in @($Lines)) {
            $body = Get-PerfyLogRecordBody -Line $line
            if ($body.StartsWith($who, [System.StringComparison]::Ordinal)) {
                # R9-F02: the record's image (the kernel's path) must be the installed agent, else it is not this agent.
                $rest = $body.Substring($who.Length).TrimEnd()
                if ($rest.StartsWith(' image ', [System.StringComparison]::Ordinal) -and (Test-PerfyAgentImage -Image $rest.Substring(7))) { $last = 'connected' }
                else {
                    $last = 'other'
                    $null = $otherImages.Add('PID ' + [string][int]$w['id'] + ' from' + $(if ($rest.Length -gt 200) { $rest.Substring(0, 200) } else { $rest }))
                }
            }
            elseif ($body.StartsWith($gone, [System.StringComparison]::Ordinal)) { $last = 'disconnected' }
        }
        if ($last -eq 'connected') { $connected = $true }
    }
    if (-not $connected) {
        $null = $out.Add('the collector logged no connected agent for worker PID ' + (@($workers | ForEach-Object { [string]$_['id'] }) -join ', ') + ' since its start')
        if ($otherImages.Count -gt 0) {
            $null = $out.Add('the collector logged a connection from another image than ' + $script:PerfyInstallFolder + '\' + $script:PerfyAgentImage + ': ' + (@($otherImages) -join '; '))
        }
    }
    return [string[]]@($out)
}

function Wait-PerfyAgentReturn {
    # Polls the agent processes (-Read) and, with -LogArgument (Get-PerfyCollectorLogLine's), the collector's "agent"
    # records, until the reader's agent runs (and, with -LogArgument, is connected) or -Seconds pass; returns
    # {summary, problems, seconds}.
    param(
        [Parameter(Mandatory)][string]$ReaderSid,
        [AllowEmptyCollection()][string[]]$Readers = @(),
        [Parameter(Mandatory)][int]$Seconds,
        [Parameter(Mandatory)][scriptblock]$Read,
        [System.Collections.IDictionary]$LogArgument = $null,
        [int]$PollMilliseconds = 1000
    )
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $summary = Get-PerfyAgentSummary -Processes @(& $Read) -ReaderSid $ReaderSid -Readers $Readers
        $problemArgument = @{ Summary = $summary }
        if ($null -ne $LogArgument) { $problemArgument.Lines = [string[]]@(Get-PerfyCollectorLogLine @LogArgument) }
        $problems = @(Get-PerfyAgentProblem @problemArgument)
        if (($problems.Count -eq 0) -or ($clock.Elapsed.TotalSeconds -ge $Seconds)) {
            return [ordered]@{ summary = $summary; problems = [string[]]$problems; seconds = [int]$clock.Elapsed.TotalSeconds }
        }
        Start-Sleep -Milliseconds $PollMilliseconds
    }
}

# The limits of the frame-timing step's agent check; a test may pass others only when not elevated (BC-171).
$script:AgentUserSeconds = 300
$script:AgentConnectSeconds = 60

function Get-PerfyAgentRequest {
    <#
    .SYNOPSIS
    The one request the frame-timing step prints when the reader's agent does not run (DEC-111): what to do in the
    user's own session, and that the elevated window needs nothing (item 360). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][int]$Seconds)
    $wait = if (($Seconds -ge 60) -and ($Seconds % 60 -eq 0)) { [string]($Seconds / 60) + ' minutes' } else { [string]$Seconds + ' s' }
    return 'The Perfy agent is not running. In your normal session (not this administrator window), open Perfy from the Start menu, which starts the agent; if Perfy is already open, click Start Perfy agent on its Now page. Nothing to do here: this step continues by itself once the agent runs (waiting up to ' + $wait + ').'
}

function Get-PerfyAgentUpgradeNote {
    <#
    .SYNOPSIS
    The one line the routine upgrade prints about the reader's agent (DEC-121): restarted by Restart Manager, started
    by the Perfy window (item 360), or where the user starts it. Nothing waits for it. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][bool]$Running, [Parameter(Mandatory)][bool]$ByRestartManager)
    if ($Running -and $ByRestartManager) { return 'Perfy agent: restarted by Restart Manager.' }
    if ($Running) { return 'Perfy agent: running, started by the Perfy window.' }
    return 'Perfy agent: not restarted. Open Perfy from the Start menu, which starts it; if Perfy is already open, click Start Perfy agent on its Now page (or sign in again).'
}

function Read-PerfyAgentAfterUpgrade {
    <#
    .SYNOPSIS
    The reader's agent after the routine upgrade (DEC-121, BC-185, MSI-T14), read once and never waited for: records
    $Result.agent {byRestartManager (a supervisor --supervise and its worker of the reader run from the install
    folder, which after msiexec only Restart Manager's restart gives; one with --replace was started by a window, item
    360; a detail, not judged), parents (the supervisors' parent
    images), readers (the installed reader list, Get-PerfyInstalledReaderSid, R9-F03), summary, detail}, prints one
    line (Get-PerfyAgentUpgradeNote) and adds 'agent-account', which fails only when an installed agent runs as an
    account outside the reader list or with an unreadable owner (MSI-T14: nothing restarted as the installer's
    account). Nothing is started from the elevated session (DEC-111). -Read (the process read) and -Readers are the
    test seams.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ReaderSid,
        [scriptblock]$Read = $null,
        [AllowEmptyCollection()][string[]]$Readers = $null
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read', 'Readers'
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    if ($null -eq $Read) { $Read = { Get-PerfyAgentProcess } }
    if (-not $PSBoundParameters.ContainsKey('Readers')) { $Readers = Get-PerfyInstalledReaderSid }
    $Readers = [string[]]@($Readers)
    $path = Join-Path $script:PerfyInstallFolder $script:PerfyAgentImage
    $summary = Get-PerfyAgentSummary -Processes @(& $Read) -ReaderSid $ReaderSid -Readers $Readers -Path $path
    $problems = @(Get-PerfyAgentProblem -Summary $summary)
    $running = (@($summary['supervisors']).Count -gt 0) -and (@($summary['workers']).Count -gt 0)
    # Item 360: Restart Manager restarts the Run value's command; a supervisor with --replace was started by a window.
    $restarted = @(@($summary['supervisors']) | Where-Object { (Get-PerfyAgentArgument -CommandLine ([string]$_['commandLine']) -Path $path) -ceq '--supervise' } | ForEach-Object { [int]$_['id'] })
    $byRestartManager = $running -and (@(@($summary['workers']) | Where-Object { $restarted -contains [int]$_['parentId'] }).Count -gt 0)
    $Result.agent = [ordered]@{
        byRestartManager = $byRestartManager
        parents          = [string[]]@(@($summary['supervisors']) | ForEach-Object { [string]$_['parentName'] })
        readers          = $Readers
        summary          = $summary
        detail           = $problems -join '; '
    }
    $foreign = @(@($summary['foreign']) | ForEach-Object {
            $who = if ([string]$_['ownerSid'] -eq '') { 'an unreadable account' } else { [string]$_['ownerSid'] }
            'perfy-agent.exe PID ' + [string]$_['id'] + ' runs as ' + $who + ', not as the reader'
        })
    Add-PerfyStep -Result $Result -Name 'agent-account' -Ok ($foreign.Count -eq 0) -Detail ($foreign -join '; ')
    Write-Output (Get-PerfyAgentUpgradeNote -Running $running -ByRestartManager $byRestartManager)
}

function Invoke-PerfyAgentConnectedStep {
    <#
    .SYNOPSIS
    The agent check of the frame-timing step (DEC-121, BC-185, DEC-111): the reader's agent must run (supervisor
    --supervise, or --supervise --replace when a window started it (item 360), and its worker from the install folder,
    owned by the reader SID) and the collector must have logged
    it connected since -Since (the collector process's start). When the agent runs, waits up to -ConnectSeconds (60)
    for that record; when it does not, prints one request (Get-PerfyAgentRequest) and waits up to -UserSeconds (300)
    for the agent and its record. Each wait returns as soon as the agent is connected. Nothing is started from the
    elevated session. Records $Result.agent {how (running, user or none), waitedSeconds, connected, detail, readers,
    parents, summary} and adds 'agent-connected' (also failed by an installed agent of an account outside the reader
    list, R9-F03). -Read, -LogFolder, -PollMilliseconds, -Readers and limits other than the production ones are the
    test seams.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][DateTime]$Since,
        [ValidateRange(0, 600)][int]$UserSeconds = $script:AgentUserSeconds,
        [ValidateRange(0, 300)][int]$ConnectSeconds = $script:AgentConnectSeconds,
        [scriptblock]$Read = $null,
        [string]$LogFolder = $script:PerfyLogFolder,
        [ValidateRange(10, 5000)][int]$PollMilliseconds = 1000,
        [AllowEmptyCollection()][string[]]$Readers = $null
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Read', 'LogFolder', 'PollMilliseconds', 'Readers'
    if ((Test-PerfyElevated) -and (($UserSeconds -ne $script:AgentUserSeconds) -or ($ConnectSeconds -ne $script:AgentConnectSeconds))) {
        throw 'UserSeconds and ConnectSeconds other than 300 and 60 are for non-elevated tests only'
    }
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    if ($null -eq $Read) { $Read = { Get-PerfyAgentProcess } }
    # R9-F03: another configured reader's agent is not foreign.
    if (-not $PSBoundParameters.ContainsKey('Readers')) { $Readers = Get-PerfyInstalledReaderSid }
    $Readers = [string[]]@($Readers)
    $logArgument = @{ Since = $Since; Text = 'agent' }
    if ($PSBoundParameters.ContainsKey('LogFolder')) { $logArgument.Folder = $LogFolder }
    $a = [ordered]@{ how = 'none'; waitedSeconds = 0; connected = $false; detail = ''; readers = $Readers }
    $Result.agent = $a
    $first = Wait-PerfyAgentReturn -ReaderSid $ReaderSid -Readers $Readers -Seconds 0 -Read $Read -PollMilliseconds $PollMilliseconds
    if (@($first.problems).Count -eq 0) {
        $a.how = 'running'
        $seen = Wait-PerfyAgentReturn -ReaderSid $ReaderSid -Readers $Readers -Seconds $ConnectSeconds -Read $Read -LogArgument $logArgument -PollMilliseconds $PollMilliseconds
    }
    else {
        # DEC-111: nothing is started from the elevated session; the user starts the agent in the own session.
        Write-Output (Get-PerfyAgentRequest -Seconds $UserSeconds)
        $seen = Wait-PerfyAgentReturn -ReaderSid $ReaderSid -Readers $Readers -Seconds $UserSeconds -Read $Read -LogArgument $logArgument -PollMilliseconds $PollMilliseconds
        if (@(Get-PerfyAgentProblem -Summary $seen.summary).Count -eq 0) { $a.how = 'user' }
    }
    $a.waitedSeconds = $seen.seconds
    $a.parents = [string[]]@(@($seen.summary['supervisors']) | ForEach-Object { [string]$_['parentName'] })
    $a.summary = $seen.summary
    $a.connected = (@($seen.problems).Count -eq 0)
    $a.detail = @($seen.problems) -join '; '
    $how = switch ($a.how) {
        'running' { 'running' }
        'user' { 'started in the user''s session after ' + $a.waitedSeconds + ' s' }
        default { 'not started by the user within ' + $UserSeconds + ' s' }
    }
    Add-PerfyStep -Result $Result -Name 'agent-connected' -Ok $a.connected -Detail $(if ($a.connected) { $how } else { $how + '; ' + $a.detail })
}

function Get-PerfyFrameTimingSkip {
    <#
    .SYNOPSIS
    The problem that skips the SG4 C4 frame-timing evidence (DEC-111): '' when the agent step's record says the
    agent is connected, else "the agent is not running" with the record's detail, so the step does not wait for a
    3D app that the collector cannot see. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowNull()][System.Collections.IDictionary]$Agent)
    if (($null -ne $Agent) -and [bool]$Agent['connected']) { return '' }
    $detail = if ($null -eq $Agent) { 'no agent record' } else { [string]$Agent['detail'] }
    return 'skipped: the agent is not running (' + $detail + '), so no foreground app reaches the collector and no capture can start'
}

function Invoke-PerfyMsiUpgradeStep {
    <#
    .SYNOPSIS
    The staged major upgrade with the Broker feature (M4b.9, MSI-T4, SG3b-03 to SG3b-05, SG3b-07, SG3b-09): policy
    re-read, the staged package and its lint record (lint ok, clean tree, broker built with rmsdk), exactly one
    installed Perfy product that the package replaces, msiexec /i with READER_SID, ADDLOCAL=Core[,FrameTiming],Broker
    and RMSDK_DIR, exit codes 0 and 3010 only, then the post-upgrade checks of both services (registry
    configuration, raw sc.exe output, service DACLs, state as LocalSystem and NT SERVICE\Perfy (the collector judged
    once it logged 'host: service started', Wait-PerfyServiceStarted, instead of after a fixed 20 s, DEC-121), the broker's
    controls and mitigations, the helper's mitigations if it runs, the collector connected to the broker pipe,
    the broker's events: a verified helper start with SeChangeNotifyPrivilege only while the driver runs and an
    admitted collector (SG3B-F05), written after the new broker process started (R4-F05), no SDK side effect), the
    installed state, the MSI-T4 checks and the log, then the reader's agent read once (Read-PerfyAgentAfterUpgrade:
    whether Restart Manager restarted it, not judged; agent-account fails only for an agent of another account;
    BC-185, DEC-111, MSI-T14). DEC-121: the step never waits for the agent and never runs the SG4 C4 frame-timing
    evidence (the separate step frame-timing-evidence, Invoke-PerfyFrameTimingStep). Each
    helper's mitigations are judged against its own launch set, chosen by its command line (SG5-F11), after the
    broker events, and a helper role the events show Running must have a judged process (R25-F01,
    Invoke-PerfyHelperMitigationCheck); with
    -WithPawnio, or with PawnIO configured and its driver running, the PawnIO helper must reach Running after a
    passed side-effect check while the PawnIO driver runs, with no bus held (pawnio-helper-running).
    UPGRADE-PRIOR-OFF (BC-2860): a side-effect mark (RmsdkDisabled, PawnioDisabled) set before the upgrade
    (-PriorMarks, read before msiexec) is a prior state: its own passed step prior-<mark> (Add-PerfyPriorMarkStep),
    and while it is still set after the upgrade its helper's check (helper-running, pawnio-helper-running) records
    the state instead of judging it (failing only if that helper started anyway), machine-state does not count it,
    and a PawnioDisabled set after the upgrade expects no PawnIO helper process (BC-2861).
    The Broker feature always installs the pinned PawnIO modules into <install folder>\pawnio (checked by hash);
    -WithPawnio also passes PAWNIO_DIR (the pinned PawnIO folder, step msi-upgrade-pawnio, only after SG5), and
    without it PawnioDir must stay as it was before the upgrade (M9.14, DEC-105).
    -WhatIf runs nothing. The broker pipe name is checked again just before msiexec (SG3B-F11).
    FrameTiming is kept as installed unless -AddFrameTiming or -RemoveFrameTiming names the change (SG4-F10,
    DEC-106 D3); the installed features must be readable (Core reported) unless -AddFrameTiming names the change
    (Get-PerfyFeatureReadProblem). -RemoveFrameTiming over an installed FrameTiming is refused before msiexec unless
    the staged package carries the SG4-F08 fix (R4-F03, Test-PerfyPackageRemovesFrameTiming, Get-PerfyFeatureDropProblem).
    ADM-SR-01: the step stops before anything is read or changed when the running broker's error events show a
    safety stop it holds only in memory (-HoldEvents, Get-PerfyBrokerHoldEvent; Assert-PerfyNoUnwrittenHold): the
    upgrade's broker restart would end it.
    -PolicyLocation, -Products, -InstalledFeatures, -BrokerPipe, -PriorMarks, -HoldEvents and -BrokerService are the test seams
    (-BrokerService is refused in an elevated session unless it is PerfyBroker).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$ResultFolder,
        [object[]]$PolicyLocation = $null,
        [AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct),
        [string]$BrokerPipe = $script:PerfyBrokerPipe,
        [ValidatePattern('\A[A-Za-z0-9]+\z')][string]$BrokerService = 'PerfyBroker',
        [switch]$WithPawnio,
        # Item 211: PawnIO alone (no RMSDK_DIR; only with -WithPawnio), for a PC without the AMD SDK.
        [switch]$WithoutRmsdk,
        [AllowEmptyCollection()][string[]]$InstalledFeatures = @(Get-PerfyInstalledFeature -Products $Products),
        [switch]$AddFrameTiming,
        [switch]$RemoveFrameTiming,
        [AllowNull()][System.Collections.IDictionary]$PriorMarks = (Get-PerfyDisabledMark),
        [AllowNull()][AllowEmptyCollection()][object[]]$HoldEvents = @(Get-PerfyBrokerHoldEvent),
        [AllowEmptyString()][string]$CpuVendor = (Get-PerfyCpuVendor),
        [bool]$PawnioFound = (Test-PerfyPawnioFolder)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'PolicyLocation', 'Products', 'InstalledFeatures', 'BrokerPipe', 'PriorMarks', 'HoldEvents', 'CpuVendor', 'PawnioFound'
    if ($WithoutRmsdk -and -not $WithPawnio) { throw '-WithoutRmsdk needs -WithPawnio: the Broker feature needs RMSDK_DIR or PAWNIO_DIR' }
    # ADM-SR-01: the upgrade restarts the broker, which would end a safety stop it holds only in memory.
    Assert-PerfyNoUnwrittenHold -Events $HoldEvents -Marks $PriorMarks
    # A test seam only: the real step always judges the installed PerfyBroker service.
    if (($BrokerService -cne 'PerfyBroker') -and (Test-PerfyElevated)) { throw 'BrokerService is for non-elevated tests only' }
    # SG4-F10: the installed FrameTiming state is kept unless the step names a change; an unreadable feature state
    # (no Core reported) stops the step rather than guess, unless -AddFrameTiming names the change (R4-F04: the
    # rule shared with the install step; -RemoveFrameTiming could drop an unseen FrameTiming, R4-F03). This step
    # always names Broker, so an unseen Broker is kept (-BrokerNamed, R6-F01).
    $unread = Get-PerfyFeatureReadProblem -Products $Products -Installed $InstalledFeatures -AddFrameTiming:$AddFrameTiming -BrokerNamed
    if ($unread -ne '') { throw $unread }
    $features = @(if (Resolve-PerfyFrameTimingFeature -Installed $InstalledFeatures -Add:$AddFrameTiming -Remove:$RemoveFrameTiming) { 'FrameTiming' }) + @('Broker')
    $Result.installedFeatures = [string[]]@($InstalledFeatures)
    $since = [DateTime]::Now
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    Assert-PerfyInstallerPolicyClear -Result $Result -ReaderSid $ReaderSid -Location $PolicyLocation
    $staged = Get-PerfyStagedPackage -Bundle (Join-Path $Staging 'bundle')
    if ((-not $WithoutRmsdk) -and (-not $staged.record.Contains('broker_features') -or $staged.record['broker_features'] -cne 'rmsdk')) { throw 'the lint record does not show a broker built with feature rmsdk' }
    $payload = [System.IO.Path]::GetFullPath((Join-Path $Staging 'bundle\payload')).TrimEnd('\') + '\'
    if (-not [System.IO.Path]::GetFullPath($staged.package).StartsWith($payload, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'the package is not in the staging folder'
    }
    $products = @($Products)
    if ($products.Count -ne 1) { throw ('an upgrade needs exactly one installed Perfy product, found ' + $products.Count) }
    $Result.package = [ordered]@{ file = (Split-Path -Leaf $staged.package); sha256 = $staged.sha256; commit = $staged.record['commit'] }
    $Result.package.properties = Get-PerfyMsiProperty -Package $staged.package -Name @('ProductCode', 'ProductVersion', 'UpgradeCode')
    if ($Result.package.properties['UpgradeCode'] -cne $script:PerfyUpgradeCode) { throw 'the package is not Perfy (UpgradeCode)' }
    # R25b-F04: the version the collector's start record must carry (Wait-PerfyServiceStarted -Version) is checked
    # before msiexec, so a malformed one stops the step before anything is installed.
    if ([string]$Result.package.properties['ProductVersion'] -cnotmatch $script:ProductVersionPattern) { throw ('the package ProductVersion is not digits and dots: ' + [string]$Result.package.properties['ProductVersion']) }
    # R25b-F03: so is the commit the start record must name.
    if ([string]$staged.record['commit'] -cnotmatch '\A[0-9a-f]{7,40}\z') { throw ('the lint record commit is not 7 to 40 lowercase hexadecimal digits: ' + [string]$staged.record['commit']) }
    if ($products[0] -ceq $Result.package.properties['ProductCode']) { throw 'the package ProductCode is the installed one: not a major upgrade' }
    # SG3B-F15: the feature list keeps an installed broker; checked like the install step's in case it changes.
    # SG4-F08, R4-F03: an installed FrameTiming is dropped only by a package that runs FrameTimingOff for it.
    $Result.package.removesFrameTiming = Test-PerfyPackageRemovesFrameTiming -Package $staged.package
    $drop = Get-PerfyFeatureDropProblem -Installed $InstalledFeatures -Features $features -PackageRemovesFrameTiming:($Result.package.removesFrameTiming)
    if ($drop -ne '') { throw $drop }
    $Result.replaces = $products[0]
    $Result.features = @('Core') + $features
    $Result.rmsdkDir = if ($WithoutRmsdk) { '' } else { $script:PerfyRmsdkDir }
    $Result.pawnioDir = if ($WithPawnio) { $script:PerfyPawnioDir } else { '' }
    $Result.before = Get-PerfyMachineState
    # UPGRADE-PRIOR-OFF (BC-2860): a side-effect mark set before the upgrade is a recorded prior state with its own
    # step, not a failure of the helper, mitigation and machine-state checks below.
    $prior = @(Add-PerfyPriorMarkStep -Result $Result -Marks $PriorMarks)
    # Without -WithPawnio the package itself passes PAWNIO_DIR when PawnIOLib.dll is in the pinned folder (item 211,
    # SetPerfyPawnioDefault), else the custom action keeps a stored PawnioDir (an empty PAWNIO_DIR keeps it). Without
    # RMSDK_DIR (-WithoutRmsdk) the package passes the SDK folder on an AMD CPU (SetPerfyRmsdkDefault), else the stored
    # RmsdkDir is kept.
    $before = $Result.before.perfyKey
    $wantPawnio = if ($WithPawnio -or $PawnioFound) { $script:PerfyPawnioDir } elseif (($null -ne $before) -and $before.Contains('pawnioDir')) { [string]$before.pawnioDir } else { '' }
    $wantRmsdk = if ((-not $WithoutRmsdk) -or ($CpuVendor -ceq 'AuthenticAMD')) { $script:PerfyRmsdkDir } elseif (($null -ne $before) -and $before.Contains('rmsdkDir')) { [string]$before.rmsdkDir } else { '' }
    $Result.expectedRmsdkDir = $wantRmsdk
    $Result.expectedPawnioDir = $wantPawnio
    $tmp = Join-Path $Staging 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) { $null = New-PerfyProtectedFolder -Path $tmp -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference }
    $log = Join-Path $ResultFolder 'msi-upgrade.log'
    $arguments = Get-PerfyMsiexecArgument -Operation Install -Package $staged.package -Log $log -ReaderSid $ReaderSid -Features $features -RmsdkDir $Result.rmsdkDir -PawnioDir $Result.pawnioDir
    $Result.command = Get-PerfyMsiexecCommandLine -Arguments $arguments
    $squatted = Get-PerfyBrokerPipeProblem -Name $BrokerPipe -BrokerService $BrokerService
    if ($squatted -ne '') { throw $squatted }
    $outcome = Invoke-PerfyMsiexec -Arguments $arguments -Staging $Staging -Tmp $tmp -WhatIf:$WhatIfPreference
    if ($null -eq $outcome) {
        Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $true -Detail ('WhatIf: ' + $Result.command)
        return
    }
    $Result.msiexec = $outcome
    Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $outcome.ok -Detail ([string]$outcome.exitCode + ' ' + $outcome.meaning)
    if (-not $outcome.ok) {
        $Result.after = Get-PerfyMachineState
        return
    }
    # DEC-121: no fixed 20 s settle; the collector's own start record, bounded by the same 20 s, ends the wait as soon
    # as the collector has passed its last refusal point (Wait-PerfyServiceStarted).
    # R25b-F03: the start record must also name the staged commit, so a package of the same hour (same
    # ProductVersion) still running from before the upgrade does not count.
    $started = Wait-PerfyServiceStarted -Version ([string]$Result.package.properties['ProductVersion']) -Commit ([string]$staged.record['commit'])
    $Result.service = $started.runtime
    $Result.serviceStart = [ordered]@{ processStart = $started.processStart; startedRecord = $started.startedRecord; waitedSeconds = $started.waitedSeconds; firstProcessId = $started.firstProcessId }
    $serviceProblems = @(Get-PerfyServiceStartedProblem -Started $started)
    Add-PerfyStep -Result $Result -Name 'service-running' -Ok ($serviceProblems.Count -eq 0) -Detail ((@($serviceProblems) + @($Result.service | ConvertTo-Json -Compress)) -join '; ')
    Add-PerfyCollectorMitigationStep -Result $Result -Service $Result.service
    $Result.broker = Get-PerfyServiceRuntime -Name 'PerfyBroker' -SettleSeconds 0
    $Result.brokerControls = Get-PerfyServiceControl -Name 'PerfyBroker'
    $runtime = @(Get-PerfyBrokerRuntimeProblem -Runtime $Result.broker -Control $Result.brokerControls)
    Add-PerfyStep -Result $Result -Name 'broker-running' -Ok ($runtime.Count -eq 0) -Detail ($runtime -join '; ')
    $Result.after = Get-PerfyMachineState
    $files = @(Get-PerfyInstallFolderProblem -Record $staged.record -Features $features)
    Add-PerfyStep -Result $Result -Name 'files' -Ok ($files.Count -eq 0) -Detail ($files -join '; ')
    $Result.sc = [ordered]@{}
    foreach ($name in 'Perfy', 'PerfyBroker') {
        $config = @(Get-PerfyServiceRegistryProblem -Values (Read-PerfyServiceRegistry -Name $name) -Name $name)
        Add-PerfyStep -Result $Result -Name ('service-configuration-' + $name) -Ok ($config.Count -eq 0) -Detail ($config -join '; ')
        $Result.sc[$name] = Invoke-PerfyScQuery -Tmp $tmp -Name $name
        $dacl = Get-PerfySddlDacl -Sddl ([string]$Result.sc[$name]['sdshow'])
        Add-PerfyStep -Result $Result -Name ('service-dacl-' + $name) -Ok ($dacl -ceq (ConvertTo-PerfyCanonicalDacl -Sddl $script:PerfyServiceDacl)) -Detail $dacl
    }
    if ($Result.broker.exists -and $Result.broker.processId -gt 0) {
        try {
            $Result.brokerMitigations = Get-PerfyProcessMitigation -Id $Result.broker.processId
            $m = @(Get-PerfyMitigationProblem -Mitigation $Result.brokerMitigations -Role Broker)
            Add-PerfyStep -Result $Result -Name 'broker-mitigations' -Ok ($m.Count -eq 0) -Detail ($m -join '; ')
        }
        catch { Add-PerfyStep -Result $Result -Name 'broker-mitigations' -Ok $false -Detail $_.Exception.Message }
    }
    $Result.driver = Get-PerfyDriverState -Name $script:PerfyRmsdkDriverService
    # R25b-F01: PawnioDir configured after the upgrade (passed with -WithPawnio, or kept as stored): the PawnIO driver's
    # state decides whether a PawnIO helper must run, in the routine step too.
    $pawnioConfigured = ($wantPawnio -ne '')
    if ($pawnioConfigured) { $Result.pawnioDriver = Get-PerfyDriverState -Name 'PawnIO' }
    $client = Wait-PerfyBrokerClient
    $Result.brokerPipe = $client
    Add-PerfyStep -Result $Result -Name 'collector-connected' -Ok $client.connected -Detail ([string]$client.instances + ' instances after ' + $client.waitedSeconds + ' s')
    # SG3B-F05: the helper must reach Running while the driver runs; the broker's events are the evidence.
    $driverRuns = [bool]$Result.driver['exists'] -and ([string]$Result.driver['state'] -ceq 'Running')
    $pawnioRuns = $pawnioConfigured -and [bool]$Result.pawnioDriver['exists'] -and ([string]$Result.pawnioDriver['state'] -ceq 'Running')
    # R4-F05 (BC-73): the events count from the new broker process's start, not from before msiexec, so an event
    # the old broker wrote before its stop (a helper restart, a collector admission) is not taken for the new one's.
    $Result.brokerStart = Get-PerfyProcessStartUtc -Id ([int]$Result.broker['processId'])
    # R6-F03: without that start the events below count from before msiexec; the step fails instead of passing
    # the old broker's events for the new one's.
    $startProblem = Get-PerfyBrokerStartProblem -Start $Result.brokerStart
    Add-PerfyStep -Result $Result -Name 'broker-start' -Ok ($startProblem -eq '') -Detail $(if ($startProblem -ne '') { $startProblem } else { 'events from ' + $Result.brokerStart })
    $eventsSince = Get-PerfyLogLineTime -Line $Result.brokerStart
    if ($null -eq $eventsSince) { $eventsSince = $since }
    $waited = Wait-PerfyBrokerEvidence -Since $eventsSince -TimeoutSeconds $(if ($driverRuns -or $pawnioRuns) { 60 } else { 0 }) -Pawnio:($WithPawnio -or $pawnioRuns)
    $Result.brokerEvents = @($waited.events)
    $Result.rmsdk = $waited.evidence
    $Result.helperPrivileges = $waited.evidence.privileges
    # The value names of HKLM\SOFTWARE\Perfy after the upgrade (read after broker-running): whether a mark still holds.
    $afterValues = [string[]]@(if (($null -ne $Result.after) -and ($null -ne $Result.after['perfyKey'])) { @($Result.after['perfyKey']['values']) })
    $marked = Get-PerfyPriorMarkHelperJudgement -Evidence $waited.evidence -Mark RmsdkDisabled -PriorMarks $prior -AfterValues $afterValues
    if ($null -ne $marked) {
        Add-PerfyStep -Result $Result -Name 'helper-running' -Ok ([bool]$marked.ok) -Detail ([string]$marked.detail)
    }
    else {
        $helper = @(Get-PerfyHelperRunningProblem -Evidence $waited.evidence -Driver $Result.driver)
        $helperDetail = if ($helper.Count -gt 0) { $helper -join '; ' } else { Get-PerfyHelperRunningDetail -Evidence $waited.evidence }
        if (($helper.Count -eq 0) -and (@($waited.contendedSeen) -contains 'rmsdk')) { $helperDetail += '; a contended state was seen and recovered (BC-350)' }
        # Item 292 (follow-up review L-2) and item 301: skipped records during the wait, then a reading.
        if (($helper.Count -eq 0) -and [bool]$waited.zerosSeen -and -not (Test-PerfyEvidenceUnfilled -Evidence $waited.evidence)) { $helperDetail += '; records that are not readings were seen, then a reading (items 292 and 301)' }
        Add-PerfyStep -Result $Result -Name 'helper-running' -Ok ($helper.Count -eq 0) -Detail $helperDetail
    }
    # Integration security review I5: a recorded state of skipped records passes the step; this field says whether a
    # reading is proven (a Running state confirmed by the wait, integration follow-up review SR-01), and the newest state
    # when it is not.
    $Result.rmsdkReadings = Get-PerfyReadingsProof -Evidence $waited.evidence -Confirmed:([bool]$waited.confirmed)
    if ($WithPawnio -or $pawnioRuns) {
        # SG5-F11: the upgrade that turns PawnIO on proves that its helper runs, unless PawnioDisabled held it off
        # before and after the upgrade (UPGRADE-PRIOR-OFF: recorded; pawnio-reenable then proves the start).
        # Final review of items 472 and 473, finding 2: a routine upgrade with PawnIO configured and its driver
        # running waits the hold window too, so it judges the helper (and a held bus) as well.
        $Result.pawnio = $waited.pawnio
        $marked = Get-PerfyPriorMarkHelperJudgement -Evidence $waited.pawnio -Mark PawnioDisabled -PriorMarks $prior -AfterValues $afterValues
        if ($null -ne $marked) {
            Add-PerfyStep -Result $Result -Name 'pawnio-helper-running' -Ok ([bool]$marked.ok) -Detail ([string]$marked.detail)
        }
        else {
            $j = Get-PerfyPawnioHelperJudgement -Evidence $waited.pawnio -Driver $Result.pawnioDriver -Routine:(-not $WithPawnio) -ContendedSeen:(@($waited.contendedSeen) -contains 'pawnio')
            Add-PerfyStep -Result $Result -Name 'pawnio-helper-running' -Ok ([bool]$j.ok) -Detail ([string]$j.detail)
        }
    }
    Add-PerfyStep -Result $Result -Name 'collector-admitted' -Ok ([bool]$waited.evidence.admitted) -Detail ('broker event 2 after ' + $waited.waitedSeconds + ' s')
    # R25-F01: the helpers are listed and judged after the broker events, waiting (bounded) for a process of each role
    # whose verified start the events show; a role the events show Running without a judged process fails.
    $pawnioEvidence = if ($WithPawnio -or $pawnioRuns) { $waited.pawnio } else { Get-PerfyRmsdkEvidence -Events @($waited.events) -Source pawnio }
    # UPGRADE-PRIOR-OFF (BC-2861): a PawnioDisabled set after the upgrade (registry, not an event) starts no PawnIO
    # helper, so the configuration-and-driver rule expects none; each role carries the reason it is expected.
    $expectation = Get-PerfyHelperExpectation -Rmsdk $waited.evidence -Pawnio $pawnioEvidence -PawnioConfigured:$pawnioConfigured -PawnioDriver $Result['pawnioDriver'] -PawnioDisabled:($afterValues -ccontains 'PawnioDisabled')
    Invoke-PerfyHelperMitigationCheck -Result $Result -BrokerId ([int]$Result.broker['processId']) -ExpectedRoles ([string[]]@($expectation.Keys)) -Reason $expectation
    # ADM-SR-02: a listed helper of a source whose mark held before and after the upgrade fails its helper step.
    $null = Add-PerfyMarkedHelperProblem -Result $Result -Roles @($Result['helperRoles']) -PriorMarks $prior -AfterValues $afterValues
    $tree = @(Get-PerfyDataTreeProblem)
    Add-PerfyStep -Result $Result -Name 'data-tree' -Ok ($tree.Count -eq 0) -Detail ($tree -join '; ')
    $Result.after = Get-PerfyMachineState
    $state = @(Get-PerfyInstalledStateProblem -State $Result.after -ReaderSid $ReaderSid -Features $features -RmsdkDir $wantRmsdk -PawnioDir $wantPawnio -PriorMarks $prior)
    Add-PerfyStep -Result $Result -Name 'machine-state' -Ok ($state.Count -eq 0) -Detail ($state -join '; ')
    $upgrade = @(Get-PerfyUpgradeProblem -Before $Result.before -After $Result.after -NewProductCode $Result.package.properties['ProductCode'])
    Add-PerfyStep -Result $Result -Name 'upgrade' -Ok ($upgrade.Count -eq 0) -Detail ($upgrade -join '; ')
    $text = if (Test-Path -LiteralPath $log -PathType Leaf) { Read-PerfySharedText -Path $log } else { '' }
    $logProblems = @(Get-PerfyMsiLogProblem -Text $text)
    Add-PerfyStep -Result $Result -Name 'msi-log' -Ok ($logProblems.Count -eq 0) -Detail ($logProblems -join '; ')
    # R25-F06 (BC-500): broker-running was read about 1 s after the broker started; at the end of the checks the
    # broker must still run as the same process.
    # ADM-SR-08: under a prior mark, the helpers are listed once more at the end, so a late helper is seen too.
    Add-PerfyLateMarkedHelperProblem -Result $Result -BrokerId ([int]$Result.broker['processId']) -PriorMarks $prior -AfterValues $afterValues
    $Result.brokerEnd = Get-PerfyServiceRuntime -Name 'PerfyBroker' -SettleSeconds 0
    $brokerEnd = @(Get-PerfyBrokerEndProblem -First $Result.broker -Last $Result.brokerEnd)
    Add-PerfyStep -Result $Result -Name 'broker-still-running' -Ok ($brokerEnd.Count -eq 0) -Detail ($brokerEnd -join '; ')
    # DEC-121 (BC-185, MSI-T14): the reader's agent is read once, never waited for; only an agent of another account
    # fails. The SG4 C4 frame-timing evidence is the separate step frame-timing-evidence.
    Read-PerfyAgentAfterUpgrade -Result $Result -ReaderSid $ReaderSid
}

function Invoke-PerfyFrameTimingStep {
    <#
    .SYNOPSIS
    The optional staged step frame-timing-evidence (DEC-121): the SG4 C4 evidence of the installed service's frame
    capture, run only when the capture or PresentMon code changes (taken on 2026-10-10 before
    this split). No msiexec. Requires exactly one installed Perfy product with the FrameTiming feature. Records the
    presence of Perfy_PM and RSXTraceSession before the capture (R4-F06: the names stay in memory), the collector's
    state (service-running), then the reader's agent (Invoke-PerfyAgentConnectedStep: agent-connected, waits for
    the user's start when it does not run) and, with a connected agent, the evidence (Invoke-PerfyFrameTimingEvidence:
    frame-timing; asks for a 3D app in front, captures about 75 s, stops and restarts the Perfy service); without a
    connected agent frame-timing fails with Get-PerfyFrameTimingSkip. -WhatIf records the reads before the
    capture and waits for, stops and starts nothing. -Products and -InstalledFeatures are the test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ReaderSid,
        [AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct),
        [AllowEmptyCollection()][string[]]$InstalledFeatures = @(Get-PerfyInstalledFeature -Products $Products)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Products', 'InstalledFeatures'
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    if (@($Products).Count -ne 1) { throw ('the frame-timing evidence needs exactly one installed Perfy product, found ' + @($Products).Count) }
    $Result.installedFeatures = [string[]]@($InstalledFeatures)
    if (@($InstalledFeatures) -cnotcontains 'FrameTiming') { throw 'the FrameTiming feature is not installed, so the service runs no capture' }
    $since = [DateTime]::Now
    # SG4 C4: the ETW sessions before the capture (read-only). R4-F06: only the presence of Perfy_PM and
    # RSXTraceSession is recorded; the names stay in memory for the comparison after the stop.
    $etwNamesBefore = Get-PerfyEtwSessionName
    $Result.etwBefore = Get-PerfyEtwSessionPresence -Names $etwNamesBefore
    if (-not $PSCmdlet.ShouldProcess('Perfy', 'wait for the agent and a 3D app in front, capture about 75 s, stop and start the service')) {
        Add-PerfyStep -Result $Result -Name 'frame-timing' -Ok $true -Detail 'WhatIf: no agent wait, no capture, no service stop'
        return
    }
    $Result.service = Get-PerfyServiceRuntime -SettleSeconds 0
    Add-PerfyStep -Result $Result -Name 'service-running' -Ok (([bool]$Result.service['exists']) -and ([string]$Result.service['state'] -ceq 'Running') -and ([string]$Result.service['startName'] -ceq 'NT SERVICE\Perfy')) -Detail ($Result.service | ConvertTo-Json -Compress)
    # BC-185: the collector learns the foreground app from the agent only, so the agent must be connected first.
    $collectorStart = Get-PerfyLogLineTime -Line (Get-PerfyProcessStartUtc -Id ([int]$Result.service['processId']))
    if ($null -eq $collectorStart) { $collectorStart = $since.ToUniversalTime() }
    Invoke-PerfyAgentConnectedStep -Result $Result -ReaderSid $ReaderSid -Since $collectorStart
    $skip = Get-PerfyFrameTimingSkip -Agent $Result.agent
    if ($skip -ne '') { Add-PerfyStep -Result $Result -Name 'frame-timing' -Ok $false -Detail $skip }
    else { Invoke-PerfyFrameTimingEvidence -Result $Result -Since $since -EtwBefore $etwNamesBefore -Agent $Result.agent }
}

function Get-PerfySddlDacl {
    <#
    .SYNOPSIS
    The canonical DACL of an SDDL string such as `sc.exe sdshow` output, parsed by RawSecurityDescriptor. ''
    when the text is malformed or has no DACL, so a comparison with the expected DACL fails (SG2R-F01: the
    earlier `D:[^S]*` stopped at the first S of a right such as SW or of SY).
    #>
    param([AllowEmptyString()][string]$Sddl)
    $text = $Sddl.Trim()
    if ($text -eq '') { return '' }
    # The system's own SDDL parser: any section order, malformed text refused.
    try { $sd = New-Object System.Security.AccessControl.RawSecurityDescriptor -ArgumentList $text }
    catch { return '' }
    $dacl = $sd.GetSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
    if ($dacl -cnotmatch '\AD:') { return '' }
    return ConvertTo-PerfyCanonicalDacl -Sddl $dacl
}

function Invoke-PerfyMsiUninstallStep {
    <#
    .SYNOPSIS
    The staged uninstall (MSI-T12, with -Purge MSI-T13): policy re-read, the one installed Perfy product found
    by its UpgradeCode, msiexec /x {ProductCode} [PERFY_PURGE=1], exit codes 0 and 3010 only, then the removal
    checks. -WhatIf runs nothing. -PolicyLocation and -Products are the test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ReaderSid,
        [Parameter(Mandatory)][string]$ResultFolder,
        [switch]$Purge,
        [object[]]$PolicyLocation = $null,
        [AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct)
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'PolicyLocation', 'Products'
    if (-not (Test-PerfyReaderSidShape -Sid $ReaderSid)) { throw 'ReaderSid is not a canonical account SID (S-1-5-21 or S-1-12-1)' }
    Assert-PerfyInstallerPolicyClear -Result $Result -ReaderSid $ReaderSid -Location $PolicyLocation
    $products = @($Products)
    if ($products.Count -ne 1) { throw ('expected exactly one installed Perfy product, found ' + $products.Count) }
    $Result.productCode = $products[0]
    $Result.purge = [bool]$Purge
    $Result.before = Get-PerfyMachineState
    $tmp = Join-Path $Staging 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) { $null = New-PerfyProtectedFolder -Path $tmp -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference }
    $name = if ($Purge) { 'msi-uninstall-purge.log' } else { 'msi-uninstall.log' }
    $arguments = Get-PerfyMsiexecArgument -Operation Uninstall -ProductCode $products[0] -Log (Join-Path $ResultFolder $name) -Purge:$Purge
    $Result.command = Get-PerfyMsiexecCommandLine -Arguments $arguments
    $outcome = Invoke-PerfyMsiexec -Arguments $arguments -Staging $Staging -Tmp $tmp -WhatIf:$WhatIfPreference
    if ($null -eq $outcome) {
        Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $true -Detail ('WhatIf: ' + $Result.command)
        return
    }
    $Result.msiexec = $outcome
    Add-PerfyStep -Result $Result -Name 'msiexec' -Ok $outcome.ok -Detail ([string]$outcome.exitCode + ' ' + $outcome.meaning)
    # SG6D-F06: the cached packages the product had before must be gone from disk too.
    $Result.after = Get-PerfyMachineState -KnownPackage @($Result.before.localPackages)
    if ($outcome.ok) {
        # R474b-4: the staging folders are aged from the time the entry script's cleanup aged them, not from now.
        $agedAt = Get-PerfyStagingCleanupTime -Result $Result
        $state = @(Get-PerfyRemovedStateProblem -State $Result.after -Purged:$Purge -Now $agedAt)
        Add-PerfyStep -Result $Result -Name 'machine-state' -Ok ($state.Count -eq 0) -Detail ($state -join '; ')
    }
}

function Get-PerfyReaderSid {
    <#
    .SYNOPSIS
    The SID of the signed-in user of this non-elevated session, for the staged steps' -ReaderSid (AGENTS.md
    section 6). An elevated token is refused: under Administrator protection it belongs to a separate
    system-managed account, never to the reader. -Identity is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([System.Security.Principal.WindowsIdentity]$Identity = [System.Security.Principal.WindowsIdentity]::GetCurrent())
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Identity'
    $principal = New-Object System.Security.Principal.WindowsPrincipal($Identity)
    if ($principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'this session is elevated: print the reader SID from the user''s own non-elevated PowerShell window'
    }
    $sid = $Identity.User.Value
    if (-not (Test-PerfyReaderSidShape -Sid $sid)) { throw ('the signed-in account is not a local, domain, Microsoft or Microsoft Entra account (S-1-5-21 or S-1-12-1): ' + $sid) }
    return $sid
}

Export-ModuleMember -Function Test-PerfyReaderSidShape, Get-PerfyReaderSid, Get-PerfyInstallerPolicyLocation, Get-PerfyInstallerPolicy,
    Get-PerfyMsiexecArgument, Get-PerfyMsiexecOutcome, ConvertTo-PerfyPackedGuid, ConvertFrom-PerfyPackedGuid,
    Get-PerfyRelatedProduct, Read-PerfyApplicationEvent, Get-PerfyInstalledFeature, Get-PerfyFeatureDropProblem, Test-PerfyPackageRemovesFrameTiming, Get-PerfyFeatureReadProblem, Get-PerfyBrokerStartProblem, Resolve-PerfyFrameTimingFeature, Get-PerfyEtwSessionName, Get-PerfyEtwSessionPresence, Compare-PerfyEtwSessionName, Get-PerfyPresentMonProcess, Read-PerfySharedText, Get-PerfyLogLineTime, Get-PerfyLogRecordBody, Get-PerfyProcessStartUtc, Get-PerfyCollectorLogLine, Get-PerfyProcessCpuTime, Get-PerfyLogTimeText, Measure-PerfyPresentMonChild, Get-PerfyPresentMonCoverage, Select-PerfyFpsSummary, Wait-PerfyFpsSummary, Get-PerfyPresentMonStopCause, Get-PerfyPresentMonStopDetail, ConvertFrom-PerfyPresentMonRecord, Get-PerfyPresentMonAfterStop, Get-PerfyPresentMonLogGap, Get-PerfyFrameTimingGapProblem, Get-PerfyFrameTimingProblem, Invoke-PerfyServiceStopWindow, Get-PerfyFrameTimingRequest, Invoke-PerfyFrameTimingEvidence, Get-PerfySddlDacl, Get-PerfyMsiProperty, Get-PerfyInstallerPlatform, Read-PerfyLintRecord, Get-PerfyStagedPackage,
    Get-PerfyExpectedFile, Get-PerfyFileProblem, Get-PerfyHelperCopyProblem, Get-PerfyInstallFolderProblem, ConvertTo-PerfyCanonicalDacl, Get-PerfyDataTreeDacl, Get-PerfyDataTreeProblem,
    ConvertFrom-PerfyFailureActionList, Read-PerfyServiceRegistry, Get-PerfyServiceRegistryProblem, Get-PerfyMachineState, Get-PerfyStateListing,
    Get-PerfyInstalledStateProblem, Get-PerfyRemovedStateProblem, Get-PerfyExploitProtectionEntry, Get-PerfyPipeName, Get-PerfyEtwPerfyPmState,
    Get-PerfyUninstallEntry, Get-PerfyLocalPackage, Get-PerfyMsiexecEnvironment, Invoke-PerfyScQuery,
    Get-PerfyServiceRuntime, Invoke-PerfyMsiexec, Assert-PerfyInstallerPolicyClear, Invoke-PerfyMsiInstallStep,
    Invoke-PerfyMsiUninstallStep, ConvertTo-PerfyMsiexecArgumentLine, Get-PerfyMsiexecCommandLine, Get-PerfyServiceControl,
    Get-PerfyBrokerRuntimeProblem, Get-PerfyProcessMitigation, Get-PerfyMitigationProblem, Add-PerfyCollectorMitigationStep, Get-PerfyHelperRole, Test-PerfyBrokerImageName, Get-PerfyBrokerHelper, Select-PerfyBrokerHelper, Get-PerfyBrokerHelperId, Get-PerfyHelperExpectation, Get-PerfyExpectedHelperRole, Invoke-PerfyHelperMitigationCheck, Get-PerfyBrokerEndProblem,
    Get-PerfyPipeInstanceCount, Get-PerfyBrokerPipeProblem, Wait-PerfyBrokerClient, Wait-PerfyServiceStarted, Get-PerfyServiceStartedProblem, Test-PerfyCollectorStartRecord, Get-PerfyUpgradeProblem, Get-PerfyMsiLogProblem, Get-PerfyBrokerEvent,
    Get-PerfyRmsdkEvidence, Get-PerfyHelperRunningProblem, Get-PerfyPawnioHelperJudgement, Test-PerfyEvidenceContended, Test-PerfyEvidenceOutside, Test-PerfyEvidenceUnfilled, Get-PerfyHelperRunningDetail, Get-PerfyReadingsProof, Wait-PerfyBrokerEvidence, Get-PerfyPawnioDisabledState, Clear-PerfyPawnioDisabled, Get-PerfyDisabledMark, Get-PerfyBrokerHoldEvent, Get-PerfyUnwrittenHoldProblem, Assert-PerfyNoUnwrittenHold, Add-PerfyPriorMarkStep, Get-PerfyPriorMarkHelperJudgement, Add-PerfyMarkedHelperProblem, Add-PerfyLateMarkedHelperProblem, Wait-PerfyPawnioEvidence, Invoke-PerfyPawnioReenableStep, Invoke-PerfyRmsdkReenableStep, Invoke-PerfyHelperReenableStep, Get-PerfyHelperDisabledState, Clear-PerfyHelperDisabled, Wait-PerfyHelperEvidence, Test-PerfyRmsdkFolder, Get-PerfyCpuVendor, Get-PerfyDriverState, Invoke-PerfyMsiUpgradeStep,
    Test-PerfyPawnioFolder, Get-PerfyAgentProcess, Get-PerfyAgentArgument, Get-PerfyInstalledReaderSid, ConvertTo-PerfyReaderList, Get-PerfyAgentSummary, Get-PerfyAgentProblem, Test-PerfyAgentImage,
    Get-PerfyAgentRequest, Get-PerfyAgentUpgradeNote, Read-PerfyAgentAfterUpgrade, Invoke-PerfyAgentConnectedStep, Get-PerfyFrameTimingSkip, Invoke-PerfyFrameTimingStep
#endregion MSI install and uninstall

Export-ModuleMember -Function Test-PerfyElevated, Test-PerfySid, Get-PerfyStagingSddl, Get-PerfyKnownFolder, Assert-PerfyStaging,
    Assert-PerfyBundle, Initialize-PerfyResultFolder, Initialize-PerfyResult, Add-PerfyStep, Save-PerfyResult, Get-PerfyUtcStamp, ConvertFrom-PerfyUtcStamp,
    Remove-PerfyOldStaging, Get-PerfyStagingCleanupTime, Get-PerfyStagingFolderVerdict, Get-PerfyStagingFolderState, Get-PerfyDaclAce, Get-PerfyDaclWriter, ConvertTo-PerfyNoUserWriteSddl, Compare-PerfyDacl,
    Get-PerfyProfileRoot, Assert-PerfyPathAclCandidate, Get-PerfyPathAclChain, Get-PerfyPathAclPlan,
    Get-PerfyPathAclTrustedOwner, Get-PerfyPathAclRefusal, Save-PerfyPathAclBackup, Set-PerfyItemDacl, Invoke-PerfyPathAclFix, Invoke-PerfyPathAclFixStep,
    Read-PerfyPathAclBackup, Restore-PerfyPathAcl, Invoke-PerfyPathAclRestoreStep, Get-PerfyFileId,
    Get-PerfyVolumeSerial, Get-PerfyChainIdentity, Assert-PerfyChainIdentity, Open-PerfyPathHold, Assert-PerfyHost,
    New-PerfyProtectedFolder,
    Get-PerfyServiceSid, Get-PerfyReaderName, Get-PerfyFolderProblem, Move-PerfyQuarantine, Restore-PerfyQuarantine, Get-PerfyQuarantineRestoreAction, Initialize-PerfyProbeFolder, Remove-PerfyCreatedFolder, Copy-PerfyFileNew, Install-PerfyProbeImage, ConvertTo-PerfyCommandLine, Get-PerfyServiceConfig, Test-PerfyProbeServiceConfig, New-PerfyProbeService, Wait-PerfyServiceStopped, Remove-PerfyProbeService, Get-PerfyGroupMemberSid, Get-PerfyGroupMemberSidCim, Get-PerfyAccountName, Test-PerfyGroupMember, ConvertTo-PerfyAdsiSidPath, Set-PerfyGroupMember, Invoke-PerfyCleanup, Get-PerfyFolderCleanupAction, Get-PerfyLeftFolder, Invoke-PerfyProbeFolderCleanup, Get-PerfyTaskDefinition, Wait-PerfyTaskRun, Get-PerfyStagedProcessList, Stop-PerfyListedProcess, Stop-PerfyStagedProcess, Invoke-PerfyStagedTask, Test-PerfyStagedTaskRecord, Get-PerfyTaskStopReason, Invoke-PerfyProbeServiceStep,
    Test-PerfyRmProbePin, Test-PerfyRmProbeVariant, Get-PerfyRmProbeResultFile, Get-PerfyRmProbePinBlock, Assert-PerfyPathAclHeld, Invoke-PerfyBatchPart, Get-PerfyRmProbeArgument, Invoke-PerfyRmProbeStep, Get-PerfyProfileFolder, ConvertTo-PerfyRedactedProfilePath, Get-PerfySdkClient, Format-PerfySdkClient, Invoke-PerfyRmsdkDiagStep, Stop-PerfyServiceBounded, Start-PerfyServiceBounded,
    Get-PerfyLibtestName, Select-PerfyElevatedTestName, Stop-PerfyProcessTree, Invoke-PerfyProcess, Get-PerfyElevatedTestEnvironment, Assert-PerfyElevatedTestPayload, Invoke-PerfyElevatedTestStep,
    Test-PerfyWkstaConfig, Get-PerfyWkstaDiagArgument, Invoke-PerfyWkstaSystemStep, Get-PerfyWkstaEnvironment, Invoke-PerfyWkstaAdminStep
# --- DD2 (DEC-96, M8.8): the user's own Performance Log Users membership ----------------------------------------
# Once PresentMon runs inside the service (after SG4), the reader's own account leaves Performance Log Users
# (S-1-5-32-559): user-level code can then no longer start or stop ETW sessions such as Perfy_PM (TM-64). The
# service's own 559 membership (FrameTiming feature) is not touched. Effective at the account's next sign-in.
# BC-2620: dd2-user-log-users records the reader's membership it finds, before any change, in an admin-only marker of
# the state folder of the DNS log steps (<ProgramData>\PerfyAdmin-state\dd2-log-users-<SID>.json,
# Save-PerfyAdminStateMarker); dd2-user-log-users-revert restores that state: a reader that was a member is added back,
# one that was not stays as it is. Without a marker that passes its checks the revert changes nothing and fails.
$script:LogUsersStateKind = 'perfy-dd2-log-users-state'
$script:LogUsersStateLabel = 'Performance Log Users state'

function Set-PerfyUserLogUsersMember {
    <#
    .SYNOPSIS
    Removes the account with the given SID from Performance Log Users (S-1-5-32-559), or with -Revert adds it
    back, reading the membership by SID before and after (Test-PerfyGroupMember: CIM and the ADSI member list).
    Returns {group, member, revert, before, after, by, attempts, plan}; by names the path that made the change
    ('net.exe', 'adsi', or '' when nothing had to change).
    .DESCRIPTION
    Only this group and only an account SID of the reader's shape (S-1-5-21-... or S-1-12-1-..., Test-PerfyReaderSidShape) are
    accepted. The change runs net.exe localgroup with the localized group name resolved from its SID and the
    account name resolved from the member SID and mapped back to it; a removal falls back to ADSI by SID
    (WinNT://<SID>) when the member is still listed or the name does not resolve. A member still listed after a
    removal, not listed after an add, or a membership that cannot be read, is an error (fail closed). The add
    restores a recorded membership: Invoke-PerfyUserLogUsersStep runs it only when the removal recorded the account
    as a member (BC-2620). -WhatIf returns the plan and changes nothing. -TestSeam (Get-PerfyGroupCommand) is for
    the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$MemberSid,
        [switch]$Revert,
        [System.Collections.IDictionary]$TestSeam = $null
    )
    if (-not (Test-PerfyReaderSidShape -Sid $MemberSid)) { throw 'the member must be an account SID of the form S-1-5-21-<a>-<b>-<c>-<rid> or S-1-12-1-<a>-<b>-<c>-<d>' }
    $group = $script:PerformanceLogUsersSid
    $name = Get-PerfyGroupName -GroupSid $group
    $command = Get-PerfyGroupCommand -TestSeam $TestSeam
    $verb = if ($Revert) { '/add' } else { '/delete' }
    $record = [pscustomobject]@{ group = $group; member = $MemberSid; revert = [bool]$Revert; before = ''; after = ''; by = ''; attempts = ''; plan = '' }
    $state = Test-PerfyGroupMember -GroupSid $group -MemberSid $MemberSid -TestSeam $TestSeam
    $record.before = $state.detail
    $record.after = $state.detail
    if ($state.failed) { throw ('the membership of ' + $MemberSid + ' in ' + $group + ' cannot be read: ' + $state.detail) }
    if ($Revert -and $state.listed) { return $record }
    if ((-not $Revert) -and (-not $state.listed)) { return $record }
    $record.plan = 'net.exe localgroup "' + $name + '" <account of ' + $MemberSid + '> ' + $verb
    if (-not $Revert) { $record.plan += ', then ADSI Remove ' + (ConvertTo-PerfyAdsiSidPath -Sid $MemberSid) + ' if still listed' }
    if (-not $PSCmdlet.ShouldProcess($group, $record.plan)) { return $record }
    $attempts = New-Object System.Collections.ArrayList
    try {
        $account = [string](& $command.account $MemberSid)
        $code = & $command.net @('localgroup', $name, $account, $verb)
        $null = $attempts.Add('net.exe: exit ' + $code)
    }
    catch { $null = $attempts.Add('net.exe: not run, ' + $_.Exception.Message) }
    $state = Test-PerfyGroupMember -GroupSid $group -MemberSid $MemberSid -TestSeam $TestSeam
    $record.after = $state.detail
    $record.attempts = $attempts -join '; '
    if ($Revert) {
        if ($state.failed -or -not $state.listed) { throw ($MemberSid + ' was not added back to ' + $group + ': ' + $record.attempts + '; ' + $state.detail) }
        $record.by = 'net.exe'
        return $record
    }
    if (-not $state.member) { $record.by = 'net.exe'; return $record }
    try {
        & $command.adsiRemove $name (ConvertTo-PerfyAdsiSidPath -Sid $MemberSid)
        $null = $attempts.Add('adsi: no error')
    }
    catch { $null = $attempts.Add('adsi: ' + $_.Exception.Message) }
    $state = Test-PerfyGroupMember -GroupSid $group -MemberSid $MemberSid -TestSeam $TestSeam
    $record.after = $state.detail
    $record.attempts = $attempts -join '; '
    if (-not $state.member) { $record.by = 'adsi'; return $record }
    throw ($MemberSid + ' is still a member of ' + $group + ' (' + $record.attempts + '; ' + $state.detail + ')')
}

function Get-PerfyLogUsersStateName {
    <#
    .SYNOPSIS
    The marker of a reader's recorded Performance Log Users membership, dd2-log-users-<SID>.json, for an account SID
    of the reader's shape only (Test-PerfyReaderSidShape: digits and dashes), so the name is one file of the folder.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$MemberSid)
    if (-not (Test-PerfyReaderSidShape -Sid $MemberSid)) { throw 'the member must be an account SID of the form S-1-5-21-<a>-<b>-<c>-<rid> or S-1-12-1-<a>-<b>-<c>-<d>' }
    return ('dd2-log-users-' + $MemberSid + '.json')
}

function Save-PerfyLogUsersState {
    <#
    .SYNOPSIS
    Records the reader's Performance Log Users (S-1-5-32-559) membership that dd2-user-log-users found before its
    change in <state folder>\dd2-log-users-<SID>.json (Save-PerfyAdminStateMarker: created new, never reused, read
    back); returns its path. -Root and -Admin are test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$MemberSid,
        [Parameter(Mandatory)][bool]$ListedBefore,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $name = Get-PerfyLogUsersStateName -MemberSid $MemberSid
    $state = [ordered]@{ kind = $script:LogUsersStateKind; version = 1; group = $script:PerformanceLogUsersSid; member = $MemberSid; listedBefore = $ListedBefore; createdUtc = [DateTime]::UtcNow.ToString('o') }
    $action = 'record the Performance Log Users membership of ' + $MemberSid + ' (member: ' + $ListedBefore + ')'
    return (Save-PerfyAdminStateMarker -Name $name -State $state -Label $script:LogUsersStateLabel -Action $action @seam -WhatIf:$WhatIfPreference)
}

function Read-PerfyLogUsersState {
    <#
    .SYNOPSIS
    Reads the marker written by Save-PerfyLogUsersState for the SID: $null when the state folder or the marker does
    not exist, {path, member, listedBefore, createdUtc} when it passes its checks, an error otherwise (the checks of
    Read-PerfyAdminStateMarker, then a marker of another group or member, or without a boolean state). -Root and
    -Admin are test seams.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$MemberSid,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $name = Get-PerfyLogUsersStateName -MemberSid $MemberSid
    $label = $script:LogUsersStateLabel
    $marker = Read-PerfyAdminStateMarker -Name $name -Kind $script:LogUsersStateKind -Label $label @seam
    if ($null -eq $marker) { return $null }
    if ((Get-PerfyAdminStateField -Marker $marker -Name 'group') -cne $script:PerformanceLogUsersSid) { throw ('the ' + $label + ' names another group: ' + $marker.path) }
    if ((Get-PerfyAdminStateField -Marker $marker -Name 'member') -cne $MemberSid) { throw ('the ' + $label + ' names another member: ' + $marker.path) }
    $listed = Get-PerfyAdminStateField -Marker $marker -Name 'listedBefore'
    if ($listed -isnot [bool]) { throw ('the ' + $label + ' holds no boolean state: ' + $marker.path) }
    $created = Get-PerfyAdminStateField -Marker $marker -Name 'createdUtc'
    return [pscustomobject]@{ path = $marker.path; member = $MemberSid; listedBefore = $listed; createdUtc = [string]$created }
}

function Remove-PerfyLogUsersState {
    <#
    .SYNOPSIS
    Deletes the marker read by Read-PerfyLogUsersState for the SID (the state folder stays), once the restore read
    back as recorded. -Root and -Admin are test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)][string]$MemberSid,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $state = Read-PerfyLogUsersState -MemberSid $MemberSid @seam
    if ($null -eq $state) { return }
    if ($PSCmdlet.ShouldProcess($state.path, 'remove the recorded Performance Log Users membership')) { [System.IO.File]::Delete($state.path) }
}

function Get-PerfyLogUsersRestorePlan {
    <#
    .SYNOPSIS
    What dd2-user-log-users-revert does with a recorded state ($null: none, or none that passed its checks): 'add'
    (the reader was a member before the removal: add it back), 'keep' (it was not: the removal changed nothing, so the
    revert changes nothing) or 'unknown' (leave the membership as it is and fail).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowNull()]$State)
    if ($null -eq $State) { return 'unknown' }
    if ($State.listedBefore) { return 'add' }
    return 'keep'
}

function Invoke-PerfyUserLogUsersStep {
    <#
    .SYNOPSIS
    The DD2 step (DEC-96): records the reader's Performance Log Users membership (Save-PerfyLogUsersState), then
    removes the reader's own account from the group; with -Revert restores the recorded membership
    (Get-PerfyLogUsersRestorePlan) and removes the marker once the membership reads back as recorded. Adds the record
    'logUsers' and the steps 'membership' (the read-back matches the request), 'membership-state' (the marker written
    or removed) and 'service-membership' (NT SERVICE\Perfy's own 559 membership, read only, unchanged) to the result.
    .DESCRIPTION
    Removal: a state recorded by an earlier removal that was not reverted is refused (nothing changed: run
    dd2-user-log-users-revert first); a state folder or marker that fails its checks stops the step before any change;
    a reader that is not a member is only recorded. Revert (BC-2620): 'add' adds the reader back and reads it back;
    'keep' leaves the membership as it is; without a marker that passes its checks (missing, planted or invalid) the
    membership is left as it is and the step fails. The marker is kept when the restore did not read back as
    recorded, so a rerun finishes it. -WhatIf records the plan only and writes no marker. The change applies to the
    account's tokens from its next sign-in; the result says so. -TestSeam (the group commands), -Root and -Admin (the
    state folder) are for the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ReaderSid,
        [switch]$Revert,
        [System.Collections.IDictionary]$TestSeam = $null,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $group = $script:PerformanceLogUsersSid
    $service = Test-PerfyGroupMember -GroupSid $group -MemberSid $script:PerfyServiceSid -TestSeam $TestSeam
    $record = [ordered]@{
        reader          = $ReaderSid
        request         = $(if ($Revert) { 'restore' } else { 'remove' })
        recorded        = $null
        plan            = ''
        before          = ''
        after           = ''
        by              = ''
        attempts        = ''
        effective       = 'at the next sign-in of the account'
        serviceListed   = [bool]$service.listed
        serviceReadback = $service.detail
    }
    $Result['logUsers'] = $record
    if (-not $Revert) {
        # A bad state folder or marker throws here, before anything changes.
        $earlier = Read-PerfyLogUsersState -MemberSid $ReaderSid @seam
        if ($null -ne $earlier) {
            $record.recorded = $earlier.listedBefore
            $record.plan = 'refused'
            Add-PerfyStep -Result $Result -Name 'membership' -Ok $false -Detail ('a membership recorded by an earlier dd2-user-log-users (' + $earlier.createdUtc + ', member before: ' + $earlier.listedBefore + ') was not reverted: run dd2-user-log-users-revert first; nothing was changed')
        }
        else {
            $found = Test-PerfyGroupMember -GroupSid $group -MemberSid $ReaderSid -TestSeam $TestSeam
            if ($found.failed) { throw ('the membership of ' + $ReaderSid + ' in ' + $group + ' cannot be read: ' + $found.detail) }
            $record.recorded = [bool]$found.listed
            $record.before = $found.detail
            $record.after = $found.detail
            if ($WhatIfPreference) {
                $change = Set-PerfyUserLogUsersMember -MemberSid $ReaderSid -TestSeam $TestSeam -WhatIf
                $record.plan = $change.plan
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $true -Detail ('plan only: record member before: ' + [bool]$found.listed + ' in ' + (Get-PerfyLogUsersStateName -MemberSid $ReaderSid) + ', then ' + $(if ($change.plan) { $change.plan } else { 'nothing to change (' + $change.before + ')' }))
            }
            else {
                $marker = Save-PerfyLogUsersState -MemberSid $ReaderSid -ListedBefore ([bool]$found.listed) @seam
                $record.marker = $marker
                Add-PerfyStep -Result $Result -Name 'membership-state' -Ok $true -Detail ('recorded: member before the removal ' + [bool]$found.listed + ' (' + $marker + ')')
                $change = Set-PerfyUserLogUsersMember -MemberSid $ReaderSid -TestSeam $TestSeam
                $record.plan = $change.plan
                $record.by = $change.by
                $record.attempts = $change.attempts
                $after = Test-PerfyGroupMember -GroupSid $group -MemberSid $ReaderSid -TestSeam $TestSeam
                $record.after = $after.detail
                $ok = (-not $after.failed) -and (-not $after.listed)
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $ok -Detail ('reader ' + $(if ($after.listed) { 'is' } else { 'is not' }) + ' a member of S-1-5-32-559 (' + $after.detail + '); by ' + $(if ($change.by) { $change.by } else { 'nothing (already so)' }))
            }
        }
    }
    else {
        $problem = ''
        try { $state = Read-PerfyLogUsersState -MemberSid $ReaderSid @seam }
        catch {
            $state = $null
            $problem = $_.Exception.Message
        }
        $plan = Get-PerfyLogUsersRestorePlan -State $state
        $record.plan = $plan
        $now = Test-PerfyGroupMember -GroupSid $group -MemberSid $ReaderSid -TestSeam $TestSeam
        $record.before = $now.detail
        $record.after = $now.detail
        if ($null -ne $state) { $record.recorded = $state.listedBefore }
        if ($plan -ceq 'unknown') {
            $why = if ($problem) { $problem } else { 'no membership recorded by dd2-user-log-users for ' + $ReaderSid }
            Add-PerfyStep -Result $Result -Name 'membership' -Ok $false -Detail ($why + ': the membership is left as it is (' + $now.detail + ')')
        }
        elseif ($plan -ceq 'keep') {
            if (-not $PSCmdlet.ShouldProcess($state.path, 'leave the membership as it is and remove the recorded state')) {
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $true -Detail 'WhatIf: the reader was not a member before dd2-user-log-users: the membership is left as it is'
            }
            else {
                Remove-PerfyLogUsersState -MemberSid $ReaderSid @seam
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $true -Detail ('the reader was not a member before dd2-user-log-users: left as it is (' + $now.detail + ')')
                Add-PerfyStep -Result $Result -Name 'membership-state' -Ok $true -Detail ('removed ' + $state.path)
            }
        }
        else {
            # 'add': the removal took the reader out of the group, so the revert puts it back.
            $change = Set-PerfyUserLogUsersMember -MemberSid $ReaderSid -Revert -TestSeam $TestSeam -WhatIf:$WhatIfPreference
            $record.by = $change.by
            $record.attempts = $change.attempts
            if ($WhatIfPreference) {
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $true -Detail ('plan only: the reader was a member before dd2-user-log-users: ' + $(if ($change.plan) { $change.plan } else { 'nothing to change (' + $change.before + ')' }))
            }
            else {
                $after = Test-PerfyGroupMember -GroupSid $group -MemberSid $ReaderSid -TestSeam $TestSeam
                $record.after = $after.detail
                $ok = (-not $after.failed) -and $after.listed
                Add-PerfyStep -Result $Result -Name 'membership' -Ok $ok -Detail ('the reader was a member before dd2-user-log-users: it ' + $(if ($after.listed) { 'is' } else { 'is not' }) + ' a member of S-1-5-32-559 (' + $after.detail + '); by ' + $(if ($change.by) { $change.by } else { 'nothing (already so)' }))
                if ($ok) {
                    Remove-PerfyLogUsersState -MemberSid $ReaderSid @seam
                    Add-PerfyStep -Result $Result -Name 'membership-state' -Ok $true -Detail ('removed ' + $state.path)
                }
            }
        }
    }
    $serviceAfter = Test-PerfyGroupMember -GroupSid $group -MemberSid $script:PerfyServiceSid -TestSeam $TestSeam
    Add-PerfyStep -Result $Result -Name 'service-membership' -Ok ($serviceAfter.listed -eq $service.listed) -Detail ('NT SERVICE\Perfy in S-1-5-32-559: ' + $serviceAfter.detail + ' (unchanged by this step)')
}

Export-ModuleMember -Function Set-PerfyUserLogUsersMember, Get-PerfyLogUsersStateName, Save-PerfyLogUsersState, Read-PerfyLogUsersState,
    Remove-PerfyLogUsersState, Get-PerfyLogUsersRestorePlan, Invoke-PerfyUserLogUsersStep

#region M9 staged PawnIO batch (M9.18; security-architecture.md 6.2, SG5; DEC-105 Q4)
#
# The staged perfy-broker.exe runs once as SYSTEM from a one-shot task in console mode with the pinned PawnIO
# folder and the pinned modules copied next to it (<staging>\bundle\payload\pawnio), for 120 s; its output goes to
# results\. The step reads PawnIO's state before (driver RUNNING with the pinned image, PawnIOLib.dll pinned), the
# bus mutexes and a digest of the services and drivers before and after (only differences are recorded), and,
# while the task runs, the helper's account and mitigations and the bus mutexes. Nothing of PawnIO is loaded or
# opened by the step itself: only the staged broker's helper loads PawnIOLib.dll.

$script:PawnioDriverService = 'PawnIO'
# perfy-broker broker::pins::PAWNIO driver_sha256 and lib_sha256 (MsiUpgrade.Tests.ps1 pins both, BC-72).
$script:PawnioDriverSha256 = 'FCA6E7D58B0CF38DBB913A2B9E532F48629145D395F454B16A9F58E97B8D3940'
$script:PawnioLibSha256 = 'D71F62627D66983BB9F5B1C269F27BCD8C1B8A46E794377A6330F84C198F4443'
$script:PawnioBusMutexes = @('Global\Access_ISABUS.HTP.Method', 'Global\Access_SMBUS.HTP.Method', 'Global\Access_PCI')
# perfy-broker broker::host::BUS_MUTEX_SDDL.
$script:PawnioBusMutexDacl = 'D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)'
$script:PawnioBatchSeconds = 120
$script:PawnioGroups = @('SuperIoTemperature', 'SuperIoVoltage', 'SuperIoFanSpeed', 'SuperIoFanDuty', 'CpuTemperature', 'DimmTemperature')
# Labels of the values for the comparison with HWiNFO: the names of perfy-model board.rs nct6687::MSI, input by
# input (an input without a name, or a number the profile does not read, is temp<i>, vin<i> or fan<i>, its entity
# name; PawnioBatch.Tests.ps1 checks the lists against board.rs, BC-276), Tctl and CCD 0 to 7, and the SPD5118
# hubs at SMBus 0x50 to 0x57.
$script:PawnioValueLabels = [ordered]@{
    SuperIoTemperature = @('CPU', 'System', 'VRM MOS', 'Chipset', 'temp4', 'temp5', 'temp6', 'temp7', 'temp8', 'temp9', 'temp10')
    SuperIoVoltage     = @('+12 V', '+5 V', 'CPU SoC', 'CPU VDDIO', 'Vcore', 'vin5', 'vin6', 'vin7', '+3.3 V', 'VREF', 'vin10', 'VTT', 'VBAT', 'vin13', 'vin14', 'vin15')
    SuperIoFanSpeed    = @('CPU_FAN1', 'PUMP_SYS1', 'SYS_FAN1', 'SYS_FAN2', 'SYS_FAN3', 'SYS_FAN4', 'SYS_FAN5', 'SYS_FAN6')
    SuperIoFanDuty     = @('CPU_FAN1', 'PUMP_SYS1', 'SYS_FAN1', 'SYS_FAN2', 'SYS_FAN3', 'SYS_FAN4', 'SYS_FAN5', 'SYS_FAN6')
    CpuTemperature     = @('Tctl', 'CCD0', 'CCD1', 'CCD2', 'CCD3', 'CCD4', 'CCD5', 'CCD6', 'CCD7')
    DimmTemperature    = @('DIMM 0x50', 'DIMM 0x51', 'DIMM 0x52', 'DIMM 0x53', 'DIMM 0x54', 'DIMM 0x55', 'DIMM 0x56', 'DIMM 0x57')
}
# The Super I/O voltage inputs each board layout reads, by the labels above (perfy-model board.rs nct6687::MSI,
# GENERIC and COMMON: the `layout` name the helper states in its first status, and the voltage inputs of the profile,
# a gap() not read; PawnioBatch.Tests.ps1 checks both against board.rs, BC-276). The generic and common layouts
# read the chip's own +12 V and +5 V only. pawnio-plausible requires the rails of PawnioJudgedVoltages that the
# helper's layout reads.
$script:PawnioLayoutVoltages = [ordered]@{
    'MSI 800-series' = @('+12 V', '+5 V', 'CPU SoC', 'CPU VDDIO', 'Vcore', 'vin5', 'vin6', 'vin7', '+3.3 V', 'VREF', 'vin10', 'VTT', 'VBAT', 'vin14', 'vin15')
    'generic'        = @('+12 V', '+5 V')
    'common'         = @('+12 V', '+5 V')
}
$script:PawnioJudgedVoltages = @('+12 V', '+5 V', 'Vcore', '+3.3 V')
$script:PawnioValueUnits = @{ SuperIoTemperature = 'degC'; SuperIoVoltage = 'V'; SuperIoFanSpeed = 'rpm'; SuperIoFanDuty = 'ratio'; CpuTemperature = 'degC'; DimmTemperature = 'degC' }

function Get-PerfyDevPipeName {
    <#
    .SYNOPSIS
    A console-host pipe name perfy-dev-<this process id>-<16 random hex digits> (host.rs check_console_pipe).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param()
    return ('perfy-dev-' + $PID + '-' + [guid]::NewGuid().ToString('N').Substring(0, 16))
}

function Get-PerfyPawnioBatchArgument {
    <#
    .SYNOPSIS
    The console-host arguments of the batch: --console --pipe <perfy-dev name> --pawnio-dir <pinned folder>
    --duration-s <n>. No --rmsdk-dir: the Ryzen Master source stays off in this run.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$Pipe,
        [ValidateRange(10, 600)][int]$DurationSeconds = $script:PawnioBatchSeconds
    )
    if ($Pipe -cnotmatch '\Aperfy-dev-[0-9]{1,10}-[0-9a-f]{8,32}\z') { throw 'the pipe name is not perfy-dev-<pid>-<hex>' }
    return [string[]]@('--console', '--pipe', $Pipe, '--pawnio-dir', $script:PerfyPawnioDir, '--duration-s', [string]$DurationSeconds)
}

function Get-PerfyPawnioPayloadProblem {
    <#
    .SYNOPSIS
    Problems of the batch payload folder: perfy-broker.exe present, and each PawnIO module file present with
    its pinned SHA-256 (the bundle check already compared them with STAGE.txt; this binds them to the pins).
    -Expected is the test seam (default: the pins).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string]$Payload,
        [System.Collections.IDictionary]$Expected = $script:PerfyPawnioModules
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if ((-not [object]::ReferenceEquals($Expected, $script:PerfyPawnioModules)) -and (Test-PerfyElevated)) { throw 'Expected is for non-elevated tests only' }
    $out = New-Object System.Collections.ArrayList
    if (-not (Test-Path -LiteralPath (Join-Path $Payload 'perfy-broker.exe') -PathType Leaf)) { $null = $out.Add('the payload lacks perfy-broker.exe') }
    foreach ($n in $Expected.Keys) {
        $path = Join-Path $Payload $n
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { $null = $out.Add('the payload lacks ' + $n); continue }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path -ErrorAction Stop).Hash
        if ($hash -cne $Expected[$n]) { $null = $out.Add($n + ' has SHA-256 ' + $hash + ', not the pin ' + $Expected[$n]) }
    }
    return [string[]]@($out)
}

function Install-PerfyPawnioModuleFolder {
    <#
    .SYNOPSIS
    Creates <payload>\pawnio (owner Administrators, SYSTEM and Administrators only: the helper refuses a
    modules folder or file that a non-administrator can write) and copies the module files into it, each copy
    checked against the pin. Returns the folder. -Expected is the test seam (default: the pins).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Payload,
        [System.Collections.IDictionary]$Expected = $script:PerfyPawnioModules
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if ((-not [object]::ReferenceEquals($Expected, $script:PerfyPawnioModules)) -and (Test-PerfyElevated)) { throw 'Expected is for non-elevated tests only' }
    $folder = Join-Path $Payload $script:PerfyPawnioSubfolder
    $null = New-PerfyProtectedFolder -Path $folder -Sddl 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -WhatIf:$WhatIfPreference
    foreach ($n in $Expected.Keys) {
        $hash = Copy-PerfyFileNew -Source (Join-Path $Payload $n) -Destination (Join-Path $folder $n) -WhatIf:$WhatIfPreference
        if ((-not $WhatIfPreference) -and ($hash -cne $Expected[$n])) { throw ('the copy of ' + $n + ' has SHA-256 ' + $hash + ', not the pin') }
    }
    return $folder
}

function Resolve-PerfyDriverImagePath {
    <#
    .SYNOPSIS
    The file path of a driver service's ImagePath value: \SystemRoot\..., System32\..., \??\<drive>:\... or a
    plain <drive>:\... path. Anything else is refused.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$ImagePath,
        [string]$SystemRoot = [System.Environment]::GetFolderPath('Windows')
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'SystemRoot'
    if ($ImagePath -cmatch '\A\\SystemRoot\\(.+)\z') { $path = Join-Path $SystemRoot $Matches[1] }
    elseif ($ImagePath -match '\ASystem32\\(.+)\z') { $path = Join-Path $SystemRoot ('System32\' + $Matches[1]) }
    elseif ($ImagePath -cmatch '\A\\\?\?\\([A-Za-z]:\\.+)\z') { $path = $Matches[1] }
    elseif ($ImagePath -cmatch '\A[A-Za-z]:\\.+\z') { $path = $ImagePath }
    else { throw ('the driver image path is not a plain local path: ' + $ImagePath) }
    if ($path.Contains('..') -or $path.Contains('"') -or $path.Contains('%')) { throw ('the driver image path is not plain: ' + $ImagePath) }
    return $path
}

function Get-PerfyDriverImageHash {
    <#
    .SYNOPSIS
    The SHA-256 of a driver service's image (its ImagePath value, read without expansion), or '' when the
    service has no key. Read only.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9]+\z')][string]$Name)
    $lm = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    $key = $lm.OpenSubKey('SYSTEM\CurrentControlSet\Services\' + $Name)
    if ($null -eq $key) { return '' }
    try { $image = [string]$key.GetValue('ImagePath', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) }
    finally { $key.Dispose() }
    return (Get-FileHash -Algorithm SHA256 -LiteralPath (Resolve-PerfyDriverImagePath -ImagePath $image) -ErrorAction Stop).Hash
}

function Get-PerfyPawnioDriverProblem {
    <#
    .SYNOPSIS
    Problems of the PawnIO driver before the batch: the service must exist and be Running (Perfy never starts
    it) with the pinned image SHA-256.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Driver,
        [AllowEmptyString()][string]$ImageSha256
    )
    $out = New-Object System.Collections.ArrayList
    if (-not [bool]$Driver['exists']) { return [string[]]@('the PawnIO driver service does not exist') }
    if ([string]$Driver['state'] -cne 'Running') { $null = $out.Add('the PawnIO driver is ' + [string]$Driver['state'] + ', not Running') }
    if ($ImageSha256 -cne $script:PawnioDriverSha256) { $null = $out.Add('the PawnIO driver image has SHA-256 ' + $ImageSha256 + ', not the pin') }
    return [string[]]@($out)
}

function Get-PerfyPawnioLibProblem {
    <#
    .SYNOPSIS
    '' when PawnIOLib.dll in -Folder has the pinned SHA-256 (read only; the broker's helper verifies it again,
    with its version and signer, before it loads it), else the problem.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [string]$Folder = $script:PerfyPawnioDir,
        [string]$Sha256 = $script:PawnioLibSha256
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if ((($Folder -cne $script:PerfyPawnioDir) -or ($Sha256 -cne $script:PawnioLibSha256)) -and (Test-PerfyElevated)) { throw 'Folder and Sha256 are for non-elevated tests only' }
    $lib = Join-Path $Folder 'PawnIOLib.dll'
    if (-not (Test-Path -LiteralPath $lib -PathType Leaf)) { return ('PawnIOLib.dll is missing in ' + $Folder) }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $lib -ErrorAction Stop).Hash
    if ($hash -cne $Sha256) { return ('PawnIOLib.dll has SHA-256 ' + $hash + ', not the pinned build') }
    return ''
}

function Get-PerfyPawnioStageCommand {
    <#
    .SYNOPSIS
    The as-user part of the batch (security-architecture.md 6.2 step 1, non-elevated): checks the module files
    in -Modules against the pins and returns the staging command with the SHA-256 of each payload file
    (cargo xtask stage m9-pawnio-batch --payload <file>=<sha256> ...). The perfy-broker.exe hash it prints must
    equal the one `cargo xtask hardening` prints for the audited build. -Expected is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$Broker,
        [Parameter(Mandatory)][string]$Modules,
        [System.Collections.IDictionary]$Expected = $script:PerfyPawnioModules
    )
    if (Test-PerfyElevated) { throw 'the precheck runs as the user, not elevated' }
    if (-not (Test-Path -LiteralPath $Broker -PathType Leaf)) { throw ('no perfy-broker.exe at ' + $Broker) }
    $arguments = New-Object System.Collections.ArrayList
    $null = $arguments.Add('--payload')
    $null = $arguments.Add([System.IO.Path]::GetFullPath($Broker) + '=' + (Get-FileHash -Algorithm SHA256 -LiteralPath $Broker -ErrorAction Stop).Hash)
    foreach ($n in $Expected.Keys) {
        $path = [System.IO.Path]::GetFullPath((Join-Path $Modules $n))
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw ('the module folder lacks ' + $n) }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path -ErrorAction Stop).Hash
        if ($hash -cne $Expected[$n]) { throw ($n + ' has SHA-256 ' + $hash + ', not the pin') }
        $null = $arguments.Add('--payload')
        $null = $arguments.Add($path + '=' + $hash)
    }
    return ('cargo xtask stage m9-pawnio-batch ' + (($arguments | ForEach-Object { if ($_.Contains(' ')) { '"' + $_ + '"' } else { $_ } }) -join ' '))
}

function Get-PerfyMutexState {
    <#
    .SYNOPSIS
    For each named mutex: whether it exists and, when it can be opened, its DACL (canonical SDDL). The handle is
    opened and closed at once; the mutex is never waited on. 'exists' with an empty DACL means it exists but
    this account may not open it.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][string[]]$Name)
    $out = [ordered]@{}
    foreach ($n in $Name) {
        if ($n -cnotmatch '\A(Global|Local)\\[A-Za-z0-9._-]+\z') { throw ('not a plain mutex name: ' + $n) }
        $m = $null
        $state = [ordered]@{ exists = $false; dacl = '' }
        # READ_CONTROL only: enough to read the DACL, and no right to wait on or release the mutex.
        $rights = [System.Security.AccessControl.MutexRights]::ReadPermissions
        try {
            $opened = if ($PSVersionTable.PSEdition -eq 'Core') { [System.Threading.MutexAcl]::TryOpenExisting($n, $rights, [ref]$m) } else { [System.Threading.Mutex]::TryOpenExisting($n, $rights, [ref]$m) }
            if ($opened) {
                $state.exists = $true
                $security = if ($PSVersionTable.PSEdition -eq 'Core') { [System.Threading.ThreadingAclExtensions]::GetAccessControl($m) } else { $m.GetAccessControl() }
                $state.dacl = ConvertTo-PerfyCanonicalDacl -Sddl $security.GetSecurityDescriptorSddlForm('Access')
            }
        }
        catch {
            # Access denied: the mutex exists, this account may not read it.
            $e = $_.Exception
            while (($null -ne $e) -and -not ($e -is [System.UnauthorizedAccessException])) { $e = $e.InnerException }
            if ($null -eq $e) { throw }
            $state.exists = $true
        }
        finally { if ($null -ne $m) { $m.Dispose() } }
        $out[$n] = $state
    }
    return $out
}

function Get-PerfyServiceDigest {
    <#
    .SYNOPSIS
    A comparable digest of every service and driver (CIM Win32_Service and Win32_SystemDriver): name to
    'state|start mode'. Only the differences between two digests are recorded (Compare-PerfyServiceDigest);
    the lists themselves never go into a result.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param()
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $digest = [pscustomobject]@{ services = @{}; drivers = @{} }
    foreach ($s in @(Get-CimInstance -ClassName Win32_Service -Property Name, State, StartMode -ErrorAction Stop)) { $digest.services[[string]$s.Name] = [string]$s.State + '|' + [string]$s.StartMode }
    foreach ($d in @(Get-CimInstance -ClassName Win32_SystemDriver -Property Name, State, StartMode -ErrorAction Stop)) { $digest.drivers[[string]$d.Name] = [string]$d.State + '|' + [string]$d.StartMode }
    return $digest
}

function Compare-PerfyServiceDigest {
    <#
    .SYNOPSIS
    The differences between two digests of Get-PerfyServiceDigest: {services, drivers}, each a sorted list of
    '<name>: <before> -> <after>' (or added, removed).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)]$Before, [Parameter(Mandatory)]$After)
    $diff = {
        param([hashtable]$A, [hashtable]$B)
        $lines = New-Object System.Collections.ArrayList
        foreach ($k in $A.Keys) {
            if (-not $B.ContainsKey($k)) { $null = $lines.Add($k + ': removed') }
            elseif ($A[$k] -cne $B[$k]) { $null = $lines.Add($k + ': ' + $A[$k] + ' -> ' + $B[$k]) }
        }
        foreach ($k in $B.Keys) { if (-not $A.ContainsKey($k)) { $null = $lines.Add($k + ': added ' + $B[$k]) } }
        return [string[]]@($lines | Sort-Object)
    }
    return [pscustomobject]@{ services = [string[]]@(& $diff $Before.services $After.services); drivers = [string[]]@(& $diff $Before.drivers $After.drivers) }
}

function Get-PerfyPawnioHelperObservation {
    <#
    .SYNOPSIS
    What the step reads while the batch runs: the staged broker (the process of -Exe started with --console) and
    its PawnIO helper (its child with --helper pawnio), the helper's owner SID and mitigations, and the bus
    mutexes. CIM queries filtered by the staged image path.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param(
        [Parameter(Mandatory)][string]$Exe,
        [string[]]$MutexName = $script:PawnioBusMutexes
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if (((@($MutexName) -join '|') -cne (@($script:PawnioBusMutexes) -join '|')) -and (Test-PerfyElevated)) { throw 'MutexName is for non-elevated tests only' }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $full = [System.IO.Path]::GetFullPath($Exe)
    if ($full.Contains("'")) { throw 'the executable path contains a quote' }
    $processes = @(Get-CimInstance -ClassName Win32_Process -Filter ("ExecutablePath = '" + $full.Replace('\', '\\') + "'") -ErrorAction Stop)
    $broker = @($processes | Where-Object { ([string]$_.CommandLine).Contains(' --console ') })
    $out = [ordered]@{ brokerId = 0; helperId = 0; helperOwner = ''; helperMitigations = $null; mutexes = $null; note = '' }
    if ($broker.Count -ne 1) { $out.note = 'staged brokers found: ' + $broker.Count }
    else {
        $out.brokerId = [int]$broker[0].ProcessId
        $helper = @($processes | Where-Object { ([int]$_.ParentProcessId -eq $out.brokerId) -and ([string]$_.CommandLine).Contains('--helper pawnio') })
        if ($helper.Count -ne 1) { $out.note = 'PawnIO helpers found: ' + $helper.Count }
        else {
            $out.helperId = [int]$helper[0].ProcessId
            $owner = Invoke-CimMethod -InputObject $helper[0] -MethodName GetOwnerSid -ErrorAction Stop
            $out.helperOwner = [string]$owner.Sid
            $out.helperMitigations = Get-PerfyProcessMitigation -Id $out.helperId
        }
    }
    $out.mutexes = Get-PerfyMutexState -Name $MutexName
    return $out
}

function ConvertFrom-PerfyPawnioConsole {
    <#
    .SYNOPSIS
    Reads the console host's output (standard output and error together): the verified start (the broker's
    'pawnio: Running after a passed side-effect check (modules=<n>; privileges=<list>)', the whole line), the
    helper's devices line, the other PawnIO states, and the board lines ('pawnio: <group>: <i>=<value> ...' or
    'contended'), with the values parsed in the invariant culture (values: group to a hashtable of input index to
    the values). lastState is the last PawnIO state seen (Starting, Running, Unavailable or Disabled) and
    afterStart lists every Unavailable or Disabled line after the first verified start (SG5-F10). layout is the
    Super I/O layout the helper's first status names ('detecting the devices; Super I/O layout <name>', or
    'layout common; <why the board product is not known>'; item 309, ING-04): one of the names of
    PawnioLayoutVoltages, or '' when no such status was printed.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    $out = [ordered]@{ running = $false; modules = -1; privileges = ''; devices = ''; layout = ''; lastState = ''; afterStart = New-Object System.Collections.ArrayList; states = New-Object System.Collections.ArrayList; lines = [ordered]@{}; contended = [ordered]@{}; values = [ordered]@{}; other = 0 }
    foreach ($g in $script:PawnioGroups) { $out.lines[$g] = 0; $out.contended[$g] = 0; $out.values[$g] = @{} }
    $groups = $script:PawnioGroups -join '|'
    foreach ($raw in ($Text -split "`r?`n")) {
        $line = $raw.TrimEnd()
        if ($line -eq '') { continue }
        # The supervisor may append the foreign changes it ignored (BC-2512) and how many earlier state events its budget left out.
        if ($line -cmatch '\Aperfy-broker: pawnio: Running after a passed side-effect check \(modules=([0-9]{1,6}); privileges=([A-Za-z,]*)\)(; foreign changes ignored: .+)?( \([0-9]{1,6} earlier state events left out\))?\z') {
            if (-not $out.running) {
                $out.running = $true
                $out.modules = [int]$Matches[1]
                $out.privileges = $Matches[2]
            }
            $out.lastState = 'Running'
        }
        elseif ($line -cmatch '\Apawnio: Starting (devices .+)\z') { $out.devices = $Matches[1] }
        elseif ($line -cmatch ('\Apawnio: (' + $groups + '): (.*)\z')) {
            $g = $Matches[1]
            $body = $Matches[2]
            $out.lines[$g]++
            if ($body -ceq 'contended') { $out.contended[$g]++; continue }
            foreach ($pair in ($body -split ' ')) {
                if ($pair -cnotmatch '\A([0-9]{1,2})=(-?[0-9]+(\.[0-9]+)?)\z') { continue }
                $i = [int]$Matches[1]
                $v = [double]::Parse($Matches[2], [System.Globalization.CultureInfo]::InvariantCulture)
                if (-not $out.values[$g].Contains($i)) { $out.values[$g][$i] = New-Object System.Collections.ArrayList }
                $null = $out.values[$g][$i].Add($v)
            }
        }
        elseif ($line -cmatch '\A(perfy-broker: )?pawnio: (Starting|Running|Unavailable|Disabled)\b') {
            $state = $Matches[2]
            $out.lastState = $state
            if (($out.layout -ceq '') -and ($line -cmatch '\A(perfy-broker: )?pawnio: Starting detecting the devices; (Super I/O )?layout (MSI 800-series|generic|common)(; .+)?\z')) { $out.layout = $Matches[3] }
            if ($out.running -and (($state -ceq 'Unavailable') -or ($state -ceq 'Disabled')) -and ($out.afterStart.Count -lt 40)) { $null = $out.afterStart.Add($line) }
            if (($out.states.Count -lt 40) -and -not $out.states.Contains($line)) { $null = $out.states.Add($line) }
        }
        else { $out.other++ }
    }
    return $out
}

function Get-PerfyPawnioRunningProblem {
    <#
    .SYNOPSIS
    Problems of the run's PawnIO states (ConvertFrom-PerfyPawnioConsole): a verified start with
    SeChangeNotifyPrivilege only, no Unavailable or Disabled state after it, and Running as the last state
    (SG5-F10: one verified start no longer passes a run that failed afterwards).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Summary)
    $out = New-Object System.Collections.ArrayList
    if (-not $Summary.running) { return [string[]]@('no verified start (Running after a passed side-effect check)') }
    if ([string]$Summary.privileges -cne 'SeChangeNotifyPrivilege') { $null = $out.Add('the helper holds privileges ' + [string]$Summary.privileges + ', not SeChangeNotifyPrivilege only') }
    foreach ($line in @($Summary.afterStart)) { $null = $out.Add('after the verified start: ' + $line) }
    if ([string]$Summary.lastState -cne 'Running') { $null = $out.Add('the last PawnIO state is ' + [string]$Summary.lastState + ', not Running') }
    return [string[]]@($out)
}

function Get-PerfyPawnioDeviceCheck {
    <#
    .SYNOPSIS
    The pawnio-devices criterion on the run's summary (ConvertFrom-PerfyPawnioConsole): the devices line shows the
    NCT6687D (io=D592@<base>) and a dimm= field, and the CPU's CCDs either on that line (ccd=1 to 8) or, when it
    shows ccd=? (the PCI bus mutex held by another tool while the helper started, DEC-118), in the Running data: a
    CpuTemperature value for at least one CCD (inputs 1 to 8, CCD0 to CCD7), or, when it shows ccd=unchecked (a
    CPU whose CCD layout is not checked reads Tctl only, item 342), a Tctl value in the Running data. ccd=0 (a
    checked layout whose CCD registers gave no plausible reading) fails. Returns ok and a detail that says which
    way it passed. Pure.
    #>
    [CmdletBinding()]
    [OutputType([System.Collections.Specialized.OrderedDictionary])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Summary)
    $devices = [string]$Summary.devices
    if ($devices -eq '') { return [ordered]@{ ok = $false; detail = 'no devices line' } }
    if ($devices -cmatch '\Adevices io=D592@[0-9A-F]{4} ccd=[1-8] dimm=') { return [ordered]@{ ok = $true; detail = $devices + '; CCDs from the devices line' } }
    if ($devices -cmatch '\Adevices io=D592@[0-9A-F]{4} ccd=unchecked dimm=') {
        # Item 342: a CPU whose CCD layout is not checked reads Tctl only; it passes on a Tctl value in the Running
        # data, while ccd=0 (a checked layout whose CCD registers gave nothing) still fails.
        $tctl = @($Summary.values['CpuTemperature'].Keys | Where-Object { [int]$_ -eq 0 })
        if ($tctl.Count -eq 0) { return [ordered]@{ ok = $false; detail = $devices + '; CCD layout unchecked and no Tctl in the Running data' } }
        return [ordered]@{ ok = $true; detail = $devices + '; CCD layout unchecked, Tctl only' }
    }
    if ($devices -cnotmatch '\Adevices io=D592@[0-9A-F]{4} ccd=\? dimm=') { return [ordered]@{ ok = $false; detail = $devices } }
    $labels = $script:PawnioValueLabels['CpuTemperature']
    $ccds = @($Summary.values['CpuTemperature'].Keys | Where-Object { ([int]$_ -ge 1) -and ([int]$_ -le 8) } | Sort-Object | ForEach-Object { $labels[[int]$_] })
    if ($ccds.Count -eq 0) { return [ordered]@{ ok = $false; detail = $devices + '; ccd=? at start and no CCD temperature in the Running data' } }
    return [ordered]@{ ok = $true; detail = $devices + '; ccd=? at start (bus contended), CCDs from the Running data: ' + ($ccds -join ', ') }
}

function Get-PerfyPawnioValueRow {
    <#
    .SYNOPSIS
    One row per value seen in the console output: group, index, label, unit, last, min, max and the number of
    printed samples, in group and index order.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][System.Collections.IDictionary]$Summary)
    $rows = New-Object System.Collections.ArrayList
    foreach ($g in $script:PawnioGroups) {
        $labels = $script:PawnioValueLabels[$g]
        foreach ($i in @($Summary.values[$g].Keys | Sort-Object)) {
            $v = @($Summary.values[$g][$i])
            $label = if ($i -lt $labels.Count) { $labels[$i] } else { 'input ' + $i }
            $null = $rows.Add([ordered]@{ group = $g; index = $i; label = $label; unit = $script:PawnioValueUnits[$g]; last = $v[-1]; min = ($v | Measure-Object -Minimum).Minimum; max = ($v | Measure-Object -Maximum).Maximum; samples = $v.Count })
        }
    }
    return $rows.ToArray()
}

function ConvertTo-PerfyPawnioValueCsv {
    <#
    .SYNOPSIS
    The value rows as CSV in the invariant culture (comma separator, dot decimals), with an empty 'hwinfo'
    column for the value the user reads in HWiNFO or the BIOS monitor at the same time.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Row)
    $c = [System.Globalization.CultureInfo]::InvariantCulture
    $lines = @('group,index,label,unit,last,min,max,samples,hwinfo')
    foreach ($r in $Row) {
        $lines += [string]::Format($c, '{0},{1},"{2}",{3},{4},{5},{6},{7},', $r.group, $r.index, $r.label, $r.unit, $r.last, $r.min, $r.max, $r.samples)
    }
    return (($lines -join "`r`n") + "`r`n")
}

function Get-PerfyPawnioPlausibilityProblem {
    <#
    .SYNOPSIS
    Plausibility of every value of the run on a running desktop (the decoders already refuse values outside the
    physical ranges): Tctl and the CCDs 20 to 100 degC, DIMMs 15 to 90 degC, +12 V, +5 V and +3.3 V within
    10 % of nominal, Vcore 0.2 to 1.7 V, each judged on its minimum and maximum over the window, not only its
    last value. The rows the comparison needs must be there: Tctl (CpuTemperature 0), at least one DIMM (SG5-F12)
    and the Super I/O rails +12 V, +5 V, Vcore and +3.3 V (found by name in the SuperIoVoltage labels, BC-276) that
    the helper's board layout reads (-Layout, the name ConvertFrom-PerfyPawnioConsole read from its first status;
    PawnioLayoutVoltages): all four on the MSI 800-series layout, +12 V and +5 V on the generic and common layouts,
    which do not read the others (item 309, ING-04; the check required Vcore and +3.3 V of every board, 335).
    No stated layout (-Layout '') requires the rails of the 800-series layout, so that a status line that was not
    printed never turns a run into a pass; a Super I/O voltage row the layout does not read is a problem, and so is
    an unknown layout name. The other values are listed for the user's comparison only.
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Row,
        [string]$Layout = ''
    )
    $out = New-Object System.Collections.ArrayList
    $c = [System.Globalization.CultureInfo]::InvariantCulture
    $layouts = $script:PawnioLayoutVoltages
    $judged = $script:PawnioJudgedVoltages
    if ($Layout -ceq '') { $Layout = 'MSI 800-series' }
    elseif (@($layouts.Keys) -cnotcontains $Layout) {
        $null = $out.Add('unknown Super I/O layout ' + $Layout)
        $Layout = 'MSI 800-series'
    }
    $read = @($layouts[$Layout])
    foreach ($r in @($Row | Where-Object { ($_.group -ceq 'SuperIoVoltage') -and ($read -cnotcontains $_.label) })) {
        $null = $out.Add([string]::Format($c, '{0} {1} has a value but the {2} layout does not read it', $r.group, $r.label, $Layout))
    }
    $needs = New-Object System.Collections.ArrayList
    foreach ($rail in $judged) { if ($read -ccontains $rail) { $null = $needs.Add(@('SuperIoVoltage', $rail)) } }
    $null = $needs.Add(@('CpuTemperature', 'Tctl'))
    foreach ($need in $needs) {
        $index = [array]::IndexOf([string[]]@($script:PawnioValueLabels[$need[0]]), [string]$need[1])
        if (@($Row | Where-Object { ($_.group -ceq $need[0]) -and ([int]$_.index -eq $index) }).Count -eq 0) {
            $null = $out.Add([string]::Format($c, '{0} {1} (input {2}) has no value', $need[0], $need[1], $index))
        }
    }
    if (@($Row | Where-Object { $_.group -ceq 'DimmTemperature' }).Count -eq 0) { $null = $out.Add('no DIMM temperature has a value') }
    $rails = @{ '+12 V' = 12.0; '+5 V' = 5.0; '+3.3 V' = 3.3 }
    foreach ($r in $Row) {
        $range = $null
        if ($r.group -ceq 'CpuTemperature') { $range = @(20.0, 100.0) }
        elseif ($r.group -ceq 'DimmTemperature') { $range = @(15.0, 90.0) }
        elseif (($r.group -ceq 'SuperIoVoltage') -and $rails.ContainsKey($r.label)) { $range = @(($rails[$r.label] * 0.9), ($rails[$r.label] * 1.1)) }
        elseif (($r.group -ceq 'SuperIoVoltage') -and ($r.label -ceq 'Vcore')) { $range = @(0.2, 1.7) }
        if ($null -eq $range) { continue }
        # Every value of the window: its minimum and maximum (the last lies between them).
        foreach ($v in @([double]$r.min, [double]$r.max) | Select-Object -Unique) {
            if (($v -lt $range[0]) -or ($v -gt $range[1])) {
                $null = $out.Add([string]::Format($c, '{0} {1} is {2} {3}, outside {4:0.###} to {5:0.###}', $r.group, $r.label, $v, $r.unit, $range[0], $range[1]))
            }
        }
    }
    return [string[]]@($out)
}

function Get-PerfyPawnioMutexProblem {
    <#
    .SYNOPSIS
    Problems of the bus mutexes seen while the batch ran: each must exist; one that did not exist before was
    created by the broker and must carry its descriptor (SYSTEM and Administrators only).
    #>
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][System.Collections.IDictionary]$Before,
        [AllowNull()][System.Collections.IDictionary]$During,
        [string[]]$Name = $script:PawnioBusMutexes
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    if (((@($Name) -join '|') -cne (@($script:PawnioBusMutexes) -join '|')) -and (Test-PerfyElevated)) { throw 'Name is for non-elevated tests only' }
    if ($null -eq $During) { return [string[]]@('the mutexes were not read while the batch ran') }
    $out = New-Object System.Collections.ArrayList
    $want = ConvertTo-PerfyCanonicalDacl -Sddl $script:PawnioBusMutexDacl
    foreach ($n in $Name) {
        $d = $During[$n]
        if (($null -eq $d) -or -not [bool]$d.exists) { $null = $out.Add($n + ' did not exist while the batch ran'); continue }
        $b = $Before[$n]
        if ((($null -eq $b) -or -not [bool]$b.exists) -and ([string]$d.dacl -cne $want)) { $null = $out.Add($n + ' was created with ' + [string]$d.dacl + ', not ' + $want) }
    }
    return [string[]]@($out)
}

function Get-PerfyPawnioContendedDetail {
    <#
    .SYNOPSIS
    The detail of the pawnio-contended step: '<n> of <total> board lines contended', and, when a line was
    contended, that another hardware monitoring tool may have held the same bus. The bus mutexes are observed by
    name only (Get-PerfyMutexState: existence and DACL), so the holder is not known; many hardware monitoring tools
    and board vendor utilities take the same Global\Access_* mutexes and poll the same chip. The criterion (at most 10 %) is unchanged. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][int]$Contended, [Parameter(Mandatory)][int]$Total)
    $detail = [string]$Contended + ' of ' + [string]$Total + ' board lines contended'
    if ($Contended -gt 0) { $detail += '; another hardware monitoring tool may have held the same bus: close every other hardware monitoring tool, including board vendor utilities and their background services, then run the batch again' }
    return $detail
}

function Invoke-PerfyPawnioBatchStep {
    <#
    .SYNOPSIS
    The staged PawnIO batch (security-architecture.md 6.2): read-only checks (the payload against the pins, the
    PawnIO driver RUNNING with the pinned image, PawnIOLib.dll with the pinned SHA-256), the services, drivers
    and bus mutexes before, the module folder next to the staged broker, the one-shot SYSTEM task running the
    console host for -DurationSeconds with its output in results\, the helper's account and mitigations and the
    bus mutexes while it runs, the same snapshots after, and the pass criteria. Writes the value table for the
    comparison with HWiNFO (results\pawnio-values-<UTC>.csv). -WhatIf runs and changes nothing.
    -TestSeam (non-elevated tests only, so a test never depends on PawnIO being installed, BC-97, and never
    names a production bus mutex): modules (name to SHA-256, instead of the pins), pawnioFolder and libSha256
    (the PawnIOLib.dll check), mutexes (names instead of the Global\Access_* ones), skipDriverCheck.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Staging,
        [Parameter(Mandatory)][string]$ResultFolder,
        [ValidateRange(10, 600)][int]$DurationSeconds = $script:PawnioBatchSeconds,
        [System.Collections.IDictionary]$TestSeam = $null
    )
    # This step starts a SYSTEM task: an exception in it stops the batch, then propagates.
    trap { Add-PerfyBatchStop -Result $Result -Reason ('pawnio-batch failed: ' + $_.Exception.Message); break }
    if (($null -ne $TestSeam) -and (Test-PerfyElevated)) { throw 'TestSeam is for non-elevated tests only' }
    $seam = if ($null -ne $TestSeam) { $TestSeam } else { @{} }
    $modules = if ($seam.Contains('modules')) { $seam['modules'] } else { $script:PerfyPawnioModules }
    $pawnioFolder = if ($seam.Contains('pawnioFolder')) { [string]$seam['pawnioFolder'] } else { $script:PerfyPawnioDir }
    $libPin = if ($seam.Contains('libSha256')) { [string]$seam['libSha256'] } else { $script:PawnioLibSha256 }
    $mutexNames = if ($seam.Contains('mutexes')) { [string[]]$seam['mutexes'] } else { $script:PawnioBusMutexes }
    $payload = Join-Path $Staging 'bundle\payload'
    $problems = @(Get-PerfyPawnioPayloadProblem -Payload $payload -Expected $modules)
    if ($problems.Count -gt 0) { throw ('the payload is not the pinned one: ' + ($problems -join '; ')) }
    $exe = Join-Path $payload 'perfy-broker.exe'
    if (-not $seam.Contains('skipDriverCheck')) {
        $Result.pawnioDriver = Get-PerfyDriverState -Name $script:PawnioDriverService
        $Result.pawnioDriverSha256 = Get-PerfyDriverImageHash -Name $script:PawnioDriverService
        $driver = @(Get-PerfyPawnioDriverProblem -Driver $Result.pawnioDriver -ImageSha256 $Result.pawnioDriverSha256)
        Add-PerfyStep -Result $Result -Name 'pawnio-driver' -Ok ($driver.Count -eq 0) -Detail ($driver -join '; ')
        if ($driver.Count -gt 0) { throw ('the PawnIO driver is not usable: ' + ($driver -join '; ')) }
    }
    $libProblem = Get-PerfyPawnioLibProblem -Folder $pawnioFolder -Sha256 $libPin
    Add-PerfyStep -Result $Result -Name 'pawnio-lib' -Ok ($libProblem -eq '') -Detail $libProblem
    if ($libProblem -ne '') { throw $libProblem }
    $before = Get-PerfyServiceDigest
    $Result.mutexesBefore = Get-PerfyMutexState -Name $mutexNames
    $Result.modules = Install-PerfyPawnioModuleFolder -Payload $payload -Expected $modules -WhatIf:$WhatIfPreference
    $pipe = Get-PerfyDevPipeName
    $arguments = Get-PerfyPawnioBatchArgument -Pipe $pipe -DurationSeconds $DurationSeconds
    $stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture)
    $output = Join-Path $ResultFolder ('pawnio-console-' + $stamp + '.txt')
    $Result.command = (ConvertTo-PerfyCommandLine -Path $exe -Arguments $arguments -Expanding) + ' (output: ' + $output + ')'
    $observe = { Get-PerfyPawnioHelperObservation -Exe $exe -MutexName $mutexNames }.GetNewClosure()
    # The helper reaches Running within seconds; 45 s leaves it time to start, verify and sample.
    $task = Invoke-PerfyStagedTask -Staging $Staging -Exe $exe -Arguments $arguments -TimeoutSeconds ($DurationSeconds + 120) -OutputFile $output -While $observe -WhileAfterSeconds ([Math]::Min(45, [int]($DurationSeconds / 2))) -WhatIf:$WhatIfPreference
    $Result.task = $task
    if ($null -eq $task.deleted) {
        Add-PerfyStep -Result $Result -Name 'pawnio-batch' -Ok $true -Detail ('WhatIf: ' + $Result.command)
        return
    }
    $stop = Get-PerfyTaskStopReason -Record $task
    if ($stop) { Add-PerfyBatchStop -Result $Result -Reason ('the pawnio-batch task ' + $stop) }
    Add-PerfyStep -Result $Result -Name 'pawnio-task' -Ok (Test-PerfyStagedTaskRecord -Record $task) -Detail ('exit code ' + $task.exitCode + '; ' + $task.state + '; deleted ' + $task.deleted)
    $after = Get-PerfyServiceDigest
    $Result.mutexesAfter = Get-PerfyMutexState -Name $mutexNames
    $changes = Compare-PerfyServiceDigest -Before $before -After $after
    $Result.serviceChanges = $changes
    $own = @($changes.services | Where-Object { $_ -cmatch '\A(Perfy[A-Za-z]*|PawnIO):' })
    Add-PerfyStep -Result $Result -Name 'drivers-unchanged' -Ok (@($changes.drivers).Count -eq 0) -Detail (@($changes.drivers) -join '; ')
    Add-PerfyStep -Result $Result -Name 'perfy-services-unchanged' -Ok ($own.Count -eq 0) -Detail ((@($changes.services) -join '; ') + ' (other services are recorded, not judged)')
    $seen = $task.while
    $observed = ($seen -is [System.Collections.IDictionary]) -and ([int]$seen['helperId'] -gt 0)
    Add-PerfyStep -Result $Result -Name 'helper-observed' -Ok $observed -Detail $(if ($seen -is [System.Collections.IDictionary]) { [string]$seen['note'] } else { [string]$seen })
    if ($observed) {
        Add-PerfyStep -Result $Result -Name 'helper-account' -Ok ([string]$seen['helperOwner'] -ceq 'S-1-5-18') -Detail ([string]$seen['helperOwner'])
        $m = @(Get-PerfyMitigationProblem -Mitigation $seen['helperMitigations'] -Role PawnioHelper)
        Add-PerfyStep -Result $Result -Name 'helper-mitigations' -Ok ($m.Count -eq 0) -Detail ($m -join '; ')
    }
    $during = if ($seen -is [System.Collections.IDictionary]) { $seen['mutexes'] } else { $null }
    $mutex = @(Get-PerfyPawnioMutexProblem -Before $Result.mutexesBefore -During $during -Name $mutexNames)
    Add-PerfyStep -Result $Result -Name 'bus-mutexes' -Ok ($mutex.Count -eq 0) -Detail ($mutex -join '; ')
    $text = if (Test-Path -LiteralPath $output -PathType Leaf) { Read-PerfySharedText -Path $output } else { '' }
    $summary = ConvertFrom-PerfyPawnioConsole -Text $text
    $Result.console = [ordered]@{ running = $summary.running; modules = $summary.modules; privileges = $summary.privileges; devices = $summary.devices; layout = $summary.layout; lastState = $summary.lastState; afterStart = @($summary.afterStart); states = @($summary.states); lines = $summary.lines; contended = $summary.contended }
    $running = @(Get-PerfyPawnioRunningProblem -Summary $summary)
    Add-PerfyStep -Result $Result -Name 'pawnio-running' -Ok ($running.Count -eq 0) -Detail ((@('modules ' + $summary.modules + '; privileges ' + $summary.privileges + '; last state ' + $summary.lastState) + $running) -join '; ')
    $devices = Get-PerfyPawnioDeviceCheck -Summary $summary
    Add-PerfyStep -Result $Result -Name 'pawnio-devices' -Ok $devices.ok -Detail $devices.detail
    $missing = @($script:PawnioGroups | Where-Object { $summary.values[$_].Count -eq 0 })
    Add-PerfyStep -Result $Result -Name 'pawnio-values' -Ok ($missing.Count -eq 0) -Detail ('groups without a value: ' + ($missing -join ', '))
    $total = 0
    $contended = 0
    foreach ($g in $script:PawnioGroups) { $total += $summary.lines[$g]; $contended += $summary.contended[$g] }
    Add-PerfyStep -Result $Result -Name 'pawnio-contended' -Ok (($total -gt 0) -and ($contended * 10 -le $total)) -Detail (Get-PerfyPawnioContendedDetail -Contended $contended -Total $total)
    $rows = @(Get-PerfyPawnioValueRow -Summary $summary)
    $Result.values = $rows
    $plausible = @(Get-PerfyPawnioPlausibilityProblem -Row $rows -Layout $summary.layout)
    $layoutNote = if ($summary.layout -cne '') { 'Super I/O layout ' + $summary.layout } else { 'no Super I/O layout stated: the 800-series rows are required' }
    Add-PerfyStep -Result $Result -Name 'pawnio-plausible' -Ok ($plausible.Count -eq 0) -Detail ((@($layoutNote) + $plausible) -join '; ')
    $csv = Join-Path $ResultFolder ('pawnio-values-' + $stamp + '.csv')
    [System.IO.File]::WriteAllText($csv, (ConvertTo-PerfyPawnioValueCsv -Row $rows), (New-Object System.Text.UTF8Encoding($false)))
    $Result.valueTable = $csv
}

Export-ModuleMember -Function Get-PerfyDevPipeName, Get-PerfyPawnioBatchArgument, Get-PerfyPawnioLibProblem, Get-PerfyPawnioStageCommand, Get-PerfyPawnioPayloadProblem, Install-PerfyPawnioModuleFolder,
    Resolve-PerfyDriverImagePath, Get-PerfyDriverImageHash, Get-PerfyPawnioDriverProblem, Get-PerfyMutexState, Get-PerfyServiceDigest,
    Compare-PerfyServiceDigest, Get-PerfyPawnioHelperObservation, ConvertFrom-PerfyPawnioConsole, Get-PerfyPawnioRunningProblem, Get-PerfyPawnioDeviceCheck, Get-PerfyPawnioContendedDetail, Get-PerfyPawnioValueRow,
    ConvertTo-PerfyPawnioValueCsv, Get-PerfyPawnioPlausibilityProblem, Get-PerfyPawnioMutexProblem, Invoke-PerfyPawnioBatchStep
#endregion M9 staged PawnIO batch

#region SG6-09 DNS Client log (SG6D-F08; DEC-148 item 3)
# The DNS Client operational log records the DNS queries of every process with its process ID; Windows ships it
# disabled. The staged step dns-log-enable records the state it finds in an admin-only marker, then switches the log
# on for the 24 h no-network watch; dns-log-disable restores the recorded state (N3-F07R-03): a log that was disabled
# is disabled again and cleared, since every interactive user may read the names of every process it holds
# (N3-F07R-08); a log that was enabled is left enabled with its events. Without a marker that passes its checks,
# dns-log-disable leaves the log as it is and fails. scripts/dev/network-watch.ps1 reads the log non-elevated and
# keeps only the number of queries per Perfy process, never a name queried.
$script:DnsClientLog = 'Microsoft-Windows-DNS-Client/Operational'
# The admin-only folder for state that a later staged step restores: <ProgramData>\PerfyAdmin-state. It is not a
# staging name, so Remove-PerfyOldStaging keeps it. Any user may create folders in ProgramData, so an existing folder
# is used only when it is not a reparse point, is owned by Administrators and carries exactly the protected DACL
# below; no other user can then add, replace or link a file in it, or rename it.
$script:AdminStateName = 'PerfyAdmin-state'
$script:DnsLogStateFile = 'dns-log.json'
$script:DnsLogStateKind = 'perfy-dns-log-state'

function Get-PerfyAdminStateDacl {
    # The protected DACL of the state folder: full control for SYSTEM and Administrators (-Admin: the test seam's
    # account in place of Administrators), inherited by the files in it.
    [OutputType([string])]
    param([string]$Admin = $script:AdministratorsSid)
    $a = if ($Admin -ceq $script:AdministratorsSid) { 'BA' } else { $Admin }
    return 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $a + ')'
}

function Get-PerfyAdminStateFolder {
    <#
    .SYNOPSIS
    Returns the admin-only state folder <ProgramData>\PerfyAdmin-state, or '' when it does not exist. With -Create a
    missing folder is created atomically with owner Administrators and the protected DACL (New-PerfyProtectedFolder).
    .DESCRIPTION
    An existing folder that is a reparse point or a file, is owned by another SID or carries another DACL is refused
    (an error) and left untouched: a standard user may have created it. -Root and -Admin are test seams (the test's
    own SID as owner and in place of Administrators).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [switch]$Create,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    # R6-F06 (BC-171): test seams only; an elevated step judges and acts on the production values.
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $path = Join-Path $Root $script:AdminStateName
    $dacl = Get-PerfyAdminStateDacl -Admin $Admin
    if (-not (Test-Path -LiteralPath $path)) {
        if (-not $Create) { return '' }
        $owner = if ($Admin -ceq $script:AdministratorsSid) { 'BA' } else { $Admin }
        return (New-PerfyProtectedFolder -Path $path -Sddl ('O:' + $owner + $dacl) -WhatIf:$WhatIfPreference)
    }
    $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
    if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { throw ('the state folder is a reparse point, left untouched: ' + $path) }
    if (-not $item.PSIsContainer) { throw ('the state folder is a file, left untouched: ' + $path) }
    $acl = Get-Acl -LiteralPath $path -ErrorAction Stop
    $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if ($owner -cne $Admin) { throw ('the state folder is owned by ' + $owner + ', not ' + $Admin + ', left untouched: ' + $path) }
    if ($acl.GetSecurityDescriptorSddlForm('Access') -cne $dacl) { throw ('the state folder DACL differs from the expected one, left untouched: ' + $path) }
    return $path
}

function Get-PerfySeamSplat {
    # The test seams among the bound parameters of a caller, to pass on only when they were passed (an elevated
    # callee refuses a seam that is bound, even to its default value).
    [OutputType([hashtable])]
    param([System.Collections.IDictionary]$Bound, [string[]]$Name)
    $out = @{}
    $keys = @($Bound.Keys)
    foreach ($n in $Name) { if ($keys -ccontains $n) { $out[$n] = $Bound[$n] } }
    return $out
}

# The markers of the state folder, shared by every staged step that restores a state it recorded (N3-F07R-03): one
# file per recorded state, named by -Name (letters, digits, dots and dashes, ending in .json), a JSON object whose kind
# and version 1 identify it. -Label names the marker in errors ('DNS log state').

function Save-PerfyAdminStateMarker {
    <#
    .SYNOPSIS
    Writes a state record that a later staged step restores into <state folder>\<Name> (the folder is created when
    missing, Get-PerfyAdminStateFolder -Create; the file is created new, never reused: an existing marker or any file
    at its name is an error) and reads it back; returns its path. -State is the record, its kind and version first;
    -Action is the text of the ShouldProcess request. -Root and -Admin are test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9][A-Za-z0-9.-]{0,120}\.json\z')][string]$Name,
        [Parameter(Mandatory)][System.Collections.IDictionary]$State,
        [Parameter(Mandatory)][string]$Label,
        [Parameter(Mandatory)][string]$Action,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $folder = Get-PerfyAdminStateFolder -Create @seam -WhatIf:$WhatIfPreference
    $path = Join-Path $folder $Name
    if (-not $PSCmdlet.ShouldProcess($path, $Action)) { return $path }
    $json = ConvertTo-Json -InputObject $State -Depth 2
    $bytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($json)
    # CreateNew: a marker of an earlier step (or a file at its name) is never replaced.
    $stream = New-Object System.IO.FileStream($path, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
    try {
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush($true)
    }
    finally { $stream.Dispose() }
    if ([System.IO.File]::ReadAllText($path) -cne $json) { throw ('the ' + $Label + ' read back differs from the one written') }
    return $path
}

function Read-PerfyAdminStateMarker {
    <#
    .SYNOPSIS
    Reads a marker written by Save-PerfyAdminStateMarker: $null when the state folder or the marker does not exist,
    {path, label, data} when it is a regular file of at most 64 KiB holding a JSON object of the given kind and
    version 1, an error naming -Label otherwise (a state folder that fails its checks, a marker that is a folder or a
    reparse point, larger than 64 KiB, not valid JSON, not an object, of another kind or version). The caller checks
    the other fields (Get-PerfyAdminStateField). -Root and -Admin are test seams.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][ValidatePattern('\A[A-Za-z0-9][A-Za-z0-9.-]{0,120}\.json\z')][string]$Name,
        [Parameter(Mandatory)][string]$Kind,
        [Parameter(Mandatory)][string]$Label,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $folder = Get-PerfyAdminStateFolder @seam
    if ($folder -eq '') { return $null }
    $path = Join-Path $folder $Name
    if (-not (Test-Path -LiteralPath $path)) { return $null }
    $file = Get-Item -LiteralPath $path -Force -ErrorAction Stop
    if ($file.PSIsContainer -or ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { throw ('the ' + $Label + ' is not a regular file: ' + $path) }
    if ($file.Length -gt 64KB) { throw ('the ' + $Label + ' is larger than 64 KiB: ' + $path) }
    try { $data = ConvertFrom-Json -InputObject ([System.IO.File]::ReadAllText($path)) }
    catch { throw ('the ' + $Label + ' is not valid JSON: ' + $path) }
    if ($data -isnot [System.Management.Automation.PSCustomObject]) { throw ('the ' + $Label + ' is not an object: ' + $path) }
    $marker = [pscustomobject]@{ path = $path; label = $Label; data = $data }
    if ((Get-PerfyAdminStateField -Marker $marker -Name 'kind') -cne $Kind) { throw ('the file is not a ' + $Label + ': ' + $path) }
    if ((Get-PerfyAdminStateField -Marker $marker -Name 'version') -ne 1) { throw ('unsupported ' + $Label + ' version: ' + $path) }
    return $marker
}

function Get-PerfyAdminStateField {
    <#
    .SYNOPSIS
    A field of a marker read by Read-PerfyAdminStateMarker; a missing field is an error that names the marker.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Marker, [Parameter(Mandatory)][string]$Name)
    $p = $Marker.data.PSObject.Properties[$Name]
    if ($null -eq $p) { throw ('the ' + $Marker.label + ' has no ' + $Name + ': ' + $Marker.path) }
    return $p.Value
}

function Save-PerfyDnsLogState {
    <#
    .SYNOPSIS
    Records the DNS Client log's state found by dns-log-enable in <state folder>\dns-log.json (created new, never
    reused: an existing marker is an error) and reads it back (Save-PerfyAdminStateMarker); returns its path. -Root
    and -Admin are test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][bool]$EnabledBefore,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $state = [ordered]@{ kind = $script:DnsLogStateKind; version = 1; log = $script:DnsClientLog; enabledBefore = $EnabledBefore; createdUtc = [DateTime]::UtcNow.ToString('o') }
    $action = 'record the DNS Client log state (enabled: ' + $EnabledBefore + ')'
    return (Save-PerfyAdminStateMarker -Name $script:DnsLogStateFile -State $state -Label 'DNS log state' -Action $action @seam -WhatIf:$WhatIfPreference)
}

function Read-PerfyDnsLogState {
    <#
    .SYNOPSIS
    Reads the marker written by Save-PerfyDnsLogState: $null when the state folder or the marker does not exist,
    {path, enabledBefore, createdUtc} when it passes its checks, an error otherwise (a state folder that fails its
    checks, a marker that is a folder or a reparse point, larger than 64 KiB, not valid JSON, of another kind,
    version or log, or without a boolean state; Read-PerfyAdminStateMarker). -Root and -Admin are test seams.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $marker = Read-PerfyAdminStateMarker -Name $script:DnsLogStateFile -Kind $script:DnsLogStateKind -Label 'DNS log state' @seam
    if ($null -eq $marker) { return $null }
    if ((Get-PerfyAdminStateField -Marker $marker -Name 'log') -cne $script:DnsClientLog) { throw ('the DNS log state names another log: ' + $marker.path) }
    $enabled = Get-PerfyAdminStateField -Marker $marker -Name 'enabledBefore'
    if ($enabled -isnot [bool]) { throw ('the DNS log state holds no boolean state: ' + $marker.path) }
    $created = Get-PerfyAdminStateField -Marker $marker -Name 'createdUtc'
    return [pscustomobject]@{ path = $marker.path; enabledBefore = $enabled; createdUtc = [string]$created }
}

function Remove-PerfyDnsLogState {
    <#
    .SYNOPSIS
    Deletes the marker read by Read-PerfyDnsLogState (the state folder stays), after the restore read back as asked.
    -Root and -Admin are test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $state = Read-PerfyDnsLogState @seam
    if ($null -eq $state) { return }
    if ($PSCmdlet.ShouldProcess($state.path, 'remove the recorded DNS log state')) { [System.IO.File]::Delete($state.path) }
}

function Get-PerfyDnsLogRestorePlan {
    <#
    .SYNOPSIS
    What dns-log-disable does with a recorded state ($null: none, or none that passed its checks): 'disable' (the log
    was disabled before the watch: disable it and clear its events), 'keep' (it was enabled before: leave it enabled
    with its events) or 'unknown' (leave the log as it is and fail).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowNull()]$State)
    if ($null -eq $State) { return 'unknown' }
    if ($State.enabledBefore) { return 'keep' }
    return 'disable'
}

function Get-PerfyDnsLogEnabled {
    <#
    .SYNOPSIS
    Whether the DNS Client operational log is enabled, read from the event log configuration (no localized text is
    parsed). -Log is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param([string]$Log = $script:DnsClientLog)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Log'
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.Diagnostics')
    return [bool](Get-WinEvent -ListLog $Log -ErrorAction Stop).IsEnabled
}

function Get-PerfyDnsLogRecordCount {
    <#
    .SYNOPSIS
    The number of events in the DNS Client operational log (0 for a log without a file yet), from the event log
    service (no localized text is parsed). -Log is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([int64])]
    param([string]$Log = $script:DnsClientLog)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Log'
    $info = [System.Diagnostics.Eventing.Reader.EventLogSession]::GlobalSession.GetLogInformation($Log, [System.Diagnostics.Eventing.Reader.PathType]::LogName)
    if ($null -eq $info.RecordCount) { return [int64]0 }
    return [int64]$info.RecordCount
}

function Invoke-PerfyWevtutil {
    # Runs System32 wevtutil.exe with the given arguments (System32 PATH, TEMP in the staging tmp\) and returns its
    # exit code.
    [OutputType([int])]
    param([string[]]$Arguments, [string]$Tmp)
    $wevtutil = Join-Path ([System.Environment]::SystemDirectory) 'wevtutil.exe'
    $r = Invoke-PerfyProcess -Exe $wevtutil -Arguments $Arguments -WorkingDirectory $Tmp -Environment (Get-PerfyMsiexecEnvironment -Tmp $Tmp) -TimeoutSeconds 60
    return [int]$r.exitCode
}

function Invoke-PerfyDnsLogStep {
    <#
    .SYNOPSIS
    SG6D-F08: with -Enable, records the state of the DNS Client operational log (Save-PerfyDnsLogState) and enables
    the log with System32 wevtutil.exe; without it, restores the recorded state (Get-PerfyDnsLogRestorePlan) and
    removes the marker once the log reads back as recorded. Adds $Result.dnsLog and the steps 'dns-log' (and
    'dns-log-state', 'dns-log-cleared').
    .DESCRIPTION
    Enable: a marker of an earlier enable that was not restored is refused (nothing changed: run dns-log-disable
    first); a log already enabled is only recorded. Restore: 'disable' disables the log, then clears it (wevtutil cl)
    and reads back that it is disabled and empty; 'keep' leaves the log enabled with its events; without a marker
    that passes its checks the log is left as it is and the step fails. The marker is kept when the restore did not
    read back as asked, so a rerun finishes it. -WhatIf records the plan and the commands only. -Root and -Admin are
    test seams (the state folder).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [switch]$Enable,
        [Parameter(Mandatory)][string]$Tmp,
        [ValidateNotNullOrEmpty()][string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [ValidateNotNullOrEmpty()][string]$Admin = $script:AdministratorsSid
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $seam = Get-PerfySeamSplat -Bound $PSBoundParameters -Name 'Root', 'Admin'
    $log = $script:DnsClientLog
    $wevtutil = Join-Path ([System.Environment]::SystemDirectory) 'wevtutil.exe'
    $before = Get-PerfyDnsLogEnabled
    $record = [ordered]@{ log = $log; request = $(if ($Enable) { 'enable' } else { 'restore' }); enabledBefore = $before; recorded = $null; plan = ''; commands = @() }
    $Result.dnsLog = $record
    if ($Enable) {
        # A bad state folder or marker throws here, before anything changes.
        $earlier = Read-PerfyDnsLogState @seam
        if ($null -ne $earlier) {
            $record.recorded = $earlier.enabledBefore
            $record.plan = 'refused'
            Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $false -Detail ('a state recorded by an earlier dns-log-enable (' + $earlier.createdUtc + ', enabled before: ' + $earlier.enabledBefore + ') was not restored: run dns-log-disable first; nothing was changed')
            return
        }
        $arguments = @('sl', $log, '/e:true', '/q:true')
        $record.plan = $(if ($before) { 'record only (the log is already enabled)' } else { 'record, then enable' })
        if (-not $before) { $record.commands = @(ConvertTo-PerfyCommandLine -Path $wevtutil -Arguments $arguments) }
        if (-not $PSCmdlet.ShouldProcess($log, $record.plan)) {
            Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $true -Detail ('WhatIf: ' + $record.plan + '; ' + $(if ($before) { 'no command' } else { $record.commands[0] }))
            return
        }
        $marker = Save-PerfyDnsLogState -EnabledBefore $before @seam
        $record.marker = $marker
        Add-PerfyStep -Result $Result -Name 'dns-log-state' -Ok $true -Detail ('recorded: enabled before the watch ' + $before + ' (' + $marker + ')')
        if ($before) {
            Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $true -Detail 'the log was already enabled: nothing changed; dns-log-disable leaves it enabled'
            return
        }
        $code = Invoke-PerfyWevtutil -Arguments $arguments -Tmp $Tmp
        $after = Get-PerfyDnsLogEnabled
        $record.exitCode = $code
        $record.enabledAfter = $after
        Add-PerfyStep -Result $Result -Name 'dns-log' -Ok (($code -eq 0) -and $after) -Detail ('exit ' + $code + ', enabled ' + $before + ' -> ' + $after)
        return
    }
    $problem = ''
    try { $state = Read-PerfyDnsLogState @seam }
    catch {
        $state = $null
        $problem = $_.Exception.Message
    }
    $plan = Get-PerfyDnsLogRestorePlan -State $state
    $record.plan = $plan
    if ($plan -ceq 'unknown') {
        $why = if ($problem) { $problem } else { 'no state recorded by dns-log-enable' }
        Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $false -Detail ($why + ': the log is left as it is (enabled: ' + $before + ')')
        return
    }
    $record.recorded = $state.enabledBefore
    if ($plan -ceq 'keep') {
        if (-not $PSCmdlet.ShouldProcess($state.path, 'leave the log enabled and remove the recorded state')) {
            Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $true -Detail 'WhatIf: the log was enabled before the watch: it is left enabled with its events'
            return
        }
        Remove-PerfyDnsLogState @seam
        Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $true -Detail ('the log was enabled before the watch: left as it is (enabled: ' + $before + '), its events kept')
        Add-PerfyStep -Result $Result -Name 'dns-log-state' -Ok $true -Detail ('removed ' + $state.path)
        return
    }
    $disable = @('sl', $log, '/e:false', '/q:true')
    $clear = @('cl', $log)
    $record.commands = @((ConvertTo-PerfyCommandLine -Path $wevtutil -Arguments $disable), (ConvertTo-PerfyCommandLine -Path $wevtutil -Arguments $clear))
    if (-not $PSCmdlet.ShouldProcess($log, 'disable and clear the log (disabled before the watch)')) {
        Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $true -Detail ('WhatIf: the log was disabled before the watch: ' + ($record.commands -join '; '))
        return
    }
    $code = Invoke-PerfyWevtutil -Arguments $disable -Tmp $Tmp
    $after = Get-PerfyDnsLogEnabled
    $record.exitCode = $code
    $record.enabledAfter = $after
    $disabled = ($code -eq 0) -and (-not $after)
    Add-PerfyStep -Result $Result -Name 'dns-log' -Ok $disabled -Detail ('exit ' + $code + ', enabled ' + $before + ' -> ' + $after)
    if (-not $disabled) { return }
    $code = Invoke-PerfyWevtutil -Arguments $clear -Tmp $Tmp
    $count = Get-PerfyDnsLogRecordCount
    $record.clearExitCode = $code
    $record.recordsAfter = $count
    $cleared = ($code -eq 0) -and ($count -eq 0)
    Add-PerfyStep -Result $Result -Name 'dns-log-cleared' -Ok $cleared -Detail ('exit ' + $code + ', ' + $count + ' event(s) left')
    if (-not $cleared) { return }
    Remove-PerfyDnsLogState @seam
    Add-PerfyStep -Result $Result -Name 'dns-log-state' -Ok $true -Detail ('removed ' + $state.path)
}

Export-ModuleMember -Function Get-PerfyAdminStateFolder, Save-PerfyAdminStateMarker, Read-PerfyAdminStateMarker, Get-PerfyAdminStateField, Save-PerfyDnsLogState, Read-PerfyDnsLogState,
    Remove-PerfyDnsLogState, Get-PerfyDnsLogRestorePlan, Get-PerfyDnsLogEnabled, Get-PerfyDnsLogRecordCount, Invoke-PerfyDnsLogStep
#endregion SG6-09 DNS Client log

#region SG6 standard-user cases (SG6D-F07; DEC-148 item 4: MSI-T2c, T6 to T9)
# A temporary standard account runs the cases a standard user can attempt against the installed product. The staged
# step std-account-create makes it (Users only, a random password shown once in the elevated window and never written
# to a file, a transcript or a result) and a case folder C:\ProgramData\PerfyStd-<UTC>-<hex> that holds the case script
# and the package (the account reads them, writes only results\). The user starts the case script with runas; the
# staged step std-account-remove deletes the account (SAM), ends its processes and removes its profile (through
# Win32_UserProfile, the operating system's own removal), and only once all three read back gone copies results\ into
# its own results folder and deletes the case folder (item by item after a check for reparse points).
$script:StandardAccountPattern = '\Aperfytest[0-9a-f]{8}\z'
$script:StandardFolderPattern = '\APerfyStd-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z'
$script:UsersSid = 'S-1-5-32-545'
$script:StandardCaseScript = 'msi-standard-user.ps1'
# DONT_EXPIRE_PASSWD (0x10000) and PASSWD_CANT_CHANGE (0x40): the account lives for one batch.
$script:StandardAccountFlags = 0x10040

function Get-PerfyRandomIndex {
    # A uniform random index below Count from the given cryptographic generator (rejection sampling).
    param([Parameter(Mandatory)][System.Security.Cryptography.RandomNumberGenerator]$Generator, [Parameter(Mandatory)][int]$Count)
    $limit = [long]4294967296 - ([long]4294967296 % $Count)
    $bytes = New-Object byte[] 4
    do {
        $Generator.GetBytes($bytes)
        $value = [long][System.BitConverter]::ToUInt32($bytes, 0)
    } while ($value -ge $limit)
    return [int]($value % $Count)
}

function Get-PerfyRandomPassword {
    <#
    .SYNOPSIS
    A random password for one temporary test account: letters, digits and symbols that need no quoting when typed,
    at least one of each class, from the system's cryptographic generator; unique per call. The caller shows it once
    and never stores it (AGENTS.md section 8).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([ValidateRange(16, 64)][int]$Length = 24)
    $sets = @('ABCDEFGHJKLMNPQRSTUVWXYZ', 'abcdefghijkmnopqrstuvwxyz', '23456789', '!#%+-=?@^_~')
    $all = -join $sets
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $chars = New-Object System.Collections.ArrayList
        foreach ($set in $sets) { $null = $chars.Add($set[(Get-PerfyRandomIndex -Generator $rng -Count $set.Length)]) }
        while ($chars.Count -lt $Length) { $null = $chars.Add($all[(Get-PerfyRandomIndex -Generator $rng -Count $all.Length)]) }
        for ($i = $chars.Count - 1; $i -gt 0; $i--) {
            $j = Get-PerfyRandomIndex -Generator $rng -Count ($i + 1)
            $swap = $chars[$i]
            $chars[$i] = $chars[$j]
            $chars[$j] = $swap
        }
        return (-join $chars)
    }
    finally { $rng.Dispose() }
}

function Get-PerfyStandardFolderSddl {
    <#
    .SYNOPSIS
    The protected descriptor of the case folder (-Results: of its results\ subfolder): owner Administrators, full
    control for SYSTEM and Administrators, read and execute (results\: modify) for the test account's SID. -Admin is
    the test seam (the current user in place of Administrators, so a non-elevated test owns the folder and holds the
    access the elevated Administrators token holds in production), as owner and as the full-control ACE.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$AccountSid, [switch]$Results, [string]$Admin = 'BA')
    if ($AccountSid -cnotmatch '\AS-1-5-21-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z') { throw 'the test account SID is not a local account SID' }
    $rights = if ($Results) { '0x1301bf' } else { '0x1200a9' }
    return ('O:' + $Admin + 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;' + $Admin + ')(A;OICI;' + $rights + ';;;' + $AccountSid + ')')
}

function Get-PerfyStandardTestAccount {
    <#
    .SYNOPSIS
    The local accounts named like the temporary test account (perfytest + 8 hex digits), as {name, sid}; the
    query is filtered to that prefix. -Accounts is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([object[]]$Accounts = $null)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Accounts'
    if ($null -eq $Accounts) {
        Import-Module ($PSHOME + '\Modules\CimCmdlets')
        $Accounts = @(Get-CimInstance -ClassName Win32_UserAccount -Filter "LocalAccount=True AND Name LIKE 'perfytest%'" -ErrorAction Stop | ForEach-Object { [pscustomobject]@{ name = [string]$_.Name; sid = [string]$_.SID } })
    }
    return @($Accounts | Where-Object { [string]$_.name -cmatch $script:StandardAccountPattern })
}

function Get-PerfyStandardRunasCommand {
    <#
    .SYNOPSIS
    The command the user types in a window of their own to run the cases as the test account (runas asks for the
    password shown once).
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Account, [Parameter(Mandatory)][string]$Folder, [Parameter(Mandatory)][string]$ProductCode, [Parameter(Mandatory)][string]$Package)
    foreach ($p in $Folder, $Package) { if ($p -match '[\s"]') { throw 'the case folder and package paths must hold no space or quote' } }
    if ($ProductCode -cnotmatch '\A\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}\z') { throw 'not a ProductCode' }
    $powershell = Join-Path ([System.Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    return ('runas /user:' + $Account + ' "' + $powershell + ' -NoProfile -ExecutionPolicy Bypass -File ' + (Join-Path $Folder $script:StandardCaseScript) + ' -ProductCode ' + $ProductCode + ' -Package ' + (Join-Path $Folder $Package) + '"')
}

function New-PerfyStandardTestAccount {
    <#
    .SYNOPSIS
    SG6D-F07, staged step std-account-create: the temporary standard account (perfytest + 8 hex digits, member of
    Users only, a random password that the account cannot change and an expiry one day ahead), its case folder with the
    case script and the package from the bundle's payload, and the runas command. Returns the password, which the
    caller shows once and forgets; $Result.standard holds the account, its SID, the folder, the ProductCode and the
    runas command, never the password. Throws (so the password is never shown) when the Users membership is not
    confirmed, an Administrators membership is found or the copied package's hash differs (N3-F07R-10); before the
    error goes on, what this call made is deleted again, the case folder and then the account (std-rollback,
    N4-PS-03, BC-145), so nothing is left that only std-account-remove could find, and the error names
    std-account-remove only when that rollback did not complete. Refuses when a test account or a genuine case folder
    this tool created exists already; a foreign PerfyStd-* folder is ignored (N3-F07R-14). -WhatIf records the plan
    and returns $null. -Root, -Stamp, -Hex, -Products, -Admin and -TestSeam (the account calls,
    Get-PerfyStandardCommand) are the test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Bundle,
        [string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [string]$Stamp = [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture),
        [string]$Hex = [guid]::NewGuid().ToString('N').Substring(0, 8),
        [AllowEmptyCollection()][string[]]$Products = @(Get-PerfyRelatedProduct),
        [string]$Admin = 'BA',
        [System.Collections.IDictionary]$TestSeam = $null
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Stamp', 'Hex', 'Products', 'Admin', 'TestSeam'
    $command = Get-PerfyStandardCommand -TestSeam $TestSeam
    if (@($Products).Count -ne 1) { throw ('expected exactly one installed Perfy product, found ' + @($Products).Count) }
    $name = 'perfytest' + $Hex
    $folderName = 'PerfyStd-' + $Stamp + '-' + $Hex
    if (($name -cnotmatch $script:StandardAccountPattern) -or ($folderName -cnotmatch $script:StandardFolderPattern)) { throw 'the account or folder name is not well formed' }
    if (@(& $command.accounts).Count -gt 0) { throw 'a temporary test account exists already; run std-account-remove first' }
    # Only a genuine case folder this tool created (owner Administrators, protected DACL) blocks a new batch; a folder
    # a standard user planted in ProgramData is ignored (N3-F07R-14).
    $priorFolders = @(Get-PerfyStandardFolderCandidate -Root $Root)
    $prior = @($priorFolders | Where-Object { $null -ne (Test-PerfyStandardFolder -Path $_.FullName -Admin $Admin) })
    if (@($prior).Count -gt 0) { throw ('a case folder exists already; run std-account-remove first: ' + (@($prior | ForEach-Object { $_.Name }) -join ', ')) }
    $ignored = @($priorFolders | Where-Object { $null -eq (Test-PerfyStandardFolder -Path $_.FullName -Admin $Admin) } | ForEach-Object { $_.Name })
    $case = Join-Path $Bundle ('payload\' + $script:StandardCaseScript)
    if (-not (Test-Path -LiteralPath $case -PathType Leaf)) { throw ('the bundle carries no payload ' + $script:StandardCaseScript) }
    $staged = Get-PerfyStagedPackage -Bundle $Bundle
    $packageName = Split-Path -Leaf $staged.package
    $folder = Join-Path $Root $folderName
    $Result.standard = [ordered]@{
        account       = $name
        folder        = $folder
        productCode   = [string]$Products[0]
        package       = $packageName
        packageSha256 = $staged.sha256
        foreignFolders = [string[]]@($ignored)
        runas         = (Get-PerfyStandardRunasCommand -Account $name -Folder $folder -ProductCode ([string]$Products[0]) -Package $packageName)
    }
    if (-not $PSCmdlet.ShouldProcess($name, 'create a temporary standard account and its case folder ' + $folder)) {
        Add-PerfyStep -Result $Result -Name 'std-account' -Ok $true -Detail ('WhatIf: ' + $name + ', ' + $folder)
        return $null
    }
    $password = Get-PerfyRandomPassword
    # N4-PS-03 (BC-145): what this call made, recorded as soon as it exists, so the failure path deletes it again.
    $made = @{ account = $false; folder = $false }
    try {
        $user = & $command.newUser $name
        # The password goes to the account object's method, never to a command or function parameter (N3-F07R-09).
        $null = $user.SetPassword($password)
        $null = $user.Put('Description', 'Perfy SG6 standard-user cases, temporary: std-account-remove deletes it')
        $null = $user.Put('UserFlags', $script:StandardAccountFlags)
        $null = $user.SetInfo()
        $made.account = $true
        # N3-F07R-11: the account expires one day ahead, so an un-removed account cannot linger.
        $expiry = (Get-Date).AddDays(1)
        $null = $user.Put('AccountExpirationDate', $expiry)
        $null = $user.SetInfo()
        $readExpiry = $null
        try { $readExpiry = [datetime]$user.AccountExpirationDate.Value } catch { $readExpiry = $null }
        $sid = [string](& $command.accountSid $name)
        $Result.standard.sid = $sid
        $Result.standard.expiry = $(if ($null -ne $readExpiry) { $readExpiry.ToUniversalTime().ToString('o', [System.Globalization.CultureInfo]::InvariantCulture) } else { 'unread' })
        $users = & $command.member $sid
        if (-not $users.listed) { $null = & $command.addUsers $name }
        # BC-2623: not $admin, which is the -Admin parameter (PowerShell names ignore case) that the SDDL below needs.
        $inAdministrators = & $command.adminMember $sid
        $users = & $command.member $sid
        $expiryOk = ($null -ne $readExpiry) -and ($readExpiry.ToUniversalTime() -le [DateTime]::UtcNow.AddDays(1).AddHours(1))
        Add-PerfyStep -Result $Result -Name 'std-account' -Ok ($users.listed -and -not $inAdministrators.member -and $expiryOk) -Detail ('Users ' + $users.listed + ', Administrators ' + $inAdministrators.member + ', expiry ' + $Result.standard.expiry)
        # N3-F07R-10: a bad membership or expiry stops here, before the case folder and before the password is shown.
        if (-not ($users.listed -and -not $inAdministrators.member -and $expiryOk)) { throw ('the account membership or expiry is wrong (Users ' + $users.listed + ', Administrators ' + $inAdministrators.member + ', expiry ' + $Result.standard.expiry + ')') }
        $null = New-PerfyProtectedFolder -Path $folder -Sddl (Get-PerfyStandardFolderSddl -AccountSid $sid -Admin $Admin)
        $made.folder = $true
        $null = New-PerfyProtectedFolder -Path (Join-Path $folder 'results') -Sddl (Get-PerfyStandardFolderSddl -AccountSid $sid -Results -Admin $Admin)
        Copy-Item -LiteralPath $case -Destination (Join-Path $folder $script:StandardCaseScript) -ErrorAction Stop
        Copy-Item -LiteralPath $staged.package -Destination (Join-Path $folder $packageName) -ErrorAction Stop
        $copied = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $folder $packageName) -ErrorAction Stop).Hash
        Add-PerfyStep -Result $Result -Name 'std-folder' -Ok ($copied -ceq $staged.sha256) -Detail $folder
        if ($copied -cne $staged.sha256) { throw ('the copied package hash differs from the audited one (' + $copied + ' != ' + $staged.sha256 + ')') }
    }
    catch {
        $why = $_.Exception.Message
        $password = $null
        # N4-PS-03 (BC-145): the case folder, then the account, are deleted again before the error goes on. The
        # password was never shown, so no logon as the account can have happened and nothing else writes the folder.
        $undo = New-Object System.Collections.ArrayList
        if ($made.folder) {
            try { $null = Remove-PerfyTreeItemByItem -Path $folder -WhatIf:$false; $null = $undo.Add('case folder deleted') }
            catch { $null = $undo.Add('case folder left: ' + $_.Exception.Message) }
        }
        $exists = $made.account
        if (-not $exists) { try { $exists = @(@(& $command.accounts) | Where-Object { [string]$_.name -ceq $name }).Count -gt 0 } catch { $exists = $true } }
        if ($exists) {
            try {
                $null = & $command.deleteAccount $name
                if (@(@(& $command.accounts) | Where-Object { [string]$_.name -ceq $name }).Count -gt 0) { throw 'the account is still listed after its deletion' }
                $null = $undo.Add('account deleted')
            }
            catch { $null = $undo.Add('account left: ' + $_.Exception.Message) }
        }
        $left = @($undo | Where-Object { $_.Contains(' left: ') })
        $detail = if ($undo.Count -eq 0) { 'nothing was made' } else { $undo -join '; ' }
        Add-PerfyStep -Result $Result -Name 'std-rollback' -Ok ($left.Count -eq 0) -Detail $detail
        if ($left.Count -eq 0) { throw ($why + '; nothing of it is left (' + $detail + ')') }
        throw ($why + '; the rollback did not complete (' + $detail + '): run std-account-remove')
    }
    return $password
}

function Get-PerfyStandardFolderCandidate {
    <#
    .SYNOPSIS
    The folders under Root named like a case folder (PerfyStd-*): none when Root does not exist; a listing that
    fails stops the caller (W2PR-F01, BC-2711), so a root it cannot read is never taken for a root without case
    folders. Only a root that does not exist reads as empty: Test-Path read a root whose attributes cannot be read
    as missing in PowerShell 7 (and threw in 5.1), so the root is read with Get-Item and only its
    ItemNotFoundException is taken as missing, the same in both shells (W2S-F04).
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Root)
    try { $null = Get-Item -LiteralPath $Root -Force -ErrorAction Stop }
    catch [System.Management.Automation.ItemNotFoundException] { return }
    Get-ChildItem -LiteralPath $Root -Directory -Force -ErrorAction Stop | Where-Object { $_.Name -cmatch $script:StandardFolderPattern }
}

function Test-PerfyStandardFolder {
    <#
    .SYNOPSIS
    Whether a PerfyStd-* folder is a genuine case folder this tool created, and the account SID embedded in it:
    not a reparse point, a real directory owned by Administrators (S-1-5-32-544), its DACL exactly
    Get-PerfyStandardFolderSddl for an account SID, and its results\ subfolder, when there, likewise (N4-PS-03).
    Returns {path, accountSid} when it is, $null otherwise. A standard user cannot create a folder owned by
    Administrators, so this proves the folder is Perfy's; the embedded SID is the durable record of the account, read
    before the account is deleted (N3-F07R-02, BC-14). -Admin is the test seam (the current user in place of
    Administrators, as owner and as the full-control ACE).
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$Admin = 'BA'
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Admin'
    $ownerSid = if ($Admin -ceq 'BA') { $script:AdministratorsSid } else { $Admin }
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    if (($null -eq $item) -or -not $item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { return $null }
    $acl = Get-Acl -LiteralPath $Path -ErrorAction SilentlyContinue
    if (($null -eq $acl) -or ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -cne $ownerSid)) { return $null }
    $access = $acl.GetSecurityDescriptorSddlForm('Access')
    if ($access -cnotmatch '\(A;OICI;0x1200a9;;;(S-1-5-21-[0-9]+-[0-9]+-[0-9]+-[0-9]+)\)') { return $null }
    $sid = $Matches[1]
    if ((Get-PerfySddlDacl -Sddl $access) -cne (Get-PerfySddlDacl -Sddl (Get-PerfyStandardFolderSddl -AccountSid $sid -Admin $Admin))) { return $null }
    # N4-PS-03: a case folder whose results\ is gone (moved out or deleted by the account, which holds DELETE on it, or
    # a deletion that stopped part way) is still this tool's, as its owner and DACL prove, and the account cannot add
    # anything back to it (read and execute only). A results\ that is there must pass the same checks; a listing that
    # fails refuses the folder.
    $results = Join-Path $Path 'results'
    try { $entries = @(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop | Where-Object { $_.Name -ieq 'results' }) } catch { return $null }
    if ($entries.Count -gt 0) {
        $ritem = $entries[0]
        if (-not $ritem.PSIsContainer -or ($ritem.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { return $null }
        $racl = Get-Acl -LiteralPath $results -ErrorAction SilentlyContinue
        if (($null -eq $racl) -or ($racl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -cne $ownerSid)) { return $null }
        if ((Get-PerfySddlDacl -Sddl $racl.GetSecurityDescriptorSddlForm('Access')) -cne (Get-PerfySddlDacl -Sddl (Get-PerfyStandardFolderSddl -AccountSid $sid -Results -Admin $Admin))) { return $null }
    }
    return [pscustomobject]@{ path = $item.FullName; accountSid = $sid }
}

function Get-PerfyStandardResultFile {
    <#
    .SYNOPSIS
    The plain files directly under a case folder's results\ owned by the account SID and not reparse points, with
    their lengths; a hard link has the owner of the file it links to, so a link to another account's file is excluded
    (N3-F07R-02). results\ itself must not be a reparse point, or nothing is returned. R474-F8 (BC-2711): a missing
    results\ has no file; a results\ that cannot be read or listed throws, so std-account-remove keeps the case
    folder instead of deleting it after copying nothing.
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][string]$Results, [Parameter(Mandatory)][string]$AccountSid)
    try { $item = Get-Item -LiteralPath $Results -Force -ErrorAction Stop }
    catch [System.Management.Automation.ItemNotFoundException] { return @() }
    if (-not $item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { return @() }
    $out = New-Object System.Collections.ArrayList
    foreach ($f in @(Get-ChildItem -LiteralPath $Results -File -Force -ErrorAction Stop)) {
        if ($f.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { continue }
        $owner = (Get-Acl -LiteralPath $f.FullName -ErrorAction Stop).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        if ($owner -cne $AccountSid) { continue }
        $null = $out.Add([pscustomobject]@{ path = $f.FullName; name = $f.Name; length = [long]$f.Length })
    }
    return @($out)
}

# The operating-system calls of std-account-create and std-account-remove: the test accounts, a new account object
# and the deletion of one (SAM, through ADSI), an account's SID, the processes of an account and the end of one, its
# profile and the removal of one (Win32_UserProfile), its Users and Administrators memberships and the Users add, and
# the result files it owns. -TestSeam (Get-PerfyStandardCommand) puts other calls in their place in the non-elevated
# tests only, so the order of the steps, their gates and their rollback run on the production code path while nothing
# of this machine is read, created, changed or ended through them (N4-PS-03, N4-PS-04, N4-PS-11, BC-2622). The
# password never goes through these calls: only the account object's SetPassword method gets it (N3-F07R-09).
$script:StandardCommand = @{
    accounts      = { Get-PerfyStandardTestAccount }
    newUser       = { param([string]$Name) ([ADSI]('WinNT://' + [System.Environment]::MachineName + ',computer')).Create('User', $Name) }
    accountSid    = { param([string]$Name) (New-Object System.Security.Principal.NTAccount($Name)).Translate([System.Security.Principal.SecurityIdentifier]).Value }
    addUsers      = {
        param([string]$Name)
        $group = (New-Object System.Security.Principal.SecurityIdentifier($script:UsersSid)).Translate([System.Security.Principal.NTAccount]).Value.Split('\')[-1]
        ([ADSI]('WinNT://' + [System.Environment]::MachineName + '/' + $group + ',group')).Add('WinNT://' + [System.Environment]::MachineName + '/' + $Name + ',user')
    }
    adminMember   = { param([string]$Sid) Test-PerfyGroupMember -GroupSid $script:AdministratorsSid -MemberSid $Sid }
    deleteAccount = { param([string]$Name) ([ADSI]('WinNT://' + [System.Environment]::MachineName + ',computer')).Delete('User', $Name) }
    processes     = { param([string]$Sid) Get-PerfyAccountProcess -Sid $Sid }
    stopProcess   = { param([int]$Id, $Created) Stop-PerfyProcessIfSame -Id $Id -Created $Created }
    profiles      = { param([string]$Sid) Get-CimInstance -ClassName Win32_UserProfile -Filter ("SID='" + $Sid + "'") -ErrorAction Stop }
    removeProfile = { param($UserProfile) Remove-CimInstance -InputObject $UserProfile -ErrorAction Stop }
    member        = { param([string]$Sid) Test-PerfyGroupMember -GroupSid $script:UsersSid -MemberSid $Sid }
    resultFiles   = { param([string]$Results, [string]$AccountSid) Get-PerfyStandardResultFile -Results $Results -AccountSid $AccountSid }
}

function Get-PerfyStandardCommand {
    # The calls of $script:StandardCommand with the entries of -TestSeam in their place. -TestSeam is refused in an
    # elevated session (BC-171), so a staged step always makes the real calls.
    [OutputType([hashtable])]
    param([System.Collections.IDictionary]$TestSeam)
    if (($null -ne $TestSeam) -and (Test-PerfyElevated)) { throw 'TestSeam is for non-elevated tests only' }
    $command = @{}
    foreach ($key in $script:StandardCommand.Keys) { $command[$key] = $script:StandardCommand[$key] }
    if ($null -ne $TestSeam) {
        foreach ($key in $TestSeam.Keys) {
            if (-not $command.ContainsKey($key)) { throw ('unknown standard-account command: ' + $key) }
            $command[$key] = $TestSeam[$key]
        }
    }
    return $command
}

function Get-PerfyAccountProcess {
    <#
    .SYNOPSIS
    The processes whose token owner SID is $Sid, as {id, created}: from Win32_Process and its GetOwnerSid method (the
    owner a process cannot rewrite, BC-192), with the creation time (UTC) that binds a later end to the process read
    here (Stop-PerfyProcessIfSame, BC-148). A failed list throws, so the caller reports it instead of counting no
    process. -Processes is the test seam (objects with processId, ownerSid and created).
    #>
    [CmdletBinding()]
    [OutputType([object[]])]
    param([Parameter(Mandatory)][string]$Sid, [object[]]$Processes = $null)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Processes'
    $out = New-Object System.Collections.ArrayList
    if ($null -ne $Processes) {
        foreach ($p in @($Processes)) { if ([string]$p.ownerSid -ceq $Sid) { $null = $out.Add([pscustomobject]@{ id = [int]$p.processId; created = $p.created }) } }
        return @($out)
    }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    # A failed list throws: the caller reports it instead of counting no process.
    foreach ($p in @(Get-CimInstance -ClassName Win32_Process -ErrorAction Stop)) {
        $owner = ''
        try { $owner = [string](Invoke-CimMethod -InputObject $p -MethodName GetOwnerSid -ErrorAction Stop).Sid } catch { $owner = '' }
        if ($owner -ceq $Sid) {
            $created = $null
            if ($null -ne $p.CreationDate) { $created = ([datetime]$p.CreationDate).ToUniversalTime() }
            $null = $out.Add([pscustomobject]@{ id = [int]$p.ProcessId; created = $created })
        }
    }
    return @($out)
}

function Stop-PerfyProcessIfSame {
    <#
    .SYNOPSIS
    Ends the process $Id only while it is the process created at $Created (UTC, as Get-PerfyAccountProcess read it)
    and returns what happened: 'ended'; 'gone' (no process holds the ID, or it exited); 'reused' (the process that
    holds the ID started later, so the ID was reused since the listing: never ended, R4-F07, BC-148); 'unbound' (no
    creation time to compare, nothing ended); 'not ended' (still running 10 s after the end); 'kept' (-WhatIf). The
    process is opened once and that handle kept (Process.Handle), so the creation time read, the exit check and the
    end all apply to that one process, not to whatever holds the ID at each call (N4-PS-07). It is ended with every
    process it started (Stop-PerfyProcessTree, BC-34).
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param([Parameter(Mandatory)][int]$Id, [AllowNull()][object]$Created)
    if ($null -eq $Created) { return 'unbound' }
    $process = $null
    try { $process = [System.Diagnostics.Process]::GetProcessById($Id) } catch { return 'gone' }
    try {
        # The open fails when the process exited since it was found; any other failure goes to the caller.
        try { $null = $process.Handle } catch { if ($process.HasExited) { return 'gone' } throw }
        if ($process.HasExited) { return 'gone' }
        if ($process.StartTime.ToUniversalTime() -gt ([datetime]$Created).ToUniversalTime().AddSeconds(1)) { return 'reused' }
        if (-not $PSCmdlet.ShouldProcess([string]$Id, 'end the process and every process it started')) { return 'kept' }
        # Kill() throws under Windows PowerShell 5.1 when the process has just exited (BC-1170).
        try { $null = Stop-PerfyProcessTree -Process $process -WhatIf:$false } catch [System.InvalidOperationException] { return 'gone' }
        if ($process.WaitForExit(10000)) { return 'ended' }
        return 'not ended'
    }
    finally { $process.Dispose() }
}

function Stop-PerfyAccountProcess {
    <#
    .SYNOPSIS
    Ends every process of the account $Sid, each only while it is the process listed (Stop-PerfyProcessIfSame, bound
    to its creation time, BC-148), then lists the processes of the account again. Returns {listed, ended, outcomes,
    still}: still is the number listed after the ends, the count std-account-remove gates its copy and deletion on
    (N4-PS-01). A failed list throws. -WhatIf ends none (still is then the number listed). -TestSeam puts other calls
    in place of the list and the end (Get-PerfyStandardCommand), in the non-elevated tests only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][string]$Sid, [System.Collections.IDictionary]$TestSeam = $null)
    $command = Get-PerfyStandardCommand -TestSeam $TestSeam
    $listed = @(& $command.processes $Sid)
    if (-not $PSCmdlet.ShouldProcess($Sid, 'end ' + $listed.Count + ' process(es) of the account')) {
        return [pscustomobject]@{ listed = $listed.Count; ended = 0; outcomes = ''; still = $listed.Count }
    }
    $ended = 0
    $outcomes = New-Object System.Collections.ArrayList
    foreach ($p in $listed) {
        try { $outcome = [string](& $command.stopProcess ([int]$p.id) $p.created) }
        catch { $outcome = 'not ended: ' + $_.Exception.Message }
        if ($outcome -ceq 'ended') { $ended++ }
        $null = $outcomes.Add([string]$p.id + ' ' + $outcome)
    }
    $still = @(& $command.processes $Sid).Count
    return [pscustomobject]@{ listed = $listed.Count; ended = $ended; outcomes = ($outcomes -join ', '); still = $still }
}

function Remove-PerfyTreeItemByItem {
    <#
    .SYNOPSIS
    Deletes a folder that another account could write into: the tree is listed first and refused whole when it holds
    a reparse point (Add-PerfyTreeItem), then files and folders are deleted one by one, deepest first, never with
    -Recurse (conventions.md: no recursive operation on untrusted trees). Returns the number of items deleted.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([int])]
    param([Parameter(Mandatory)][string]$Path)
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -or -not $item.PSIsContainer) { throw ('not a plain folder: ' + $Path) }
    $items = New-Object System.Collections.ArrayList
    Add-PerfyTreeItem -Folder $Path -List $items
    if (-not $PSCmdlet.ShouldProcess($Path, 'delete ' + $items.Count + ' item(s) one by one, then the folder')) { return 0 }
    $ordered = @($items | Sort-Object -Property @{ Expression = { $_.path.Length } } -Descending)
    foreach ($i in $ordered) { Remove-Item -LiteralPath $i.path -Force -ErrorAction Stop }
    Remove-Item -LiteralPath $Path -Force -ErrorAction Stop
    return ($ordered.Count + 1)
}

function Remove-PerfyStandardAccountState {
    # One account SID of std-account-remove, each part recorded as a step of $Result named after $Label: deletes the
    # account first when it is listed, so no new logon as it starts (N3-F07R-02), and reads the accounts back; ends its
    # processes and lists them again (Stop-PerfyAccountProcess); removes its profile unless it is loaded and lists the
    # profiles again (N3-F07R-04); reads back its Users membership. With -AccountLast (an account that no case folder
    # names, so the account is the only record of its SID, N4-PS-03) the account is deleted after its processes and
    # its profile, and only once both read back gone; otherwise it is kept for a rerun. Returns what of the SID is
    # left: '' only when the account, its processes, its profile and its membership all read back gone (N4-PS-01,
    # N4-PS-02).
    [CmdletBinding(SupportsShouldProcess)]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$Label,
        [Parameter(Mandatory)][string]$Sid,
        [AllowEmptyCollection()][object[]]$Accounts = @(),
        [switch]$AccountLast,
        [System.Collections.IDictionary]$TestSeam = $null
    )
    $command = Get-PerfyStandardCommand -TestSeam $TestSeam
    $seam = @{}
    if ($null -ne $TestSeam) { $seam['TestSeam'] = $TestSeam }
    if (-not $PSCmdlet.ShouldProcess($Sid, 'delete the test account, end its processes and remove its profile')) { return 'nothing (-WhatIf)' }
    $left = New-Object System.Collections.ArrayList
    $names = @($Accounts | Where-Object { [string]$_.sid -ceq $Sid } | ForEach-Object { [string]$_.name })
    $removeAccount = {
        if ($names.Count -ge 1) {
            try {
                $null = & $command.deleteAccount $names[0]
                if (@(@(& $command.accounts) | Where-Object { [string]$_.sid -ceq $Sid }).Count -gt 0) { throw 'the account is still listed after its deletion' }
                Add-PerfyStep -Result $Result -Name ('std-account-removed ' + $Label) -Ok $true -Detail $names[0]
            }
            catch {
                $null = $left.Add('the account')
                Add-PerfyStep -Result $Result -Name ('std-account-removed ' + $Label) -Ok $false -Detail ($names[0] + ': ' + $_.Exception.Message)
            }
        }
        else { Add-PerfyStep -Result $Result -Name ('std-account-removed ' + $Label) -Ok $true -Detail ('already gone (by SID ' + $Sid + ')') }
    }
    # 1. the account first: no new logon as it during the copy and the deletion.
    if (-not $AccountLast) { . $removeAccount }
    # 2. every process of the account ended, and none listed again.
    try {
        $stop = Stop-PerfyAccountProcess -Sid $Sid @seam
        if ($stop.still -ne 0) { $null = $left.Add([string]$stop.still + ' process(es)') }
        $detail = [string]$stop.listed + ' listed, ' + $stop.ended + ' ended, ' + $stop.still + ' still running'
        if ($stop.outcomes -ne '') { $detail += ' (' + $stop.outcomes + ')' }
        Add-PerfyStep -Result $Result -Name ('std-processes ' + $Label) -Ok ($stop.still -eq 0) -Detail $detail
    }
    catch {
        $null = $left.Add('processes not listed')
        Add-PerfyStep -Result $Result -Name ('std-processes ' + $Label) -Ok $false -Detail ('the process list could not be read: ' + $_.Exception.Message)
    }
    # 3. the profile by SID, not while it is loaded; a list that cannot be read removes nothing.
    try {
        $profiles = @()
        try { $profiles = @(& $command.profiles $Sid) } catch { throw ('the profile list could not be read: ' + $_.Exception.Message) }
        if (@($profiles | Where-Object { $_.Loaded }).Count -gt 0) { throw 'the profile is still loaded; not removed' }
        foreach ($p in $profiles) { $null = & $command.removeProfile $p }
        $after = @(& $command.profiles $Sid).Count
        if ($after -gt 0) { throw ([string]$after + ' profile(s) still listed after the removal') }
        Add-PerfyStep -Result $Result -Name ('std-profile-removed ' + $Label) -Ok $true -Detail ([string]$profiles.Count + ' profile(s)')
    }
    catch {
        $null = $left.Add('the profile')
        Add-PerfyStep -Result $Result -Name ('std-profile-removed ' + $Label) -Ok $false -Detail $_.Exception.Message
    }
    # -AccountLast: the account goes once its processes and its profile are gone; until then it is the record of the SID.
    if ($AccountLast) {
        if ($left.Count -eq 0) { . $removeAccount }
        else {
            Add-PerfyStep -Result $Result -Name ('std-account-removed ' + $Label) -Ok $false -Detail ('kept, the only record of its SID, while ' + ($left -join ', ') + ' of the account remain; close every window of the account, then run std-account-remove again')
            $null = $left.Add('the account')
        }
    }
    # 4. the Users membership of the SID, read back.
    $gone = $false
    try {
        $member = & $command.member $Sid
        $gone = (-not $member.failed) -and (-not $member.listed)
        $memberDetail = 'in Users: ' + $member.detail
    }
    catch { $memberDetail = 'the membership could not be read: ' + $_.Exception.Message }
    if (-not $gone) { $null = $left.Add('the Users membership') }
    Add-PerfyStep -Result $Result -Name ('std-membership ' + $Label) -Ok $gone -Detail $memberDetail
    return ($left -join ', ')
}

function Remove-PerfyStandardTestAccount {
    <#
    .SYNOPSIS
    SG6D-F07, staged step std-account-remove. For each genuine case folder this tool created
    (Test-PerfyStandardFolder, owner Administrators and the protected DACL; others are reported and left untouched,
    N3-F07R-02, N3-F07R-14), in this order (Remove-PerfyStandardAccountState): deletes the account first so no new
    logon starts (SAM, through ADSI), ends every process of the account (Stop-PerfyAccountProcess, each end bound to
    the creation time read), removes its profile by the SID recorded in the folder's DACL unless it is loaded
    (N3-F07R-04), and reads back the Users membership. Only when the account, its processes, its profile and its
    membership all read back gone does it copy results\ (plain files owned by the account only, at most 64 MiB per
    folder; the files past that are named, not copied) into ResultFolder\standard\<folder>\ and delete the folder item
    by item (Remove-PerfyTreeItemByItem). Otherwise the folder, the durable record of the SID, is kept and reported
    for a rerun (N4-PS-01, N4-PS-02); a folder whose results cannot be copied is kept too. A test account that no
    genuine case folder names (a creation that stopped before its folder, or a folder taken out of shape) is the only
    record of its SID: its processes and its profile go first and the account last (-AccountLast, N4-PS-03). The final
    check reads back accounts, folders, profiles and the Users membership. -WhatIf records the plan. -Root, -Admin and
    -TestSeam (the operating-system calls, Get-PerfyStandardCommand) are the test seams.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory)]$Result,
        [Parameter(Mandatory)][string]$ResultFolder,
        [string]$Root = (Get-PerfyKnownFolder -Name ProgramData),
        [string]$Admin = 'BA',
        [System.Collections.IDictionary]$TestSeam = $null
    )
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Root', 'Admin', 'TestSeam'
    $command = Get-PerfyStandardCommand -TestSeam $TestSeam
    $seam = @{}
    if ($null -ne $TestSeam) { $seam['TestSeam'] = $TestSeam }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $candidates = @(Get-PerfyStandardFolderCandidate -Root $Root)
    $genuine = New-Object System.Collections.ArrayList
    $ignored = New-Object System.Collections.ArrayList
    foreach ($dir in $candidates) {
        $check = Test-PerfyStandardFolder -Path $dir.FullName -Admin $Admin
        if ($null -ne $check) { $null = $genuine.Add([pscustomobject]@{ name = $dir.Name; path = $check.path; accountSid = $check.accountSid }) }
        else { $null = $ignored.Add($dir.Name) }
    }
    $accountList = @(& $command.accounts)
    $folderSids = @($genuine | ForEach-Object { [string]$_.accountSid })
    $withoutFolder = @($accountList | Where-Object { $folderSids -cnotcontains [string]$_.sid })
    $Result.standardRemoval = [ordered]@{
        accounts      = [string[]]@($accountList | ForEach-Object { $_.name })
        folders       = [string[]]@($genuine | ForEach-Object { $_.name })
        withoutFolder = [string[]]@($withoutFolder | ForEach-Object { $_.name })
        ignored       = [string[]]@($ignored)
    }
    if (@($ignored).Count -gt 0) { Add-PerfyStep -Result $Result -Name 'std-foreign-folder' -Ok $true -Detail ('left untouched (not a Perfy case folder): ' + (@($ignored) -join ', ')) }
    $plan = (@($Result.standardRemoval.accounts) + @($Result.standardRemoval.folders)) -join ', '
    if (-not $PSCmdlet.ShouldProcess($plan, 'delete the test accounts, end their processes and remove their profiles, then copy the results and delete the case folders')) {
        Add-PerfyStep -Result $Result -Name 'std-removal' -Ok $true -Detail ('WhatIf: ' + $plan)
        return
    }
    $processedSids = New-Object System.Collections.ArrayList
    foreach ($folder in $genuine) {
        $sid = $folder.accountSid
        $null = $processedSids.Add($sid)
        # 1 to 4: the account, its processes, its profile and its membership.
        $left = Remove-PerfyStandardAccountState -Result $Result -Label $folder.name -Sid $sid -Accounts $accountList @seam
        # N4-PS-01, N4-PS-02: the copy and the deletion run only once nothing of the account is left, so no token of the
        # account can swap the tree while it is copied and deleted (N3-F07R-02); otherwise the folder stays, the durable
        # record of the SID, for a rerun.
        if ($left -ne '') {
            Add-PerfyStep -Result $Result -Name ('std-folder-kept ' + $folder.name) -Ok $false -Detail ('not copied or deleted while ' + $left + ' of the account remain; close every window of the account, then run std-account-remove again')
            continue
        }
        # 5. copy results\ (plain files owned by the account only), at most 64 MiB per folder (N4-PS-06).
        $into = Join-Path (Join-Path $ResultFolder 'standard') $folder.name
        $copiedBytes = [long]0
        $notCopied = New-Object System.Collections.ArrayList
        try {
            $null = New-Item -ItemType Directory -Force -Path $into -ErrorAction Stop
            foreach ($file in @(& $command.resultFiles (Join-Path $folder.path 'results') $sid)) {
                if (($copiedBytes + [long]$file.length) -gt 64MB) { $null = $notCopied.Add($file.name); continue }
                Copy-Item -LiteralPath $file.path -Destination (Join-Path $into $file.name) -ErrorAction Stop
                $copiedBytes += [long]$file.length
            }
        }
        catch {
            Add-PerfyStep -Result $Result -Name ('std-folder-kept ' + $folder.name) -Ok $false -Detail ('the results could not be copied, so the folder is kept: ' + $_.Exception.Message)
            continue
        }
        if ($notCopied.Count -gt 0) { Add-PerfyStep -Result $Result -Name ('std-results ' + $folder.name) -Ok $false -Detail ('the results exceed 64 MiB; not copied: ' + ($notCopied -join ', ')) }
        # 6. delete the case folder item by item.
        try {
            $n = Remove-PerfyTreeItemByItem -Path $folder.path
            Add-PerfyStep -Result $Result -Name ('std-folder-removed ' + $folder.name) -Ok $true -Detail ([string]$n + ' item(s)')
        }
        catch { Add-PerfyStep -Result $Result -Name ('std-folder-removed ' + $folder.name) -Ok $false -Detail $_.Exception.Message }
    }
    # N4-PS-03: a test account that no genuine case folder names is the only record of its SID, so it goes last.
    foreach ($account in $withoutFolder) {
        $sid = [string]$account.sid
        if (-not (Test-PerfySid -Sid $sid)) {
            Add-PerfyStep -Result $Result -Name ('std-account-removed ' + $account.name) -Ok $false -Detail ('not an account SID, left: ' + $sid)
            continue
        }
        $null = $processedSids.Add($sid)
        $null = Remove-PerfyStandardAccountState -Result $Result -Label ([string]$account.name) -Sid $sid -Accounts $accountList -AccountLast @seam
    }
    # Final check: no genuine case folder, no test account, no profile and no Users membership of a processed SID left;
    # a read that fails counts as something left (the check fails closed).
    $accountsLeft = 0
    try { $accountsLeft = @(& $command.accounts).Count } catch { $accountsLeft = 1 }
    $foldersLeft = 0
    try { $foldersLeft = @(@(Get-PerfyStandardFolderCandidate -Root $Root) | Where-Object { $null -ne (Test-PerfyStandardFolder -Path $_.FullName -Admin $Admin) }).Count }
    catch { $foldersLeft = 1 }
    $profilesLeft = 0
    $membersLeft = 0
    foreach ($sid in @($processedSids | Sort-Object -Unique)) {
        try { $profilesLeft += @(& $command.profiles $sid).Count }
        catch { $profilesLeft += 1 }
        try {
            $m = & $command.member $sid
            if ($m.failed -or $m.listed) { $membersLeft += 1 }
        }
        catch { $membersLeft += 1 }
    }
    $left = $accountsLeft + $foldersLeft + $profilesLeft + $membersLeft
    Add-PerfyStep -Result $Result -Name 'std-removal' -Ok ($left -eq 0) -Detail ([string]$accountsLeft + ' account(s), ' + $foldersLeft + ' folder(s), ' + $profilesLeft + ' profile(s), ' + $membersLeft + ' membership(s) left')
}

Export-ModuleMember -Function Get-PerfyRandomPassword, Get-PerfyStandardFolderSddl, Get-PerfyStandardTestAccount, Get-PerfyStandardRunasCommand,
    New-PerfyStandardTestAccount, Test-PerfyStandardFolder, Get-PerfyStandardResultFile, Get-PerfyAccountProcess,
    Stop-PerfyProcessIfSame, Stop-PerfyAccountProcess, Remove-PerfyTreeItemByItem, Remove-PerfyStandardTestAccount
#endregion SG6 standard-user cases

#region SG6 Windows Sandbox (SG6D-F07; DEC-148 items 2 and 4: MSI-T10, T11 and T13 in Windows Sandbox)
# The planting cases and the purge need C:\ProgramData\Perfy absent or disposable, so they run in Windows Sandbox
# (scripts/dev/sandbox-msi-tests.ps1 writes the .wsb). The staged step sandbox-feature-enable switches on the optional
# feature, which takes effect after a restart.
$script:SandboxFeature = 'Containers-DisposableClientVM'

function Get-PerfySandboxFeatureState {
    <#
    .SYNOPSIS
    The install state of the Windows Sandbox optional feature from CIM Win32_OptionalFeature (filtered by name; no
    localized text is parsed): Enabled, Disabled, Absent or Unknown. -Feature is the test seam.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([string]$Feature = $script:SandboxFeature)
    Assert-PerfyNoTestSeam -Bound $PSBoundParameters -Name 'Feature'
    if ($Feature -cnotmatch '\A[A-Za-z0-9-]+\z') { throw 'not a feature name' }
    Import-Module ($PSHOME + '\Modules\CimCmdlets')
    $f = @(Get-CimInstance -ClassName Win32_OptionalFeature -Filter ("Name='" + $Feature + "'") -ErrorAction Stop)
    if ($f.Count -ne 1) { return 'Absent' }
    switch ([int]$f[0].InstallState) {
        1 { return 'Enabled' }
        2 { return 'Disabled' }
        3 { return 'Absent' }
        default { return 'Unknown' }
    }
}

function Get-PerfySandboxUndo {
    <#
    .SYNOPSIS
    BC-2620: the command that restores the state of the Windows Sandbox feature that sandbox-feature-enable found
    before its change: '' when the feature was Enabled (the step changes nothing, so nothing is undone), otherwise
    System32 dism.exe /Online /Disable-Feature /FeatureName:Containers-DisposableClientVM /Quiet /NoRestart. Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Before)
    if ($Before -ceq 'Enabled') { return '' }
    $dism = Join-Path ([System.Environment]::SystemDirectory) 'dism.exe'
    return (ConvertTo-PerfyCommandLine -Path $dism -Arguments @('/Online', '/Disable-Feature', ('/FeatureName:' + $script:SandboxFeature), '/Quiet', '/NoRestart'))
}

function Get-PerfySandboxUndoNote {
    <#
    .SYNOPSIS
    The line sandbox-feature-enable prints about the way back (BC-2620), from its sandbox record: for a feature the
    step enabled (dism returned 0 or 3010), the state found before and the recorded undo command; for a feature that
    was enabled before, that it stays enabled; '' otherwise (-WhatIf, a failed dism). Pure.
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param([AllowNull()][System.Collections.IDictionary]$Sandbox)
    if ($null -eq $Sandbox) { return '' }
    if ([string]$Sandbox['before'] -ceq 'Enabled') { return 'Windows Sandbox was enabled before this step: it stays enabled after the tests.' }
    if ((-not $Sandbox.Contains('exitCode')) -or (@(0, 3010) -notcontains [int]$Sandbox['exitCode'])) { return '' }
    return ('Windows Sandbox was ' + [string]$Sandbox['before'] + ' before this step: to restore that after the tests, run ' + [string]$Sandbox['undo'] + ' in an elevated window, then restart Windows.')
}

function Invoke-PerfySandboxFeatureStep {
    <#
    .SYNOPSIS
    SG6D-F07, staged step sandbox-feature-enable: enables the Windows Sandbox optional feature with System32
    dism.exe (/Online /Enable-Feature /LimitAccess /NoRestart /Quiet; exit 0 done, 3010 done after a restart) and
    records the state before and after; an enabled feature is left as it is. /LimitAccess keeps dism off Windows
    Update, so the step makes no network request (N3-F07R-12); if the feature payload is not local, dism fails and the
    state is reported. The record also holds the command that restores the state found before (undo,
    Get-PerfySandboxUndo, BC-2620). The step's output says that Windows must restart before Windows Sandbox opens,
    and the way back to the state found before (Get-PerfySandboxUndoNote; msi-tests.md section 7). -WhatIf records
    the command only.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param([Parameter(Mandatory)]$Result, [Parameter(Mandatory)][string]$Tmp)
    $before = Get-PerfySandboxFeatureState
    $dism = Join-Path ([System.Environment]::SystemDirectory) 'dism.exe'
    $arguments = @('/Online', '/Enable-Feature', ('/FeatureName:' + $script:SandboxFeature), '/All', '/LimitAccess', '/NoRestart', '/Quiet')
    $Result.sandbox = [ordered]@{ feature = $script:SandboxFeature; before = $before; command = (ConvertTo-PerfyCommandLine -Path $dism -Arguments $arguments); undo = (Get-PerfySandboxUndo -Before $before) }
    if ($before -ceq 'Enabled') {
        Add-PerfyStep -Result $Result -Name 'sandbox-feature' -Ok $true -Detail 'already enabled; nothing changed'
        return
    }
    if (-not $PSCmdlet.ShouldProcess($script:SandboxFeature, 'enable the Windows optional feature (a restart follows)')) {
        Add-PerfyStep -Result $Result -Name 'sandbox-feature' -Ok $true -Detail ('WhatIf: ' + $Result.sandbox.command)
        return
    }
    $r = Invoke-PerfyProcess -Exe $dism -Arguments $arguments -WorkingDirectory $Tmp -Environment (Get-PerfyMsiexecEnvironment -Tmp $Tmp) -TimeoutSeconds 1800
    $Result.sandbox.exitCode = $r.exitCode
    $Result.sandbox.after = Get-PerfySandboxFeatureState
    $Result.sandbox.restartNeeded = ($r.exitCode -eq 3010) -or ($Result.sandbox.after -cne 'Enabled')
    Add-PerfyStep -Result $Result -Name 'sandbox-feature' -Ok (@(0, 3010) -contains $r.exitCode) -Detail ('dism exit ' + $r.exitCode + ', state ' + $before + ' -> ' + $Result.sandbox.after)
}

Export-ModuleMember -Function Get-PerfySandboxFeatureState, Get-PerfySandboxUndo, Get-PerfySandboxUndoNote, Invoke-PerfySandboxFeatureStep
#endregion SG6 Windows Sandbox
