# Non-elevated behaviour test for scripts\dev\facts\fetch-supermicro.ps1 (no network). Runs in Windows PowerShell
# 5.1 and PowerShell 7. The fetcher rebuilds supermicro.tsv from a small cache fixture written to a temporary folder
# (-ParseOnly), so no request is made; the folder is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-supermicrofetch-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Write-Fixture([string]$Url, [string]$Text) {
    # The cache file name fetch-supermicro.ps1 uses: the URL without its scheme, other characters than
    # [A-Za-z0-9._-] replaced by _ (the fixture URLs are shorter than 150 characters).
    $name = $Url -replace '^https?://', '' -replace '[^A-Za-z0-9._-]', '_'
    [System.IO.File]::WriteAllText((Join-Path $raw $name), $Text, $utf8)
}

function Format-ProductPage([string]$Model, [string]$KeyFeature, [string]$Chipset) {
    '<html><body><h1 class="specSEO">' + $Model + '</h1><ol class="key-feature-list">' + $KeyFeature + '</ol>' +
        '<table><tr><td><span>Chipset</span></td><td>' + $Chipset + '</td></tr></table>' +
        '<a href="/en/support/resources/downloadcenter/firmware/MBD-' + $Model + '/BIOS">BIOS</a></body></html>'
}

function Format-Entry([string]$Title, [string]$File, [string]$Rev, [string]$BiosRev) {
    $b = '<section class="item-row"><h5 class="item-title">' + $Title + '</h5><dl class="desc-list">' +
        '<div><dt>File Name:</dt><dd class="x">' + $File + '</dd></div>' +
        '<div><dt>Revision:</dt><dd class="x">' + $Rev + '</dd></div>'
    if ($BiosRev) { $b += '<div><dt>BIOS Revision:</dt><dd class="x">' + $BiosRev + '</dd></div>' }
    $b + '</dl></section>'
}

$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`t" +
    "bios_date`tsource_url`tsmbios_verified"
$dc = 'https://www.supermicro.com/en/support/resources/downloadcenter/firmware/'
$raw = Join-Path $tmp 'raw'

try {
    $null = New-Item -ItemType Directory -Path $raw -Force
    # Three boards: an LGA1700 W680 board whose page lists a newer beta BIOS (skipped) before the release (date from
    # the file name); an AM5 board with an SoC (row kept, chipset empty) whose BIOS+BMC bundle takes its date from
    # the RSS feed; a C266 server board (out of scope).
    Write-Fixture 'https://www.supermicro.com/sitemap/products/motherboard_sitemap.xml' ('<urlset>' +
        '<url><loc>https://www.supermicro.com/en/products/motherboard/X13SAE-F</loc></url>' +
        '<url><loc>https://www.supermicro.com/en/products/motherboard/H13SRD-F</loc></url>' +
        '<url><loc>https://www.supermicro.com/en/products/motherboard/B4SC1-CPU</loc></url></urlset>')
    $kf = '<li>Single Socket LGA-1700 supported, 14th/13th/12th Gen Intel Core processors</li><li>Intel W680</li>' +
        '<li>Up to 192GB Unbuffered ECC/non-ECC UDIMM, DDR5-4800MHz, in 4 DIMM slots</li>'
    Write-Fixture 'https://www.supermicro.com/en/products/motherboard/x13sae-f' (
        Format-ProductPage -Model 'X13SAE-F' -KeyFeature $kf -Chipset 'Intel W680')
    Write-Fixture ($dc + 'MBD-X13SAE-F/BIOS') (
        (Format-Entry -Title 'BIOS' -File 'BIOS_X13SAEF-1C48_20260901_5.4_STDsp.zip' -Rev '5.4 beta' -BiosRev '') +
        (Format-Entry -Title 'BIOS' -File 'BIOS_X13SAEF-1C48_20260604_5.3_STDsp.zip' -Rev '5.3' -BiosRev ''))
    $kf = '<li>AMD Ryzen 9000 Series Processors, Single Socket AM5 supported</li>' +
        '<li>Up to 192GB DDR5 ECC UDIMM in 4 DIMM slots</li>'
    Write-Fixture 'https://www.supermicro.com/en/products/motherboard/h13srd-f' (
        Format-ProductPage -Model 'H13SRD-F' -KeyFeature $kf -Chipset 'System on Chip')
    Write-Fixture ($dc + 'MBD-H13SRD-F/BIOS') (Format-Entry -Title 'Bundle' -File 'H13SRD-F_1.9_AS01.02.03_SAA1.2.0.zip' `
            -Rev 'H13SRD-F_1.9_AS01.02.03_SAA1.2.0' -BiosRev '1.9')
    Write-Fixture ($dc + 'MBD-H13SRD-F/BIOS/feed') ('<rss version="2.0"><channel><title>MBD-H13SRD-F BIOS</title>' +
        '<pubDate>Fri, 12 Jun 2026 02:00:41 -0700</pubDate></channel></rss>')
    $kf = '<li>Single Socket LGA-1700 supported, Intel Xeon E-2400 processors</li>' +
        '<li>Up to 128GB DDR5 ECC UDIMM in 4 DIMM slots</li>'
    Write-Fixture 'https://www.supermicro.com/en/products/motherboard/b4sc1-cpu' (
        Format-ProductPage -Model 'B4SC1-CPU' -KeyFeature $kf -Chipset 'Intel C266')

    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-supermicro.ps1') `
        -ParseOnly -OutDir $tmp
    Assert-That ($LASTEXITCODE -eq 0) "fetch-supermicro.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $tsv = Join-Path $tmp 'supermicro.tsv'
    $lines = @()
    if (Test-Path -LiteralPath $tsv) { $lines = @([System.IO.File]::ReadAllLines($tsv) | Where-Object { $_ }) }
    Assert-That ($lines.Count -eq 3) "supermicro.tsv has a header and two rows, the C266 board excluded (got $($lines.Count) lines)"
    if ($lines.Count -ge 3) {
        Assert-That ($lines[0] -ceq $header) 'supermicro.tsv header'
        $want1 = "Supermicro`tH13SRD-F`tH13SRD-F`t`tAM5`tDDR5`t4`t192`t1.9`t2026-06-12`t" + $dc + "MBD-H13SRD-F/BIOS`tno"
        $want2 = "Supermicro`tX13SAE-F`tX13SAE-F`tW680`tLGA1700`tDDR5`t4`t192`t5.3`t2026-06-04`t" + $dc + "MBD-X13SAE-F/BIOS`tno"
        Assert-That ($lines[1] -ceq $want1) "row 1: SoC chipset emptied, bundle BIOS Revision, RSS date (got '$($lines[1])')"
        Assert-That ($lines[2] -ceq $want2) "row 2: Intel prefix stripped, beta skipped, file-name date (got '$($lines[2])')"
    }
    Assert-That (Test-Path -LiteralPath (Join-Path $tmp 'as_of.txt')) 'fetch-supermicro.ps1 writes as_of.txt'
    $notes = Join-Path $tmp 'supermicro-notes.tsv'
    $excluded = (Test-Path -LiteralPath $notes) -and
        ([System.IO.File]::ReadAllText($notes) -match "b4sc1-cpu`tB4SC1-CPU`tLGA1700`tIntel C266`tno`tserver chipset")
    Assert-That $excluded 'supermicro-notes.tsv names the C266 board as out of scope'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'SupermicroFetcher.Tests.ps1: all assertions passed'
exit 0
