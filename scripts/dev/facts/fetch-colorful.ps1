# fetch-colorful.ps1 - build colorful.tsv (Colorful retail motherboard facts, DEC-113) from the official Colorful
# sites. Developer tool, never part of Perfy. ASCII only (Chinese text is matched with \uXXXX regex escapes).
# Fetching needs PowerShell 7 (-SkipHttpErrorCheck); the offline rebuild (-ParseOnly) also runs in Windows
# PowerShell 5.1 (scripts\dev\tests\ColorfulFetcher.Tests.ps1 runs it in both shells).
#
# Sources (official Colorful hosts only; every response is cached under raw\<site>\ and reused):
#   en : https://www.colorfulgroup.com/en/Home/  (global English site; en.colorful.cn redirects there)
#   cn : https://www.colorful.cn/Home/           (China site; lists more boards, some only there)
#   Both serve the same JSON endpoints, the ones their product pages are built from:
#     POST GetProductPageList?mid=84&categoryIds=&pageIndex=N&pageSize=200  motherboard list (mid 84)
#          -> raw\<site>\list_pN.json
#     GET  GetAttrbuteValue?mid=84&id=<id>    specification (attribute 143 chipset, 142 CPU, 144 memory)
#          -> raw\<site>\attr_<id>.json
#     GET  GetProductDownload?mid=84&id=<id>  downloads; entries with files=2899 are BIOS releases, whose text
#          reads "BIOS version: 1010 (2024/10/28)"; a beta is marked "Beta" or with the Chinese "test version"
#          -> raw\<site>\dl_<id>.json
#   Neither host serves a robots.txt (both answer an HTML 404 page). The BIOS archives on endownload.colorful.cn
#   sit behind a Referer check (HTTP 403 without one): they are never fetched, and no Referer is ever sent.
# Scope: boards whose name names an AM4 chipset of 2020 on (A520, B550; the 2019 X570 boards are left out), an
# AM5, LGA1200, LGA1700 or LGA1851 chipset ("CH510M" names an H510 board). EN and CN entries of one board are
# merged by their normalised name (the English name wins; the EN page is the source when it exists).
# Columns of colorful.tsv (the input of cargo xtask facts): vendor, model, smbios_product (the official model
# string with its revision suffix, V14 = AMD, V20/V21 = Intel: what the board is believed to report as SMBIOS type
# 2 product, NOT verified, since the BIOS images cannot be fetched and no official page documents the string),
# chipset (from the name), socket, memory_type (the memory specification when it names exactly one type; else the
# socket for DDR4-only AM4/LGA1200 and DDR5-only AM5/LGA1851; else a D4/D5 marker in the name; else empty: an
# LGA1700 board without a marker stays empty), dimm_slots, max_memory_gib (the largest total either site states),
# bios_version and bios_date (the newest non-beta release; the date is the earliest date either site gives that
# version, from the release text, else the upload time), source_url (the product page), smbios_verified (always
# "no"). Rows are sorted by socket, chipset and model.
# By-products: colorful-bios-history.tsv (every BIOS version seen, beta or not, with its earliest date and the
# sites listing it; not read by cargo xtask facts) and colorful-notes.tsv (per board: sites, memory type source,
# gaps).
# as_of.txt: the UTC date of the oldest cached download list used (the date the "newest release" was observed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-colorful.ps1 [-Refresh] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached board lists and download lists first (specifications are kept; delete
#              raw\<site>\attr_*.json to refresh them), to see new boards and releases; without it, a run resumes
#              from the cache and fetches only what is missing
#   -ParseOnly rebuild colorful.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\colorful (gitignored): raw\, colorful.tsv, colorful-notes.tsv,
#              colorful-bios-history.tsv, as_of.txt, fetch.log
# At most one request per 1.1 s, a generic User-Agent, no cookies; a time-out is retried twice (after 10 s and
# 20 s, then the URL is skipped and logged); HTTP 403 or 429 stops the run (the cache is kept: re-run later to
# resume).

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$ParseOnly,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\colorful' }
if (-not $ParseOnly -and $PSVersionTable.PSVersion.Major -lt 7) {
    throw 'Fetching needs PowerShell 7 (pwsh, for -SkipHttpErrorCheck); use -ParseOnly to rebuild from the cache.'
}
$Inv = [Globalization.CultureInfo]::InvariantCulture
$Utf8 = New-Object System.Text.UTF8Encoding($false)
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$script:LastFetch = [DateTime]::MinValue
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

$Sites = [ordered]@{
    en = 'https://www.colorfulgroup.com/en/Home/'
    cn = 'https://www.colorful.cn/Home/'
}
$PageUrl = @{
    en = 'https://www.colorfulgroup.com/en/home/product?mid=84&id={0}'
    cn = 'https://www.colorful.cn/home/product?mid=84&id={0}'
}
$ScopeRegex = '(?<![A-Z0-9])C?(A520|B550|A620|B650E?|X670E?|B840|B850|X870E?|H410|B460|H470|Z490|W480|H510|B560|' +
    'Z590|W580|H610|B660|H670|Z690|W680|B760|H770|Z790|H810|B860|Z890|W880)'
$SocketOf = @{
    A520 = 'AM4'; B550 = 'AM4'
    A620 = 'AM5'; B650 = 'AM5'; B650E = 'AM5'; X670 = 'AM5'; X670E = 'AM5'; B840 = 'AM5'; B850 = 'AM5'; X870 = 'AM5'
    X870E = 'AM5'
    H410 = 'LGA1200'; B460 = 'LGA1200'; H470 = 'LGA1200'; Z490 = 'LGA1200'; W480 = 'LGA1200'; H510 = 'LGA1200'
    B560 = 'LGA1200'; Z590 = 'LGA1200'; W580 = 'LGA1200'
    H610 = 'LGA1700'; B660 = 'LGA1700'; H670 = 'LGA1700'; Z690 = 'LGA1700'; W680 = 'LGA1700'; B760 = 'LGA1700'
    H770 = 'LGA1700'; Z790 = 'LGA1700'
    H810 = 'LGA1851'; B860 = 'LGA1851'; Z890 = 'LGA1851'; W880 = 'LGA1851'
}

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Save-Response([string]$Uri, [string]$Method, [string]$Path) {
    # Fetches $Uri into $Path unless it is cached (or -ParseOnly). A time-out is retried twice; a status other
    # than 200 leaves no file; 403 and 429 stop the run.
    if ($ParseOnly -or (Test-Path -LiteralPath $Path)) { return }
    $r = $null
    for ($attempt = 1; $attempt -le 3 -and $null -eq $r; $attempt++) {
        $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
        if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
        try {
            $r = Invoke-WebRequest -Uri $Uri -Method $Method -UserAgent $Ua -TimeoutSec 60 -MaximumRedirection 5 `
                -SkipHttpErrorCheck -Headers @{ 'Accept-Language' = 'en-US,en;q=0.8' }
        } catch {
            Add-LogLine ("error`tattempt {0}: {1}`t{2}" -f $attempt, $_.Exception.Message, $Uri)
            if ($attempt -lt 3) { Start-Sleep -Seconds (10 * $attempt) }
        }
        $script:LastFetch = [DateTime]::UtcNow
    }
    if ($null -eq $r) { return }
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1} {2}" -f $code, $Method, $Uri)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Uri. The cache is kept; re-run later to resume." }
    if ($code -ne 200) { return }
    $tmp = $Path + '.tmp'
    [IO.File]::WriteAllText($tmp, [string]$r.Content, $Utf8)
    Move-Item -LiteralPath $tmp -Destination $Path -Force
}

function Read-JsonItem([string]$Path) {
    # The items of a cached JSON file (a top-level array is enumerated, as Windows PowerShell 5.1 does not);
    # nothing when the file is absent, empty or not JSON.
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $t = [IO.File]::ReadAllText($Path, $Utf8)
    if ([string]::IsNullOrWhiteSpace($t)) { return }
    try { $o = ConvertFrom-Json -InputObject $t } catch { return }
    foreach ($e in $o) { $e }
}

function Get-JsonText($Object, [string]$Name) {
    if ($null -ne $Object -and $Object.PSObject.Properties[$Name]) { return [string]$Object.$Name }
    ''
}

function Get-PlainText([string]$Html) {
    if (-not $Html) { return '' }
    $t = $Html -replace '<[^>]+>', ' ' -replace '&nbsp;', ' ' -replace '&amp;', '&' -replace '&reg;', '' -replace '\s+', ' '
    $t.Trim()
}

function Get-CleanModel([string]$Title) {
    $t = $Title.Trim()
    # "iGame X870 <Chinese edition name> V14/iGame X870 Senna V14": keep the ASCII alias.
    if ($t -match '/') {
        $ascii = @($t -split '/' | Where-Object { $_ -notmatch '[^\x00-\x7F]' })
        if ($ascii.Count -gt 0) { $t = $ascii[-1] }
    }
    # China-site colour words that the English site spells out (the orange and purple variants are distinct boards).
    $t = $t -replace '\s*\u6A58\u5F71\u6A59', ' ORANGE' -replace '\s*\u6697\u5F71\u7D2B', ' PURPLE'
    # Drop Chinese nicknames in full-width or ASCII parentheses, then any other non-ASCII text.
    $t = $t -replace '\s*\uFF08[^\uFF09]*\uFF09', '' -replace '\s*\([^)]*[^\x00-\x7F][^)]*\)', ''
    $t = $t -replace '[^\x00-\x7F]+', ' ' -replace '\s+', ' '
    $t.Trim()
}

function Get-BoardKey([string]$Model) {
    ($Model.ToUpperInvariant() -replace 'BATTLE AXE?', 'BATTLE-AX') -replace '[\s\-_.]', ''
}

function ConvertFrom-CnNumber([string]$Text) {
    $map = @{ ([string][char]0x4E00) = 1; ([string][char]0x4E24) = 2; ([string][char]0x4E8C) = 2; ([string][char]0x56DB) = 4 }
    if ($map.ContainsKey($Text)) { return $map[$Text] }
    [int]$Text
}

function Get-ListItem([string]$Site) {
    # Every board of a site's list, 200 per page until a short page (fetched first unless cached or -ParseOnly).
    $dir = Join-Path $RawDir $Site
    for ($p = 1; $p -le 20; $p++) {
        $f = Join-Path $dir ('list_p{0}.json' -f $p)
        $u = '{0}GetProductPageList?mid=84&categoryIds=&pageIndex={1}&pageSize=200' -f $Sites[$Site], $p
        Save-Response -Uri $u -Method 'POST' -Path $f
        $page = @(Read-JsonItem $f)
        if ($page.Count -eq 0 -or -not $page[0].PSObject.Properties['data']) { break }
        $data = @($page[0].data)
        $data
        if ($data.Count -lt 200) { break }
    }
}

# 1. Refresh: drop the cached board lists and download lists (specifications are kept).
if ($Refresh -and -not $ParseOnly) {
    foreach ($site in $Sites.Keys) {
        $dir = Join-Path $RawDir $site
        if (-not (Test-Path -LiteralPath $dir)) { continue }
        Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Name -match '^(list_p\d+|dl_.+)\.json$' } |
            Remove-Item -Force
    }
}

# 2. Lists, then the specification and download list of every board in scope, per site.
$boards = [ordered]@{}
$listed = 0
foreach ($site in $Sites.Keys) {
    $dir = Join-Path $RawDir $site
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $items = @(Get-ListItem $site)
    $inScope = @($items | Where-Object { (Get-JsonText $_ 'title') -match $ScopeRegex })
    Add-LogLine ("{0}: {1} boards listed, {2} in scope" -f $site, $items.Count, $inScope.Count)
    $i = 0
    foreach ($it in $inScope) {
        $i++
        if ($i % 25 -eq 0) { Write-Verbose "$site $i / $($inScope.Count)" }
        $id = Get-JsonText $it 'id'
        $safe = $id -replace '[^A-Za-z0-9-]', '_'
        $attrPath = Join-Path $dir "attr_$safe.json"
        $dlPath = Join-Path $dir "dl_$safe.json"
        Save-Response -Uri ('{0}GetAttrbuteValue?mid=84&id={1}' -f $Sites[$site], $id) -Method 'GET' -Path $attrPath
        Save-Response -Uri ('{0}GetProductDownload?mid=84&id={1}' -f $Sites[$site], $id) -Method 'GET' -Path $dlPath
        $spec = @{}
        foreach ($a in @(Read-JsonItem $attrPath)) {
            $aid = Get-JsonText $a 'attribute_id'
            if ($aid) { $spec[$aid] = Get-PlainText (Get-JsonText $a 'content') }
        }
        $model = Get-CleanModel (Get-JsonText $it 'title')
        $key = Get-BoardKey $model
        if (-not $boards.Contains($key)) {
            $boards[$key] = [pscustomobject]@{
                Model = $model; Specs = New-Object System.Collections.ArrayList
                Bios = New-Object System.Collections.ArrayList; Url = ''; Sites = @(); Gaps = @(); DlFiles = @()
            }
        }
        $b = $boards[$key]
        $listed++
        $b.Sites += $site
        if ($site -eq 'en') { $b.Model = $model }
        if (-not $b.Url) { $b.Url = $PageUrl[$site] -f $id }
        if (-not (Test-Path -LiteralPath $attrPath)) { $b.Gaps += "$site specification not cached" }
        if (Test-Path -LiteralPath $dlPath) { $b.DlFiles += $dlPath } else { $b.Gaps += "$site downloads not cached" }
        $null = $b.Specs.Add($spec)
        foreach ($d in @(Read-JsonItem $dlPath)) {
            if ((Get-JsonText $d 'files') -ne '2899') { continue }
            $title = Get-JsonText $d 'title'
            $content = Get-PlainText (Get-JsonText $d 'content')
            $beta = ($title + ' ' + $content) -match '(?i)beta|\u6D4B\u8BD5'
            $ver = ''
            $m = [regex]::Match($title, '(?i)BIOS\s*[_ ]?\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*$')
            if (-not $m.Success) { $m = [regex]::Match($content, '(?i)BIOS\s*(?:version|\u7248\u672C)\s*[:\uFF1A]\s*([A-Za-z0-9._-]+)') }
            if ($m.Success) { $ver = $m.Groups[1].Value }
            $date = $null
            $m = [regex]::Match($content, '(20\d\d)\s*[/.\-\u5E74]\s*(\d{1,2})\s*[/.\-\u6708]\s*(\d{1,2})')
            if ($m.Success) {
                try { $date = New-Object DateTime ([int]$m.Groups[1].Value), ([int]$m.Groups[2].Value), ([int]$m.Groups[3].Value) }
                catch { $date = $null }
            }
            $edit = Get-JsonText $d 'edit_time'
            if ($null -eq $date -and $edit) {
                $dt = [DateTime]::MinValue
                if ([DateTime]::TryParseExact($edit, 'MM/dd/yyyy HH:mm:ss', $Inv, [Globalization.DateTimeStyles]::None, [ref]$dt)) {
                    $date = $dt.Date
                }
            }
            $null = $b.Bios.Add([pscustomobject]@{ Version = $ver; Date = $date; Beta = $beta; Site = $site; Seq = $b.Bios.Count })
        }
    }
}
Add-LogLine "boards in scope: $($boards.Count) ($listed site entries)"

# 3. One row per board.
$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url', 'smbios_verified'
$entries = New-Object 'System.Collections.Generic.List[object]'
$asOf = $null
$fromSpec = 0; $fromSocket = 0; $fromName = 0; $unresolved = 0
foreach ($key in $boards.Keys) {
    $b = $boards[$key]
    $model = $b.Model
    $cm = [regex]::Match($model, $ScopeRegex)
    if (-not $cm.Success) { Add-LogLine "skipped: no chipset in the cleaned name '$model'"; continue }
    $chip = $cm.Groups[1].Value.ToUpperInvariant()
    $socket = $SocketOf[$chip]
    foreach ($f in $b.DlFiles) {
        $fetched = (Get-Item -LiteralPath $f).LastWriteTimeUtc.Date
        if ($null -eq $asOf -or $fetched -lt $asOf) { $asOf = $fetched }
    }
    $memText = (@($b.Specs | ForEach-Object { if ($_.ContainsKey('144')) { $_['144'] } }) -join ' ')
    # Memory type: the specification when it names exactly one type; else the socket when it takes one type only;
    # else a D4/D5 marker in the name; else unknown (an LGA1700 board takes either).
    $memType = ''; $memSrc = ''
    $has4 = $memText -match 'DDR4'; $has5 = $memText -match 'DDR5'
    if ($has5 -and -not $has4) { $memType = 'DDR5'; $memSrc = 'spec' }
    elseif ($has4 -and -not $has5) { $memType = 'DDR4'; $memSrc = 'spec' }
    elseif ($socket -eq 'AM5' -or $socket -eq 'LGA1851') { $memType = 'DDR5'; $memSrc = 'socket' }
    elseif ($socket -eq 'AM4' -or $socket -eq 'LGA1200') { $memType = 'DDR4'; $memSrc = 'socket' }
    elseif ($model -match '(?i)(?<![A-Z0-9])D5(?![A-Z0-9])|[0-9]D5(?![A-Z0-9])') { $memType = 'DDR5'; $memSrc = 'name' }
    elseif ($model -match '(?i)(?<![A-Z0-9])D4(?![A-Z0-9])|[0-9]D4(?![A-Z0-9])') { $memType = 'DDR4'; $memSrc = 'name' }
    switch ($memSrc) {
        'spec' { $fromSpec++ }
        'socket' { $fromSocket++ }
        'name' { $fromName++ }
        default { $unresolved++; $b.Gaps += 'memory_type unknown (LGA1700, no single type in the spec, no D4/D5 marker)' }
    }
    $slots = ''
    $m = [regex]::Match($memText, '(?i)(?<![A-Za-z0-9])(\d|one|two|four)\s*[*x\u00D7]?\s*(?:DDR[45]\s*)?(?:U-?)?(?:DIMM|memory\s*(?:sockets|slots))')
    if ($m.Success) {
        $words = @{ one = '1'; two = '2'; four = '4' }
        $w = $m.Groups[1].Value.ToLowerInvariant()
        $slots = if ($words.ContainsKey($w)) { $words[$w] } else { $w }
    } else {
        $m = [regex]::Match($memText, '(\d|[\u4E00\u4E24\u4E8C\u56DB])\s*(?:\u4E2A|\u6761)\s*(?:DDR[45]\s*)?(?:\u5185\u5B58|DIMM)')
        if ($m.Success) { $slots = [string](ConvertFrom-CnNumber $m.Groups[1].Value) }
    }
    if (-not $slots) { $b.Gaps += 'dimm_slots' }
    # Max memory: the largest total any of the board's official pages states (pages updated for 64 GB modules
    # state more).
    $maxVals = @(foreach ($s in $b.Specs) {
        if (-not $s.ContainsKey('144')) { continue }
        $mt = $s['144']
        if ($mt -match '\u603B[^\uFF0C,\uFF1B;\u3002]*?(\d{2,4})\s*G') { [int]$Matches[1] }
        elseif ($mt -match '\u9AD8\u8FBE\s*(\d{2,4})\s*G') { [int]$Matches[1] }
        elseif ($mt -match '(?i)(?:up to|max(?:imum)?(?: capacity)?(?: of)?|total(?: capacity)?(?: of)?)\s*[:]?\s*(\d{2,4})\s*GB') { [int]$Matches[1] }
    })
    $maxMem = if ($maxVals.Count) { [string](($maxVals | Measure-Object -Maximum).Maximum) } else { '' }
    if (-not $maxMem) { $b.Gaps += 'max_memory' }

    $rel = @($b.Bios | Where-Object { -not $_.Beta -and $_.Version })
    $newest = @($rel | Sort-Object -Property @{ Expression = { if ($_.Date) { $_.Date } else { [DateTime]::MinValue } } },
        @{ Expression = { $_.Version } } -Descending | Select-Object -First 1)
    $bv = ''; $bd = ''; $betaNote = ''
    if ($newest.Count) {
        $bv = $newest[0].Version
        # The earliest non-beta date either site gives that version (the China site sometimes lags).
        $first = @($rel | Where-Object { $_.Version -eq $bv -and $_.Date } | Sort-Object Date | Select-Object -First 1)
        if ($first.Count) { $bd = $first[0].Date.ToString('yyyy-MM-dd', $Inv) }
        $newerBeta = @($b.Bios | Where-Object { $_.Beta -and $_.Version -and $_.Date -and $_.Date -gt $newest[0].Date })
        if ($newerBeta.Count) { $betaNote = (@($newerBeta | ForEach-Object { $_.Version }) | Sort-Object -Unique) -join ',' }
    } else { $b.Gaps += 'no release BIOS listed' }

    $vals = 'Colorful', $model, $model, $chip, $socket, $memType, $slots, $maxMem, $bv, $bd, $b.Url, 'no'
    $line = (($vals | ForEach-Object { ([string]$_) -replace '[\t\r\n]', ' ' }) -join "`t")
    # History: one line per (version, beta flag) with the earliest date any official page gives it (Seq keeps the
    # sort stable in Windows PowerShell 5.1, whose Sort-Object is not).
    $seen = [ordered]@{}
    $byDate = @($b.Bios | Where-Object { $_.Version } |
        Sort-Object -Property @{ Expression = { if ($_.Date) { $_.Date } else { [DateTime]::MaxValue } } }, Seq)
    foreach ($e in $byDate) {
        $hk = '{0}|{1}' -f $e.Version, $e.Beta
        if ($seen.Contains($hk)) {
            if ($seen[$hk].Sites -notcontains $e.Site) { $seen[$hk].Sites += $e.Site }
            continue
        }
        $seen[$hk] = @{ Entry = $e; Sites = @($e.Site) }
    }
    $hist = foreach ($hk in $seen.Keys) {
        $e = $seen[$hk].Entry
        $ds = if ($e.Date) { $e.Date.ToString('yyyy-MM-dd', $Inv) } else { '' }
        ('Colorful', $model, $model, $e.Version, $ds, ([string]$e.Beta).ToLowerInvariant(), ($seen[$hk].Sites -join ','),
            $b.Url) -join "`t"
    }
    $note = ($model, (($b.Sites | Sort-Object -Unique) -join ','), $memSrc, $betaNote, ($b.Gaps -join '; ')) -join "`t"
    $entries.Add([pscustomobject]@{
        Key = ('{0}|{1}|{2}' -f $socket, $chip, $model); Line = $line; History = @($hist | Where-Object { $_ }); Note = $note
    })
}

# 4. Output, sorted by socket, chipset and model (ordinal, case-insensitive).
$entries.Sort([Comparison[object]] { param($x, $y) [string]::Compare($x.Key, $y.Key, [StringComparison]::OrdinalIgnoreCase) })
$sorted = $entries.ToArray()
$rows = @($cols -join "`t") + @($sorted | ForEach-Object { $_.Line })
$histRows = @(('vendor', 'model', 'smbios_product', 'bios_version', 'bios_date', 'beta', 'listed_on', 'source_url') -join "`t") +
    @($sorted | ForEach-Object { $_.History })
$noteRows = @(('model', 'listed_on', 'memory_type_from', 'newer_beta_excluded', 'gaps') -join "`t") +
    @($sorted | ForEach-Object { $_.Note })
if ($sorted.Count -eq 0) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }
[IO.File]::WriteAllText((Join-Path $OutDir 'colorful.tsv'), (($rows -join "`n") + "`n"), $Utf8)
[IO.File]::WriteAllText((Join-Path $OutDir 'colorful-bios-history.tsv'), (($histRows -join "`n") + "`n"), $Utf8)
[IO.File]::WriteAllText((Join-Path $OutDir 'colorful-notes.tsv'), (($noteRows -join "`n") + "`n"), $Utf8)
if ($null -ne $asOf) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $Utf8)
}
Write-Output ('colorful.tsv: {0} boards (memory type from spec {1}, socket {2}, name {3}, unknown {4}); {5} BIOS history rows; as of {6}' -f
    $sorted.Count, $fromSpec, $fromSocket, $fromName, $unresolved, ($histRows.Count - 1),
    $(if ($asOf) { $asOf.ToString('yyyy-MM-dd', $Inv) } else { '-' }))
