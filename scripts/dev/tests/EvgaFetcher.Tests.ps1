# Non-elevated behaviour test for scripts\dev\facts\fetch-evga.ps1 (no network). Runs in Windows PowerShell 5.1 and
# PowerShell 7. The fetcher rebuilds evga.tsv from a small cache fixture written to a temporary folder (-ParseOnly),
# so no request is made; the folder is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-evgafetch-test-' + [guid]::NewGuid().ToString('N'))
$utf8 = New-Object System.Text.UTF8Encoding($false)
$raw = Join-Path $tmp 'raw'

function Get-EvgaCachePath([string]$Url) {
    # The cache file name fetch-evga.ps1 uses: the first 24 hexadecimal digits of SHA-256 of the URL.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $h = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Url)) | ForEach-Object { $_.ToString('x2') }) }
    finally { $sha.Dispose() }
    Join-Path $raw ($h.Substring(0, 24) + '.raw')
}

function Format-Download([string]$Part, [string]$Type, [string]$Version, [string]$Date, [string]$Zip) {
    '{"family":"Intel Z590","os":"Windows 10 64bit","releaseDate":"' + $Date + '","type":"' + $Type + '","version":"' +
        $Version + '","partNumber":"' + $Part + '","download":"/FilesCdn/bios/Z590/' + $Zip + '","notes":"","latest":"1"}'
}

$header = "vendor`tmodel`tsmbios_product`tchipset`tsocket`tmemory_type`tdimm_slots`tmax_memory_gib`tbios_version`t" +
    "bios_date`tsource_url`tsmbios_verified"
$manuals = 'https://www.evga.com/support/manuals/'

try {
    $null = New-Item -ItemType Directory -Path $raw -Force
    # Manual index: two Z590 boards and a Z390 board (out of scope). data.json: Z590 DARK has a newer beta (type
    # "Beta BIOS", excluded), the newest release and an older one; the non-WiFi variant 120-RL-E597 lists only a
    # driver. The E597 package accepts "Z590 FTW WIFI" and "Z590 FTW": the second becomes a variant row.
    $index = '<strong>Z590 Chipset Motherboards</strong>' + "`n" + '<ul>' +
        '<li><a href="files/121-RL-E599.pdf" target="_blank">Support Manual for <strong>EVGA Z590 DARK</strong> (121-RL-E599)</a></li>' +
        '<li><a href="files/121-RL-E597.pdf" target="_blank">Support Manual for <strong>EVGA Z590 FTW WIFI</strong> (121-RL-E597)</a></li>' +
        '</ul>' + "`n" + '<strong>Z390 Chipset Motherboards</strong>' + "`n" + '<ul>' +
        '<li><a href="files/131-E1-E399.pdf" target="_blank">Support Manual for <strong>EVGA Z390 DARK</strong> (131-E1-E399)</a></li></ul>'
    [System.IO.File]::WriteAllText((Get-EvgaCachePath $manuals), $index, $utf8)
    $rows = @(
        (Format-Download -Part '121-RL-E599' -Type 'Beta BIOS - Firmware' -Version '1.10 Beta' -Date '2023-01-10' `
            -Zip 'E599_flashtool_110.zip'),
        (Format-Download -Part '121-RL-E599' -Type 'BIOS - Firmware' -Version '1.08' -Date '2022-07-22' `
            -Zip 'E599_flashtool_108.zip'),
        (Format-Download -Part '121-RL-E599' -Type 'BIOS - Firmware' -Version '1.07' -Date '2021-12-01' `
            -Zip 'E599_flashtool_107.zip'),
        (Format-Download -Part '121-RL-E597' -Type 'BIOS - Firmware' -Version '1.09' -Date '2022-07-22' `
            -Zip 'E597_flashtool_109.zip'),
        (Format-Download -Part '120-RL-E597' -Type 'Audio Driver - EVGA NU Audio Pro' -Version '1.1.0' `
            -Date '2022-02-10' -Zip 'E597_audio.zip')
    ) -join ','
    [System.IO.File]::WriteAllText((Get-EvgaCachePath 'https://www.evga.com/support/download/data.json'),
        ('{"graphics":[],"motherboard":[' + $rows + '],"other":[]}'), $utf8)
    [System.IO.File]::WriteAllText((Join-Path $raw 'bios-E599_flashtool_108-update.bat'),
        ("@set BIOS_BIN=1E599108.bin`r`n@set MB_TYPE=EVGA E599`r`n@set MB_Model=`"Z590 DARK`"`r`n" +
            "@call fptwin\Compare.exe %MB_Model%`r`n"), $utf8)
    [System.IO.File]::WriteAllText((Join-Path $raw 'bios-E597_flashtool_109-update.bat'),
        ("@set BIOS_BIN=1E597109.bin`r`n@set MB_TYPE=EVGA E597`r`n@set MB_Model=`"Z590 FTW WIFI`"`r`n" +
            "@call fptwin\Compare.exe %MB_Model%`r`n:MB_Check_Again`r`n@Set MB_Model=`"Z590 FTW`"`r`n"), $utf8)

    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-evga.ps1') `
        -ParseOnly -OutDir $tmp
    Assert-That ($LASTEXITCODE -eq 0) "fetch-evga.ps1 -ParseOnly exits 0 (got $LASTEXITCODE)"
    $tsv = Join-Path $tmp 'evga.tsv'
    $lines = @()
    if (Test-Path -LiteralPath $tsv) { $lines = @([System.IO.File]::ReadAllLines($tsv) | Where-Object { $_ }) }
    Assert-That ($lines.Count -eq 4) "evga.tsv has a header and three rows, the Z390 board excluded (got $($lines.Count) lines)"
    if ($lines.Count -ge 4) {
        Assert-That ($lines[0] -ceq $header) 'evga.tsv header'
        $want1 = "EVGA`tZ590 DARK`tZ590 DARK`tZ590`tLGA1200`tDDR4`t2`t64`t1.08`t2022-07-22`t" + $manuals +
            "files/121-RL-E599.pdf`tyes"
        $want2 = "EVGA`tZ590 FTW`tZ590 FTW`tZ590`tLGA1200`t`t`t`t1.09`t2022-07-22`thttps://www.evga.com/support/download/data.json`tyes"
        $want3 = "EVGA`tZ590 FTW WIFI`tZ590 FTW WIFI`tZ590`tLGA1200`tDDR4`t4`t128`t1.09`t2022-07-22`t" + $manuals +
            "files/121-RL-E597.pdf`tyes"
        Assert-That ($lines[1] -ceq $want1) "row 1: newest release, beta excluded, MB_Model, manual memory (got '$($lines[1])')"
        Assert-That ($lines[2] -ceq $want2) "row 2: variant from the second MB_Model string (got '$($lines[2])')"
        Assert-That ($lines[3] -ceq $want3) "row 3: the MB_Model string matching the model (got '$($lines[3])')"
    }
    Assert-That (Test-Path -LiteralPath (Join-Path $tmp 'as_of.txt')) 'fetch-evga.ps1 writes as_of.txt'

    # data.json answered with a web page: an error that says so, and the earlier table stays as it was.
    $before = [System.IO.File]::ReadAllText($tsv)
    [System.IO.File]::WriteAllText((Get-EvgaCachePath 'https://www.evga.com/support/download/data.json'),
        "`r`n<!DOCTYPE html><html><head><title>EVGA</title></head><body></body></html>", $utf8)
    $ErrorActionPreference = 'Continue'
    $said = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-evga.ps1') `
        -ParseOnly -OutDir $tmp 2>&1 | Out-String
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    Assert-That ($code -ne 0) 'fetch-evga.ps1 fails when data.json is a web page'
    Assert-That (($said -replace '\s+', ' ') -match 'answered with a web page') "the error names the cause (got '$said')"
    Assert-That ([System.IO.File]::ReadAllText($tsv) -ceq $before) 'a web page instead of data.json changes no evga.tsv'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'EvgaFetcher.Tests.ps1: all assertions passed'
exit 0
