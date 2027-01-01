# fetch-asus.ps1 - build asus.tsv (ASUS retail motherboard facts, DEC-113) from official ASUS endpoints.
# Developer tool, never part of Perfy. ASCII only. Fetching needs PowerShell 7 (-SkipHttpErrorCheck); the offline
# rebuild also runs in Windows PowerShell 5.1 (scripts\dev\tests\BoardFetchers.Tests.ps1 runs it in both shells).
#
# Sources (official ASUS only; every response is cached under raw\ by SHA-256 of the URL and reused):
#   list : https://odinapi.asus.com/recent-data/apiv2/SeriesFilterResult  (the API behind the www.asus.com
#          motherboard listing; ROG and end-of-life boards included)
#   spec : https://odinapi.asus.com/recent-data/apiv2/PDTechSpec  (the www.asus.com tech-spec tab; global site,
#          then the US site) or, for ROG boards, https://rog.asus.com/.../spec/ (server-rendered)
#   bios : https://www.asus.com/support/webapi/ProductV2/GetPDBIOS  (the support page's BIOS list); a file with
#          IsRelease=0 is what the page shows as "Beta Version" and is excluded
# Scope: boards whose name (or listing spec) names a chipset of AM4 (A520, B550, X570), AM5, LGA1200, LGA1700 or
# LGA1851; W680, W790 and Q-series boards are out of scope.
# Columns of asus.tsv (the input of cargo xtask facts): vendor, model, smbios_product (the model name as the BIOS
# API writes it, the SMBIOS type 2 product ASUS reports), chipset (from the name, the E suffix kept; the spec wins
# when it names another chipset of the same socket), socket, memory_type, dimm_slots, max_memory_gib, bios_version,
# bios_date (the release date the support page shows), source_url (the product's BIOS support page).
# as_of.txt: the UTC date of the oldest cached BIOS list used (the date the "newest release" was observed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-asus.ps1 [-Refresh] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached board list and BIOS lists first (spec pages are kept), to see new boards and
#              releases; without it, a run resumes from the cache and fetches only what is missing
#   -ParseOnly rebuild asus.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\asus (gitignored): raw\, asus.tsv, asus-notes.tsv, as_of.txt, fetch.log
# At most one request per 1.1 s, a generic User-Agent, no cookies; HTTP 403 or 429 stops the run (the cache is
# kept: re-run later to resume).

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$ParseOnly,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\asus' }
$Inv = [Globalization.CultureInfo]::InvariantCulture
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$script:LastFetch = [DateTime]::MinValue
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

$SocketOf = [ordered]@{
    'A520' = 'AM4'; 'B550' = 'AM4'; 'X570' = 'AM4'
    'A620' = 'AM5'; 'B650' = 'AM5'; 'B650E' = 'AM5'; 'X670' = 'AM5'; 'X670E' = 'AM5'; 'B840' = 'AM5'; 'B850' = 'AM5'
    'X870' = 'AM5'; 'X870E' = 'AM5'
    'H410' = 'LGA1200'; 'B460' = 'LGA1200'; 'H470' = 'LGA1200'; 'Z490' = 'LGA1200'; 'H510' = 'LGA1200'
    'B560' = 'LGA1200'; 'H570' = 'LGA1200'; 'Z590' = 'LGA1200'
    'H610' = 'LGA1700'; 'B660' = 'LGA1700'; 'H670' = 'LGA1700'; 'Z690' = 'LGA1700'; 'B760' = 'LGA1700'
    'H770' = 'LGA1700'; 'Z790' = 'LGA1700'
    'B860' = 'LGA1851'; 'Z890' = 'LGA1851'; 'H810' = 'LGA1851'
}
# Longest names first so that B650E wins over B650.
$ChipsetRegex = '(?<![A-Z0-9])(' + (($SocketOf.Keys | Sort-Object { - $_.Length }, { $_ }) -join '|') + ')(?![0-9])'
$ListUrlFmt = 'https://odinapi.asus.com/recent-data/apiv2/SeriesFilterResult?SystemCode=asus&WebsiteCode=global' +
    '&ProductLevel1Code=motherboards-components&ProductLevel2Code=motherboards&PageSize=100&PageIndex={0}' +
    '&CategoryName=&SeriesName=&SubSeriesName=&Spec=&SubTabName=&Sort=Recommend&siteID=www&sitelang='

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Get-CachePath([string]$Url) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $RawDir ($h.Substring(0, 24) + '.raw')
}

function Get-Cached([string]$Url) {
    # The cached response of $Url, fetched first unless -ParseOnly; $null when absent offline. A 404 is cached
    # as the marker __HTTP404__.
    $p = Get-CachePath $Url
    if (Test-Path -LiteralPath $p) { return [IO.File]::ReadAllText($p, [Text.Encoding]::UTF8) }
    if ($ParseOnly) { return $null }
    $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    $script:LastFetch = [DateTime]::UtcNow
    $r = Invoke-WebRequest -Uri $Url -UserAgent $Ua -TimeoutSec 60 -MaximumRedirection 5 -SkipHttpErrorCheck `
        -Headers @{ 'Accept-Language' = 'en-US,en;q=0.8' }
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1}" -f $code, $Url)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Url. The cache is kept; re-run later to resume." }
    if ($code -eq 404) { [IO.File]::WriteAllText($p, '__HTTP404__', [Text.Encoding]::UTF8); return '__HTTP404__' }
    if ($code -ne 200) { throw "HTTP $code from $Url" }
    $c = [string]$r.Content
    [IO.File]::WriteAllText($p, $c, [Text.Encoding]::UTF8)
    Set-Content -LiteralPath ($p + '.url') -Value $Url -Encoding ascii
    return $c
}

function ConvertFrom-Html([string]$Text) {
    if (-not $Text) { return '' }
    $t = $Text -replace '<br\s*/?>', "`n" -replace '<[^>]+>', ''
    $t = [Net.WebUtility]::HtmlDecode($t)
    ($t -replace '[ \t\xA0]+', ' ').Trim()
}

function Find-Chipset([string]$Text) {
    if (-not $Text) { return $null }
    $m = [regex]::Match($Text.ToUpperInvariant(), $ChipsetRegex)
    if ($m.Success) { return $m.Groups[1].Value }
    return $null
}

function Get-AsusBoardList {
    # Every in-scope board of the official listing (all pages).
    $first = Get-Cached ($ListUrlFmt -f 1)
    if ($null -eq $first) { throw 'The board list is not cached: run without -ParseOnly first.' }
    $j = $first | ConvertFrom-Json
    $pages = [int][Math]::Ceiling([int]$j.Result.TotalCount / 100.0)
    $items = @($j.Result.ProductList)
    if ($pages -ge 2) { foreach ($p in 2..$pages) { $items += (Get-Cached ($ListUrlFmt -f $p) | ConvertFrom-Json).Result.ProductList } }
    $seen = @{}
    foreach ($it in $items) {
        $name = ConvertFrom-Html $it.Name
        $spec = ConvertFrom-Html $it.ModelSpec
        $cs = Find-Chipset $name
        if (-not $cs) { $cs = Find-Chipset $spec }
        if (-not $cs) { continue }
        $key = $name.ToUpperInvariant()
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = 1
        [pscustomobject]@{
            Model = $name; Url = [string]$it.ProductURL; WebPath = ([string]$it.PDWebPath).ToLowerInvariant()
            ModelSpec = $spec
        }
    }
}

function Get-SpecUrlList($Board) {
    if ($Board.Url -match '^https://rog\.asus\.com/') { return @($Board.Url.TrimEnd('/') + '/spec/') }
    $wp = $Board.WebPath
    if (-not $wp) { $wp = ($Board.Url.TrimEnd('/') -split '/')[-1] }
    $base = 'https://odinapi.asus.com/recent-data/apiv2/PDTechSpec?SystemCode=asus&WebSiteCode={0}&ProductWebPath=' +
        $wp + '&siteID=www&sitelang='
    @(($base -f 'global'), ($base -f 'us'))
}

function Test-SpecHasMemory([string]$Content) { $Content -and ($Content -match '(?i)\d\s*x\s*(?:SO-?)?DIMM(?!\.2)') }

function Get-BiosUrl([string]$Model) {
    'https://www.asus.com/support/webapi/ProductV2/GetPDBIOS?website=global&model=' + [uri]::EscapeDataString($Model) +
        '&pdhashedid=&pdid=&cpu=&siteID=www&sitelang='
}

function Get-SpecSection([string]$Content) {
    # The spec sections of a cached page: ordered Title -> plain text.
    $h = [ordered]@{}
    if (-not $Content -or $Content -eq '__HTTP404__') { return $h }
    if ($Content.TrimStart().StartsWith('{')) {
        try { $j = $Content | ConvertFrom-Json } catch { return $h }
        $res = $j.PSObject.Properties['Result']
        if ($res -and $res.Value -and $res.Value.PSObject.Properties['SpecList']) {
            foreach ($s in @($res.Value.SpecList)) {
                $t = ([string]$s.Title).Trim()
                if ($t -and -not $h.Contains($t)) { $h[$t] = ConvertFrom-Html ([string]$s.Content) }
            }
        }
        if ($res -and $res.Value -and $res.Value.PSObject.Properties['SpecHTML'] -and $res.Value.SpecHTML) {
            $h['_html'] = ConvertFrom-Html ([string]$res.Value.SpecHTML)
        }
        return $h
    }
    $parts = [regex]::Split($Content, '<h2[^>]*productSpecItemTitle[^>]*>')
    foreach ($p in $parts | Select-Object -Skip 1) {
        $m = [regex]::Match($p, '^([^<]*)</h2>(.*)$', 'Singleline')
        if (-not $m.Success) { continue }
        $t = ConvertFrom-Html $m.Groups[1].Value
        $body = $m.Groups[2].Value
        $cut = $body.IndexOf('ProductSpecSingle__singleSpecGridRow')
        if ($cut -gt 0) { $body = $body.Substring(0, $cut) }
        if ($t -and -not $h.Contains($t)) { $h[$t] = ConvertFrom-Html $body }
    }
    $h
}

# 1. Refresh: drop the cached list and BIOS responses (spec pages are kept).
if ($Refresh -and -not $ParseOnly) {
    foreach ($u in Get-ChildItem -LiteralPath $RawDir -Filter '*.url') {
        $url = Get-Content -LiteralPath $u.FullName -TotalCount 1
        if ($url -match 'SeriesFilterResult|GetPDBIOS') {
            Remove-Item -LiteralPath $u.FullName, ($u.FullName -replace '\.url$', '') -Force
        }
    }
}

# 2. Board list, then spec and BIOS list per board.
$boards = @(Get-AsusBoardList)
Add-LogLine "boards in scope: $($boards.Count)"
$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url'
$rows = [Collections.Generic.List[string]]::new()
$notes = [Collections.Generic.List[string]]::new()
$rows.Add($cols -join "`t")
$notes.Add(('model', 'spec_source', 'chipset_name', 'chipset_spec', 'newest_beta_excluded', 'gaps') -join "`t")
$asOf = $null
$i = 0
foreach ($b in $boards) {
    $i++
    if ($i % 50 -eq 0) { Write-Verbose "$i / $($boards.Count)" }
    $gaps = @()
    $sec = [ordered]@{}; $specSrc = ''
    foreach ($u in (Get-SpecUrlList $b)) {
        $c = Get-Cached $u
        if ($null -eq $c) { continue }
        $s = Get-SpecSection $c
        if (-not $specSrc) { $sec = $s; $specSrc = $u }
        if (Test-SpecHasMemory $c) { $sec = $s; $specSrc = $u; break }
    }
    $memKey = $sec.Keys | Where-Object { $_ -match '^(?i)memory' } | Select-Object -First 1
    $mem = if ($memKey) { $sec[$memKey] } else { '' }
    if (-not $mem -and $sec.Contains('_html')) { $mem = $sec['_html'] }
    $csKey = $sec.Keys | Where-Object { $_ -match '^(?i)chipset' } | Select-Object -First 1
    $csSpec = if ($csKey) { Find-Chipset $sec[$csKey] } else { $null }
    $csName = Find-Chipset $b.Model
    if (-not $csName -and -not $csSpec) {
        $notes.Add(($b.Model, $specSrc, '', '', '', 'excluded: no chipset in name or spec') -join "`t")
        continue
    }
    # The name keeps the E suffix (B650E, X670E, X870E); the spec wins when it names another chipset of the same
    # socket (R2.0 and R3.0 boards built on another PCH, for example PRIME H510M-A R2.0 = H470). A chipset of another
    # socket is an error of the page: on 2027-01-01 that of ROG STRIX B650E-E GAMING WIFI, an AM5 board, said Z690.
    if ($csName -and $csSpec -and $SocketOf[$csName] -ne $SocketOf[$csSpec]) {
        $gaps += "chipset from name ($csName): the spec names $csSpec, of another socket"
        $chipset = $csName
    } elseif ($csName -and $csSpec -and ($csName -replace 'E$', '') -ne ($csSpec -replace 'E$', '')) {
        $gaps += "chipset from spec ($csSpec) not name ($csName)"
        $chipset = $csSpec
    } elseif ($csName) { $chipset = $csName } else { $chipset = $csSpec }
    $socket = $SocketOf[$chipset]

    $dimm = ''; $max = ''; $mtype = ''
    $m = [regex]::Match($mem, '(?i)(\d+)\s*x\s*(?:DDR[45]\s*)?(?:SO-?|U-?)?DIMM(?!\.2)')
    if ($m.Success) { $dimm = $m.Groups[1].Value }
    $m = [regex]::Match($mem, '(?i)max(?:imum)?\.?\s*(?:memory\s*size\s*:?\s*)?(?:capacity\s*(?:of\s*)?)?(?:up\s*to\s*)?(\d+)\s*GB')
    if ($m.Success) { $max = $m.Groups[1].Value }
    $m = [regex]::Match($mem, 'DDR([45])')
    if ($m.Success) { $mtype = 'DDR' + $m.Groups[1].Value }
    elseif ($b.Model -match '(?i)\bD4\b') { $mtype = 'DDR4' }
    elseif ($b.ModelSpec -match 'DDR([45])') { $mtype = 'DDR' + $Matches[1] }
    elseif ($socket -in 'AM4', 'LGA1200') { $mtype = 'DDR4'; $gaps += 'memory_type from socket (DDR4-only platform)' }
    elseif ($socket -in 'AM5', 'LGA1851') { $mtype = 'DDR5'; $gaps += 'memory_type from socket (DDR5-only platform)' }
    if (-not $mem) { $gaps += 'no memory spec' }
    if (-not $dimm) { $gaps += 'dimm_slots' }
    if (-not $max) { $gaps += 'max_memory' }

    $biosVer = ''; $biosDate = ''; $smb = ''; $betaNote = ''
    $biosUrl = Get-BiosUrl $b.Model
    $bc = Get-Cached $biosUrl
    if ($bc -and $bc -ne '__HTTP404__') {
        $fetched = (Get-Item -LiteralPath (Get-CachePath $biosUrl)).LastWriteTimeUtc.Date
        if ($null -eq $asOf -or $fetched -lt $asOf) { $asOf = $fetched }
        $bj = $bc | ConvertFrom-Json
        if ($bj.Status -eq 'SUCCESS' -and $bj.Result) {
            $smb = ([string]$bj.Result.Model).Trim()
            $files = @(@($bj.Result.Obj | Where-Object { $_.Name -eq 'BIOS' }) | ForEach-Object { $_.Files } | Where-Object { $_ })
            $sorted = @($files | Sort-Object { [DateTime]::ParseExact($_.ReleaseDate, 'yyyy/MM/dd', $Inv) }, Version -Descending)
            $rel = @($sorted | Where-Object { $_.IsRelease -eq '1' -and ("$($_.Title) $($_.Version)" -notmatch '(?i)beta') })
            if ($rel.Count) {
                $biosVer = [string]$rel[0].Version
                $biosDate = [DateTime]::ParseExact($rel[0].ReleaseDate, 'yyyy/MM/dd', $Inv).ToString('yyyy-MM-dd', $Inv)
            } else { $gaps += 'no release BIOS' }
            if ($sorted.Count -and $sorted[0].IsRelease -ne '1') { $betaNote = "$($sorted[0].Version) $($sorted[0].ReleaseDate)" }
        } else { $gaps += 'BIOS API failure' }
    } else { $gaps += 'BIOS not fetched' }
    if (-not $smb) { $smb = $b.Model.ToUpperInvariant() }

    $src = $b.Url.TrimEnd('/') + '/helpdesk_bios/'
    $vals = 'ASUS', $b.Model, $smb, $chipset, $socket, $mtype, $dimm, $max, $biosVer, $biosDate, $src
    $rows.Add((($vals | ForEach-Object { ([string]$_) -replace '[\t\r\n]', ' ' }) -join "`t"))
    $notes.Add(($b.Model, $specSrc, $csName, $csSpec, $betaNote, ($gaps -join '; ')) -join "`t")
}

if ($rows.Count -le 1) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }
$enc = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText((Join-Path $OutDir 'asus.tsv'), (($rows -join "`n") + "`n"), $enc)
[IO.File]::WriteAllText((Join-Path $OutDir 'asus-notes.tsv'), (($notes -join "`n") + "`n"), $enc)
if ($null -ne $asOf) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $enc)
}
Write-Output ('asus.tsv: {0} boards; as of {1}' -f ($rows.Count - 1), $(if ($asOf) { $asOf.ToString('yyyy-MM-dd', $Inv) } else { '-' }))
