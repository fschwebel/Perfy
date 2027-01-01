# Non-elevated behaviour test for scripts\dev\facts\fetch-nzxt.ps1 (no network). Runs in Windows PowerShell 5.1 and
# PowerShell 7. The fetcher rebuilds nzxt.tsv with -ParseOnly from a synthetic cache fixture written to a temporary
# folder (Help Center search listings, articles and one nzxt.com product page), so no request is made; the folder
# is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-nzxtfetch-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object System.Text.UTF8Encoding($false)
$api = 'https://support.nzxt.com/api/v2/help_center'
$observed = New-Object DateTime 2026, 9, 30, 12, 0, 0, ([DateTimeKind]::Utc)

function Get-NzxtCachePath([string]$Dir, [string]$Url, [string]$Extension) {
    # The cache file name fetch-nzxt.ps1 uses: the first 24 hexadecimal digits of SHA-256 of the URL.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $Dir ($h.Substring(0, 24) + $Extension)
}

function Write-Fixture([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir }
    [System.IO.File]::WriteAllText($Path, $Text, $utf8)
    # The Downloads articles' write time is the date their newest release was observed (as_of.txt).
    [System.IO.File]::SetLastWriteTimeUtc($Path, $observed)
}

function Write-Search([string]$Raw, [string]$Query, [object[]]$Result) {
    $url = "$api/articles/search.json?query=$Query&locale=en-us&per_page=100&page=1"
    $json = ConvertTo-Json -Depth 5 -InputObject @{ results = $Result; next_page = $null }
    Write-Fixture (Get-NzxtCachePath -Dir $Raw -Url $url -Extension '.json') $json
}

function Write-Article([string]$Raw, [string]$Id, [string]$Title, [string]$Updated, [string]$Body) {
    $article = @{
        id = [long]$Id; title = $Title; updated_at = $Updated; body = $Body
        html_url = "https://support.nzxt.com/hc/en-us/articles/$Id-" + ($Title -replace ' ', '-')
    }
    Write-Fixture (Get-NzxtCachePath -Dir $Raw -Url "$api/en-us/articles/$Id.json" -Extension '.json') (ConvertTo-Json -Depth 5 -InputObject @{ article = $article })
}

function Format-BiosTable([string[]]$Row) {
    '<table><tbody><tr><td><strong>Version</strong></td><td><strong>Link</strong></td><td><strong>Notes</strong></td></tr>' +
        ($Row -join '') + '</tbody></table>'
}

function Format-BiosRow([string]$Version, [string]$Notes) {
    '<tr><td>' + $Version + '</td><td><a href="https://cdn-g.nzxt.com/dl/bios.zip">Download</a></td><td>' + $Notes + '</td></tr>'
}

function Read-Tsv([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    @([System.IO.File]::ReadAllLines($Path) | Where-Object { $_ })
}

$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`t" +
    "bios_date`tsource_url`tsmbios_verified"

try {
    $out = Join-Path $tmp 'nzxt'
    $raw = Join-Path $out 'raw'
    # Listings: an AM5 board with a Specs article, an LGA1851 board with two Downloads articles and only a product
    # page for its specification, an LGA1151 board (out of scope: no row) and a guide (not a board article).
    Write-Search -Raw $raw -Query 'Downloads' -Result @(
        @{ id = 1001; title = 'N7 B850 Downloads' }, @{ id = 1002; title = 'N9 Z890 Downloads' },
        @{ id = 1004; title = 'N9 Z890 Downloads' }, @{ id = 1003; title = 'N7 Z390 Downloads' },
        @{ id = 1009; title = 'How to update the BIOS on N series motherboards' })
    Write-Search -Raw $raw -Query 'Specs' -Result @(@{ id = 2001; title = 'N7 B850 Specs' }, @{ id = 2003; title = 'N7 Z390 Specs' })
    # N7 B850: a newer beta row (excluded), the newest release and an older one with a US-style date.
    Write-Article -Raw $raw -Id '1001' -Title 'N7 B850 Downloads' -Updated '2026-06-26T20:22:48Z' -Body ('<h2>BIOS</h2>' + (Format-BiosTable @(
        (Format-BiosRow '4.50' 'Beta BIOS. Build Date: 15 September 2026'),
        (Format-BiosRow '4.43' 'AGESA update. Build Date: 24 June 2026'),
        (Format-BiosRow '4.10' 'Build Date: 02/10/2026'))))
    Write-Article -Raw $raw -Id '2001' -Title 'N7 B850 Specs' -Updated '2026-01-05T10:00:00Z' -Body ('<p>Chipset: AMD B850</p><p>Socket: AM5</p>' +
        '<p>Memory: 4 x DDR5, up to 8000 MT/s</p><p>Max Memory: 192GB</p>')
    # N9 Z890: the older article lists 3.13, the newer one 3.14 (chosen, with its URL); the specification comes
    # from the nzxt.com page its "Spec Sheet" link names, which states no maximum capacity.
    $sheet = '<p><a href="https://nzxt.com/products/n9-z890-motherboard"><span>Spec Sheet</span></a></p>'
    Write-Article -Raw $raw -Id '1002' -Title 'N9 Z890 Downloads' -Updated '2025-11-01T10:00:00Z' -Body ($sheet + (Format-BiosTable @(
        (Format-BiosRow '3.13' 'Release Date: 12/01/2025'))))
    Write-Article -Raw $raw -Id '1004' -Title 'N9 Z890 Downloads' -Updated '2026-02-10T10:00:00Z' -Body ($sheet + (Format-BiosTable @(
        (Format-BiosRow '3.14' 'Release Date: 02/04/2026'))))
    Write-Fixture (Get-NzxtCachePath -Dir $raw -Url 'https://nzxt.com/products/n9-z890-motherboard' -Extension '.html') ('<html><head>' +
        '<script>var spec = "Max Memory: 999GB";</script></head><body><dl><dt>Chipset</dt><dd>Intel Z890</dd>' +
        '<dt>Socket</dt><dd>LGA 1851</dd><dt>DIMM Type</dt><dd>DDR5</dd><dt>DIMM Slots</dt><dd>4</dd></dl></body></html>')
    Write-Article -Raw $raw -Id '1003' -Title 'N7 Z390 Downloads' -Updated '2024-01-01T10:00:00Z' -Body (Format-BiosTable @(
        (Format-BiosRow '2.10' 'Build Date: 1 March 2021')))
    Write-Article -Raw $raw -Id '2003' -Title 'N7 Z390 Specs' -Updated '2024-01-01T10:00:00Z' -Body '<p>Chipset: Intel Z390</p><p>Socket: LGA 1151</p>'

    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-nzxt.ps1') `
        -ParseOnly -OutDir $out
    Assert-That ($LASTEXITCODE -eq 0) "fetch-nzxt.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $lines = Read-Tsv (Join-Path $out 'nzxt.tsv')
    Assert-That ($lines.Count -eq 3) "nzxt.tsv has a header and two rows (got $($lines.Count) lines)"
    if ($lines.Count -ge 3) {
        Assert-That ($lines[0] -ceq $header) 'nzxt.tsv header'
        $want1 = "NZXT`tN7 B850`t`tB850`tAM5`tDDR5`t4`t192`t4.43`t2026-06-24`t" +
            "https://support.nzxt.com/hc/en-us/articles/1001`tno"
        $want2 = "NZXT`tN9 Z890`t`tZ890`tLGA1851`tDDR5`t4`t`t3.14`t2026-02-04`t" +
            "https://support.nzxt.com/hc/en-us/articles/1004`tno"
        Assert-That ($lines[1] -ceq $want1) ("row 1: newest release (beta row excluded), Specs article, empty " +
            "unverified SMBIOS product (got '$($lines[1])')")
        Assert-That ($lines[2] -ceq $want2) ("row 2: higher version of two Downloads articles, US date, product page " +
            "without its script text (got '$($lines[2])')")
    }
    $asOf = Join-Path $out 'as_of.txt'
    Assert-That (Test-Path -LiteralPath $asOf) 'fetch-nzxt.ps1 writes as_of.txt'
    if (Test-Path -LiteralPath $asOf) {
        $text = [System.IO.File]::ReadAllText($asOf)
        Assert-That ($text -ceq "2026-09-30`n") "as_of.txt is the Downloads articles' observation date (got '$text')"
    }
    $notes = Read-Tsv (Join-Path $out 'nzxt-notes.txt')
    Assert-That ($notes -ccontains "out of scope: N7 Z390 (socket 'LGA1151', chipset Z390)") 'nzxt-notes.txt names N7 Z390'

    # A search without any board article (the Help Center moved, or nothing is cached): an error, and no file.
    $none = Join-Path $tmp 'none'
    $ErrorActionPreference = 'Continue'
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-nzxt.ps1') `
        -ParseOnly -OutDir $none 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    Assert-That ($code -ne 0) 'fetch-nzxt.ps1 fails when it finds no board article'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $none 'nzxt.tsv'))) 'no board article: no nzxt.tsv'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'NzxtFetcher.Tests.ps1: all assertions passed'
exit 0
