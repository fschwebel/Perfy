# fetch-evga.ps1 - build evga.tsv (EVGA retail motherboard facts, DEC-113) from official EVGA endpoints.
# Developer tool, never part of Perfy. ASCII only. Fetching needs PowerShell 7 (-SkipHttpErrorCheck); the offline
# rebuild (-ParseOnly) also runs in Windows PowerShell 5.1 (scripts\dev\tests\EvgaFetcher.Tests.ps1 runs it in both
# shells). EVGA left the motherboard business, so the board list is final; -Refresh only matters if EVGA publishes
# another BIOS.
#
# Sources (official www.evga.com only; every response is cached under raw\ and reused):
#   list : https://www.evga.com/support/manuals/ (the manual index: marketing name and part number of each board,
#          grouped by chipset; cached by SHA-256 of the URL)
#   bios : https://www.evga.com/support/download/data.json (the JSON behind the Download Center: BIOS versions and
#          release dates per part number; rows whose type is not "BIOS ..." (e.g. "Beta BIOS") or whose version or
#          notes say beta are excluded; cached by SHA-256 of the URL)
#   smbios: the newest release's package https://www.evga.com/FilesCdn/BIOS/...zip; only its update.bat is kept, as
#          raw\bios-<zip name>-update.bat (the zip is deleted). update.bat sets MB_Model to the string that EVGA's
#          fptwin\Compare.exe checks against the SMBIOS baseboard (type 2) product before flashing.
#   memory: the board manuals (https://www.evga.com/support/manuals/files/<part>.pdf), read once by hand: the values
#          are in $ManualMemory below, keyed by the manual URL; the manuals are not fetched.
#   www.evga.com served no robots.txt on 2026-10-06 (the path returned the home page), so no path is disallowed.
# Scope: manual-index boards under the X570 (AM4; EVGA's X570 boards are 2021 boards), Z490, Z590 (LGA1200), Z690
# and Z790 (LGA1700) headings. A part number of data.json that shares an E-code with a listed board and whose BIOS
# package accepts a further MB_Model string (Z590 FTW, 120-RL-E597) is added as its own row.
# Columns of evga.tsv (the input of cargo xtask facts): vendor, model (the manual index name), smbios_product (the
# MB_Model string of update.bat that matches the model, else its first string; empty when no update.bat is cached),
# chipset, socket, memory_type, dimm_slots, max_memory_gib (from $ManualMemory; empty for the variants without a
# manual), bios_version, bios_date (the data.json release date), source_url (the board manual, or data.json for a
# variant), smbios_verified ("yes" when smbios_product comes from update.bat). The SMBIOS manufacturer is believed to
# be "EVGA": update.bat compares the product string only (MB_TYPE "EVGA E597" is a display label), so it is unverified.
# evga-notes.tsv: per row, the part number, the other MB_Model strings the package accepts, the BIOS file and gaps.
# as_of.txt: the UTC date data.json was cached (the date the "newest release" was observed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-evga.ps1 [-Refresh] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached data.json and manual index first, to see a new BIOS release; without it, a run
#              resumes from the cache and fetches only what is missing
#   -ParseOnly rebuild evga.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\evga (gitignored): raw\, evga.tsv, evga-notes.tsv, as_of.txt, fetch.log
# At most one request per 1.1 s, a generic User-Agent, no cookies; HTTP 403 or 429 stops the run (the cache is
# kept: re-run later to resume); a 404 is cached as the marker __HTTP404__.

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$ParseOnly,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\evga' }
$Inv = [Globalization.CultureInfo]::InvariantCulture
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$script:LastFetch = [DateTime]::MinValue
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

$DataUrl = 'https://www.evga.com/support/download/data.json'
$ManualsUrl = 'https://www.evga.com/support/manuals/'
$SocketOf = @{ 'X570' = 'AM4'; 'Z490' = 'LGA1200'; 'Z590' = 'LGA1200'; 'Z690' = 'LGA1700'; 'Z790' = 'LGA1700' }
# Memory facts of each manual (section "DDR4/DDR5 System Memory", "Supports up to N GB", "memory slots support up to
# two/four 288-pin" DIMMs), read on 2026-10-06. Final: EVGA makes no new boards.
$ManualMemory = @{
    'https://www.evga.com/support/manuals/files/131-CL-E499-KR.pdf' = @{ Type = 'DDR4'; Slots = '2'; Max = '64' }
    'https://www.evga.com/support/manuals/files/131-CL-E499-KP.pdf' = @{ Type = 'DDR4'; Slots = '2'; Max = '64' }
    'https://www.evga.com/support/manuals/files/122-CL-E497-KR.pdf' = @{ Type = 'DDR4'; Slots = '4'; Max = '128' }
    'https://www.evga.com/support/manuals/files/121-RL-E599.pdf'    = @{ Type = 'DDR4'; Slots = '2'; Max = '64' }
    'https://www.evga.com/support/manuals/files/121-RL-E597.pdf'    = @{ Type = 'DDR4'; Slots = '4'; Max = '128' }
    'https://www.evga.com/support/manuals/files/121-AL-E698.pdf'    = @{ Type = 'DDR5'; Slots = '4'; Max = '128' }
    'https://www.evga.com/support/manuals/files/121-AL-E699.pdf'    = @{ Type = 'DDR5'; Slots = '2'; Max = '64' }
    'https://www.evga.com/support/manuals/files/121-RL-E798-KR.pdf' = @{ Type = 'DDR5'; Slots = '4'; Max = '128' }
    'https://www.evga.com/support/manuals/files/121-RL-E799-KR.pdf' = @{ Type = 'DDR5'; Slots = '2'; Max = '64' }
}

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Get-CachePath([string]$Url) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $RawDir ($h.Substring(0, 24) + '.raw')
}

function Wait-NextRequest {
    if ($PSVersionTable.PSVersion.Major -lt 7) {
        throw 'Fetching needs PowerShell 7 (pwsh); Windows PowerShell 5.1 can only rebuild the TSV with -ParseOnly.'
    }
    $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    $script:LastFetch = [DateTime]::UtcNow
}

function Assert-DownloadList([string]$Url, [string]$Text) {
    # data.json must be JSON: on 2027-01-01 www.evga.com answered its address with the home page and HTTP 200.
    if ($Url -ne $DataUrl -or $Text -eq '__HTTP404__') { return }
    if ($Text.TrimStart([char]0xFEFF, ' ', "`t", "`r", "`n") -notmatch '^[{\[]') {
        throw "$Url answered with a web page instead of the list of downloads (JSON): nothing was written. Run with -Refresh to ask again."
    }
}

function Get-Cached([string]$Url) {
    # The cached response of $Url, fetched first unless -ParseOnly; $null when absent offline. A 404 is cached
    # as the marker __HTTP404__.
    $p = Get-CachePath $Url
    if (Test-Path -LiteralPath $p) {
        $c = [IO.File]::ReadAllText($p, [Text.Encoding]::UTF8)
        Assert-DownloadList $Url $c
        return $c
    }
    if ($ParseOnly) { return $null }
    Wait-NextRequest
    $r = Invoke-WebRequest -Uri $Url -UserAgent $Ua -TimeoutSec 120 -MaximumRedirection 5 -SkipHttpErrorCheck `
        -Headers @{ 'Accept-Language' = 'en-US,en;q=0.8' }
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1}" -f $code, $Url)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Url. The cache is kept; re-run later to resume." }
    if ($code -eq 404) { [IO.File]::WriteAllText($p, '__HTTP404__', [Text.Encoding]::UTF8); return '__HTTP404__' }
    if ($code -ne 200) { throw "HTTP $code from $Url" }
    $c = [string]$r.Content
    Assert-DownloadList $Url $c
    [IO.File]::WriteAllText($p, $c, [Text.Encoding]::UTF8)
    Set-Content -LiteralPath ($p + '.url') -Value $Url -Encoding ascii
    return $c
}

function Get-BiosBatPath($Bios) {
    Join-Path $RawDir ('bios-' + [IO.Path]::GetFileNameWithoutExtension([string]$Bios.download) + '-update.bat')
}

function Save-BiosBat($Bios) {
    # Download the BIOS package of $Bios once and keep only its update.bat (__NO_UPDATE_BAT__ when it has none,
    # __HTTP404__ when the package is gone).
    $bat = Get-BiosBatPath $Bios
    if ($ParseOnly -or (Test-Path -LiteralPath $bat)) { return }
    $zipUrl = 'https://www.evga.com' + ([string]$Bios.download -replace ' ', '%20')
    $zip = Join-Path $RawDir ('tmp-' + [IO.Path]::GetFileName([string]$Bios.download))
    Wait-NextRequest
    try {
        $r = Invoke-WebRequest -Uri $zipUrl -UserAgent $Ua -TimeoutSec 300 -MaximumRedirection 5 -SkipHttpErrorCheck `
            -OutFile $zip -PassThru
        $code = [int]$r.StatusCode
        Add-LogLine ("{0}`t{1}" -f $code, $zipUrl)
        if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $zipUrl. The cache is kept; re-run later to resume." }
        if ($code -eq 404) { Set-Content -LiteralPath $bat -Value '__HTTP404__' -Encoding ascii }
        elseif ($code -ne 200) { throw "HTTP $code from $zipUrl" }
        else {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $z = [IO.Compression.ZipFile]::OpenRead($zip)
            try {
                $e = $z.Entries | Where-Object { $_.Name -ieq 'update.bat' } | Select-Object -First 1
                if ($e) { [IO.Compression.ZipFileExtensions]::ExtractToFile($e, $bat, $true) }
                else { Set-Content -LiteralPath $bat -Value '__NO_UPDATE_BAT__' -Encoding ascii }
            } finally { $z.Dispose() }
        }
        Set-Content -LiteralPath ($bat + '.url') -Value $zipUrl -Encoding ascii
    } finally {
        Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
    }
}

function Get-BatModel([string]$Path) {
    # The MB_Model strings an update.bat checks, in order.
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    @([IO.File]::ReadAllLines($Path) | ForEach-Object { if ($_ -match '(?i)^@?set\s+MB_Model\s*=\s*"([^"]+)"') { $Matches[1].Trim() } })
}

function Get-SmbiosKey([string]$Text) { ($Text.ToUpperInvariant() -replace 'K\|NGP\|N', 'KINGPIN' -replace '\s+', ' ').Trim() }

function Get-EvgaBoardList {
    # One entry per manual under an in-scope chipset heading of the manual index.
    $c = Get-Cached $ManualsUrl
    if (-not $c -or $c -eq '__HTTP404__') { throw 'The manual index is not cached: run without -ParseOnly first.' }
    foreach ($s in [regex]::Matches($c, '(?s)<strong>(\w+) Chipset Motherboards</strong>\s*<ul>(.*?)</ul>')) {
        $chip = $s.Groups[1].Value
        if (-not $SocketOf.ContainsKey($chip)) { continue }
        $rx = 'href="files/([^"]+\.pdf)"[^>]*>Support Manual for <strong>EVGA ([^<]+)</strong>\s*\(([0-9A-Z]{3}-[0-9A-Z]{2}-[0-9A-Z]{4})\)'
        foreach ($m in [regex]::Matches($s.Groups[2].Value, $rx)) {
            [pscustomobject]@{
                Model = $m.Groups[2].Value.Trim(); PartBase = $m.Groups[3].Value; Chipset = $chip
                Socket = $SocketOf[$chip]; ManualUrl = $ManualsUrl + 'files/' + $m.Groups[1].Value
            }
        }
    }
}

function Get-NewestBiosRow($Data, [string]$PartBase) {
    # The newest non-beta BIOS row of a part number (by release date, then version).
    $rel = @($Data.motherboard | Where-Object {
            $_.type -match '^BIOS' -and $_.partNumber -eq $PartBase -and $_.version -notmatch '(?i)beta' -and
            $_.notes -notmatch '(?i)\bbeta\b'
        })
    $rel | Sort-Object @{ Expression = { [DateTime]::ParseExact($_.releaseDate, 'yyyy-MM-dd', $Inv) }; Descending = $true },
    @{ Expression = { [version](($_.version -replace '[^0-9.]', '') + '.0') }; Descending = $true } |
        Select-Object -First 1
}

# 1. Refresh: drop the cached data.json and manual index (update.bat files are named after their package).
if ($Refresh -and -not $ParseOnly) {
    foreach ($u in $DataUrl, $ManualsUrl) {
        $p = Get-CachePath $u
        Remove-Item -LiteralPath $p, ($p + '.url') -Force -ErrorAction SilentlyContinue
    }
}

# 2. Board list and BIOS data, then the update.bat of each board's newest release.
$dataText = Get-Cached $DataUrl
if (-not $dataText -or $dataText -eq '__HTTP404__') { throw 'data.json is not cached: run without -ParseOnly first.' }
$data = $dataText.TrimStart([char]0xFEFF) | ConvertFrom-Json
$asOf = (Get-Item -LiteralPath (Get-CachePath $DataUrl)).LastWriteTimeUtc.Date
$boards = @(Get-EvgaBoardList)
Add-LogLine "boards in scope: $($boards.Count)"

$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url', 'smbios_verified'
$rows = [Collections.Generic.List[object]]::new()
$notes = [Collections.Generic.List[string]]::new()
$notes.Add(('vendor', 'model', 'part_number', 'smbios_alternates', 'note') -join "`t")
$usedSmbios = @{}
$batByCode = @{}
foreach ($b in $boards) {
    $bios = Get-NewestBiosRow $data $b.PartBase
    $ver = ''; $date = ''; $smb = ''; $alts = @(); $gaps = @()
    if ($bios) {
        Save-BiosBat $bios
        $ver = ([string]$bios.version).Trim()
        $date = [DateTime]::ParseExact($bios.releaseDate, 'yyyy-MM-dd', $Inv).ToString('yyyy-MM-dd', $Inv)
        $models = @(Get-BatModel (Get-BiosBatPath $bios))
        $batByCode[$b.PartBase.Substring(7)] = @{ Models = $models; Bios = $bios; Chipset = $b.Chipset; Socket = $b.Socket }
        $key = Get-SmbiosKey $b.Model
        $smb = [string]($models | Where-Object { (Get-SmbiosKey $_) -eq $key } | Select-Object -First 1)
        if (-not $smb) { $smb = [string]($models | Select-Object -First 1) }
        $alts = @($models | Where-Object { $_ -ne $smb })
        if (-not $smb) { $gaps += 'no MB_Model (update.bat not cached or without MB_Model)' }
    } else { $gaps += 'no non-beta BIOS' }
    if ($smb) { $usedSmbios[(Get-SmbiosKey $smb)] = $true }
    $mem = $ManualMemory[$b.ManualUrl]
    if (-not $mem) { $mem = @{ Type = ''; Slots = ''; Max = '' }; $gaps += 'memory: manual not in the static table' }
    $rows.Add([pscustomobject]@{
            vendor = 'EVGA'; model = $b.Model; smbios_product = $smb; chipset = $b.Chipset; socket = $b.Socket
            memory_type = $mem.Type; dimm_slots = $mem.Slots; max_memory_gib = $mem.Max; bios_version = $ver
            bios_date = $date; source_url = $b.ManualUrl; smbios_verified = $(if ($smb) { 'yes' } else { 'no' })
        })
    $src = if ($bios) { 'BIOS from data.json ' + $bios.download } else { 'no BIOS' }
    $notes.Add(('EVGA', $b.Model, $b.PartBase, ($alts -join ' | '), ((@('manual index', $src) + $gaps) -join '; ')) -join "`t")
}

# Variants with no manual of their own: a part number listed in data.json whose BIOS package (same E-code) accepts
# an SMBIOS product that no manual-listed board uses. Their memory facts are not published: left empty.
foreach ($code in @($batByCode.Keys | Sort-Object)) {
    $info = $batByCode[$code]
    $parts = @($data.motherboard | Where-Object {
            $_.family -match $info.Chipset -and ([string]$_.partNumber).Length -ge 11 -and
            ([string]$_.partNumber).Substring(7) -eq $code
        } | ForEach-Object { $_.partNumber } | Sort-Object -Unique |
        Where-Object { $p = $_; -not ($boards | Where-Object { $_.PartBase -eq $p }) })
    foreach ($m in $info.Models) {
        if ($usedSmbios.ContainsKey((Get-SmbiosKey $m)) -or $m -match '^\d{3}-') { continue }
        if ($parts.Count -ne 1) {
            $notes.Add("EVGA`t$m`t`t`tBIOS package of $code accepts '$m' but no unique extra part number; not added")
            continue
        }
        $date = [DateTime]::ParseExact($info.Bios.releaseDate, 'yyyy-MM-dd', $Inv).ToString('yyyy-MM-dd', $Inv)
        $rows.Add([pscustomobject]@{
                vendor = 'EVGA'; model = $m; smbios_product = $m; chipset = $info.Chipset; socket = $info.Socket
                memory_type = ''; dimm_slots = ''; max_memory_gib = ''; bios_version = ([string]$info.Bios.version).Trim()
                bios_date = $date; source_url = $DataUrl; smbios_verified = 'yes'
            })
        $notes.Add(("EVGA`t$m`t$($parts[0])`t`tno manual; name and SMBIOS product from the $code BIOS package check; " +
                'part number from data.json (only non-BIOS downloads listed); memory spec unknown'))
        $usedSmbios[(Get-SmbiosKey $m)] = $true
    }
}

if ($rows.Count -eq 0) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }

# 3. Rows sorted by socket, chipset, model (ordinal), written as UTF-8 without BOM with LF line ends.
$keys = [Collections.Generic.List[string]]::new()
for ($i = 0; $i -lt $rows.Count; $i++) {
    $keys.Add(("{0}`t{1}`t{2}`t{3}" -f $rows[$i].socket, $rows[$i].chipset, $rows[$i].model, $i.ToString('D4', $Inv)))
}
$keys.Sort([StringComparer]::Ordinal)
$out = [Collections.Generic.List[string]]::new()
$out.Add($cols -join "`t")
foreach ($k in $keys) {
    $r = $rows[[int]$k.Substring($k.LastIndexOf("`t") + 1)]
    $out.Add((($cols | ForEach-Object { ([string]$r.$_) -replace '[\t\r\n]', ' ' }) -join "`t"))
}
$enc = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText((Join-Path $OutDir 'evga.tsv'), (($out -join "`n") + "`n"), $enc)
[IO.File]::WriteAllText((Join-Path $OutDir 'evga-notes.tsv'), (($notes -join "`n") + "`n"), $enc)
[IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $enc)
Write-Output ('evga.tsv: {0} boards; as of {1}' -f $rows.Count, $asOf.ToString('yyyy-MM-dd', $Inv))
