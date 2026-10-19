# Disk checks of the M10 scenario runner (scripts\dev\scenarios.ps1). S6 writes only to a hard disk (DEC-108): the
# runner looks up the physical disks behind the volume of its target folder (Get-TargetDisk) and refuses the target
# unless every one of them reports the media type HDD (Test-HddTarget). The decision takes the disks as data, so the
# behaviour tests give it fixed disks; only Get-TargetDisk reads this machine (Storage module, non-elevated,
# read-only).
Set-StrictMode -Version 3.0

# The physical disks behind the volume that holds $Path (or its nearest existing parent folder, since the S6 target
# folder must not exist yet): one object per disk number, with the media type that Get-PhysicalDisk reports, or
# 'Unspecified' when no physical disk has that number (a Storage Spaces or other virtual disk).
function Get-TargetDisk {
    <#
    .SYNOPSIS
    Returns the physical disks behind the volume of a path, each with its media type.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([Parameter(Mandatory)][string]$Path)

    $inv = [System.Globalization.CultureInfo]::InvariantCulture
    $probe = [System.IO.Path]::GetFullPath($Path)
    while (-not (Test-Path -LiteralPath $probe)) {
        $parent = Split-Path -Parent $probe
        if ([string]::IsNullOrEmpty($parent) -or $parent -eq $probe) {
            throw ('no existing folder on the path ' + $Path)
        }
        $probe = $parent
    }
    $volume = Get-Volume -FilePath $probe -ErrorAction Stop
    $numbers = @($volume | Get-Partition -ErrorAction Stop | ForEach-Object { [int]$_.DiskNumber } | Sort-Object -Unique)
    $physical = @(Get-PhysicalDisk -ErrorAction Stop)
    foreach ($n in $numbers) {
        $id = $n.ToString($inv)
        $match = @($physical | Where-Object { [string]$_.DeviceId -eq $id })
        $media = 'Unspecified'
        if ($match.Count -eq 1) { $media = [string]$match[0].MediaType }
        [pscustomobject]@{ Disk = $n; MediaType = $media }
    }
}

# The S6 decision: Ok only when at least one disk backs the volume and every disk is an HDD. SSD, SCM (storage-class
# memory) and Unspecified are refused, with the reason in Detail.
function Test-HddTarget {
    <#
    .SYNOPSIS
    Accepts an S6 target only when every disk behind its volume is an HDD.
    #>
    [CmdletBinding()]
    [OutputType([pscustomobject])]
    param([AllowEmptyCollection()][object[]]$Disk = @())

    $all = @($Disk | Where-Object { $null -ne $_ })
    $inv = [System.Globalization.CultureInfo]::InvariantCulture
    if ($all.Count -eq 0) {
        return [pscustomobject]@{ Ok = $false; Detail = 'no physical disk found behind the target volume; S6 writes only to a hard disk (HDD)' }
    }
    $text = (@($all | ForEach-Object { 'disk ' + ([int]$_.Disk).ToString($inv) + ' ' + [string]$_.MediaType }) -join ', ')
    $other = @($all | Where-Object { [string]$_.MediaType -ne 'HDD' })
    if ($other.Count -gt 0) {
        $kinds = (@($other | ForEach-Object { [string]$_.MediaType } | Sort-Object -Unique) -join ', ')
        return [pscustomobject]@{
            Ok     = $false
            Detail = ('the target volume is on ' + $text + '; S6 writes only to a hard disk (HDD), never to ' + $kinds + ' (DEC-108): choose a -TargetDir on the HDD')
        }
    }
    return [pscustomobject]@{ Ok = $true; Detail = ('the target volume is on ' + $text) }
}

Export-ModuleMember -Function Get-TargetDisk, Test-HddTarget
