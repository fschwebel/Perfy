# fetch-msi.ps1 - build msi.tsv (MSI retail motherboard facts, DEC-113) from MSI's official download server.
# Developer tool, never part of Perfy. ASCII only. Fetching needs PowerShell 7 (-SkipHttpErrorCheck); the offline
# rebuild also runs in Windows PowerShell 5.1 (scripts\dev\tests\BoardFetchers.Tests.ps1 runs it in both shells).
#
# www.msi.com (product and support pages, support API, robots.txt) answers HTTP 403 to automated clients, so this
# script uses only https://download-2.msi.com (robots.txt: 404, no rules), the host of MSI's own BIOS and manual
# downloads:
#   Phase bios    : for every MS code 7C30-7C99, 7D00-7D99, 7E00-7E99 and 7F00-7F49, probes the BIOS archives
#                   bos_exe/mb/<code>v<ver>.zip with a 4 KiB range request. The archive head holds MSI's release
#                   note ("<model> (MS-xxxx) Vx.yy BIOS Release", release date) and the ROM entry, whose extension
#                   is the SMBIOS BIOS version (E7E49AMSI.1A50 = 1.A50) and whose date is the BIOS build date that
#                   Windows reports. Each BIOS line (1.x, 2.x) is walked to its newest version; each line can be a
#                   different board sharing the MS code. -Deep re-probes codes without a hit with a wider finder
#                   (early versions are sometimes removed); the codes of the committed boards (-Committed) get it
#                   without -Deep too. Result: raw\boards\<code>.json.
#   Phase manuals : guesses each in-scope board's user-guide PDF under archive/mnu_exe/mb/, keeps the text of the
#                   first 40 pages (raw\manual\*.txt, with pdftotext) and deletes the PDF unless -KeepPdf.
#   Phase parse   : builds msi.tsv, msi-bios-detail.tsv and as_of.txt from the cache, with no network access, and
#                   names the committed boards' codes without a hit, with the command that searches them again.
# Versions with one extra digit (1R1, 1A91) are MSI's sub-releases (beta or hotfix) and are excluded. bios_date is
# the ROM build date (what SMBIOS reports), else the release-note date. smbios_product is MSI's own spelling from
# the release note, "<model> (MS-xxxx)", as Windows reports it (Win32_BaseBoard.Product).
# as_of.txt: the UTC date of the oldest board record used (the date the newest version was probed).
#
# Usage, from the repository root:
#   pwsh -NoProfile -File scripts\dev\facts\fetch-msi.ps1 [-Phase bios|manuals|parse|all] [-Refresh] [-Deep]
#        [-Codes 7E49,7D75] [-KeepPdf] [-MaxMinutes <n>] [-PdfToText <exe>] [-OutDir <dir>]
#   -Refresh  delete the board records and "not found" markers first, so that newer BIOS files are seen; the
#             BIOS archive heads already fetched are kept. A full refresh takes about 6 hours.
#   -Committed the committed boards.tsv, by default crates\perfy-analyze\data\boards.tsv of this repository
#   -OutDir   default target\facts\boards\msi (gitignored): raw\, msi.tsv, msi-bios-detail.tsv, as_of.txt,
#             fetch.log, progress.txt
# At most one request per 1.1 s, a generic User-Agent, no cookies; HTTP 403 or 429: 120 s back-off and one
# retry, then the script stops (exit code 3; the cache is kept: re-run later to resume).

[CmdletBinding()]
param(
    [ValidateSet('bios', 'manuals', 'parse', 'all')] [string]$Phase = 'all',
    [string[]]$Codes,
    [switch]$Refresh,
    [switch]$KeepPdf,
    [switch]$Deep,
    [int]$MaxMinutes = 0,
    [string]$PdfToText = 'C:\Program Files\Git\mingw64\bin\pdftotext.exe',
    [string]$Committed = '',
    [string]$OutDir = ''
)
$ErrorActionPreference = 'Stop'
# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\boards\msi' }
if ($Committed -eq '') { $Committed = Join-Path $PSScriptRoot '..\..\..\crates\perfy-analyze\data\boards.tsv' }
$Inv = [Globalization.CultureInfo]::InvariantCulture
$Raw = Join-Path $OutDir 'raw'
$BiosDir = Join-Path $Raw 'bios'
$BoardDir = Join-Path $Raw 'boards'
$ManDir = Join-Path $Raw 'manual'
foreach ($d in $Raw, $BiosDir, $BoardDir, $ManDir) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
$Dl = 'https://download-2.msi.com'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$script:Last = [DateTime]::MinValue
$script:Requests = 0
$script:Start = [DateTime]::UtcNow
$script:Budget = $MaxMinutes
$script:CodeArg = $Codes
$script:KeepPdfFile = [bool]$KeepPdf
$Pos = '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'

$Socket = @{
    A520 = 'AM4'; B550 = 'AM4'; X570 = 'AM4'
    A620 = 'AM5'; B650 = 'AM5'; B650E = 'AM5'; X670 = 'AM5'; X670E = 'AM5'; B840 = 'AM5'; B850 = 'AM5'; X870 = 'AM5'
    X870E = 'AM5'
    H410 = 'LGA1200'; B460 = 'LGA1200'; H470 = 'LGA1200'; Z490 = 'LGA1200'; H510 = 'LGA1200'; B560 = 'LGA1200'
    H570 = 'LGA1200'; Z590 = 'LGA1200'
    H610 = 'LGA1700'; B660 = 'LGA1700'; H670 = 'LGA1700'; Z690 = 'LGA1700'; B760 = 'LGA1700'; H770 = 'LGA1700'
    Z790 = 'LGA1700'
    B860 = 'LGA1851'; Z890 = 'LGA1851'; H810 = 'LGA1851'; Q870 = 'LGA1851'; W880 = 'LGA1851'
}
# Chipsets in scope (first match in the model name).
$ChipsetRx = '(A520|B550|X570|A620|B650E?|X670E?|B840|B850|X870E?|H410|B460|H470|Z490|H510|B560|H570|Z590|H610|' +
    'B660|H670|Z690|B760|H770|Z790|B860|Z890|H810|Q870|W880)'

function Add-LogLine([string]$Message) {
    $line = '{0} {1}' -f [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', $Inv), $Message
    Add-Content -Path (Join-Path $OutDir 'fetch.log') -Value $line -Encoding ascii
}

function Wait-Rate {
    $el = ([DateTime]::UtcNow - $script:Last).TotalMilliseconds
    if ($el -lt 1100) { Start-Sleep -Milliseconds ([int](1100 - $el)) }
    $script:Last = [DateTime]::UtcNow
    $script:Requests++
    if ($script:Budget -gt 0 -and ([DateTime]::UtcNow - $script:Start).TotalMinutes -gt $script:Budget) {
        Add-LogLine "time budget of $($script:Budget) min reached, stopping"
        exit 0
    }
}

function Invoke-Remote([string]$Url, [string]$Method = 'GET', [string]$Range) {
    # @{ Status; Bytes } of one request; HTTP 403/429: back off once, then stop.
    $h = @{}
    if ($Range) { $h['Range'] = $Range }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        Wait-Rate
        try {
            $r = Invoke-WebRequest -Uri $Url -Method $Method -UserAgent $Ua -Headers $h -SkipHttpErrorCheck `
                -TimeoutSec 120 -MaximumRedirection 0
        } catch {
            Add-LogLine "ERROR $Url $($_.Exception.Message)"
            Start-Sleep -Seconds 10
            continue
        }
        $code = [int]$r.StatusCode
        if ($code -eq 403 -or $code -eq 429) {
            Add-Content -Path (Join-Path $Raw 'blocked.log') -Value ('{0} {1} {2}' -f [DateTime]::UtcNow.ToString('o', $Inv), $code, $Url) -Encoding ascii
            if ($attempt -ge 2) { Add-LogLine "STOP: repeated HTTP $code on $Url"; exit 3 }
            Start-Sleep -Seconds 120
            continue
        }
        if ($code -ge 500) { Add-LogLine "HTTP $code $Url"; Start-Sleep -Seconds 10; continue }
        $bytes = if ($Method -eq 'HEAD') { [byte[]]@() } else { $r.RawContentStream.ToArray() }
        return @{ Status = $code; Bytes = $bytes }
    }
    return @{ Status = 0; Bytes = [byte[]]@() }
}

function Read-ZipHead([byte[]]$Bytes) {
    # The release note (title, MS code, version, date, beta flag) and the ROM entry (name, build date, SMBIOS
    # version) of the first 4 KiB of a BIOS archive.
    $b = $Bytes
    $res = [ordered]@{ title = ''; ms = ''; model = ''; note_ver = ''; note_date = ''; beta = $false; rom = ''; rom_date = ''
        smbios_ver = ''; note_ok = $false }
    $i = 0
    while ($i -le $b.Length - 30) {
        if (-not ($b[$i] -eq 0x50 -and $b[$i + 1] -eq 0x4B -and $b[$i + 2] -eq 3 -and $b[$i + 3] -eq 4)) { $i++; continue }
        $method = [BitConverter]::ToUInt16($b, $i + 8)
        $dd = [BitConverter]::ToUInt16($b, $i + 12)
        $nlen = [BitConverter]::ToUInt16($b, $i + 26)
        $elen = [BitConverter]::ToUInt16($b, $i + 28)
        if ($i + 30 + $nlen -gt $b.Length) { break }
        $name = [Text.Encoding]::ASCII.GetString($b, $i + 30, $nlen)
        $s = $i + 30 + $nlen + $elen
        $date = '{0:0000}-{1:00}-{2:00}' -f (($dd -shr 9) + 1980), (($dd -shr 5) -band 15), ($dd -band 31)
        if ($name -match '\.txt$' -and -not $res.note_ok -and $s -lt $b.Length) {
            try {
                $ms = [IO.MemoryStream]::new($b, $s, $b.Length - $s)
                $text = if ($method -eq 8) {
                    $ds = [IO.Compression.DeflateStream]::new($ms, [IO.Compression.CompressionMode]::Decompress)
                    $sr = [IO.StreamReader]::new($ds, [Text.Encoding]::UTF8)
                    $sb = [Text.StringBuilder]::new()
                    try {
                        $buf = [char[]]::new(4096)
                        while (($n = $sr.Read($buf, 0, 4096)) -gt 0) { [void]$sb.Append($buf, 0, $n) }
                    } catch { Write-Verbose 'truncated deflate stream (expected at the 4 KiB cut)' }
                    $sb.ToString()
                } else { [Text.Encoding]::UTF8.GetString($b, $s, [Math]::Min(4096, $b.Length - $s)) }
                $en = ($text -split '\[Below')[0]
                $lines = $en -split "`r?`n" | ForEach-Object { $_.Trim([char]0xFEFF, ' ', "`t") } | Where-Object { $_ -and $_ -notmatch '^-+$' }
                if ($lines) {
                    $res.title = (@($lines)[0] -replace '[^\x20-\x7E]', '').Trim()
                    if ($res.title -match '^(?<m>.+?)\s*\(MS-(?<c>[0-9A-Z]{4})\)') { $res.model = $Matches.m.Trim(); $res.ms = $Matches.c }
                    elseif ($en -match 'MS-(?<c>[0-9A-Z]{4})') { $res.ms = $Matches.c }
                    if ($res.title -match '\bV(?<v>\d[0-9A-Z.]*)\b') { $res.note_ver = $Matches.v }
                    if ($en -match '(?<y>20\d\d)\s*/\s*(?<mo>\d{1,2})\s*/\s*(?<d>\d{1,2})') {
                        $res.note_date = '{0}-{1:00}-{2:00}' -f $Matches.y, [int]$Matches.mo, [int]$Matches.d
                    }
                    $res.beta = [bool]($en -match '(?i)\bbeta\b')
                    $res.note_ok = $true
                }
            } catch { Write-Verbose "unreadable release note in $name" }
        } elseif ($name -notmatch '/$' -and $name -notmatch '\.txt$' -and -not $res.rom -and $name -match '\.(\d[0-9A-Z]{1,4})$') {
            $res.rom = ($name -split '/')[-1]
            $res.rom_date = $date
            $ext = $Matches[1]
            $res.smbios_ver = $ext.Substring(0, 1) + '.' + $ext.Substring(1)
        }
        $i = $s
    }
    return $res
}

function Test-Version([string]$Code, [string]$Ver) {
    # The archive head of version $Ver of board $Code (cached), or $null when it does not exist.
    $base = Join-Path $BiosDir "${Code}v$Ver"
    if (Test-Path -LiteralPath "$base.404") { return $null }
    if (-not (Test-Path -LiteralPath "$base.r0")) {
        $r = Invoke-Remote -Url "$Dl/bos_exe/mb/${Code}v$Ver.zip" -Range 'bytes=0-4095'
        if ($r.Status -eq 404) { New-Item -ItemType File -Path "$base.404" -Force | Out-Null; return $null }
        if ($r.Status -ne 206 -and $r.Status -ne 200) { Add-LogLine "unexpected $($r.Status) for $Code v$Ver"; return $null }
        $bytes = $r.Bytes
        if ($bytes.Length -gt 4096) { $bytes = $bytes[0..4095] }
        [IO.File]::WriteAllBytes("$base.r0", [byte[]]$bytes)
    }
    $info = Read-ZipHead ([IO.File]::ReadAllBytes("$base.r0"))
    $info['file'] = "${Code}v$Ver"
    $info['ver'] = $Ver
    return $info
}

function Get-VerString([int]$Major, [int]$Index, [int]$Digit, [int]$Sub = 0) {
    if ($Index -lt 0 -or $Index -ge $Pos.Length) { return $null }
    $v = "$Major" + $Pos[$Index]
    if ($Digit -gt 0) { $v += "$Digit" }
    if ($Sub -gt 0) { $v += "$Sub" }
    return $v
}

function Invoke-Walk([string]$Code, $First, [Collections.Generic.List[object]]$Hits) {
    # Walks a BIOS line forward from its first hit ($First: m, ci, d) to its newest version.
    $m = $First.m; $ci = $First.ci; $d = $First.d
    if ($d -eq 0) {
        # Two-character versions: gallop over positions, tolerate gaps of up to 3, then sub-versions.
        $step = 4
        while ($true) {
            $moved = $false
            while ($step -ge 1) {
                $v = Get-VerString -Major $m -Index ($ci + $step) -Digit 0
                if ($v -and ($h = Test-Version $Code $v)) { $Hits.Add($h); $ci += $step; $moved = $true; break }
                $step = [int]($step / 2)
            }
            if ($moved) { $step = 4; continue }
            $found = $false
            foreach ($k in 1..3) {
                foreach ($dd in 0, 1) {
                    if ($k -eq 1 -and $dd -eq 0) { continue }
                    $v = Get-VerString -Major $m -Index ($ci + $k) -Digit $dd
                    if ($v -and ($h = Test-Version $Code $v)) {
                        $Hits.Add($h); $ci += $k; $found = $true
                        if ($dd -eq 1) {
                            foreach ($x in 2..9) {
                                $v2 = Get-VerString -Major $m -Index $ci -Digit $x
                                if ($h2 = Test-Version $Code $v2) { $Hits.Add($h2) } else { break }
                            }
                        }
                        break
                    }
                }
                if ($found) { break }
            }
            if ($found) { $step = 4; continue }
            break
        }
        foreach ($x in 1..9) { $v = Get-VerString -Major $m -Index $ci -Digit $x; if ($h = Test-Version $Code $v) { $Hits.Add($h) } else { break } }
    } else {
        # Three-character versions (1A1..1A9), then the next positions, then four-character sub-versions.
        $miss = 0
        while ($ci -lt $Pos.Length -and $miss -lt 2) {
            $any = $false
            for ($x = [Math]::Max(1, $d); $x -le 9; $x++) {
                $v = Get-VerString -Major $m -Index $ci -Digit $x
                if ($h = Test-Version $Code $v) { $Hits.Add($h); $any = $true; $d = $x }
                elseif ($x -gt $d + 1) { break }
            }
            if (-not $any) {
                $v0 = Get-VerString -Major $m -Index $ci -Digit 0
                if ($v0 -and ($h = Test-Version $Code $v0)) { $Hits.Add($h); $any = $true }
            }
            if ($any) { $miss = 0 } else { $miss++ }
            $ci++; $d = 1
        }
        $best = $Hits | Where-Object { $_.ver.Length -eq 3 } | Sort-Object { $_.ver } | Select-Object -Last 1
        if ($best) {
            foreach ($s in 1..9) {
                $v = $best.ver + "$s"
                if ($h = Test-Version $Code $v) { $Hits.Add($h) } else { break }
            }
        }
    }
}

function Find-Board([string]$Code) {
    $out = Join-Path $BoardDir "$Code.json"
    if (Test-Path -LiteralPath $out) { return }
    $hits = [Collections.Generic.List[object]]::new()
    $finder = @(@{ m = 1; ci = 1; d = 0 }, @{ m = 1; ci = 0; d = 0 }, @{ m = 1; ci = 10; d = 1 }, @{ m = 1; ci = 10; d = 0 })
    if ($Deep) {
        # Early versions are sometimes removed from the host (7D70 starts at 12): sample every third two-character
        # position of line 1, plus 1A2 and 1A4 for the AM5 800-series numbering.
        foreach ($p in '2', '3', '5', '8', 'B', 'E', 'H', 'K', 'N', 'Q', 'T') { $finder += @{ m = 1; ci = $Pos.IndexOf($p); d = 0 } }
        $finder += @{ m = 1; ci = 10; d = 2 }
        $finder += @{ m = 1; ci = 10; d = 4 }
    }
    $first = $null
    foreach ($f in $finder) {
        $v = Get-VerString -Major $f.m -Index $f.ci -Digit $f.d
        if ($h = Test-Version $Code $v) { $hits.Add($h); $first = $f; break }
    }
    $rec = [ordered]@{ code = $Code; status = 'none'; title = ''; model = ''; chipset = ''; lines = @(); versions = @() }
    if ($first) {
        $rec.title = $hits[0].title; $rec.model = $hits[0].model
        $rec.status = 'out_of_scope'
        for ($m = 1; $m -le 5; $m++) {
            $g = $null
            if ($m -eq 1) { $g = $first; $lh = $hits[0] }
            else {
                foreach ($f in @(@{ m = $m; ci = 0; d = 0 }, @{ m = $m; ci = 1; d = 0 }, @{ m = $m; ci = 10; d = 1 })) {
                    $v = Get-VerString -Major $f.m -Index $f.ci -Digit $f.d
                    if ($lh = Test-Version $Code $v) { $hits.Add($lh); $g = $f; break }
                }
            }
            if (-not $g) { break }
            $name = if ($lh.model) { $lh.model } else { $lh.title }
            $lineStatus = if (-not $name) { 'no_note' } elseif ($name -match $ChipsetRx) { 'in_scope' } else { 'out_of_scope' }
            $rec.lines += [ordered]@{ line = $m; status = $lineStatus; title = $lh.title }
            if ($lineStatus -ne 'out_of_scope') {
                if ($lineStatus -eq 'in_scope') { $rec.status = 'in_scope'; if (-not $rec.chipset) { $rec.chipset = $Matches[1] } }
                Invoke-Walk -Code $Code -First $g -Hits $hits
            }
        }
        if ($rec.status -ne 'in_scope' -and @($hits | Where-Object { ($_.model -or $_.title) -and (($_.model + ' ' + $_.title) -match $ChipsetRx) }).Count -gt 0) {
            $rec.status = 'in_scope'
        }
        $seen = @{}
        $rec.versions = @($hits | Where-Object { -not $seen.ContainsKey($_.ver) -and ($seen[$_.ver] = $true) } | Sort-Object { $_.ver } | ForEach-Object {
                [ordered]@{ ver = $_.ver; smbios_ver = $_.smbios_ver; note_ver = $_.note_ver; note_date = $_.note_date; rom = $_.rom
                    rom_date = $_.rom_date; beta = $_.beta; title = $_.title; ms = $_.ms }
            })
    }
    $rec | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $out -Encoding utf8
    Add-LogLine ('board {0} {1} {2} versions={3} requests={4}' -f $Code, $rec.status, ($rec.title -replace '[^\x20-\x7E]', ''), $rec.versions.Count, $script:Requests)
}

function Get-CodeList {
    if ($script:CodeArg) { return @($script:CodeArg -split '[,\s]+' | Where-Object { $_ }) }
    # MS codes are '7' + series letter (C, D, E, F) + two decimal digits. Boards from late 2019 on start around
    # 7C30 (X570) and 7C70 (Intel 400 series).
    $ranges = @(@('7E', 0, 99), @('7F', 0, 49), @('7D', 0, 99), @('7C', 70, 99), @('7C', 30, 69))
    foreach ($r in $ranges) { for ($c = $r[1]; $c -le $r[2]; $c++) { '{0}{1:00}' -f $r[0], $c } }
}

function Get-MissedCode([string]$Path) {
    # The MS codes of the committed MSI boards whose record in $BoardDir holds no release: the first versions of these
    # boards are no longer on the server, and the plain finder starts from them.
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    $codes = @{}
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        if ($line -cmatch '^MSI\t[^\t]*\(MS-([0-9A-Z]{4})\)\t') { $codes[$Matches[1]] = $true }
    }
    foreach ($code in $codes.Keys | Sort-Object) {
        $bj = Join-Path $BoardDir "$code.json"
        if ((Test-Path -LiteralPath $bj) -and (Get-Content -LiteralPath $bj -Raw) -match '"status":\s*"none"') { $code }
    }
}

function Write-ProgressFile([string]$Step) {
    $boards = @(Get-ChildItem -LiteralPath $BoardDir -Filter *.json)
    $inScope = @($boards | Where-Object { (Get-Content -LiteralPath $_.FullName -Raw) -match '"status":\s*"in_scope"' }).Count
    $txt = "updated_utc: {0}`r`nphase: {1}`r`ncodes_done: {2} (in scope: {3})`r`nrequests_this_run: {4}`r`n" -f
        [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', $Inv), $Step, $boards.Count, $inScope, $script:Requests
    Set-Content -LiteralPath (Join-Path $OutDir 'progress.txt') -Value $txt -Encoding ascii
}

function Find-Manual($Rec) {
    # The user guide of one BIOS line ($Rec: code, key = <code>-<line>, model), as text.
    $out = Join-Path $ManDir "$($Rec.key).json"
    if (Test-Path -LiteralPath $out) { return }
    $model = ($Rec.model -split '\s*/\s*')[0]
    $base = ($model -replace '\s+', '').ToUpperInvariant()
    $found = $null
    foreach ($c in "$base`_EN.pdf", "$base`_English.pdf", "$base.pdf") {
        $marker = Join-Path $ManDir "$c.404"
        if (Test-Path -LiteralPath $marker) { continue }
        $r = Invoke-Remote -Url "$Dl/archive/mnu_exe/mb/$c" -Method 'HEAD'
        if ($r.Status -eq 200) { $found = $c; break }
        if ($r.Status -eq 404) { New-Item -ItemType File -Path $marker -Force | Out-Null }
    }
    $res = [ordered]@{ code = $Rec.code; key = $Rec.key; model = $model; manual = ''; url = '' }
    if ($found) {
        $txt = Join-Path $ManDir ($found -replace '\.pdf$', '.txt')
        if (-not (Test-Path -LiteralPath $txt)) {
            $r = Invoke-Remote -Url "$Dl/archive/mnu_exe/mb/$found"
            if ($r.Status -eq 200) {
                $pdf = Join-Path $ManDir $found
                [IO.File]::WriteAllBytes($pdf, $r.Bytes)
                & $PdfToText -q -layout -f 1 -l 40 -enc UTF-8 $pdf $txt
                if (-not $script:KeepPdfFile) { Remove-Item -LiteralPath $pdf -Force }
            }
        }
        if (Test-Path -LiteralPath $txt) { $res.manual = Split-Path $txt -Leaf; $res.url = "$Dl/archive/mnu_exe/mb/$found" }
    }
    $res | ConvertTo-Json | Set-Content -LiteralPath $out -Encoding utf8
    Add-LogLine "manual $($Rec.key) $model -> $($res.manual)"
}

function Get-ManualFact([string]$TxtPath) {
    # Slots, maximum capacity, memory type and socket from a user guide's text.
    $r = @{ slots = ''; max = ''; mem = ''; socket = '' }
    if (-not (Test-Path -LiteralPath $TxtPath)) { return $r }
    $t = (Get-Content -LiteralPath $TxtPath -Raw -Encoding utf8) -replace '[^\x20-\x7E\r\n]', ' '
    $t = $t -replace '\s+', ' '
    $m = [regex]::Match($t, '(?i)\b(\d)\s*x\s*DDR\s*([45])\s*(?:[A-Z\-]+\s*){0,2}?(?:memory\s*)?(?:slots?|DIMMs?)\b')
    if ($m.Success) {
        $r.slots = $m.Groups[1].Value; $r.mem = 'DDR' + $m.Groups[2].Value
        $tail = $t.Substring($m.Index, [Math]::Min(400, $t.Length - $m.Index))
        $g = [regex]::Match($tail, '(?i)up\s*to\s*(\d{2,4})\s*GB')
        if ($g.Success) { $r.max = $g.Groups[1].Value }
    }
    $s = [regex]::Match($t, '(?i)\bsocket\s*(AM4|AM5|LGA\s*1200|LGA\s*1700|LGA\s*1851)')
    if ($s.Success) { $r.socket = $s.Groups[1].Value -replace '\s', '' }
    return $r
}

function Get-Distance([string]$A, [string]$B) {
    # Levenshtein distance (case-sensitive).
    $d = [int[, ]]::new($A.Length + 1, $B.Length + 1)
    for ($i = 0; $i -le $A.Length; $i++) { $d[$i, 0] = $i }
    for ($j = 0; $j -le $B.Length; $j++) { $d[0, $j] = $j }
    for ($i = 1; $i -le $A.Length; $i++) {
        for ($j = 1; $j -le $B.Length; $j++) {
            $c = if ($A[$i - 1] -ceq $B[$j - 1]) { 0 } else { 1 }
            $up = $d[($i - 1), $j] + 1
            $left = $d[$i, ($j - 1)] + 1
            $diag = $d[($i - 1), ($j - 1)] + $c
            $d[$i, $j] = [Math]::Min([Math]::Min($up, $left), $diag)
        }
    }
    return $d[$A.Length, $B.Length]
}

function Export-MsiTable {
    $rows = [Collections.Generic.List[string]]::new()
    $detail = [Collections.Generic.List[string]]::new()
    $rows.Add(('vendor', 'model', 'smbios_product', 'chipset', 'socket', 'memory_type', 'dimm_slots', 'max_memory_gib',
            'bios_version', 'bios_date', 'source_url') -join "`t")
    $detail.Add(('ms_code', 'bios_line', 'model', 'release_file', 'release_smbios_ver', 'release_note_date', 'rom_build_date',
            'excluded_newest_sub', 'excluded_sub_date', 'manual_url', 'manual_socket', 'title_variants') -join "`t")
    $asOf = $null
    foreach ($f in Get-ChildItem -LiteralPath $BoardDir -Filter *.json | Sort-Object Name) {
        $b = Get-Content -LiteralPath $f.FullName -Raw | ConvertFrom-Json
        if ($b.status -ne 'in_scope') { continue }
        if ($null -eq $asOf -or $f.LastWriteTimeUtc.Date -lt $asOf) { $asOf = $f.LastWriteTimeUtc.Date }
        $code = $b.code
        foreach ($lg in @($b.versions | Where-Object { $_.note_date } | Group-Object { $_.ver.Substring(0, 1) })) {
            $vers = @($lg.Group)
            # Base form = release; one extra trailing digit = sub-version (beta or hotfix), excluded.
            $threeBase = (@($vers | Where-Object { $_.ver.Length -eq 2 }).Count -eq 0) -and (@($vers | Where-Object { $_.ver.Length -eq 3 }).Count -gt 0)
            $baseLen = if ($threeBase) { 3 } else { 2 }
            $base = @($vers | Where-Object { $_.ver.Length -eq $baseLen } | Sort-Object note_date, ver)
            $sub = @($vers | Where-Object { $_.ver.Length -ne $baseLen } | Sort-Object note_date, ver)
            $newest = if ($base) { $base[-1] } else { $null }
            # Every board named in any release note of the line gets a row (a line's title grows as boards are
            # added: "B650 GAMING PLUS WIFI" -> "... / B650 GAMING PLUS / PRO B650-S WIFI").
            $count = [ordered]@{}; $raw = @{}; $disp = @{}
            foreach ($v in ($vers | Sort-Object note_date, ver)) {
                if ($v.title -notmatch '^(?<m>.+?)\s*\(MS-') { continue }
                $parts = @($Matches.m -split '\s*/\s*')
                foreach ($p in $parts) {
                    # Noise: a version after the name ("... DDR4 V2.G"), parenthesised notes ("(MIA)").
                    $n = (($p -replace '\(.*?\)', '' -replace '\s+V\d\.[0-9A-Z]{1,3}$', '') -replace '\s+', ' ').Trim()
                    if (-not $n) { continue }
                    $k = $n.ToUpperInvariant()
                    if (-not $count.Contains($k)) { $count[$k] = 0 }
                    $count[$k]++
                    $disp[$k] = $n
                    if ($parts.Count -eq 1 -and $v.title -match '^(?<p>(?<n>[^()]+?)\s*\(MS-[0-9A-Z]{4}\))' -and
                        (($Matches.n -replace '\s+', ' ').Trim() -eq $n)) { $raw[$k] = ($Matches.p -replace '\s+', ' ').Trim() }
                }
            }
            if ($count.Count -eq 0) { continue }
            # One-off typos: seen once, same length +-1 and edit distance <= 2 from a name seen more often.
            $models = @(foreach ($k in $count.Keys) {
                    $typo = $false
                    if ($count[$k] -eq 1) {
                        foreach ($o in $count.Keys) {
                            if ($o -ne $k -and $count[$o] -ge 2 -and [Math]::Abs($o.Length - $k.Length) -le 1 -and (Get-Distance $k $o) -le 2) { $typo = $true; break }
                        }
                    }
                    if (-not $typo) { $k }
                })
            $titleVariants = @($count.Keys | ForEach-Object { $disp[$_] })
            $subNew = if ($sub -and (-not $newest -or $sub[-1].note_date -ge $newest.note_date)) { $sub[-1] } else { $null }
            $man = $null
            $manJson = Join-Path $ManDir "$code-$($lg.Name).json"
            if (Test-Path -LiteralPath $manJson) { $man = Get-Content -LiteralPath $manJson -Raw | ConvertFrom-Json }
            $mf = if ($man -and $man.manual) { Get-ManualFact (Join-Path $ManDir $man.manual) } else { @{ slots = ''; max = ''; mem = ''; socket = '' } }
            foreach ($key in $models) {
                $model = $disp[$key]
                if ($model -notmatch $ChipsetRx) { continue }
                $chip = $Matches[1]
                $sock = $Socket[$chip]
                $mem = $mf.mem
                if (-not $mem) {
                    $mem = switch ($sock) {
                        'AM4' { 'DDR4' } 'LGA1200' { 'DDR4' } 'AM5' { 'DDR5' } 'LGA1851' { 'DDR5' }
                        'LGA1700' { if ($model -match 'DDR4') { 'DDR4' } elseif ($model -match 'DDR5') { 'DDR5' } else { '' } }
                    }
                }
                $ver = ''; $date = ''; $src = ''
                if ($newest) {
                    $ver = $newest.smbios_ver
                    # ROM entry beyond the fetched 4 KiB: two-character file versions map to x.y0 (1Q = 1.Q0).
                    if (-not $ver -and $newest.ver.Length -eq 2) { $ver = $newest.ver.Substring(0, 1) + '.' + $newest.ver.Substring(1) + '0' }
                    # The ROM build date is what SMBIOS reports; the release note is dated days later.
                    $date = if ($newest.rom_date) { $newest.rom_date } else { $newest.note_date }
                    $src = "$Dl/bos_exe/mb/${code}v$($newest.ver).zip"
                }
                # A single-board title keeps MSI's own spelling (it matched SMBIOS type 2 on MS-7E49).
                $smb = if ($raw.ContainsKey($key)) { $raw[$key] } else { "$model (MS-$code)" }
                $rows.Add(('MSI', $model, $smb, $chip, $sock, $mem, $mf.slots, $mf.max, $ver, $date, $src) -join "`t")
                $detail.Add(($code, $lg.Name, $model, $(if ($newest) { "${code}v$($newest.ver).zip" } else { '' }), $ver,
                        $(if ($newest) { $newest.note_date } else { '' }), $(if ($newest) { $newest.rom_date } else { '' }),
                        $(if ($subNew) { "${code}v$($subNew.ver).zip $($subNew.smbios_ver)" } else { '' }),
                        $(if ($subNew) { $subNew.note_date } else { '' }), $(if ($man -and $man.url) { $man.url } else { '' }),
                        $mf.socket, ($titleVariants -join ' | ')) -join "`t")
            }
        }
    }
    if ($rows.Count -le 1) { throw 'No board in scope was found: nothing was written. Read fetch.log; the site may have changed.' }
    $enc = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText((Join-Path $OutDir 'msi.tsv'), (($rows -join "`n") + "`n"), $enc)
    [IO.File]::WriteAllText((Join-Path $OutDir 'msi-bios-detail.tsv'), (($detail -join "`n") + "`n"), $enc)
    if ($null -ne $asOf) {
        [IO.File]::WriteAllText((Join-Path $OutDir 'as_of.txt'), $asOf.ToString('yyyy-MM-dd', $Inv) + "`n", $enc)
    }
    Write-Output ('msi.tsv: {0} rows; as of {1}' -f ($rows.Count - 1), $(if ($asOf) { $asOf.ToString('yyyy-MM-dd', $Inv) } else { '-' }))
    $missed = @(Get-MissedCode $Committed)
    $gone = @($missed | Where-Object { Test-Path -LiteralPath (Join-Path $BoardDir "$_.deep") })
    $again = @($missed | Where-Object { $gone -notcontains $_ })
    if ($again.Count -gt 0) {
        Write-Output ('Rows of committed boards are missing: the plain search found no release for the MS codes {0}. Run ' -f ($again -join ', ') +
            ('-Phase bios -Codes "{0}", which searches them wider, then -Phase parse.' -f ($again -join ',')))
    }
    if ($gone.Count -gt 0) {
        Write-Output ('Rows of committed boards are missing: the wider search found no release either for the MS codes {0}.' -f ($gone -join ', '))
    }
}

Add-LogLine "start phase=$Phase"
if ($Refresh -and $Phase -ne 'parse') {
    Get-ChildItem -LiteralPath $BoardDir -File | Where-Object { $_.Extension -in '.json', '.deep' } | Remove-Item -Force
    Get-ChildItem -LiteralPath $BiosDir -Filter '*.404' -File | Remove-Item -Force
}
if ($Phase -in 'bios', 'all') {
    $n = 0
    foreach ($code in Get-CodeList) {
        Find-Board $code
        if ((++$n % 10) -eq 0) { Write-ProgressFile 'bios' }
    }
    # Second pass: codes without a hit, with the wider finder; without -Deep only those of the committed boards.
    $wide = @(if ($Deep -or $Phase -eq 'all') { Get-CodeList }
        else { $missed = @(Get-MissedCode $Committed); Get-CodeList | Where-Object { $missed -contains $_ } })
    if ($wide.Count -gt 0) {
        foreach ($code in $wide) {
            $bj = Join-Path $BoardDir "$code.json"
            $dj = Join-Path $BoardDir "$code.deep"
            if ((Test-Path -LiteralPath $dj) -or -not (Test-Path -LiteralPath $bj)) { continue }
            if ((Get-Content -LiteralPath $bj -Raw) -notmatch '"status":\s*"none"') { continue }
            Remove-Item -LiteralPath $bj
            $Deep = $true
            Find-Board $code
            New-Item -ItemType File -Path $dj -Force | Out-Null
            if ((++$n % 10) -eq 0) { Write-ProgressFile 'bios-deep' }
        }
    }
    Write-ProgressFile 'bios done'
}
if ($Phase -in 'manuals', 'all') {
    if (-not (Test-Path -LiteralPath $PdfToText)) { throw "pdftotext not found at $PdfToText (-PdfToText <exe>)" }
    foreach ($f in Get-ChildItem -LiteralPath $BoardDir -Filter *.json) {
        $rec = Get-Content -LiteralPath $f.FullName -Raw | ConvertFrom-Json
        if ($rec.status -ne 'in_scope') { continue }
        foreach ($grp in @($rec.versions | Where-Object { $_.title } | Group-Object { $_.ver.Substring(0, 1) })) {
            $t = ($grp.Group | Sort-Object note_date, ver)[-1].title
            if ($t -notmatch '^(?<m>.+?)\s*\(MS-') { continue }
            $mdl = $Matches.m.Trim()
            if ($mdl -notmatch $ChipsetRx) { continue }
            Find-Manual ([pscustomobject]@{ code = $rec.code; key = "$($rec.code)-$($grp.Name)"; model = $mdl })
        }
    }
    Write-ProgressFile 'manuals done'
}
if ($Phase -in 'parse', 'all') { Export-MsiTable }
Add-LogLine "end phase=$Phase requests=$($script:Requests)"
