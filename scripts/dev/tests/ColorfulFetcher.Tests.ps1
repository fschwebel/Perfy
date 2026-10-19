# Non-elevated behaviour test for scripts\dev\facts\fetch-colorful.ps1 (no network). Runs in Windows PowerShell 5.1
# and PowerShell 7. The fetcher rebuilds colorful.tsv with -ParseOnly from a synthetic cache fixture written to a
# temporary folder (the en and cn sites' list, specification and download JSON), so no request is made; the folder
# is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-colorfulfetch-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object System.Text.UTF8Encoding($false)
$observed = New-Object DateTime 2026, 9, 30, 12, 0, 0, ([DateTimeKind]::Utc)

function Write-Fixture([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir }
    [System.IO.File]::WriteAllText($Path, $Text, $utf8)
    # The download lists' write time is the date their newest release was observed (as_of.txt).
    [System.IO.File]::SetLastWriteTimeUtc($Path, $observed)
}

function Read-Tsv([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    @([System.IO.File]::ReadAllLines($Path) | Where-Object { $_ })
}

$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`t" +
    "bios_date`tsource_url`tsmbios_verified"

try {
    $out = Join-Path $tmp 'colorful'
    $en = Join-Path $out 'raw\en'
    $cn = Join-Path $out 'raw\cn'
    # en: an AM5 board (also on cn), an LGA1700 board whose specification names no memory type, and an X570 board
    # (out of scope: no row, its files are never read).
    Write-Fixture (Join-Path $en 'list_p1.json') ('{"total":3,"data":[{"id":"e1","mid":"84","title":" iGame B850M ULTRA V14"},' +
        '{"id":"e2","mid":"84","title":"BATTLE-AX B760M-T PRO V20"},{"id":"e3","mid":"84","title":"CVN X570 GAMING PRO V14"}]}')
    Write-Fixture (Join-Path $en 'attr_e1.json') ('[{"attribute_id":"143","content":"AMD B850"},' +
        '{"attribute_id":"144","content":"2 DDR5 memory sockets, up to 128 GB"}]')
    # e1: a newer beta (excluded), the newest release (also on cn, dated earlier there) and an older release.
    Write-Fixture (Join-Path $en 'dl_e1.json') ('[' +
        '{"title":"B850M Chipset Driver","content":"<p>Driver (2026/09/20)</p>","edit_time":"09/20/2026 10:00:00","files":"2898"},' +
        '{"title":"BIOS 1020","content":"<p>BIOS version: 1020 (2026/09/15) Beta</p>","edit_time":"09/15/2026 10:00:00","files":"2899"},' +
        '{"title":"BIOS 1012","content":"<p>BIOS version: 1012 (2026/08/26)</p>","edit_time":"08/26/2026 10:00:00","files":"2899"},' +
        '{"title":"BIOS 1010","content":"<p>BIOS version: 1010 (2026/07/01)</p>","edit_time":"07/01/2026 10:00:00","files":"2899"}]')
    Write-Fixture (Join-Path $en 'attr_e2.json') ('[{"attribute_id":"143","content":"Intel B760"},' +
        '{"attribute_id":"144","content":"2 memory slots, up to 64 GB"}]')
    # e2: a newer release marked "test version" in Chinese (a beta, excluded); the release text has no date, so
    # the upload time is the date.
    Write-Fixture (Join-Path $en 'dl_e2.json') ('[' +
        '{"title":"BIOS 1015","content":"<p>\u6D4B\u8BD5 BIOS version: 1015 (2026/09/01)</p>","edit_time":"09/01/2026 10:00:00","files":"2899"},' +
        '{"title":"BIOS 1013","content":"<p>Fixes</p>","edit_time":"05/13/2026 18:20:51","files":"2899"}]')
    # cn: the AM5 board again (a larger total capacity) and a board listed only there, named with a Chinese
    # nickname in full-width parentheses, whose memory type comes from the D5 marker of its name.
    Write-Fixture (Join-Path $cn 'list_p1.json') ('{"total":2,"data":[{"id":"102","mid":"84","title":"iGame B850M ULTRA V14"},' +
        '{"id":"101","mid":"84","title":"BATTLE-AX B760M-G WIFI D5 V21\uFF08\u5149\u5F71\uFF09"}]}')
    Write-Fixture (Join-Path $cn 'attr_102.json') ('[{"attribute_id":"144","content":' +
        '"\u63D0\u4F9B2\u6761DDR5\u5185\u5B58\u63D2\u69FD\uFF0C\u603B\u5185\u5B58\u5BB9\u91CF\u6700\u5927\u652F\u6301192G"}]')
    Write-Fixture (Join-Path $cn 'dl_102.json') ('[{"title":"BIOS 1012","content":"<p>BIOS\u7248\u672C\uFF1A1012 (2026/08/20)</p>",' +
        '"edit_time":"08/20/2026 10:00:00","files":"2899"}]')
    Write-Fixture (Join-Path $cn 'attr_101.json') '[{"attribute_id":"144","content":"2 x DIMM, up to 96 GB"}]'
    Write-Fixture (Join-Path $cn 'dl_101.json') ('[{"title":"BIOS 1002","content":"<p>BIOS version: 1002 (2026/03/03)</p>",' +
        '"edit_time":"03/04/2026 10:00:00","files":"2899"}]')

    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-colorful.ps1') `
        -ParseOnly -OutDir $out
    Assert-That ($LASTEXITCODE -eq 0) "fetch-colorful.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $lines = Read-Tsv (Join-Path $out 'colorful.tsv')
    Assert-That ($lines.Count -eq 4) "colorful.tsv has a header and three rows (got $($lines.Count) lines)"
    if ($lines.Count -ge 4) {
        Assert-That ($lines[0] -ceq $header) 'colorful.tsv header'
        $want1 = "Colorful`tiGame B850M ULTRA V14`tiGame B850M ULTRA V14`tB850`tAM5`tDDR5`t2`t192`t1012`t2026-08-20`t" +
            "https://www.colorfulgroup.com/en/home/product?mid=84&id=e1`tno"
        $want2 = "Colorful`tBATTLE-AX B760M-G WIFI D5 V21`tBATTLE-AX B760M-G WIFI D5 V21`tB760`tLGA1700`tDDR5`t2`t96`t1002`t" +
            "2026-03-03`thttps://www.colorful.cn/home/product?mid=84&id=101`tno"
        $want3 = "Colorful`tBATTLE-AX B760M-T PRO V20`tBATTLE-AX B760M-T PRO V20`tB760`tLGA1700`t`t2`t64`t1013`t2026-05-13`t" +
            "https://www.colorfulgroup.com/en/home/product?mid=84&id=e2`tno"
        Assert-That ($lines[1] -ceq $want1) ("row 1: en and cn merged, newest release (beta excluded) with its earliest " +
            "date, largest capacity, unverified (got '$($lines[1])')")
        Assert-That ($lines[2] -ceq $want2) "row 2: cn-only board, ASCII name, DDR5 from the name marker (got '$($lines[2])')"
        Assert-That ($lines[3] -ceq $want3) ("row 3: LGA1700 without a memory type stays empty, Chinese test version " +
            "excluded, upload date (got '$($lines[3])')")
    }
    $asOf = Join-Path $out 'as_of.txt'
    Assert-That (Test-Path -LiteralPath $asOf) 'fetch-colorful.ps1 writes as_of.txt'
    if (Test-Path -LiteralPath $asOf) {
        $text = [System.IO.File]::ReadAllText($asOf)
        Assert-That ($text -ceq "2026-09-30`n") "as_of.txt is the download lists' observation date (got '$text')"
    }
    $hist = Read-Tsv (Join-Path $out 'colorful-bios-history.tsv')
    Assert-That ($hist -ccontains ("Colorful`tiGame B850M ULTRA V14`tiGame B850M ULTRA V14`t1020`t2026-09-15`ttrue`ten`t" +
        'https://www.colorfulgroup.com/en/home/product?mid=84&id=e1')) 'colorful-bios-history.tsv lists the beta'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'ColorfulFetcher.Tests.ps1: all assertions passed'
exit 0
