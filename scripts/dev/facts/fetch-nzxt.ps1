# fetch-nzxt.ps1 - build nzxt.tsv (NZXT retail motherboard facts, DEC-113) from NZXT's official support articles.
# Developer tool, never part of Perfy. ASCII only. Fetching needs PowerShell 7 (-SkipHttpErrorCheck); the offline
# rebuild (-ParseOnly) also runs in Windows PowerShell 5.1 (scripts\dev\tests\NzxtFetcher.Tests.ps1 runs it in both
# shells).
#
# Sources (official NZXT hosts only; every response is cached under raw\ as <first 24 hex digits of SHA-256 of the
# URL>.json, or .html for a product page, and reused):
#   search  : https://support.nzxt.com/api/v2/help_center/articles/search.json?query=<q>&locale=en-us&per_page=100
#             &page=N for q in Downloads, Specs, BIOS, motherboard, N9, N7, N5 (the public Help Center API that
#             support.nzxt.com is built from; robots.txt on 2026-10-06 disallows neither path)
#   article : https://support.nzxt.com/api/v2/help_center/en-us/articles/<id>.json for every board article titled
#             "<N5|N7|N9> <chipset> Downloads|Specs|Spec Sheet", plus three guides kept for review (BIOS update
#             and compatibility context; not parsed)
#   product : the nzxt.com "Spec Sheet" page linked from a Downloads article, only for a board without a Specs
#             article (N9 Z890)
# Scope: boards whose specification names an AM4 chipset of 2020 on (not X370, B350, A320, X470, B450), an AM5,
# LGA1200, LGA1700 or LGA1851 socket (N7 Z390 is left out and named in nzxt-notes.txt).
# Columns of nzxt.tsv (the input of cargo xtask facts): vendor, model, smbios_product (empty: unknown; NZXT boards
# are built by ASRock and no official page states the SMBIOS type 2 product), chipset and socket (from the
# specification, else the chipset from the name), memory_type, dimm_slots, max_memory_gib, bios_version and
# bios_date (the first non-beta row of the board's "Version / Link / Notes" table; with two Downloads articles,
# the higher version, then the more recently updated article; the date is the row's build or release date, either
# "24 June 2026" or US-style "02/10/2026", empty when the row has none), source_url (the Downloads article),
# smbios_verified (always "no"). Rows are sorted by socket, chipset and model.
# bios_version is written as the Downloads table lists it (3.90). NZXT's own guides and file names write it with a
# "P" prefix, which is what the firmware shows (the ASRock convention): "shipped with BIOS version P1.10", "as of
# BIOS version P1.50", "P3.40 or newer", the file nzxt-n7-z490-bios-version-p1-80-instant-flash-zip.zip, and the
# Instant Flash step "P1.30 will end in 1.3...". An SMBIOS type 0 BIOS version of "P3.90" therefore matches 3.90;
# not checked against an SMBIOS dump.
# By-products: articles.tsv (the board articles found: id, title) and nzxt-notes.txt (scope, beta and gap notes).
# as_of.txt: the UTC date of the oldest cached Downloads article used (the date the "newest release" was observed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-nzxt.ps1 [-Refresh] [-ParseOnly] [-OutDir <dir>]
#   -Refresh   delete the cached search listings and articles first (product pages are kept), to see new boards
#              and releases; without it, a run resumes from the cache and fetches only what is missing
#   -ParseOnly rebuild nzxt.tsv from the cache, with no network access
#   -OutDir    default target\facts\boards\nzxt (gitignored): raw\, nzxt.tsv, nzxt-notes.txt, articles.tsv,
#              as_of.txt, fetch.log
# At most one request per 1.1 s, a generic User-Agent, no cookies; HTTP 403 or 429 stops the run (the cache is
# kept: re-run later to resume).

[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$ParseOnly,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\nzxt' }
if (-not $ParseOnly -and $PSVersionTable.PSVersion.Major -lt 7) {
    throw 'Fetching needs PowerShell 7 (pwsh, for -SkipHttpErrorCheck); use -ParseOnly to rebuild from the cache.'
}
$Inv = [Globalization.CultureInfo]::InvariantCulture
$Utf8 = New-Object System.Text.UTF8Encoding($false)
$RawDir = Join-Path $OutDir 'raw'
$LogFile = Join-Path $OutDir 'fetch.log'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$Api = 'https://support.nzxt.com/api/v2/help_center'
$Queries = 'Downloads', 'Specs', 'BIOS', 'motherboard', 'N9', 'N7', 'N5'
$GuideIds = '11652846587803', '23865026242331', '20791754271131'
$BoardTitle = '^N\d+ [A-Z]\d{3}[A-Z]?( DDR4| V2)? (Downloads|Specs|Spec Sheet)$'
$SpecLink = '(?is)<a [^>]*href="(https://nzxt\.com/[^"]+)"[^>]*>\s*(?:<[^>]+>\s*)*Spec Sheet'
$Sockets = 'AM4', 'AM5', 'LGA1200', 'LGA1700', 'LGA1851'
$Am4Old = 'X370', 'B350', 'A320', 'X470', 'B450'
$script:LastFetch = [DateTime]::MinValue
New-Item -ItemType Directory -Force -Path $RawDir | Out-Null

function Add-LogLine([string]$Line) {
    Add-Content -Path $LogFile -Value ("{0}`t{1}" -f [DateTime]::UtcNow.ToString('o', $Inv), $Line) -Encoding ascii
}

function Get-CachePath([string]$Url, [string]$Extension) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $RawDir ($h.Substring(0, 24) + $Extension)
}

function Get-CachedText([string]$Url, [string]$Extension) {
    # The cached response of $Url, fetched first unless -ParseOnly; $null when absent offline or not HTTP 200.
    $p = Get-CachePath $Url $Extension
    if (Test-Path -LiteralPath $p) { return [IO.File]::ReadAllText($p, $Utf8) }
    if ($ParseOnly) { return $null }
    $wait = 1100 - ([DateTime]::UtcNow - $script:LastFetch).TotalMilliseconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    $script:LastFetch = [DateTime]::UtcNow
    $r = Invoke-WebRequest -Uri $Url -UserAgent $Ua -TimeoutSec 60 -MaximumRedirection 3 -SkipHttpErrorCheck
    $code = [int]$r.StatusCode
    Add-LogLine ("{0}`t{1}" -f $code, $Url)
    if ($code -eq 403 -or $code -eq 429) { throw "Stopped: HTTP $code from $Url. The cache is kept; re-run later to resume." }
    if ($code -ne 200) { return $null }
    $c = [string]$r.Content
    [IO.File]::WriteAllText($p, $c, $Utf8)
    $c
}

function Get-CachedJson([string]$Url) {
    $t = Get-CachedText $Url '.json'
    if ($null -eq $t) { return $null }
    ConvertFrom-Json -InputObject $t
}

function Get-JsonText($Object, [string]$Name) {
    if ($null -ne $Object -and $Object.PSObject.Properties[$Name]) { return [string]$Object.$Name }
    ''
}

function Get-ArticleUrl([string]$Id) { "$Api/en-us/articles/$Id.json" }

function ConvertTo-PlainText([string]$Html) {
    $t = [Net.WebUtility]::HtmlDecode(($Html -replace '<[^>]+>', ' ' -replace '&nbsp;', ' '))
    ($t -replace '[\u00AE\u2122]', '' -replace '\s+', ' ').Trim()
}

function ConvertTo-IsoDate([string]$Text) {
    $s = ($Text -replace '^[\s:]+', '' -replace '(\d)(st|nd|rd|th)\b', '$1').Trim()
    $formats = [string[]]('d MMMM yyyy', 'dd MMMM yyyy', 'MMMM d, yyyy', 'MMMM d yyyy', 'MM/dd/yyyy', 'M/d/yyyy',
        'yyyy-MM-dd', 'yyyy/MM/dd')
    $d = [DateTime]::MinValue
    if ([DateTime]::TryParseExact($s, $formats, $Inv, [Globalization.DateTimeStyles]::None, [ref]$d)) {
        return $d.ToString('yyyy-MM-dd', $Inv)
    }
    ''
}

function Get-NewestRelease([string]$Body) {
    # The newest non-beta release of a Downloads article: the first non-beta row of its "Version / Link / Notes"
    # table (newest first), with the number of beta rows skipped above it.
    $skipped = 0
    foreach ($tm in [regex]::Matches($Body, '(?is)<table.*?</table>')) {
        $tbl = $tm.Value
        # N7 Z790 heads its table "Link Notes".
        if ((ConvertTo-PlainText $tbl) -notmatch '^(?:Version |Link )+Notes\b|^Version Notes Link\b') { continue }
        $rows = @([regex]::Matches($tbl, '(?is)<tr.*?</tr>') | ForEach-Object { $_.Value })
        for ($i = 0; $i -lt $rows.Count; $i++) {
            $tds = [regex]::Matches($rows[$i], '(?is)<td[^>]*>(.*?)</td>')
            if ($tds.Count -lt 2) { continue }
            $v = ConvertTo-PlainText $tds[0].Groups[1].Value
            $vm = [regex]::Match($v, '^P?(\d+(\.\d+)+[A-Za-z]?)\b')
            if (-not $vm.Success) { continue }
            # The row plus its continuation rows (single-cell rows such as SHA256) up to the next version row.
            $txt = ConvertTo-PlainText $rows[$i]
            for ($k = $i + 1; $k -lt $rows.Count; $k++) {
                if ([regex]::Matches($rows[$k], '(?is)<td').Count -ge 2) { break }
                $txt += ' ' + (ConvertTo-PlainText $rows[$k])
            }
            if ($v -match '(?i)beta' -or $txt -match '(?i)\bbeta\b') { $skipped++; continue }
            $dm = [regex]::Match($txt, '(?i)(?:Build|Release)\s*Date\s*:?\s*([A-Za-z]+ \d{1,2},? \d{4}|\d{1,2}(?:st|nd|rd|th)? [A-Za-z]+ \d{4}|\d{1,2}/\d{1,2}/\d{4}|\d{4}[-/]\d{2}[-/]\d{2})')
            $date = if ($dm.Success) { ConvertTo-IsoDate $dm.Groups[1].Value } else { '' }
            return @{ Version = $vm.Groups[1].Value; Date = $date; Skipped = $skipped }
        }
    }
    @{ Version = ''; Date = ''; Skipped = $skipped }
}

function Get-BoardSpec([string]$Text) {
    $s = @{ chipset = ''; socket = ''; memory_type = ''; dimm_slots = ''; max_memory_gib = '' }
    if ($Text -match '(?i)Chipset:? (?:Intel|AMD) ?([A-Z]\d{3}E?)\b') { $s.chipset = $Matches[1].ToUpperInvariant() }
    if ($Text -match '(?i)Socket(?: Type)?:? (?:Intel |AMD )?(?:Socket )?(LGA ?\d{4}|AM\d)\b') {
        $s.socket = ($Matches[1] -replace ' ', '').ToUpperInvariant()
    }
    if ($Text -match '(?i)DIMM Type:? (DDR\d)') { $s.memory_type = $Matches[1].ToUpperInvariant() }
    elseif ($Text -match '(?i)Memory:? \d x (DDR\d)') { $s.memory_type = $Matches[1].ToUpperInvariant() }
    if ($Text -match '(?i)DIMM Slots:? (\d)\b') { $s.dimm_slots = $Matches[1] }
    elseif ($Text -match '(?i)Memory:? (\d) x DDR\d') { $s.dimm_slots = $Matches[1] }
    if ($Text -match '(?i)Max(?:imum)? Memory(?: Capacity)?:? (?:up to )?(\d+) ?GB') { $s.max_memory_gib = $Matches[1] }
    $s
}

function ConvertTo-VersionKey([string]$Version) {
    # A comparable form of "3.90" (a [version], 0 when it does not parse).
    $v = $null
    if ([version]::TryParse(($Version -replace '[A-Za-z]+$', '') + '.0', [ref]$v)) { return $v }
    [version]'0.0'
}

# 1. Refresh: drop the cached search listings and articles (product pages are kept).
if ($Refresh -and -not $ParseOnly) {
    Get-ChildItem -LiteralPath $RawDir -File -Filter '*.json' | Remove-Item -Force
}

# 2. Search listings (every page of each query), then each board article, then the product page of a board
# without a Specs article.
$found = @{}
foreach ($q in $Queries) {
    $page = 1
    do {
        $j = Get-CachedJson "$Api/articles/search.json?query=$q&locale=en-us&per_page=100&page=$page"
        if ($null -eq $j) { break }
        foreach ($a in @($j.results)) {
            $title = Get-JsonText $a 'title'
            if ($title -cmatch $BoardTitle) { $found[(Get-JsonText $a 'id')] = $title }
        }
        $page++
    } while (Get-JsonText $j 'next_page')
}
Add-LogLine "board articles found: $($found.Count)"
if ($found.Count -eq 0) {
    throw 'The Help Center search returned no board article: nothing was written. Read fetch.log; the site may have changed.'
}
foreach ($id in $GuideIds) { $null = Get-CachedText (Get-ArticleUrl $id) '.json' }

$boards = [ordered]@{}
$notes = New-Object 'System.Collections.Generic.List[string]'
$articleList = New-Object 'System.Collections.Generic.List[string]'
foreach ($e in @($found.GetEnumerator() | Sort-Object { $_.Value }, { $_.Key })) {
    $articleList.Add("$($e.Key)`t$($e.Value)")
    $null = $e.Value -cmatch '^(N\d+ .+) (Downloads|Specs|Spec Sheet)$'
    $model = $Matches[1]; $kind = $Matches[2]
    if (-not $boards.Contains($model)) {
        $boards[$model] = [pscustomobject]@{ Dl = New-Object System.Collections.ArrayList; Sp = New-Object System.Collections.ArrayList }
    }
    $url = Get-ArticleUrl $e.Key
    $j = Get-CachedJson $url
    if ($null -eq $j -or -not $j.PSObject.Properties['article']) { $notes.Add("not cached: $($e.Key) $($e.Value)"); continue }
    $art = [pscustomobject]@{
        Id = $e.Key; Body = (Get-JsonText $j.article 'body'); HtmlUrl = (Get-JsonText $j.article 'html_url')
        Updated = [DateTime]::Parse((Get-JsonText $j.article 'updated_at'), $Inv, [Globalization.DateTimeStyles]::AdjustToUniversal)
        Cache = (Get-CachePath $url '.json')
    }
    if ($kind -eq 'Downloads') { $null = $boards[$model].Dl.Add($art) } else { $null = $boards[$model].Sp.Add($art) }
}

# 3. One row per board in scope.
$cols = 'vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
    'bios_version', 'bios_date', 'source_url', 'smbios_verified'
$entries = New-Object 'System.Collections.Generic.List[object]'
$asOf = $null
foreach ($model in $boards.Keys) {
    $b = $boards[$model]
    # Specification: the Specs article, else the product page linked from a Downloads article ("Spec Sheet").
    $specText = (@($b.Sp | ForEach-Object { ConvertTo-PlainText $_.Body }) -join ' ')
    $specSrc = 'specs article'
    if (-not $specText) {
        foreach ($a in $b.Dl) {
            $m = [regex]::Match($a.Body, $SpecLink)
            if (-not $m.Success) { continue }
            $h = Get-CachedText $m.Groups[1].Value '.html'
            if ($null -eq $h) { continue }
            $specText = ConvertTo-PlainText ($h -replace '(?is)<script.*?</script>', ' ' -replace '(?is)<style.*?</style>', ' ')
            $specSrc = $m.Groups[1].Value
            break
        }
    }
    $s = Get-BoardSpec $specText
    if (-not $s.chipset -and $model -cmatch ' ([A-Z]\d{3}E?)\b') { $s.chipset = $Matches[1] }
    if ($Sockets -notcontains $s.socket -or ($s.socket -eq 'AM4' -and $Am4Old -contains $s.chipset)) {
        $notes.Add("out of scope: $model (socket '$($s.socket)', chipset $($s.chipset))")
        continue
    }
    # BIOS: with two Downloads articles, the higher version, then the more recently updated article.
    $best = $null
    foreach ($a in $b.Dl) {
        $r = Get-NewestRelease $a.Body
        $r.Url = $a.HtmlUrl -replace '^(https://support\.nzxt\.com/hc/en-us/articles/\d+).*$', '$1'
        $r.Updated = $a.Updated
        if ($r.Skipped) { $notes.Add("$model article $($a.Id): skipped $($r.Skipped) beta row(s) above the newest release") }
        $fetched = (Get-Item -LiteralPath $a.Cache).LastWriteTimeUtc.Date
        if ($null -eq $asOf -or $fetched -lt $asOf) { $asOf = $fetched }
        if ($null -eq $best) { $best = $r; continue }
        $cmp = (ConvertTo-VersionKey $r.Version).CompareTo((ConvertTo-VersionKey $best.Version))
        if ($cmp -gt 0 -or ($cmp -eq 0 -and $r.Updated -gt $best.Updated)) { $best = $r }
    }
    if ($null -eq $best) { $best = @{ Version = ''; Date = ''; Url = '' }; $notes.Add("$model has no Downloads article") }
    if ($b.Dl.Count -gt 1) {
        $vs = @($b.Dl | ForEach-Object { (Get-NewestRelease $_.Body).Version } | Sort-Object -Unique)
        if ($vs.Count -gt 1) { $notes.Add("$model duplicate Downloads articles disagree: $($vs -join ', ')") }
    }
    if (-not $best.Url -and $b.Sp.Count) { $best.Url = $b.Sp[0].HtmlUrl -replace '^(https://support\.nzxt\.com/hc/en-us/articles/\d+).*$', '$1' }
    if ($best.Version -and -not $best.Date) { $notes.Add("$model BIOS $($best.Version): no build date on the page") }
    foreach ($k in 'memory_type', 'dimm_slots', 'max_memory_gib') {
        if (-not $s[$k]) { $notes.Add("$model ${k}: not found ($specSrc)") }
    }
    $vals = 'NZXT', $model, '', $s.chipset, $s.socket, $s.memory_type, $s.dimm_slots, $s.max_memory_gib, $best.Version,
        $best.Date, $best.Url, 'no'
    $entries.Add([pscustomobject]@{
        Key = ('{0}|{1}|{2}' -f $s.socket, $s.chipset, $model)
        Line = (($vals | ForEach-Object { ([string]$_) -replace '[\t\r\n]', ' ' }) -join "`t")
    })
}

if ($entries.Count -eq 0) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }

# 4. Output, sorted by socket, chipset and model (ordinal, case-insensitive).
$entries.Sort([Comparison[object]] { param($x, $y) [string]::Compare($x.Key, $y.Key, [StringComparison]::OrdinalIgnoreCase) })
$rows = @($cols -join "`t") + @($entries | ForEach-Object { $_.Line })
[IO.File]::WriteAllText((Join-Path $OutDir 'nzxt.tsv'), (($rows -join "`n") + "`n"), $Utf8)
[IO.File]::WriteAllText((Join-Path $OutDir 'nzxt-notes.txt'), ((@($notes) -join "`n") + "`n"), $Utf8)
[IO.File]::WriteAllText((Join-Path $OutDir 'articles.tsv'), ((@($articleList) -join "`n") + "`n"), $Utf8)
if ($null -ne $asOf) {
    [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $Utf8)
}
Write-Output ('nzxt.tsv: {0} boards; {1} notes; as of {2}' -f $entries.Count, $notes.Count,
    $(if ($asOf) { $asOf.ToString('yyyy-MM-dd', $Inv) } else { '-' }))
