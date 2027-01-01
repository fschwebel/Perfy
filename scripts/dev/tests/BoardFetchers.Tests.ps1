# Non-elevated behaviour tests for the retail board fact fetchers under scripts\dev\facts (no network). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. Both fetchers rebuild their TSV from a cache
# fixture written to a temporary folder (fetch-asus.ps1 -ParseOnly, fetch-msi.ps1 -Phase parse), so no request is
# made; the folder is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-boardfetch-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Write-Fixture([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir }
    [System.IO.File]::WriteAllText($Path, $Text, $utf8)
}

function Get-AsusCachePath([string]$Dir, [string]$Url) {
    # The cache file name fetch-asus.ps1 uses: the first 24 hexadecimal digits of SHA-256 of the URL.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $Dir ($h.Substring(0, 24) + '.raw')
}

function Read-Tsv([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    @([System.IO.File]::ReadAllLines($Path) | Where-Object { $_ })
}

$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`tbios_date`tsource_url"

try {
    # ASUS: a board and an accessory (no chipset: excluded); the BIOS list has a newer beta (IsRelease=0,
    # excluded), the newest release and an older one. Two more boards whose specification names another chipset than
    # their name: one of the same socket (a revision built on another PCH) and one of another socket (a page error).
    $asus = Join-Path $tmp 'asus'
    $raw = Join-Path $asus 'raw'
    $list = 'https://odinapi.asus.com/recent-data/apiv2/SeriesFilterResult?SystemCode=asus&WebsiteCode=global' +
        '&ProductLevel1Code=motherboards-components&ProductLevel2Code=motherboards&PageSize=100&PageIndex=1' +
        '&CategoryName=&SeriesName=&SubSeriesName=&Spec=&SubTabName=&Sort=Recommend&siteID=www&sitelang='
    $page = 'https://www.asus.com/motherboards-components/motherboards/tuf-gaming/tuf-gaming-b850m-wifi/'
    Write-Fixture (Get-AsusCachePath $raw $list) ('{"Result":{"TotalCount":4,"ProductList":[' +
        '{"Name":"TUF GAMING B850M WIFI","ModelSpec":"AMD B850","ProductURL":"' + $page + '","PDWebPath":"tuf-gaming-b850m-wifi"},' +
        '{"Name":"PRIME H510M-A R2.0","ModelSpec":"","ProductURL":"https://www.asus.com/h510/","PDWebPath":"h510"},' +
        '{"Name":"ROG STRIX B650E-E","ModelSpec":"","ProductURL":"https://www.asus.com/b650e/","PDWebPath":"b650e"},' +
        '{"Name":"Hyper M.2 x16 Gen 4 Card","ModelSpec":"","ProductURL":"https://www.asus.com/x/","PDWebPath":"x"}]}}')
    foreach ($other in @{ Path = 'h510'; Chipset = 'Intel H470' }, @{ Path = 'b650e'; Chipset = 'Intel Z690 Chipset' }) {
        $otherSpec = 'https://odinapi.asus.com/recent-data/apiv2/PDTechSpec?SystemCode=asus&WebSiteCode=global' +
            '&ProductWebPath=' + $other.Path + '&siteID=www&sitelang='
        Write-Fixture (Get-AsusCachePath $raw $otherSpec) ('{"Result":{"SpecList":[{"Title":"Chipset","Content":"' +
            $other.Chipset + '"},{"Title":"Memory","Content":"4 x DIMM, Max. 128GB"}]}}')
    }
    $spec = 'https://odinapi.asus.com/recent-data/apiv2/PDTechSpec?SystemCode=asus&WebSiteCode=global' +
        '&ProductWebPath=tuf-gaming-b850m-wifi&siteID=www&sitelang='
    Write-Fixture (Get-AsusCachePath $raw $spec) ('{"Result":{"SpecList":[{"Title":"Chipset","Content":"AMD B850"},' +
        '{"Title":"Memory","Content":"4 x DIMM, Max. 256GB, DDR5"}]}}')
    $bios = 'https://www.asus.com/support/webapi/ProductV2/GetPDBIOS?website=global&model=TUF%20GAMING%20B850M%20WIFI' +
        '&pdhashedid=&pdid=&cpu=&siteID=www&sitelang='
    Write-Fixture (Get-AsusCachePath $raw $bios) ('{"Status":"SUCCESS","Result":{"Model":"TUF GAMING B850M WIFI","Obj":[' +
        '{"Name":"BIOS","Files":[{"Version":"1804","Title":"BIOS 1804","ReleaseDate":"2026/09/20","IsRelease":"0"},' +
        '{"Version":"1681","Title":"BIOS 1681","ReleaseDate":"2026/08/04","IsRelease":"1"},' +
        '{"Version":"1601","Title":"BIOS 1601","ReleaseDate":"2026/05/01","IsRelease":"1"}]}]}}')
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-asus.ps1') `
        -ParseOnly -OutDir $asus
    Assert-That ($LASTEXITCODE -eq 0) "fetch-asus.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $lines = Read-Tsv (Join-Path $asus 'asus.tsv')
    Assert-That ($lines.Count -eq 4) "asus.tsv has a header and three rows (got $($lines.Count) lines)"
    if ($lines.Count -ge 2) {
        Assert-That ($lines[0] -ceq $header) 'asus.tsv header'
        $expected = "ASUS`tTUF GAMING B850M WIFI`tTUF GAMING B850M WIFI`tB850`tAM5`tDDR5`t4`t256`t1681`t2026-08-04`t" +
            $page + 'helpdesk_bios/'
        Assert-That ($lines[1] -ceq $expected) "asus.tsv row: newest release, beta excluded (got '$($lines[1])')"
    }
    $chipsets = @($lines | Select-Object -Skip 2 | ForEach-Object { ($_ -split "`t")[1, 3, 4] -join ' ' })
    Assert-That ($chipsets -ccontains 'PRIME H510M-A R2.0 H470 LGA1200') "the spec's chipset of the same socket wins (got $chipsets)"
    Assert-That ($chipsets -ccontains 'ROG STRIX B650E-E B650E AM5') "the spec's chipset of another socket is refused (got $chipsets)"
    Assert-That (Test-Path -LiteralPath (Join-Path $asus 'as_of.txt')) 'fetch-asus.ps1 writes as_of.txt'

    # MSI: one MS code with two BIOS lines (two boards); line 1 has a newer sub-release 1A91 (excluded); the ROM
    # build date is the BIOS date. An out-of-scope code gives no row.
    $msi = Join-Path $tmp 'msi'
    $boards = Join-Path $msi 'raw\boards'
    function Format-Version([string]$Ver, [string]$Smbios, [string]$Note, [string]$Rom, [string]$Title) {
        '{"ver":"' + $Ver + '","smbios_ver":"' + $Smbios + '","note_ver":"","note_date":"' + $Note + '","rom":"","rom_date":"' +
            $Rom + '","beta":false,"title":"' + $Title + '","ms":"7E99"}'
    }
    $t1 = 'MAG X870 EXAMPLE WIFI (MS-7E99) V1.A9 BIOS Release'
    $t2 = 'PRO X870-P EXAMPLE (MS-7E99) V2.A1 BIOS Release'
    $versions = @(
        (Format-Version -Ver '1A8' -Smbios '1.A80' -Note '2026-01-20' -Rom '2026-01-10' -Title $t1),
        (Format-Version -Ver '1A9' -Smbios '1.A90' -Note '2026-05-29' -Rom '2026-05-12' -Title $t1),
        (Format-Version -Ver '1A91' -Smbios '1.A91' -Note '2026-09-01' -Rom '2026-08-20' -Title $t1),
        (Format-Version -Ver '2A1' -Smbios '2.A10' -Note '2026-04-02' -Rom '2026-03-30' -Title $t2)
    ) -join ','
    Write-Fixture (Join-Path $boards '7E99.json') ('{"code":"7E99","status":"in_scope","title":"","model":"","chipset":"X870",' +
        '"lines":[],"versions":[' + $versions + ']}')
    Write-Fixture (Join-Path $boards '7E98.json') ('{"code":"7E98","status":"out_of_scope","title":"","model":"","chipset":"",' +
        '"lines":[],"versions":[]}')
    # The committed file: a board without a release in this run (MS-7E96), one with a release, another vendor's.
    Write-Fixture (Join-Path $boards '7E96.json') '{"code":"7E96","status":"none","title":"","lines":[],"versions":[]}'
    Write-Fixture (Join-Path $boards '7E95.json') '{"code":"7E95","status":"none","title":"","lines":[],"versions":[]}'
    $committed = Join-Path $msi 'boards.tsv'
    $row = "{0}`tPRO BOARD (MS-{1})`tX870`tAM5`tDDR5`t4`t256`t1.A10`t2026-01-01`tyes`n"
    Write-Fixture $committed (($row -f 'MSI', '7E96') + ($row -f 'MSI', '7E99') + ($row -f 'ASUS', '7E95'))
    $said = (& $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-msi.ps1') `
            -Phase parse -OutDir $msi -Committed $committed) -join ' '
    Assert-That ($LASTEXITCODE -eq 0) "fetch-msi.ps1 -Phase parse exits 0 (got $LASTEXITCODE)"
    Assert-That ($said -cmatch 'plain search found no release for the MS codes 7E96\. .* -Codes "7E96"') `
        "fetch-msi.ps1 names the committed board's code without a release (got '$said')"
    $lines = Read-Tsv (Join-Path $msi 'msi.tsv')
    Assert-That ($lines.Count -eq 3) "msi.tsv has a header and two rows (got $($lines.Count) lines)"
    if ($lines.Count -ge 3) {
        Assert-That ($lines[0] -ceq $header) 'msi.tsv header'
        $want1 = "MSI`tMAG X870 EXAMPLE WIFI`tMAG X870 EXAMPLE WIFI (MS-7E99)`tX870`tAM5`tDDR5`t`t`t1.A90`t2026-05-12`t" +
            'https://download-2.msi.com/bos_exe/mb/7E99v1A9.zip'
        $want2 = "MSI`tPRO X870-P EXAMPLE`tPRO X870-P EXAMPLE (MS-7E99)`tX870`tAM5`tDDR5`t`t`t2.A10`t2026-03-30`t" +
            'https://download-2.msi.com/bos_exe/mb/7E99v2A1.zip'
        Assert-That ($lines[1] -ceq $want1) "msi.tsv line 1: newest base release, ROM date (got '$($lines[1])')"
        Assert-That ($lines[2] -ceq $want2) "msi.tsv line 2: the second board of the MS code (got '$($lines[2])')"
    }

    # Without -Deep the codes of committed MSI boards still get the wider search, which starts from later versions. Every
    # version is marked as absent in the cache, so no request is made; the proxy of this run would refuse one.
    foreach ($v in '11', '10', '1A1', '1A', '12', '13', '15', '18', '1B', '1E', '1H', '1K', '1N', '1Q', '1T', '1A2', '1A4') {
        foreach ($c in '7E95', '7E96') { Write-Fixture (Join-Path $msi "raw\bios\${c}v$v.404") '' }
    }
    $proxy = $env:HTTPS_PROXY
    $env:HTTPS_PROXY = 'http://127.0.0.1:9'
    try {
        $said = (& $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-msi.ps1') `
                -Phase bios -Codes '7E95,7E96' -OutDir $msi -Committed $committed) -join ' '
    } finally { $env:HTTPS_PROXY = $proxy }
    Assert-That ($LASTEXITCODE -eq 0) "fetch-msi.ps1 -Phase bios exits 0 from the cache (got $LASTEXITCODE, '$said')"
    $searched = @(Get-ChildItem -LiteralPath $boards -Filter '*.deep' | ForEach-Object { $_.Name }) -join ' '
    Assert-That ($searched -ceq '7E96.deep') "only the committed MSI board gets the wider search (got '$searched')"
    $said = (& $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-msi.ps1') `
            -Phase parse -OutDir $msi -Committed $committed) -join ' '
    Assert-That ($said -cmatch 'wider search found no release either for the MS codes 7E96\.') `
        "fetch-msi.ps1 says when the wider search failed too (got '$said')"
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'BoardFetchers.Tests.ps1: all assertions passed'
exit 0
