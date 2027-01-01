# Non-elevated behaviour tests for the OEM BIOS fact fetchers under scripts\dev\facts (no network). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7. fetch-dell.ps1 parses a local catalog
# fixture (-CatalogXml), so neither robots.txt nor the catalog is requested; its output goes to a temporary
# folder that is removed afterwards.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$facts = Join-Path (Split-Path -Parent $PSScriptRoot) 'facts'
$shell = [System.Diagnostics.Process]::GetCurrentProcess().Path
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-oemfetch-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $tmp

# A Dell catalog excerpt: two releases of one system (the newer wins), an X-numbered beta (skipped), a system
# whose earliest listed BIOS predates 2020 (dropped), a driver package (not BIOS) and a Chromebook (excluded).
$fixture = @'
<?xml version="1.0" encoding="utf-8"?>
<Manifest baseLocation="downloads.dell.com" dateTime="2026-09-30T20:00:00-05:00">
  <SoftwareComponent vendorVersion="1.20.0" dateTime="2026-05-14T10:00:00-05:00" path="FOLDER1/1/Latitude_7420_1.20.0.exe">
    <Name><Display lang="en"><![CDATA[Dell Latitude 7420 System BIOS]]></Display></Name>
    <ComponentType value="BIOS"><Display lang="en">BIOS</Display></ComponentType>
    <SupportedSystems><Brand key="1" prefix="LAT"><Display lang="en"><![CDATA[Latitude]]></Display>
      <Model systemID="0a1f"><Display lang="en"><![CDATA[7420]]></Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
  <SoftwareComponent vendorVersion="1.19.0" dateTime="2025-12-01T10:00:00" path="FOLDER2/1/Latitude_7420_1.19.0.exe">
    <Name><Display lang="en">BIOS</Display></Name><ComponentType value="BIOS"/>
    <SupportedSystems><Brand><Display>Latitude</Display><Model systemID="0A1F"><Display>7420</Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
  <SoftwareComponent vendorVersion="X03" dateTime="2026-08-01T10:00:00" path="FOLDER3/1/beta.exe">
    <Name><Display>BIOS</Display></Name><ComponentType value="BIOS"/>
    <SupportedSystems><Brand><Display>Latitude</Display><Model systemID="0A1F"><Display>7420</Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
  <SoftwareComponent vendorVersion="A25" dateTime="2019-06-01T10:00:00" path="FOLDER4/1/OptiPlex_7050_A25.exe">
    <Name><Display>BIOS</Display></Name><ComponentType value="BIOS"/>
    <SupportedSystems><Brand><Display>OptiPlex</Display><Model systemID="07A1"><Display>7050</Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
  <SoftwareComponent vendorVersion="1.2.0" dateTime="2026-01-01T10:00:00" path="FOLDER5/1/drv.exe">
    <Name><Display>Driver</Display></Name><ComponentType value="DRVR"/>
    <SupportedSystems><Brand><Display>XPS</Display><Model systemID="0B0A"><Display>13</Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
  <SoftwareComponent vendorVersion="1.0.3" dateTime="2025-03-01T10:00:00" path="FOLDER6/1/cb.bin">
    <Name><Display>BIOS</Display></Name><ComponentType value="BIOS"/>
    <SupportedSystems><Brand><Display>Chromebook</Display><Model systemID="0C00"><Display>3110</Display></Model></Brand></SupportedSystems>
  </SoftwareComponent>
</Manifest>
'@

try {
    $xml = Join-Path $tmp 'catalog.xml'
    [System.IO.File]::WriteAllText($xml, $fixture, (New-Object System.Text.UTF8Encoding($false)))
    $out = Join-Path $tmp 'dell.tsv'
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-dell.ps1') `
        -CatalogXml $xml -OutTsv $out -OutDir (Join-Path $tmp 'work')
    Assert-That ($LASTEXITCODE -eq 0) "fetch-dell.ps1 -CatalogXml exits 0 (got $LASTEXITCODE)"
    $lines = @()
    if (Test-Path -LiteralPath $out) { $lines = @([System.IO.File]::ReadAllLines($out)) }
    Assert-That ($lines.Count -eq 2) "dell.tsv has a header and one row (got $($lines.Count) lines)"
    if ($lines.Count -ge 1) {
        Assert-That ($lines[0] -ceq "vendor`tkey`tmodel`tbios_version`tbios_date`tsource_url") 'dell.tsv header'
    }
    if ($lines.Count -ge 2) {
        $expected = "Dell`t0A1F`tLatitude 7420`t1.20.0`t2026-05-14`thttps://downloads.dell.com/FOLDER1/1/Latitude_7420_1.20.0.exe"
        Assert-That ($lines[1] -ceq $expected) "dell.tsv row: newest non-beta release, upper-case key (got '$($lines[1])')"
    }
    $asOf = Join-Path $tmp 'work\as_of.txt'
    $text = if (Test-Path -LiteralPath $asOf) { [System.IO.File]::ReadAllText($asOf) } else { '(absent)' }
    Assert-That ($text -ceq "2026-10-01`n") "as_of.txt is the UTC date the catalog states, not today (got '$text')"

    # A catalog that states no date: its rows cannot be dated, so nothing is written.
    $undated = Join-Path $tmp 'undated.xml'
    [System.IO.File]::WriteAllText($undated, ($fixture -replace '(<Manifest [^>]*) dateTime="[^"]*"', '$1'),
        (New-Object System.Text.UTF8Encoding($false)))
    $outUndated = Join-Path $tmp 'undated.tsv'
    $null = & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $facts 'fetch-dell.ps1') `
        -CatalogXml $undated -OutTsv $outUndated -OutDir (Join-Path $tmp 'undated')
    Assert-That ($LASTEXITCODE -eq 8) "fetch-dell.ps1 refuses a catalog without a date (got exit code $LASTEXITCODE)"
    Assert-That (-not (Test-Path -LiteralPath $outUndated)) 'an undated catalog writes no dell.tsv'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output "FAIL: $f" }
    exit 1
}
Write-Output 'OemFetchers.Tests.ps1: all assertions passed'
exit 0
