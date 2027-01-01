# fetch-supermicro.ps1 - build supermicro.tsv (Supermicro desktop-socket motherboard facts, DEC-113) from official
# Supermicro pages. Developer tool, never part of Perfy. ASCII only. Fetching needs PowerShell 7
# (-SkipHttpErrorCheck); the offline rebuild (-ParseOnly) also runs in Windows PowerShell 5.1
# (scripts\dev\tests\SupermicroFetcher.Tests.ps1 runs it in both shells).
#
# Sources (official www.supermicro.com only; every response is cached under raw\ by a file name derived from the URL,
# and reused):
#   list : https://www.supermicro.com/sitemap/products/motherboard_sitemap.xml (motherboard sitemap) and
#          https://www.supermicro.com/sites/default/files/system/search?...family=motherboards&page=all (the official
#          product selector), plus boards probed by name because neither lists them: four end-of-life boards
#          (C9Z490-PG, C9Z490-PGW, C9Z590-CG, C9Z590-CGW) and six that both lists dropped between 2026-10-06 and
#          2027-01-01 (C9B860-MW, C9Q870-M, C9Z790-CG, C9Z790-CGW, C9Z890-MW, CARAM5-M)
#   spec : https://www.supermicro.com/en/products/motherboard/<name> (key features and the spec table)
#   bios : https://www.supermicro.com/en/support/resources/downloadcenter/firmware/<MBD-SKU>/BIOS (the download
#          center lists only the current entry; an entry whose title, file or revision says "beta" is skipped), and
#          its /feed (RSS) for the publication date of BIOS+BMC bundles
#   robots.txt disallows /wftp/, /wdl/, /wdlt/ and /Bios/ (paths at the site root); none of them is fetched (the
#   firmware files themselves are never downloaded).
# Scope: boards with an LGA1200, LGA1700 or LGA1851 socket and a W/Q/H/B/Z/R680E chipset, or with an SoC or unstated
# chipset and a desktop Core CPU (X13SAV-PS); AM5 boards that list Ryzen support (H13SRD-F and H13SRE-F are
# MicroCloud server boards that do, kept). Excluded: C252/C256/C262/C266 server chipsets, soldered (BGA) CPUs,
# EPYC-only AM5 blades, other sockets. No Supermicro board has an AM4 socket.
# Columns of supermicro.tsv (the input of cargo xtask facts): vendor, model, smbios_product (the model without the
# MBD- SKU prefix and the -O/-B packaging suffix, e.g. X13SAE-F, with SMBIOS manufacturer "Supermicro": the common
# SMBIOS type 2 convention, not read from a firmware image, so smbios_verified is "no"), chipset (bare name; empty
# when the page states none or says SoC: cargo xtask facts drops and reports those rows), socket, memory_type,
# dimm_slots, max_memory_gib (stated, or slot count x largest module of the "DIMM Sizes" row, see the notes file),
# bios_version (the "Revision" of a BIOS entry, the "BIOS Revision" of a BIOS+BMC bundle), bios_date (the build date
# in a BIOS entry's file name BIOS_<proj>_<yyyymmdd>_<ver>_STDsp.zip; for bundles, whose file name has no date, the
# RSS pubDate, a publication date that may move when only the BMC part changes), source_url (the download-center
# page), smbios_verified.
# supermicro-notes.tsv: every probed board with socket, chipset, scope decision and reason, and the per-row gaps.
# as_of.txt: the UTC date of the oldest cached download-center page used (the date the "newest release" was seen).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-supermicro.ps1 [-Refresh] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached sitemap, product selector and download-center pages first (product pages are kept),
#              to see new boards and releases; without it, a run resumes from the cache and fetches what is missing
#   -ParseOnly rebuild supermicro.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\supermicro (gitignored): raw\, supermicro.tsv, supermicro-notes.tsv,
#              as_of.txt, fetch.log
# At most one request per 1.1 s, no cookies; HTTP 403 or 429 stops the run (the cache is kept: re-run later to
# resume); a 404 is cached as a <name>.err marker. User-Agent: the generic "Mozilla/5.0 (compatible;
# facts-fetcher/1.0)". The host's CDN answered 403 to the browser-like "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"
# on 2026-10-06 and 200 to this generic one; it carries no personal data and claims no browser.

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$ParseOnly,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\supermicro' }
$Inv = [Globalization.CultureInfo]::InvariantCulture
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$Ua = 'Mozilla/5.0 (compatible; facts-fetcher/1.0)'
$script:LastFetch = [DateTime]::MinValue
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

$SitemapUrl = 'https://www.supermicro.com/sitemap/products/motherboard_sitemap.xml'
$SelectorUrl = 'https://www.supermicro.com/sites/default/files/system/search?block=&lang=en&family=motherboards&page=all'
$EolProbe = 'c9z490-pg', 'c9z490-pgw', 'c9z590-cg', 'c9z590-cgw', 'c9b860-mw', 'c9q870-m', 'c9z790-cg', 'c9z790-cgw',
    'c9z890-mw', 'caram5-m'
# Product families that can carry a desktop socket.
$FamilyRegex = '^(x12s[act]|x13s[acr]|x14s[ab]|h1[234]s[ar]|h14sh|b4s|bh4s|c9|car|cip)'
$SocketPattern = [ordered]@{
    'LGA1851' = 'LGA-?\s?1851|Socket V1\b'
    'LGA1700' = 'LGA-?\s?1700|Socket V0\b'
    'LGA1200' = 'LGA-?\s?1200|Socket H5\b'
    'AM5'     = '\bAM5\b|Ryzen\S* (Pro )?[79]\d{3}|EPYC\S* 4\d{3}'
    'AM4'     = '\bAM4\b'
}
$KnownChipset = 'A520', 'B550', 'X570', 'A620', 'B650', 'B650E', 'X670', 'X670E', 'B840', 'B850', 'X870', 'X870E',
    'H410', 'B460', 'H470', 'Z490', 'W480', 'Q470', 'H510', 'B560', 'H570', 'Z590', 'W580', 'Q570', 'H610', 'B660',
    'H670', 'Z690', 'W680', 'Q670', 'B760', 'H770', 'Z790', 'H810', 'B860', 'Z890', 'Q870', 'W880', 'W480E', 'Q470E',
    'R680E', 'Q670E'

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Get-CacheName([string]$Url) {
    # The URL without its scheme, every character outside [A-Za-z0-9._-] replaced by _; names over 150 characters
    # are cut to 130 and suffixed with the first 16 hexadecimal digits of SHA-256 of the URL.
    $n = $Url -replace '^https?://', '' -replace '[^A-Za-z0-9._-]', '_'
    if ($n.Length -gt 150) {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $h = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Url))).Replace('-', '') }
        finally { $sha.Dispose() }
        $n = $n.Substring(0, 130) + '_' + $h.Substring(0, 16)
    }
    $n
}

function Get-Cached([string]$Url) {
    # The cached response of $Url, fetched first unless -ParseOnly; $null when absent offline or cached as a 404.
    $p = Join-Path $RawDir (Get-CacheName $Url)
    if (Test-Path -LiteralPath $p) { return [IO.File]::ReadAllText($p, [Text.Encoding]::UTF8) }
    if ($ParseOnly -or (Test-Path -LiteralPath ($p + '.err'))) { return $null }
    if ($PSVersionTable.PSVersion.Major -lt 7) {
        throw 'Fetching needs PowerShell 7 (pwsh); Windows PowerShell 5.1 can only rebuild the TSV with -ParseOnly.'
    }
    $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    $script:LastFetch = [DateTime]::UtcNow
    $r = Invoke-WebRequest -Uri $Url -UserAgent $Ua -TimeoutSec 60 -MaximumRedirection 5 -SkipHttpErrorCheck `
        -Headers @{ 'Accept-Language' = 'en-US,en;q=0.8' }
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1}" -f $code, $Url)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Url. The cache is kept; re-run later to resume." }
    if ($code -eq 404) { [IO.File]::WriteAllText($p + '.err', "404 $Url", [Text.UTF8Encoding]::new($false)); return $null }
    if ($code -ne 200) { throw "HTTP $code from $Url" }
    $c = [string]$r.Content
    [IO.File]::WriteAllText($p, $c, [Text.UTF8Encoding]::new($false))
    return $c
}

function ConvertTo-PlainText([string]$Html) {
    # Visible text of an HTML fragment; cell, item and block ends become " | " separators.
    $t = $Html -replace '(?s)<script.*?</script>', ' ' -replace '(?s)<style.*?</style>', ' ' -replace '(?s)<svg.*?</svg>', ' '
    $t = $t -replace '</(td|tr|li|dd|dt|p|div|h\d)>', ' | ' -replace '<br\s*/?>', ' ' -replace '<[^>]+>', ' '
    [Net.WebUtility]::HtmlDecode($t) -replace ('[{0}{1}]' -f [char]0xAE, [char]0x2122), '' -replace '\s+', ' '
}

function ConvertTo-Gib([string]$Value, [string]$Unit) {
    $v = [double]::Parse($Value, $Inv)
    if ($Unit -ieq 'TB') { $v *= 1024 }
    $v.ToString('0', $Inv)
}

function Get-CandidateList {
    # Lower-case product names of the sitemap and the product selector in the candidate families, plus the probes.
    $sm = Get-Cached $SitemapUrl
    if (-not $sm) { throw 'The motherboard sitemap is not cached: run without -ParseOnly first (see fetch.log).' }
    $names = @([regex]::Matches($sm, '<loc>https://www\.supermicro\.com/en/products/motherboard/([^<]+)</loc>') |
        ForEach-Object { $_.Groups[1].Value.ToLowerInvariant() })
    $sel = Get-Cached $SelectorUrl
    if ($sel) {
        $names += @([regex]::Matches($sel, '(?i)/en/products/motherboard/([A-Za-z0-9-]+)') |
            ForEach-Object { $_.Groups[1].Value.ToLowerInvariant() })
    }
    $list = @($names | Where-Object { $_ -match $FamilyRegex }) + $EolProbe
    $list | Sort-Object -Unique
}

function Get-BoardFact([string]$Name, [string]$Html) {
    # Model, socket, chipset ("Intel W680", "AMD B850", "SoC" or empty), scope decision and memory facts of a
    # product page.
    $model = ([regex]::Match($Html, '<h1 class="(?:specSEO|small-title)">\s*([^<]+?)\s*</h1>')).Groups[1].Value.Trim()
    if (-not $model) { $model = $Name.ToUpperInvariant() }
    $kf = ConvertTo-PlainText ([regex]::Match($Html, '(?s)<ol class="key-feature-list">(.*?)</ol>')).Groups[1].Value
    $cpu = ConvertTo-PlainText ([regex]::Match($Html, '(?s)>\s*CPU\s*(?:</span>\s*)?</td>(.*?)</tr>')).Groups[1].Value
    $chipRow = (ConvertTo-PlainText ([regex]::Match($Html,
                '(?s)>\s*Chipset\s*(?:</span>\s*)?</td>\s*<td[^>]*>(.*?)</td>')).Groups[1].Value).Trim(' ', '|')
    $i0 = $Html.IndexOf('Product SKUs', [StringComparison]::Ordinal)
    if ($i0 -lt 0) { $i0 = 0 }
    $all = ConvertTo-PlainText $Html.Substring($i0)
    $kfCpu = "$kf $cpu"

    $socket = ''
    foreach ($k in $SocketPattern.Keys) { if ($kfCpu -match $SocketPattern[$k]) { $socket = $k; break } }
    $chip = ''
    $chipRx = '(?:W|Q|H|B|Z|C|R)\d{3}E?'
    if ($socket -like 'AM*') { $chipRx = '(?:X|B|A)\d{3}E?' }
    $maker = if ($socket -like 'AM*') { 'AMD' } else { 'Intel' }
    if ($chipRow -match "\b($chipRx)\b") { $chip = $Matches[1] }
    elseif ($chipRow -match '(?i)system on chip|\bSoC\b') { $chip = 'SoC' }
    elseif ($kf -match "(?:Intel|AMD)\s+($chipRx)\b") { $chip = $Matches[1] }
    elseif ($all -match "(?i)(?:via|from)\s+(?:Intel|AMD)\s+($chipRx)\b|(?:Intel|AMD)\s+($chipRx)\s+(?:Controller|chipset|PCH)") {
        $chip = "$($Matches[1])$($Matches[2])"
    }
    if ($chip -and $chip -ne 'SoC') { $chip = "$maker " + $chip.ToUpperInvariant() }
    if (-not $socket) {
        # Socket implied by the chipset generation when the page names no socket.
        if ($chip -match '^Intel [WQHBZ][45][0-9]0E?$') { $socket = 'LGA1200' }
        elseif ($chip -match '^Intel ([WQHBZ]6[0-9]0E?|R680E|[BHZ]7[0-9]0)$') { $socket = 'LGA1700' }
        elseif ($chip -match '^Intel [WQHBZ]8[0-9]0E?$') { $socket = 'LGA1851' }
    }
    $inScope = $false; $reason = ''
    if (-not $socket) { $reason = 'socket not in scope (BGA, server or HEDT socket)' }
    elseif ($kfCpu -match '(?i)FCBGA|\bi\d-1\d{3}[A-Z]*(?:PE|HE|UE|RE|GRE)\b') { $reason = 'soldered (BGA) CPU' }
    elseif ($socket -like 'LGA*') {
        if ($chip -match '^Intel (W[4-9]80E?|[QHBZ]\d{3}E?|R680E)$') { $inScope = $true }
        elseif ($chip -match '^Intel C') { $reason = "server chipset ($chip)" }
        elseif ($kfCpu -match '(?i)\bCore\b') { $inScope = $true; $reason = 'chipset not stated or SoC; desktop Core CPU' }
        else { $reason = 'no desktop chipset or CPU' }
    } elseif ($kfCpu -match '(?i)Ryzen') { $inScope = $true }
    else { $reason = 'server board, EPYC only' }

    # Memory: "128GB ... DDR5-4800 ... 4 DIMM Slots" (key features) and the spec table.
    $max = ''; $mtype = ''; $slots = ''; $maxDerived = $false
    $mm = [regex]::Match($kf, '(?i)(\d+(?:\.\d+)?)\s*(GB|TB)\b[^|]*?\bDDR(4|5)')
    if ($mm.Success) { $max = ConvertTo-Gib $mm.Groups[1].Value $mm.Groups[2].Value; $mtype = 'DDR' + $mm.Groups[3].Value }
    if (-not $mtype) { $d = [regex]::Match("$kf $all", 'DDR(4|5)'); if ($d.Success) { $mtype = 'DDR' + $d.Groups[1].Value } }
    if (-not $mtype -and $all -match 'CSODIMM|CUDIMM|Memory Voltage 1\.1V') { $mtype = 'DDR5' }
    $sl = [regex]::Match("$kf | $all", '(?i)(\d+)\s*(?:x\s*)?(?:UDIMM|SO-?DIMM|DIMM)\s*slots?')
    if ($sl.Success) { $slots = $sl.Groups[1].Value }
    if (-not $max) {
        $mx = [regex]::Match($all, '(?i)Max Memory[^:]*:\s*Up to\s*(\d+)\s*(GB|TB)')
        if (-not $mx.Success) { $mx = [regex]::Match($kf, '(?i)DDR[45][^|]*?Up to\s*(\d+)\s*(GB|TB)') }
        if ($mx.Success) { $max = ConvertTo-Gib $mx.Groups[1].Value $mx.Groups[2].Value }
        elseif ($slots) {
            # Not stated: slot count x largest supported module size from the official "DIMM Sizes" row.
            $ds = [regex]::Match($all, '(?i)DIMM Sizes\s*\|?\s*[A-Z-]*:\s*((?:\d+GB,?\s*)+)')
            if ($ds.Success) {
                $big = ([regex]::Matches($ds.Groups[1].Value, '(\d+)GB') | ForEach-Object { [int]$_.Groups[1].Value } |
                    Measure-Object -Maximum).Maximum
                $max = ([int]$slots * [int]$big).ToString($Inv)
                $maxDerived = $true
            }
        }
    }
    $sku = ([regex]::Match($Html, 'downloadcenter/firmware/(MBD-[A-Za-z0-9-]+)/BIOS')).Groups[1].Value
    if (-not $sku) { $sku = 'MBD-' + $model.ToUpperInvariant() }
    [pscustomobject]@{
        Model = $model; Socket = $socket; Chip = $chip; InScope = $inScope; Reason = $reason; MemoryType = $mtype
        Slots = $slots; Max = $max; MaxDerived = $maxDerived; Sku = $sku
    }
}

function Get-BiosFact([string]$BiosUrl) {
    # Version, date and notes of the current non-beta BIOS entry ("BIOS" first, then a BIOS+BMC "Bundle").
    $r = [pscustomobject]@{ Version = ''; Date = ''; Notes = @(); Pages = @() }
    $bh = Get-Cached $BiosUrl
    if (-not $bh) { $r.Notes += 'BIOS page not cached'; return $r }
    $r.Pages += $BiosUrl
    $entries = @(foreach ($blk in [regex]::Matches($bh, '(?s)<section class="item-row">(.*?)</section>')) {
            $b = $blk.Groups[1].Value
            [pscustomobject]@{
                Title   = (ConvertTo-PlainText ([regex]::Match($b, '(?s)<h5[^>]*>(.*?)</h5>')).Groups[1].Value).Trim(' ', '|')
                File    = ([regex]::Match($b, '(?s)<dt>File Name:</dt>\s*<dd[^>]*>([^<]+)</dd>')).Groups[1].Value.Trim()
                Rev     = ([regex]::Match($b, '(?s)<dt>Revision:</dt>\s*<dd[^>]*>([^<]+)</dd>')).Groups[1].Value.Trim()
                BiosRev = ([regex]::Match($b, '(?s)<dt>BIOS Revision:</dt>\s*<dd[^>]*>([^<]+)</dd>')).Groups[1].Value.Trim()
            }
        })
    $pick = $null
    foreach ($kind in 'BIOS', 'Bundle') {
        foreach ($e in @($entries | Where-Object { $_.Title -match "(?i)^$kind" })) {
            if ("$($e.Title) $($e.File) $($e.Rev)" -match '(?i)beta') { $r.Notes += "beta skipped ($($e.File))"; continue }
            $pick = $e; break
        }
        if ($pick) { break }
    }
    if (-not $pick) { $r.Notes += 'no non-beta BIOS entry'; return $r }
    $r.Version = if ($pick.Title -match '(?i)^Bundle') { $pick.BiosRev } else { $pick.Rev }
    $dm = [regex]::Match($pick.File, '_(20\d{2})(\d{2})(\d{2})_')
    if ($dm.Success) {
        $r.Date = '{0}-{1}-{2}' -f $dm.Groups[1].Value, $dm.Groups[2].Value, $dm.Groups[3].Value
    } else {
        # No date in the file name (bundles): the publication date of the official RSS feed.
        $feedUrl = "$BiosUrl/feed"
        $feed = Get-Cached $feedUrl
        $pm = [regex]::Match([string]$feed, '<pubDate>\s*\w{3}, (\d{1,2} \w{3} \d{4})')
        if ($pm.Success) {
            $r.Date = [DateTime]::ParseExact($pm.Groups[1].Value, 'd MMM yyyy', $Inv).ToString('yyyy-MM-dd', $Inv)
            $r.Notes += 'bios_date = RSS publication date (bundle)'
            $r.Pages += $feedUrl
        } else { $r.Notes += 'bundle without a cached RSS date' }
    }
    $r
}

# 1. Refresh: drop the cached lists and download-center pages (product pages are kept).
if ($Refresh -and -not $ParseOnly) {
    foreach ($f in Get-ChildItem -LiteralPath $RawDir -File) {
        if ($f.Name -match '_sitemap_products_|_system_search_|_downloadcenter_firmware_') {
            Remove-Item -LiteralPath $f.FullName -Force
        }
    }
}

# 2. Candidates, then the product page and download-center page of each in-scope board.
$cands = @(Get-CandidateList)
Add-LogLine "candidates: $($cands.Count)"
$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url', 'smbios_verified'
$rows = [Collections.Generic.List[object]]::new()
$notes = [Collections.Generic.List[string]]::new()
$notes.Add(('name', 'model', 'socket', 'chipset_stated', 'in_scope', 'reason', 'gaps') -join "`t")
$asOf = $null
foreach ($name in $cands) {
    $html = Get-Cached "https://www.supermicro.com/en/products/motherboard/$name"
    if (-not $html -or $html -notmatch 'key-feature-list') {
        $notes.Add(($name, '', '', '', 'no', 'no product page', '') -join "`t")
        continue
    }
    $f = Get-BoardFact $name $html
    if (-not $f.InScope) {
        $notes.Add(($name, $f.Model, $f.Socket, $f.Chip, 'no', $f.Reason, '') -join "`t")
        continue
    }
    $gaps = @()
    $chipset = $f.Chip -replace '^(AMD|Intel) ', ''
    if ($chipset -eq 'SoC') { $chipset = ''; $gaps += 'chipset: SoC (row kept, chipset empty)' }
    elseif (-not $chipset) { $gaps += 'chipset not stated (row kept, chipset empty)' }
    elseif ($KnownChipset -notcontains $chipset) { $gaps += "chipset $chipset not in the known list (emptied)"; $chipset = '' }
    if ($f.MaxDerived) { $gaps += 'max_memory_gib derived: slots x largest DIMM size' }
    if (-not $f.MemoryType) { $gaps += 'memory_type' }
    if (-not $f.Slots) { $gaps += 'dimm_slots' }
    if (-not $f.Max) { $gaps += 'max_memory_gib' }
    $biosUrl = "https://www.supermicro.com/en/support/resources/downloadcenter/firmware/$($f.Sku)/BIOS"
    $bios = Get-BiosFact $biosUrl
    $gaps += $bios.Notes
    foreach ($u in $bios.Pages) {
        $fetched = (Get-Item -LiteralPath (Join-Path $RawDir (Get-CacheName $u))).LastWriteTimeUtc.Date
        if ($null -eq $asOf -or $fetched -lt $asOf) { $asOf = $fetched }
    }
    $smb = $f.Model.ToUpperInvariant() -replace '^MBD-', '' -replace '-[OB]$', ''
    $rows.Add([pscustomobject]@{
            vendor = 'Supermicro'; model = $f.Model; smbios_product = $smb; chipset = $chipset; socket = $f.Socket
            memory_type = $f.MemoryType; dimm_slots = $f.Slots; max_memory_gib = $f.Max; bios_version = $bios.Version
            bios_date = $bios.Date; source_url = $biosUrl; smbios_verified = 'no'
        })
    $notes.Add(($name, $f.Model, $f.Socket, $f.Chip, 'yes', $f.Reason, ($gaps -join '; ')) -join "`t")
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
[IO.File]::WriteAllText((Join-Path $OutDir 'supermicro.tsv'), (($out -join "`n") + "`n"), $enc)
[IO.File]::WriteAllText((Join-Path $OutDir 'supermicro-notes.tsv'), (($notes -join "`n") + "`n"), $enc)
if ($null -ne $asOf) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $enc)
}
Write-Output ('supermicro.tsv: {0} boards; as of {1}' -f $rows.Count, $(if ($asOf) { $asOf.ToString('yyyy-MM-dd', $Inv) } else { '-' }))
