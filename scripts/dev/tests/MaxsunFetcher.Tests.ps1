# Non-elevated behaviour test for scripts\dev\facts\fetch-maxsun.ps1 (no network). Run by `cargo xtask check` in
# Windows PowerShell 5.1 and PowerShell 7. The fetcher rebuilds maxsun.tsv (-ParseOnly) from a small synthetic cache
# written to a temporary folder: a CN download list, three GBK download pages (BIOS tables with a beta row and
# releases, MM/DD/YYYY and YYYY/MM/DD dates, Chinese series names), a CN product page and an English store page.
# The folder is removed afterwards. Chinese text is built from code points to keep this file ASCII.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-maxsunfetch-test-' + [guid]::NewGuid().ToString('N'))
$raw = Join-Path $tmp 'raw'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$codePages = 'System.Text.CodePagesEncodingProvider' -as [type]
if ($null -ne $codePages) { [System.Text.Encoding]::RegisterProvider($codePages::Instance) }
$gbk = [System.Text.Encoding]::GetEncoding('GB18030')

function Get-Han([int[]]$Code) { -join ($Code | ForEach-Object { [string][char]$_ }) }
$terminator = Get-Han 0x7EC8, 0x7ED3, 0x8005      # zhongjiezhe
$milestone = Get-Han 0x91CC, 0x7A0B, 0x7891       # lichengbei
$biosUpdate = 'BIOS' + (Get-Han 0x66F4, 0x65B0)   # BIOS gengxin (BIOS update)
$related = Get-Han 0x76F8, 0x5173                 # xiangguan (related)
$betaText = Get-Han 0x6D4B, 0x8BD5, 0x7248        # ceshiban (test version)
$memory = Get-Han 0x5185, 0x5B58                  # neicun (memory)
$maxSupport = Get-Han 0x6700, 0x5927, 0x652F, 0x6301   # zuida zhichi (supports at most)
$comma = Get-Han 0xFF0C
$times = Get-Han 0xD7

function Write-Fixture([string]$Url, [string]$Text, [System.Text.Encoding]$Encoding, [string]$Written = '') {
    # The cache file fetch-maxsun.ps1 reads: the first 32 hexadecimal digits of SHA-256 of the URL + .raw.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    $path = Join-Path $raw ($h.Substring(0, 32) + '.raw')
    [System.IO.File]::WriteAllBytes($path, $Encoding.GetBytes($Text))
    if ($Written) {
        $when = [DateTime]::ParseExact($Written, 'yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)
        [System.IO.File]::SetLastWriteTimeUtc($path, [DateTime]::SpecifyKind($when.AddHours(12), [DateTimeKind]::Utc))
    }
}

function Format-BiosPage([string]$Title, [string[]]$Row, [string]$Extra = '') {
    # A download page: menu h1 headings, the board's h1, the BIOS table, then the related-drivers section.
    '<html><body><h1>menu</h1><li><a href="down/mb/intel/">INTEL</a></li><h1>' + $Title + '</h1>' + $Extra +
        '<table><tbody><tr><td colspan="6">' + $biosUpdate + '</td></tr><tr><td>BIOS</td><td>date</td><td>notes</td></tr>' +
        ($Row -join '') + '</tbody></table><h2>' + $related + '</h2></body></html>'
}

function Format-Row([string]$Version, [string]$Date, [string]$Note) {
    '<tr><td align="center">' + $Version + '</td><td align="center">' + $Date + '</td><td>' + $Note + '</td></tr>'
}

function Read-Tsv([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    @([System.IO.File]::ReadAllLines($Path) | Where-Object { $_ })
}

$cn = 'https://www.maxsun.com.cn/'
$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`t" +
    "bios_date`tsource_url`tsmbios_verified"

try {
    $null = New-Item -ItemType Directory -Path $raw -Force
    # CN download list: three boards in scope and a SoC board (left out, named in the notes).
    $entries = @(('2026/0101/9001.html', "MS-$terminator B760M D4"), ('2026/0102/9002.html', 'MS-Challenger B860M WIFI V2'),
        ('2026/0103/9003.html', "MS-$milestone B760M WIFI"), ('2026/0104/9004.html', 'MS-N150 ITX'))
    $list = ($entries | ForEach-Object {
            '<li> <span class="newstitle"><a href="' + $_[0] + '" target="_blank" class="url">' + $_[1] +
            '</a></span> <span class="newsjointime">2026-09-30</span></li>'
        }) -join "`n"
    Write-Fixture -Url "${cn}down/mb/intel/" -Text ('<div class="msnewslist">' + $list + '</div>') -Encoding $gbk

    # Terminator B760M D4 (SMBIOS product verified from a BIOS image): a newer beta, the newest release, an older one.
    $rows = @(
        (Format-Row -Version 'B1.9G(beta)' -Date '09/20/2026' -Note 'test'),
        (Format-Row -Version 'B1.8G' -Date '08/05/2026' -Note '1. fixes'),
        (Format-Row -Version 'B1.5G' -Date '11/03/2025' -Note '1. first release'))
    Write-Fixture -Url "${cn}2026/0101/9001.html" -Text (Format-BiosPage -Title "MS-$terminator B760M D4" -Row $rows) `
        -Encoding $gbk -Written '2026-09-30'
    # Challenger B860M WIFI V2 (SMBIOS product from the naming convention, revision dropped): a beta marked in the
    # notes cell, YYYY/MM/DD dates.
    $rows = @(
        (Format-Row -Version 'E1.3D' -Date '2026/09/01' -Note $betaText),
        (Format-Row -Version 'E1.2D' -Date '2026/07/15' -Note 'stable'),
        (Format-Row -Version 'E1.0D' -Date '2026/03/02' -Note 'first'))
    Write-Fixture -Url "${cn}2026/0102/9002.html" -Text (Format-BiosPage -Title 'MS-Challenger B860M WIFI V2' -Row $rows) `
        -Encoding $gbk -Written '2026-10-01'
    # Milestone B760M WIFI (no SMBIOS product: Milestone boards use other codes); memory type from the page only.
    $rows = @(Format-Row -Version 'H1.1G' -Date '2026/05/06' -Note 'first')
    $page = Format-BiosPage -Title "MS-$milestone B760M WIFI" -Row $rows -Extra '<p>DDR5 QVL</p>'
    Write-Fixture -Url "${cn}2026/0103/9003.html" -Text $page -Encoding $gbk -Written '2026-10-01'

    # CN product page of the Terminator board: memory row, link to its download page.
    Write-Fixture -Url "${cn}list.php?catid=25" -Encoding $gbk -Text ('<span class="listproducttitle"><a ' +
        'href="2026/0201/9101.html" target="_blank" data-url1="2026/0201/9101.html" data-url2="">MS-' + $terminator +
        ' B760M D4</a></span>')
    Write-Fixture -Url "${cn}2026/0201/9101.html" -Encoding $gbk -Text ('<a class="qudongxiazai" href="' + $cn +
        '2026/0101/9001.html" target="_blank">BIOS</a><ul>' + "`n" + '<li>CPU</li><li>LGA1700</li></ul><ul>' + "`n" +
        '<li>' + $memory + '</li>' + "`n" + '<li>2 x DIMM DDR4' + $comma + $maxSupport + '64GB</li>' + "`n" + '</ul>')

    # English store: the B860M board without its revision (matched to V2) and a product that is not a board.
    Write-Fixture -Url 'https://www.maxsun.com/products.json?limit=250&page=1' -Encoding $utf8 -Text ('{"products":[' +
        '{"title":"MS-Challenger B860M WIFI","handle":"challenger-b860m-wifi","product_type":"Motherboard"},' +
        '{"title":"ML01","handle":"ml01","product_type":"AIO/Mini PC"}]}')
    Write-Fixture -Url 'https://www.maxsun.com/products/challenger-b860m-wifi' -Encoding $utf8 -Text ('<html><body><ul>' +
        '<li>Memory</li><li>4' + $times + ' DDR5 DIMM slots; up to 256GB; dual-channel</li></ul></body></html>')

    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-maxsun.ps1') `
        -ParseOnly -OutDir $tmp
    Assert-That ($LASTEXITCODE -eq 0) "fetch-maxsun.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $lines = Read-Tsv (Join-Path $tmp 'maxsun.tsv')
    Assert-That ($lines.Count -eq 4) "maxsun.tsv has a header and three rows (got $($lines.Count) lines)"
    if ($lines.Count -ge 4) {
        Assert-That ($lines[0] -ceq $header) 'maxsun.tsv header (12 columns)'
        $want1 = "Maxsun`tMS-Milestone B760M WIFI`t`tB760`tLGA1700`tDDR5`t`t`tH1.1G`t2026-05-06`t${cn}2026/0103/9003.html`tno"
        $want2 = "Maxsun`tMS-Terminator B760M D4`tMS-Terminator B760M D4`tB760`tLGA1700`tDDR4`t2`t64`tB1.8G`t2026-08-05`t" +
            "${cn}2026/0101/9001.html`tyes"
        $want3 = "Maxsun`tMS-Challenger B860M WIFI V2`tMS-Challenger B860M WIFI`tB860`tLGA1851`tDDR5`t4`t256`tE1.2D`t" +
            "2026-07-15`t${cn}2026/0102/9002.html`tno"
        Assert-That ($lines[1] -ceq $want1) "row 1: no SMBIOS product for a Milestone board, memory type from the page (got '$($lines[1])')"
        Assert-That ($lines[2] -ceq $want2) "row 2: verified SMBIOS product, newest release, beta excluded, CN spec (got '$($lines[2])')"
        Assert-That ($lines[3] -ceq $want3) "row 3: convention SMBIOS product unverified, beta in notes excluded, store spec (got '$($lines[3])')"
    }
    $asOf = Join-Path $tmp 'as_of.txt'
    Assert-That (Test-Path -LiteralPath $asOf) 'fetch-maxsun.ps1 writes as_of.txt'
    if (Test-Path -LiteralPath $asOf) {
        $got = [System.IO.File]::ReadAllText($asOf)
        Assert-That ($got -ceq "2026-09-30`n") "as_of.txt is the oldest download page used (got '$got')"
    }
    $notes = Read-Tsv (Join-Path $tmp 'maxsun-notes.tsv')
    Assert-That (@($notes | Where-Object { $_ -like 'MS-N150 ITX*left out*' }).Count -eq 1) 'the SoC board is named in the notes'

    # -SkipStore: the same cache, store pages included, which must not be read. One more download page names two
    # boards, the second only as a variant; another is named by a product page alone. Committed file: that variant, a
    # board of the store (no BIOS release), a board whose download page is gone, two boards of the lists and another
    # vendor's board.
    $firstRaw = $raw
    $skip = Join-Path $tmp 'skip'
    $raw = Join-Path $skip 'raw'
    $null = New-Item -ItemType Directory -Path $raw -Force
    Get-ChildItem -LiteralPath $firstRaw -File | Copy-Item -Destination $raw
    $variant = '<li> <span class="newstitle"><a href="2026/0105/9005.html" class="url">MS-Challenger B760ITX D5/D5 WIFI</a></span></li>'
    Write-Fixture -Url "${cn}down/mb/intel/" -Text ('<div class="msnewslist">' + $list + $variant + '</div>') -Encoding $gbk
    Write-Fixture -Url "${cn}2026/0105/9005.html" -Encoding $gbk -Written '2026-10-01' -Text (Format-BiosPage `
            -Title 'MS-Challenger B760ITX D5/D5 WIFI' -Row @(Format-Row -Version 'H1.2G' -Date '2026/06/01' -Note 'first'))
    Write-Fixture -Url "${cn}list.php?catid=124" -Encoding $gbk -Text ('<a href="2026/0202/9102.html" ' +
        'data-url1="2026/0202/9102.html" data-url2="">MS-iCraft B550M</a>')
    Write-Fixture -Url "${cn}2026/0202/9102.html" -Encoding $gbk -Text ('<a class="qudongxiazai" href="' + $cn +
        '2026/0106/9006.html" target="_blank">BIOS</a>')
    Write-Fixture -Url "${cn}2026/0106/9006.html" -Encoding $gbk -Written '2026-10-01' -Text (Format-BiosPage `
            -Title 'MS-iCraft B550M' -Row @(Format-Row -Version 'H2.4G' -Date '2023/08/08' -Note 'first'))
    $committed = Join-Path $skip 'boards.tsv'
    [System.IO.File]::WriteAllText($committed, ((@(
                    "# as_of`tMaxsun`t2026-10-06`tofficial Maxsun pages",
                    "vendor`tproduct`tchipset`tsocket`tmemory`tslots`tmax_gib`tbios_version`tbios_date`tproduct_verified",
                    "ASUS`tPRIME B550M-X`tB550`tAM4`tDDR4`t4`t128`t-`t-`tyes",
                    "Maxsun`tMS-Challenger B550M Store`tB550`tAM4`tDDR4`t2`t64`t-`t-`tno",
                    "Maxsun`tMS-Challenger B760ITX D5 WIFI`tB760`tLGA1700`tDDR5`t2`t96`tH1.1G`t2026-03-01`tno",
                    "Maxsun`tMS-Challenger B860M WIFI`tB860`tLGA1851`tDDR5`t4`t256`tE1.0D`t2026-03-02`tno",
                    "Maxsun`tMS-Milestone B760M WIFI`tB760`tLGA1700`tDDR5`t-`t-`t-`t-`tno",
                    "Maxsun`tMS-Old B760M`tB760`tLGA1700`tDDR5`t2`t96`tH1.0G`t2025-01-01`tno") -join "`n") + "`n"), $utf8)
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-maxsun.ps1') `
        -ParseOnly -SkipStore -Committed $committed -OutDir $skip
    Assert-That ($LASTEXITCODE -eq 0) "fetch-maxsun.ps1 -SkipStore exits 0 (got $LASTEXITCODE)"
    $got = @(Read-Tsv (Join-Path $skip 'maxsun.tsv') | Select-Object -Skip 1)
    $models = @($got | ForEach-Object { ($_ -split "`t")[1] })
    $want = 'MS-Challenger B550M Store', 'MS-iCraft B550M', 'MS-Challenger B760ITX D5', 'MS-Challenger B760ITX D5 WIFI',
        'MS-Milestone B760M WIFI', 'MS-Old B760M', 'MS-Terminator B760M D4', 'MS-Challenger B860M WIFI V2'
    Assert-That (($models -join '|') -ceq ($want -join '|')) "-SkipStore: the boards of the Chinese site, the known variant and the committed rest (got $($models -join '|'))"
    Assert-That (@($got | Where-Object { $_ -like '*iCraft B550M*H2.4G*' }).Count -eq 1) 'a download page that only a product page names is read'
    $old = @($got | Where-Object { $_ -like '*MS-Old B760M*' } | ForEach-Object { ($_ -split "`t")[5..9] -join '|' })
    Assert-That (($old -join ' ') -ceq 'DDR5|2|96||') "-SkipStore: a committed board whose download page is gone keeps its memory facts, not its BIOS release (got '$old')"
    $store = "Maxsun`tMS-Challenger B550M Store`tMS-Challenger B550M Store`tB550`tAM4`tDDR4`t2`t64`t`t`thttps://www.maxsun.com/`tno"
    Assert-That ($got -ccontains $store) "-SkipStore: a board that only the store has keeps its committed row (got '$($got | Select-Object -First 1)')"
    $b860 = @($got | Where-Object { $_ -like '*B860M WIFI V2*' } | ForEach-Object { ($_ -split "`t")[6, 7, 8] -join '|' })
    Assert-That (($b860 -join ' ') -ceq '||E1.2D') "-SkipStore: no memory fact from the cached store page, the newest BIOS from the Chinese site (got '$b860')"
    $notes = Read-Tsv (Join-Path $skip 'maxsun-notes.tsv')
    Assert-That (@($notes | Where-Object { $_ -like '*the store was left out (-SkipStore)*' }).Count -eq 1) '-SkipStore: the notes say that the store was left out'
    Assert-That (@($notes | Where-Object { $_ -like 'MS-Old B760M*without its BIOS release H1.0G*' }).Count -eq 1) '-SkipStore: the notes name the BIOS release that was not seen'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'MaxsunFetcher.Tests.ps1: all assertions passed'
exit 0
