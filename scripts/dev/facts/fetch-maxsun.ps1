# fetch-maxsun.ps1 - build maxsun.tsv (Maxsun retail motherboard facts, DEC-113) from the official Maxsun sites.
# Developer tool, never part of Perfy. ASCII only: Chinese text is matched with \uXXXX regex escapes. Fetching needs
# PowerShell 7 (-SkipHttpErrorCheck); the offline rebuild (-ParseOnly) also runs in Windows PowerShell 5.1
# (scripts\dev\tests\MaxsunFetcher.Tests.ps1 runs it in both shells). The Chinese pages are GBK, read as GB18030
# (built into .NET Framework; PowerShell 7 registers CodePagesEncodingProvider).
#
# Sources (official Maxsun only; every response is cached as bytes under raw\, file name = the first 32 hexadecimal
# digits of SHA-256 of the URL + .raw, and reused):
#   www.maxsun.com.cn (Chinese site, GBK pages)
#     list : down/mb/intel/[N.html], down/mb/amd/[N.html] (the motherboard driver and BIOS download lists)
#     bios : each board's download page: BIOS table with version and date (MM/DD/YYYY or YYYY/MM/DD); a beta is
#            marked in the version or description cell and is excluded
#     spec : list.php?catid=25|124|38[&page=N] (product lists) -> product pages (spec row for memory; the link
#            a.qudongxiazai names the board's download page, which is read too when the download lists lack it)
#   www.maxsun.com (English Shopify store, UTF-8)
#     list : products.json?limit=250&page=N (the store's catalogue JSON)
#     spec : products/<handle> (spec text such as "Memory 2x DDR4 DIMM slots; up to 64GB")
# Scope: boards whose name names a chipset of AM4 (A520, B550, X570), AM5, LGA1200, LGA1700 or LGA1851 (W480, W580,
# W680 and W880 included). One download page may list several boards ("MS-A/MS-B", "B760ITX D5/D5 WIFI"): one row
# each, a variant name kept only when the English catalogue lists it. A model on several pages keeps the page with
# the newest release. Boards only in the English store get a row without BIOS. A download-list entry whose name
# states no chipset at all (SoC boards) is left out and named in maxsun-notes.tsv.
# Columns of maxsun.tsv (the input of cargo xtask facts), sorted by socket, chipset, model (ordinal): vendor, model
# (the download page title, Chinese series names replaced by Maxsun's English ones: Challenger, Terminator,
# Avenger, Milestone), smbios_product, chipset, socket, memory_type (D4/D5 in the name, then the spec pages, then
# the download page, then the socket when it supports one generation only), dimm_slots, max_memory_gib (CN spec,
# then English spec), bios_version and bios_date (newest non-beta release), source_url (the download page, or the
# store page), smbios_verified.
# smbios_product: Maxsun boards report the SMBIOS manufacturer "MAXSUN". The type 2 product of seven boards was read
# from their official BIOS images (download.maxsun.com.cn, AMI Aptio SMBIOS strings in the DXE volume, read on
# 2026-10-06): they are $VerifiedSmbios, written with smbios_verified = yes. Three differ from the model name. For
# the other LGA1700, AM5 and LGA1851 boards outside the Milestone series with a single model in the name, the
# convention those images show (the model name with the English series name, without the board revision "Vn" or
# "(Model Ver:Vn)") gives smbios_product, with smbios_verified = no. Other boards get an empty smbios_product
# (older boards report pinyin codes such as MS-TZZ or SK-LCB) and smbios_verified = no.
# as_of.txt: the UTC date of the oldest cached download page whose BIOS release is used (the date the "newest
# release" was observed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-maxsun.ps1 [-Refresh] [-SkipStore] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached lists (CN download and product lists, store catalogue) and the cached download
#              pages first (product and store spec pages are kept; delete raw\ for a full refresh), to see new
#              boards and releases; without it, a run resumes from the cache and fetches only what is missing
#   -SkipStore leave the English store out, for a day on which it refuses the requests: nothing is asked of
#              www.maxsun.com and its cached pages are not read. The BIOS releases all come from the Chinese site.
#              What only the store states comes from the committed file (-Committed): a board that has no download
#              page keeps its row, without its BIOS release if it had one (this run did not see that release), and
#              a variant name ("D5/D5 WIFI") counts when the file lists it.
#              cargo xtask facts keeps the committed slot counts and maximums that the Chinese pages do not state.
#              maxsun-notes.tsv says that the store was left out.
#   -Committed the committed boards.tsv, by default crates\perfy-analyze\data\boards.tsv of this repository
#   -ParseOnly rebuild maxsun.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\maxsun (gitignored): raw\, maxsun.tsv, maxsun-notes.tsv, as_of.txt,
#              fetch.log
# At most one request per 1.1 s, a generic User-Agent, no cookies, no Referer; HTTP 403 or 429 stops the run (the
# cache is kept: re-run later to resume). About 500 requests (10 minutes) for a run from an empty cache.

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$SkipStore,
    [switch]$ParseOnly,
    [string]$Committed = '',
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\maxsun' }
if ($Committed -eq '') { $Committed = Join-Path $PSScriptRoot '..\..\..\crates\perfy-analyze\data\boards.tsv' }
if (-not $ParseOnly -and $PSVersionTable.PSVersion.Major -lt 7) {
    throw 'Fetching needs PowerShell 7 (pwsh; Invoke-WebRequest -SkipHttpErrorCheck). -ParseOnly also runs in Windows PowerShell 5.1.'
}
# GB18030 is built into .NET Framework; .NET (PowerShell 7) needs the code pages provider.
$codePages = 'System.Text.CodePagesEncodingProvider' -as [type]
if ($null -ne $codePages) { [Text.Encoding]::RegisterProvider($codePages::Instance) }
$Gbk = [Text.Encoding]::GetEncoding('GB18030')
$Utf8 = [Text.UTF8Encoding]::new($false)
$Inv = [Globalization.CultureInfo]::InvariantCulture
$Base = 'https://www.maxsun.com.cn/'
$ShopBase = 'https://www.maxsun.com/'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$script:LastFetch = [DateTime]::MinValue
$script:Offline = [bool]$ParseOnly
$script:ListUrls = [Collections.Generic.List[string]]::new()
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

$SocketOf = [ordered]@{
    'A520' = 'AM4'; 'B550' = 'AM4'; 'X570' = 'AM4'
    'A620' = 'AM5'; 'B650' = 'AM5'; 'B650E' = 'AM5'; 'X670' = 'AM5'; 'X670E' = 'AM5'; 'B840' = 'AM5'; 'B850' = 'AM5'
    'X870' = 'AM5'; 'X870E' = 'AM5'
    'H410' = 'LGA1200'; 'B460' = 'LGA1200'; 'H470' = 'LGA1200'; 'Z490' = 'LGA1200'; 'W480' = 'LGA1200'
    'H510' = 'LGA1200'; 'B560' = 'LGA1200'; 'H570' = 'LGA1200'; 'Z590' = 'LGA1200'; 'W580' = 'LGA1200'
    'H610' = 'LGA1700'; 'B660' = 'LGA1700'; 'H670' = 'LGA1700'; 'Z690' = 'LGA1700'; 'B760' = 'LGA1700'
    'H770' = 'LGA1700'; 'Z790' = 'LGA1700'; 'W680' = 'LGA1700'
    'H810' = 'LGA1851'; 'B860' = 'LGA1851'; 'Z890' = 'LGA1851'; 'W880' = 'LGA1851'
}
# Longest names first so that B650E wins over B650.
$ChipsetRegex = '(?<![A-Za-z0-9])(' + (($SocketOf.Keys | Sort-Object { - $_.Length }, { $_ }) -join '|') + ')(?![0-9])'
# Any desktop chipset name, in scope or not: a list entry without one is a SoC board (named in the notes).
$AnyChipsetRegex = '(?<![A-Z0-9])[ABHQWXZ]\d{2,3}[A-Z]?(?![0-9])'
# Chinese series names -> the English names Maxsun uses (its CN pages pair them, e.g. "Milestone(...)").
$SeriesMap = [ordered]@{
    '\u6311\u6218\u8005' = 'Challenger'   # tiaozhanzhe
    '\u7ec8\u7ed3\u8005' = 'Terminator'   # zhongjiezhe
    '\u590d\u4ec7\u8005' = 'Avenger'      # fuchouzhe
    '\u91cc\u7a0b\u7891' = 'Milestone'    # lichengbei
}
# SMBIOS type 2 products read from official Maxsun BIOS images on 2026-10-06 (download.maxsun.com.cn; AMI Aptio,
# SMBIOS strings in the LZMA DXE volume; manufacturer "MAXSUN"), keyed by model. smbios_verified = yes.
$VerifiedSmbios = @{
    'MS-B760M GAMING WIFI ACE D4'        = 'MS-B760M GAMING WIFI ACE D4'
    'MS-Challenger B760M-F'              = 'MS-Challenger B760M-F'
    'MS-Terminator B760M D4'             = 'MS-Terminator B760M D4'
    'MS-Challenger B650M (Model Ver:V3)' = 'MS-Challenger B650M'
    'MS-Milestone H610M 2.5G'            = 'MS-METERSTONE H610M 2.5G'
    'MS-Milestone B760M D5'              = 'SK-LCB B760M'
    'MS-Challenger H510M V3'             = 'MS-TZZ H510M'
}

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Get-CachePath([string]$Url) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $RawDir ($h.Substring(0, 32) + '.raw')
}

function Get-Page([string]$Url, [Text.Encoding]$Encoding) {
    # The cached response of $Url decoded with $Encoding, fetched first unless offline; $null when absent offline
    # or when the server answers neither 200 nor 403/429 (not cached: the next run retries it). With -SkipStore,
    # $null for every address of the store, whoever links to it.
    if ($SkipStore -and $Url.StartsWith($ShopBase, [StringComparison]::OrdinalIgnoreCase)) { return $null }
    $p = Get-CachePath $Url
    if (Test-Path -LiteralPath $p) { return $Encoding.GetString([IO.File]::ReadAllBytes($p)) }
    if ($script:Offline) { return $null }
    $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    $script:LastFetch = [DateTime]::UtcNow
    # With -SkipStore no redirect is followed, since it could lead to the store: the page then counts as not cached.
    $hops = @{ MaximumRedirection = 3 }
    if ($SkipStore) { $hops = @{ MaximumRedirection = 0; ErrorAction = 'SilentlyContinue' } }
    $r = Invoke-WebRequest -Uri $Url -UserAgent $Ua -TimeoutSec 60 -SkipHttpErrorCheck @hops
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1}" -f $code, $Url)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Url. The cache is kept; re-run later to resume." }
    if ($code -ne 200) { return $null }
    $bytes = $r.RawContentStream.ToArray()
    [IO.File]::WriteAllBytes($p + '.part', $bytes)
    Move-Item -LiteralPath ($p + '.part') -Destination $p -Force
    return $Encoding.GetString($bytes)
}

function Get-ListPage([string]$Url, [Text.Encoding]$Encoding) {
    # A list page: its URL is remembered so that -Refresh can drop it.
    $script:ListUrls.Add($Url)
    Get-Page $Url $Encoding
}

function ConvertTo-Text([string]$Html) {
    $t = [regex]::Replace($Html, '(?is)<br\s*/?>', ' ')
    $t = [regex]::Replace($t, '(?s)<[^>]*>', ' ')
    $t = [Net.WebUtility]::HtmlDecode($t)
    $t = $t -replace '[\u00a0\u3000]', ' '
    # Roman numeral characters used in some names (e.g. 'ACE D4 II') -> ASCII.
    $t = $t -replace '[\u2161\u2171]', 'II' -replace '[\u2162\u2172]', 'III' -replace '[\u2160\u2170]', 'I'
    ([regex]::Replace($t, '\s+', ' ')).Trim()
}

function Get-AbsUrl([string]$Href) {
    $h = [Net.WebUtility]::HtmlDecode($Href.Trim())
    if ($h -match '^https?://') { return ($h -replace '^http://', 'https://') }
    $Base + $h.TrimStart('/')
}

function Get-NormalModel([string]$Name) {
    $m = ConvertTo-Text $Name
    # "Chinese(English)" -> English; "English(Chinese)" -> English (full-width or ASCII parentheses).
    $m = [regex]::Replace($m, '[\u4e00-\u9fff]+\s*[\uff08(]\s*([A-Za-z][A-Za-z ]*?)\s*[\uff09)]', '$1 ')
    $m = [regex]::Replace($m, '([A-Za-z])\s*[\uff08(]\s*[\u4e00-\u9fff]+\s*[\uff09)]', '$1 ')
    foreach ($k in $SeriesMap.Keys) { $m = [regex]::Replace($m, $k, $SeriesMap[$k] + ' ') }
    $m = $m -replace '\uff08', ' (' -replace '\uff09', ')' -replace '\uff1a', ':'
    $m = [regex]::Replace($m, '\s+', ' ').Trim()
    $m = $m -replace '\s*\.\.$', ''
    $m -replace '\s+\)', ')'
}

# Matching key: the board revision forms "(Model Ver:V3)", "(Mode Ver:V3)", "(Ver.V3)" and " V3" are unified.
function Get-Key([string]$Model) {
    $k = [regex]::Replace($Model, '(?i)\s*\((?:Model|Mode)?\s*Ver[.:]\s*(V\d+)\)', ' $1')
    [regex]::Replace($k.ToUpperInvariant(), '[^A-Z0-9]', '')
}

function Get-KeyNoRev([string]$Model) { (Get-Key $Model) -replace 'V\d+$', '' }

function Find-Chipset([string]$Model) {
    $m = [regex]::Match($Model.ToUpperInvariant(), $ChipsetRegex)
    if ($m.Success) { return $m.Groups[1].Value }
    $null
}

function Get-ListEntry([string]$Html, [string]$Kind) {
    $pat = '(?s)<a href="([^"]+)"[^>]*data-url1="[^"]*"[^>]*>([^<]+)</a>'
    if ($Kind -eq 'down') { $pat = '(?s)<span class="newstitle"><a href="([^"]+)"[^>]*>(.*?)</a>' }
    foreach ($m in [regex]::Matches($Html, $pat)) {
        [pscustomobject]@{ Url = (Get-AbsUrl $m.Groups[1].Value); Title = (Get-NormalModel $m.Groups[2].Value) }
    }
}

function Get-LastPage([string]$Html, [string]$Pattern) {
    $max = 1
    foreach ($m in [regex]::Matches($Html, $Pattern)) { $n = [int]$m.Groups[1].Value; if ($n -gt $max) { $max = $n } }
    $max
}

function Select-UniqueUrl($Item) {
    # The entries with distinct URLs, sorted by URL (ordinal, the same in both shells).
    $seen = @{}
    $list = [Collections.Generic.List[object]]::new()
    foreach ($e in $Item) { if (-not $seen.ContainsKey($e.Url)) { $seen[$e.Url] = 1; $list.Add($e) } }
    if ($list.Count -eq 0) { return }
    $keys = [string[]]@($list | ForEach-Object { $_.Url })
    # Sort an index array: PowerShell passes a copy of an object[] argument, so the items would stay unsorted.
    $idx = [int[]](0..($list.Count - 1))
    [Array]::Sort($keys, $idx, [StringComparer]::Ordinal)
    foreach ($n in $idx) { $list[$n] }
}

function Get-DownloadEntry {
    # Every entry of the CN motherboard download lists (Intel and AMD, all pages).
    foreach ($cat in @('intel', 'amd')) {
        $first = Get-ListPage "${Base}down/mb/$cat/" $Gbk
        if (-not $first) { Add-LogLine "no list page down/mb/$cat/"; continue }
        $last = Get-LastPage $first "down/mb/$cat/(\d+)\.html"
        Get-ListEntry $first 'down'
        for ($p = 2; $p -le $last; $p++) {
            $h = Get-ListPage "${Base}down/mb/$cat/$p.html" $Gbk
            if ($h) { Get-ListEntry $h 'down' }
        }
    }
}

function Get-ProductEntry {
    # Every entry of the CN product lists (motherboard categories 25, 124 and 38, all pages).
    foreach ($cat in @(25, 124, 38)) {
        $first = Get-ListPage "${Base}list.php?catid=$cat" $Gbk
        if (-not $first) { continue }
        $last = Get-LastPage $first "list\.php\?catid=$cat&(?:amp;)?page=(\d+)"
        Get-ListEntry $first 'prod'
        for ($p = 2; $p -le $last; $p++) {
            $h = Get-ListPage "${Base}list.php?catid=$cat&page=$p" $Gbk
            if ($h) { Get-ListEntry $h 'prod' }
        }
    }
}

function Get-ShopEntry {
    # Every motherboard of the English store catalogue whose name states an in-scope chipset.
    for ($p = 1; $p -le 20; $p++) {
        $j = Get-ListPage "${ShopBase}products.json?limit=250&page=$p" $Utf8
        if (-not $j) { break }
        $ps = @(($j | ConvertFrom-Json).products)
        if ($ps.Count -eq 0) { break }
        foreach ($x in $ps) {
            $title = ConvertTo-Text ([string]$x.title)
            if ($x.product_type -notmatch '^Motherboards?$' -and $x.product_type -ne '') { continue }
            if (-not (Find-Chipset $title)) { continue }
            [pscustomobject]@{ Url = "${ShopBase}products/$($x.handle)"; Title = $title }
        }
    }
}

function ConvertTo-IsoDate([string]$Text) {
    $t = $Text.Trim()
    $m = [regex]::Match($t, '^(\d{4})\s*[-/.\u5e74]\s*(\d{1,2})\s*[-/.\u6708]\s*(\d{1,2})')
    if ($m.Success) { $y = [int]$m.Groups[1].Value; $mo = [int]$m.Groups[2].Value; $d = [int]$m.Groups[3].Value }
    else {
        $m = [regex]::Match($t, '^(\d{1,2})\s*[-/.]\s*(\d{1,2})\s*[-/.]\s*(\d{4})')
        if ($m.Success) {
            $a = [int]$m.Groups[1].Value; $b = [int]$m.Groups[2].Value; $y = [int]$m.Groups[3].Value
            if ($a -gt 12) { $d = $a; $mo = $b } else { $mo = $a; $d = $b }   # Maxsun writes MM/DD/YYYY
        } else {
            $m = [regex]::Match($t, '^(20\d{2})(\d{2})(\d{2})$')
            if (-not $m.Success) { return $null }
            $y = [int]$m.Groups[1].Value; $mo = [int]$m.Groups[2].Value; $d = [int]$m.Groups[3].Value
        }
    }
    if ($mo -lt 1 -or $mo -gt 12 -or $d -lt 1 -or $d -gt 31 -or $y -lt 2015 -or $y -gt 2035) { return $null }
    try { return ([datetime]::new($y, $mo, $d)).ToString('yyyy-MM-dd', $Inv) } catch { return $null }
}

function Get-BoardBody([string]$Html) {
    # Content after the board's own <h1> (the last h1 of the page; earlier h1 are menu headings).
    $ms = [regex]::Matches($Html, '(?is)<h1>(.*?)</h1>')
    if ($ms.Count -eq 0) { return @{ Model = $null; Body = $Html } }
    $last = $ms[$ms.Count - 1]
    @{ Model = (Get-NormalModel $last.Groups[1].Value); Body = $Html.Substring($last.Index) }
}

function Get-BiosRow([string]$Body) {
    # BIOS table: from "BIOS update" or "BIOS version" up to the "related (drivers)" section.
    $start = [regex]::Match($Body, 'BIOS\s*(?:\u66f4\u65b0|\u7248\u672c)')
    if (-not $start.Success) { return }
    $seg = $Body.Substring($start.Index)
    $end = [regex]::Match($seg, '\u76f8\u5173')
    if ($end.Success) { $seg = $seg.Substring(0, $end.Index) }
    foreach ($tr in [regex]::Matches($seg, '(?is)<tr[^>]*>(.*?)</tr>')) {
        $cells = @([regex]::Matches($tr.Groups[1].Value, '(?is)<td[^>]*>(.*?)</td>') | ForEach-Object { ConvertTo-Text $_.Groups[1].Value })
        if ($cells.Count -lt 2) { continue }
        $date = ConvertTo-IsoDate $cells[1]
        if (-not $date) { continue }
        $ver = $cells[0]
        # Beta: "beta" or ceshi (test) in the version cell, or "beta" / ceshiban (test version) in the description.
        $beta = ($ver -match '(?i)beta|\u6d4b\u8bd5') -or (($cells.Count -ge 3) -and ($cells[2] -match '(?i)\bbeta\b|\u6d4b\u8bd5\u7248'))
        [pscustomobject]@{ Version = ($ver -replace '\s+', ''); Date = $date; Beta = $beta }
    }
}

function Get-CnSpec([string]$Html) {
    # Product page: the memory (neicun) spec row and the link to the board's download page.
    $spec = @{ Mem = $null; DownUrl = $null; Url = $null }
    foreach ($ul in [regex]::Matches($Html, '(?is)<ul>\s*<li>(.*?)</li>\s*<li>(.*?)</li>\s*</ul>')) {
        $k = ConvertTo-Text $ul.Groups[1].Value
        if ($k -match '^\u5185\u5b58' -and -not $spec.Mem) { $spec.Mem = ConvertTo-Text $ul.Groups[2].Value }
    }
    $m = [regex]::Match($Html, '(?is)<a class="qudongxiazai" href="([^"]+)"')
    if ($m.Success) { $spec.DownUrl = Get-AbsUrl $m.Groups[1].Value }
    $spec
}

function Get-ShopSpec([string]$Html) {
    $t = [regex]::Replace($Html, '(?is)<(script|style)[^>]*>.*?</\1>', ' ')
    $t = ConvertTo-Text $t
    $m = [regex]::Match($t, '(?i)Memory\s+(\d\s*x\s*(?:DDR\s*[45]\s*)?(?:SO-?)?DIMM.{0,200})')
    if (-not $m.Success) { $m = [regex]::Match($t, '(?i)Memory\s+(.{0,40}DDR\s*[45].{0,200})') }
    $mem = $null
    if ($m.Success) { $mem = $m.Groups[1].Value }
    @{ Mem = $mem; Url = $null; Title = $null }
}

function Get-MemoryFact([string]$Mem) {
    $r = @{ Type = ''; Slots = ''; Max = '' }
    if (-not $Mem) { return $r }
    if ($Mem -match '(?i)DDR\s*([45])') { $r.Type = 'DDR' + $Matches[1] }
    # Slots: "2 x DDR4 DIMM", "2x DIMM", "4 (ge) DDR5", or shuangchacao (dual slots).
    $m = [regex]::Match($Mem, '(?i)(?<![0-9.])(\d)\s*[x\u00d7*\u4e2a]?\s*(?:DDR\s*[45]\s*)?(?:SO-?|U-?)?(?:DIMM|DDR)')
    if ($m.Success) { $r.Slots = $m.Groups[1].Value }
    elseif ($Mem -match 'DDR\s*[45]\s*\u53cc\u63d2\u69fd') { $r.Slots = '2' }
    # Capacity: zuida / zuigao (maximum) ... NG or NT, or "up to NGB" / "max NGB".
    $m = [regex]::Match($Mem, '\u6700[\u5927\u9ad8][^0-9]{0,12}(\d+)\s*(G|T)')
    if (-not $m.Success) { $m = [regex]::Match($Mem, '(?i)(?:up to|max\w*)[^0-9.]{0,30}?(\d+)\s*(G|T)B') }
    if ($m.Success) {
        $r.Max = $m.Groups[1].Value
        if ($m.Groups[2].Value -ieq 'T') { $r.Max = [string]([int]$m.Groups[1].Value * 1024) }
    }
    $r
}

function Get-SmbiosProduct([string]$Model, [string]$Socket) {
    # @(product, smbios_verified): read from a BIOS image, else the Maxsun convention where it is known to hold.
    if ($VerifiedSmbios.ContainsKey($Model)) { return @($VerifiedSmbios[$Model], 'yes') }
    if ($Socket -notin @('LGA1700', 'AM5', 'LGA1851')) { return @('', 'no') }
    if ($Model -match '/|Milestone|^SK|[^\x20-\x7e]' -or $Model -notmatch '^MS-') { return @('', 'no') }
    $p = [regex]::Replace($Model, '(?i)\s*\((?:Model|Mode)?\s*Ver[.:]\s*V\d+\)', '')
    $p = $p -replace '\s+V\d+$', ''
    @($p.Trim(), 'no')
}

function Get-ProductKey([string]$Model, [string]$Product) {
    # The board's product as cargo xtask facts stores it (the model when there is none), without case or white space.
    $p = $Product
    if (-not $p) { $p = $Model }
    ($p -replace '\s+', '').ToUpperInvariant()
}

function Get-CommittedBoard([string]$Path) {
    # The Maxsun rows of the committed boards.tsv by product key: vendor, product, chipset, socket, memory type,
    # slots, maximum, BIOS version, BIOS date, product_verified ("-" = not stated).
    $rows = @{}
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        $f = $line.Split("`t")
        if ($f[0] -ceq 'Maxsun' -and $f.Count -eq 10) { $rows[(Get-ProductKey '' $f[1])] = $f }
    }
    if ($rows.Count -eq 0) { throw "-SkipStore needs the committed Maxsun rows, and $Path has none: nothing was written." }
    $rows
}

function Test-KnownVariant([string]$Model) {
    # Whether a board of that exact name exists: in the store's catalogue, or with -SkipStore in the committed file.
    if (-not $SkipStore) { return $shopByKey.ContainsKey((Get-Key $Model)) }
    $chip = Find-Chipset $Model
    if (-not $chip) { return $false }
    $smb = Get-SmbiosProduct $Model $SocketOf[$chip]
    $committedRows.ContainsKey((Get-ProductKey $Model $smb[0]))
}

function Get-Clip([string]$Text, [int]$Length) {
    $t = $Text -replace '[\t\r\n]', ' '
    if ($t.Length -gt $Length) { return $t.Substring(0, $Length) }
    $t
}

function Expand-Variant([string]$Title) {
    # "MS-Challenger B760ITX D5/D5 WIFI" -> board names. Candidates for each "/" part are built in several ways and
    # kept only when that exact board is known (Test-KnownVariant); the first part is always kept.
    $parts = @($Title -split '\s*/\s*')
    $first = $parts[0].Trim()
    $first
    $bt = @($first -split ' ')
    for ($n = 1; $n -lt $parts.Count; $n++) {
        $s = $parts[$n].Trim()
        if (-not $s) { continue }
        $st = @($s -split ' ')
        $cands = [Collections.Generic.List[string]]::new()
        $idx = [array]::IndexOf($bt, $st[0])
        if ($idx -ge 1) { $cands.Add((@($bt[0..($idx - 1)]) + $st) -join ' ') }
        $cands.Add("$first $s")
        if ($bt.Count -gt 1) { $cands.Add((@($bt[0..($bt.Count - 2)]) + $st) -join ' ') }
        if ($first -match '^(.*)\s+(V\d+)$') { $cands.Add("$($Matches[1]) $s") }
        $hit = $null
        foreach ($c in $cands) { if (Test-KnownVariant $c) { $hit = $c; break } }
        if ($hit) { $hit } else { $script:VariantMisses.Add("$Title -> $s") }
    }
}

$committedRows = @{}
if ($SkipStore) { $committedRows = Get-CommittedBoard $Committed }

# 1. Refresh: drop the cached lists and the download pages they name (spec pages are kept).
if ($Refresh -and -not $ParseOnly) {
    $script:Offline = $true
    $old = @(Get-DownloadEntry)
    $null = @(Get-ProductEntry)
    if (-not $SkipStore) { $null = @(Get-ShopEntry) }
    $script:Offline = $false
    $drop = @($script:ListUrls) + @($old | ForEach-Object { $_.Url })
    foreach ($u in $drop) { Remove-Item -LiteralPath (Get-CachePath $u) -Force -ErrorAction SilentlyContinue }
    Add-LogLine "refresh: dropped $($drop.Count) cached lists and download pages"
}

# 2. Lists.
$downAll = @(Get-DownloadEntry)
if ($downAll.Count -eq 0) { throw 'The CN download lists are not cached and could not be fetched: no board, nothing written.' }
$downScope = @(Select-UniqueUrl @($downAll | Where-Object { Find-Chipset $_.Title }))
$prodAll = @(Get-ProductEntry)
$prodScope = @(Select-UniqueUrl @($prodAll | Where-Object { Find-Chipset $_.Title }))
$shopScope = @()
if (-not $SkipStore) { $shopScope = @(Select-UniqueUrl @(Get-ShopEntry)) }
Add-LogLine ("lists: CN download entries {0} (in scope {1}), CN product entries {2} (in scope {3}), store boards in scope {4}" -f
    $downAll.Count, $downScope.Count, $prodAll.Count, $prodScope.Count, $shopScope.Count)

# 3. Spec pages (fetched when missing), indexed by download page and by model key.
$specByDown = @{}; $specByKey = @{}
$i = 0
foreach ($e in $prodScope) {
    $i++
    if ($i % 25 -eq 0) { Write-Verbose "CN product pages $i / $($prodScope.Count)" }
    $h = Get-Page $e.Url $Gbk
    if (-not $h) { continue }
    $s = Get-CnSpec $h; $s.Url = $e.Url
    if ($s.DownUrl) { $specByDown[$s.DownUrl] = $s }
    $specByKey[(Get-Key $e.Title)] = $s
    # A download page that the lists no longer name (two AM4 boards on 2027-01-01).
    if ($s.DownUrl -and $s.DownUrl.StartsWith($Base) -and @($downScope | Where-Object { $_.Url -ceq $s.DownUrl }).Count -eq 0) {
        $downScope += [pscustomobject]@{ Url = $s.DownUrl; Title = $e.Title }
    }
}
$shopByKey = @{}; $shopByKeyNoRev = @{}
$i = 0
foreach ($e in $shopScope) {
    $i++
    if ($i % 25 -eq 0) { Write-Verbose "store pages $i / $($shopScope.Count)" }
    $h = Get-Page $e.Url $Utf8
    if (-not $h) { continue }
    $s = Get-ShopSpec $h; $s.Url = $e.Url; $s.Title = $e.Title
    $shopByKey[(Get-Key $e.Title)] = $s
    $nr = Get-KeyNoRev $e.Title
    if (-not $shopByKeyNoRev.ContainsKey($nr)) { $shopByKeyNoRev[$nr] = $s }
}

# 4. Download pages (fetched when missing): one record per board name.
$script:VariantMisses = [Collections.Generic.List[string]]::new()
$records = [Collections.Generic.List[object]]::new()
$notes = [Collections.Generic.List[string]]::new()
$notes.Add((@('model', 'source_url', 'note') -join "`t"))
if ($SkipStore) { $notes.Add("(every board)`t$ShopBase`tthe store was left out (-SkipStore): what only it states comes from the committed file") }
$asOfByUrl = @{}
foreach ($e in @(Select-UniqueUrl @($downAll | Where-Object { -not (Find-Chipset $_.Title) }))) {
    if ($e.Title.ToUpperInvariant() -notmatch $AnyChipsetRegex) { $notes.Add("$($e.Title)`t$($e.Url)`tleft out: no chipset in the name (SoC board)") }
}
$i = 0
foreach ($e in $downScope) {
    $i++
    if ($i % 25 -eq 0) { Write-Verbose "CN download pages $i / $($downScope.Count)" }
    $h = Get-Page $e.Url $Gbk
    if (-not $h) { $notes.Add("$($e.Title)`t$($e.Url)`tpage not cached"); continue }
    $b = Get-BoardBody $h
    $title = $e.Title
    if ($b.Model) { $title = $b.Model }
    $bios = @(Get-BiosRow $b.Body)
    # The newest non-beta release; on equal dates the first table row (the table lists the newest first).
    $pick = $null
    foreach ($x in $bios) {
        if ($x.Beta) { continue }
        if ($null -eq $pick -or [string]::CompareOrdinal($x.Date, $pick.Date) -gt 0) { $pick = $x }
    }
    $ver = ''; $date = ''
    if ($pick) {
        $ver = $pick.Version; $date = $pick.Date
        $asOfByUrl[$e.Url] = (Get-Item -LiteralPath (Get-CachePath $e.Url)).LastWriteTimeUtc.Date
        if ($ver -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]*$') {
            $notes.Add("$title`t$($e.Url)`tbios_version $ver has characters outside A-Z a-z 0-9 . _ - (cargo xtask facts drops this release)")
        }
    } else { $notes.Add("$title`t$($e.Url)`tno non-beta BIOS row ($($bios.Count) rows)") }
    # Memory type stated on the download page itself (memory QVL heading), when only one DDR generation is named.
    $pageMem = ''
    $d4 = [regex]::Matches($b.Body, 'DDR4').Count; $d5 = [regex]::Matches($b.Body, 'DDR5').Count
    if ($d4 -gt 0 -and $d5 -eq 0) { $pageMem = 'DDR4' } elseif ($d5 -gt 0 -and $d4 -eq 0) { $pageMem = 'DDR5' }
    # One page may list several boards "MS-A/MS-B": one row each.
    $models = @($title -split '\s*/\s*(?=MS-)' | Where-Object { $_ } | ForEach-Object { Expand-Variant $_ })
    foreach ($model in $models) {
        $chip = Find-Chipset $model
        if (-not $chip) { $chip = Find-Chipset $title }
        if (-not $chip) { continue }
        $records.Add([pscustomobject]@{
                Model = $model; Chip = $chip; Url = $e.Url; Ver = $ver; Date = $date; PageMem = $pageMem
                Multi = ($models.Count -gt 1)
            })
    }
}
# Store-only boards (no CN download page): a row without BIOS.
$cnKeys = @{}
foreach ($r in $records) { $cnKeys[(Get-Key $r.Model)] = $true; $cnKeys[(Get-KeyNoRev $r.Model)] = $true }
foreach ($e in $shopScope) {
    if ($cnKeys.ContainsKey((Get-Key $e.Title)) -or $cnKeys.ContainsKey((Get-KeyNoRev $e.Title))) { continue }
    $records.Add([pscustomobject]@{
            Model = $e.Title; Chip = (Find-Chipset $e.Title); Url = $e.Url; Ver = ''; Date = ''; PageMem = ''; Multi = $false
        })
    $notes.Add("$($e.Title)`t$($e.Url)`tonly in the English store: no download page found, BIOS unknown")
}
foreach ($v in $script:VariantMisses) { $notes.Add("$v`t`tvariant name not resolved (no such board is known)") }
# Duplicates (the same model on several pages): keep the page with the newest non-beta release.
$best = [ordered]@{}
foreach ($r in $records) {
    $k = Get-Key $r.Model
    if (-not $best.Contains($k)) { $best[$k] = $r; continue }
    $o = $best[$k]
    if ([string]::CompareOrdinal($r.Date, $o.Date) -gt 0) { $notes.Add("$($o.Model)`t$($o.Url)`tsuperseded duplicate of $($r.Url)"); $best[$k] = $r }
    else { $notes.Add("$($r.Model)`t$($r.Url)`tsuperseded duplicate of $($o.Url)") }
}

# 5. Rows.
$asOf = $null
$lines = [Collections.Generic.List[string]]::new()
$sortKeys = [Collections.Generic.List[string]]::new()
$written = @{}
foreach ($r in $best.Values) {
    $socket = $SocketOf[$r.Chip]
    $key = Get-Key $r.Model
    if ($asOfByUrl.ContainsKey($r.Url) -and $r.Ver) {
        $d = $asOfByUrl[$r.Url]
        if ($null -eq $asOf -or $d -lt $asOf) { $asOf = $d }
    }
    $cn = $null
    if (-not $r.Multi) { $cn = $specByDown[$r.Url] }
    if (-not $cn) { $cn = $specByKey[$key] }
    $sh = $shopByKey[$key]
    if (-not $sh) { $sh = $shopByKeyNoRev[(Get-KeyNoRev $r.Model)] }
    $cnMem = $null; if ($cn) { $cnMem = $cn.Mem }
    $shMem = $null; if ($sh) { $shMem = $sh.Mem }
    $f1 = Get-MemoryFact $cnMem
    $f2 = Get-MemoryFact $shMem
    $slots = $f2.Slots; if ($f1.Slots) { $slots = $f1.Slots }
    $maxGib = $f2.Max; if ($f1.Max) { $maxGib = $f1.Max }
    # Memory type: D4/D5 in the name, then the spec pages, then the download page, then the socket.
    $mem = ''
    if ($r.Model -match '(?i)(?<![A-Za-z0-9])(?:GK)?D4(?![0-9])|DDR4') { $mem = 'DDR4' }
    elseif ($r.Model -match '(?i)(?<![A-Za-z0-9])(?:GK)?D5P?(?![0-9])|DDR5') { $mem = 'DDR5' }
    elseif ($f1.Type) { $mem = $f1.Type }
    elseif ($f2.Type) { $mem = $f2.Type }
    elseif ($r.PageMem) { $mem = $r.PageMem }
    elseif ($socket -in @('AM4', 'LGA1200')) { $mem = 'DDR4' }
    elseif ($socket -in @('AM5', 'LGA1851')) { $mem = 'DDR5' }
    if (-not $cn -and -not $sh) { $notes.Add("$($r.Model)`t$($r.Url)`tno spec page (dimm_slots, max_memory_gib unknown)") }
    elseif (-not $slots -or -not $maxGib) {
        $notes.Add("$($r.Model)`t$($r.Url)`tspec memory text not parsed: " + (Get-Clip (@($cnMem, $shMem) -join ' | ') 160))
    }
    if (-not $mem) { $notes.Add("$($r.Model)`t$($r.Url)`tmemory type unknown (no D4/D5 in the name or spec)") }
    $smb = Get-SmbiosProduct $r.Model $socket
    $written[(Get-ProductKey $r.Model $smb[0])] = $true
    $vals = 'Maxsun', $r.Model, $smb[0], $r.Chip, $socket, $mem, $slots, $maxGib, $r.Ver, $r.Date, $r.Url, $smb[1]
    $lines.Add((($vals | ForEach-Object { ([string]$_) -replace '[\t\r\n]', ' ' }) -join "`t"))
    $sortKeys.Add(("{0}`t{1}`t{2}" -f $socket, $r.Chip, $r.Model))
}
# With -SkipStore, the committed boards that no download page gave keep their row: the store may still list them. A BIOS
# release is not repeated, since this run did not see it.
foreach ($k in @($committedRows.Keys | Sort-Object)) {
    if ($written.ContainsKey($k)) { continue }
    $f = @($committedRows[$k] | ForEach-Object { if ($_ -ceq '-') { '' } else { $_ } })
    $gone = ''
    if ($f[7]) { $gone = ", without its BIOS release $($f[7])" }
    $notes.Add("$($f[1])`t$ShopBase`tkept from the committed file${gone}: no download page, and the store was left out")
    $lines.Add((('Maxsun', $f[1], $f[1], $f[2], $f[3], $f[4], $f[5], $f[6], '', '', $ShopBase, $f[9]) -join "`t"))
    $sortKeys.Add(("{0}`t{1}`t{2}" -f $f[3], $f[2], $f[1]))
}
if ($lines.Count -eq 0) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }
$order = [int[]](0..($lines.Count - 1))
[Array]::Sort($sortKeys.ToArray(), $order, [StringComparer]::Ordinal)
$rowArr = @(foreach ($n in $order) { $lines[$n] })
$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url', 'smbios_verified'
$out = @($cols -join "`t") + @($rowArr)
[IO.File]::WriteAllText((Join-Path $OutDir 'maxsun.tsv'), (($out -join "`n") + "`n"), $Utf8)
[IO.File]::WriteAllText((Join-Path $OutDir 'maxsun-notes.tsv'), (($notes -join "`n") + "`n"), $Utf8)
if ($null -ne $asOf) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $Utf8)
}
Add-LogLine ("parse: {0} rows, {1} notes" -f $rowArr.Count, ($notes.Count - 1))
$asOfText = '-'
if ($null -ne $asOf) { $asOfText = $asOf.ToString('yyyy-MM-dd', $Inv) }
Write-Output ('maxsun.tsv: {0} boards; as of {1}' -f $rowArr.Count, $asOfText)
