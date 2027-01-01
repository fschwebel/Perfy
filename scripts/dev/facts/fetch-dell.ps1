<#
.SYNOPSIS
  Builds dell.tsv (vendor, key, model, bios_version, bios_date, source_url) from the
  official Dell client update catalog (CatalogPC.cab on downloads.dell.com).

.DESCRIPTION
  - Honours robots.txt: downloads.dell.com and dl.dell.com both publish
    "User-agent: * / Allow: /manuals / Allow: /topicspdf / Disallow: /", which disallows
    /catalog/. The script therefore refuses to download unless -RobotsOverride is given,
    which requires an explicit decision by the user (not by an agent).
  - One request at most per 1.1 s, generic User-Agent, no cookies; stops on 403/429.
  - Cache: raw\CatalogPC.cab is reused when younger than -MaxAgeHours (resumable).
  - Signature: the CAB carries an Authenticode signature; it must be Valid and the
    signer subject must contain "Dell" (Get-AuthenticodeSignature, built into Windows).
  - Expands with %SystemRoot%\System32\expand.exe; parses the XML locally.
  - Key = Model/@systemID (4 hex digits) = SMBIOS type 1 SKU =
    Win32_ComputerSystem.SystemSKUNumber.
  - 2020+ rule: a systemID is kept when the earliest BIOS dateTime listed for it in the
    catalog is on or after 2020-01-01 (the catalog usually lists only the newest BIOS,
    so this is a lower bound on age, not the launch date; see progress.txt).
  - as_of.txt: the UTC date the catalog itself states (Manifest/@dateTime), not the day of the
    download: Dell may leave the file unchanged for months, and its rows are no newer than that.
  - -CatalogXml <file> parses a local XML (tests, or an already expanded catalog).
#>
[CmdletBinding()]
param(
  [switch]$RobotsOverride,
  [switch]$Offline,
  [int]$MaxAgeHours = 24,
  [string]$CatalogXml,
  [string]$OutTsv,
  [datetime]$MinDate = [datetime]'2020-01-01',
  [string]$OutDir = ''
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\oem\dell' }
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$root = $OutDir
New-Item -ItemType Directory -Force $root | Out-Null
$raw = Join-Path $root 'raw'
if (-not $OutTsv) { $OutTsv = Join-Path $root 'dell.tsv' }
$progress = Join-Path $root 'progress.txt'
New-Item -ItemType Directory -Force $raw | Out-Null
$ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$script:lastReq = [datetime]::MinValue

function Write-Progress2([string]$msg) {
  $line = '{0} {1}' -f [datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv), $msg
  Add-Content -Path $progress -Value $line -Encoding ascii
  Write-Information $line -InformationAction Continue
}

function Invoke-Polite([string]$uri, [string]$outFile) {
  $wait = 1100 - ([datetime]::UtcNow - $script:lastReq).TotalMilliseconds
  if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
  $script:lastReq = [datetime]::UtcNow
  try {
    $p = @{ Uri = $uri; UserAgent = $ua; UseBasicParsing = $true; MaximumRedirection = 3 }
    if ($outFile) { $p.OutFile = $outFile }
    return Invoke-WebRequest @p
  } catch {
    $code = $null
    if ($_.Exception.PSObject.Properties['Response'] -and $_.Exception.Response) {
      $code = [int]$_.Exception.Response.StatusCode
    }
    if ($code -eq 403 -or $code -eq 429) {
      Write-Progress2 "STOP: HTTP $code on $uri; back off and retry later"
      exit 4
    }
    throw
  }
}

# Returns $true when path is allowed for User-agent: * (longest match wins, Allow on tie).
function Test-RobotsAllowed([string]$robots, [string]$path) {
  $inStar = $false; $best = -1; $allowed = $true
  foreach ($l in ($robots -split "`r?`n")) {
    $t = ($l -replace '#.*$', '').Trim()
    if ($t -match '^(?i)user-agent:\s*(.+)$') { $inStar = ($Matches[1].Trim() -eq '*'); continue }
    if (-not $inStar) { continue }
    if ($t -match '^(?i)(allow|disallow):\s*(.*)$') {
      $kind = $Matches[1].ToLowerInvariant(); $rule = $Matches[2].Trim()
      if ($rule -eq '') { continue }
      $rx = '^' + ([regex]::Escape($rule) -replace '\\\*', '.*' -replace '\\\$$', '$')
      if ($path -match $rx) {
        if ($rule.Length -gt $best -or ($rule.Length -eq $best -and $kind -eq 'allow')) {
          $best = $rule.Length; $allowed = ($kind -eq 'allow')
        }
      }
    }
  }
  return $allowed
}

function Get-Catalog([bool]$AllowOverride, [bool]$NoNetwork, [int]$MaxAge) {
  $cab = Join-Path $raw 'CatalogPC.cab'
  $fresh = (Test-Path $cab) -and (((Get-Date) - (Get-Item $cab).LastWriteTime).TotalHours -lt $MaxAge)
  if (-not $fresh -and -not $NoNetwork) {
    $robots = (Invoke-Polite 'https://downloads.dell.com/robots.txt').Content
    Set-Content -Path (Join-Path $raw 'robots-downloads.txt') -Value $robots -Encoding ascii
    if (-not (Test-RobotsAllowed $robots '/catalog/CatalogPC.cab')) {
      if (-not $AllowOverride) {
        Write-Progress2 'BLOCKED: robots.txt of downloads.dell.com disallows /catalog/; rerun with -RobotsOverride only after the user decides so'
        exit 3
      }
      Write-Progress2 'robots.txt disallows /catalog/; proceeding because -RobotsOverride was given'
    }
    $tmp = "$cab.part"
    Invoke-Polite 'https://downloads.dell.com/catalog/CatalogPC.cab' $tmp | Out-Null
    Move-Item -Force $tmp $cab
    Write-Progress2 ('downloaded CatalogPC.cab, {0} bytes' -f (Get-Item $cab).Length)
  }
  if (-not (Test-Path $cab)) { Write-Progress2 'no cached CatalogPC.cab'; exit 5 }
  $sig = Get-AuthenticodeSignature -FilePath $cab
  $subj = if ($sig.SignerCertificate) { $sig.SignerCertificate.Subject } else { '' }
  if ($sig.Status -ne 'Valid' -or $subj -notmatch 'Dell') {
    Write-Progress2 "SIGNATURE FAIL: status=$($sig.Status) subject=$subj"
    exit 6
  }
  Write-Progress2 ('signature Valid, signer={0}, thumbprint={1}, sha256={2}' -f $subj,
    $sig.SignerCertificate.Thumbprint, (Get-FileHash -Algorithm SHA256 $cab).Hash)
  $x = Join-Path $raw 'CatalogPC'
  if (Test-Path $x) { Remove-Item -Recurse -Force $x }
  New-Item -ItemType Directory $x | Out-Null
  & (Join-Path $env:SystemRoot 'System32\expand.exe') $cab '-F:*' $x | Out-Null
  if ($LASTEXITCODE -ne 0) { Write-Progress2 "expand.exe exit $LASTEXITCODE"; exit 7 }
  # expand.exe with a destination folder names the single expanded file after the CAB (catalogpc.cab, an XML
  # document), so the file is taken whatever its extension and checked for an XML declaration.
  $files = @(Get-ChildItem -LiteralPath $x -File)
  if ($files.Count -ne 1) { Write-Progress2 ('expected one file in the CAB, found ' + $files.Count); exit 7 }
  $reader = New-Object System.IO.StreamReader($files[0].FullName, $true)
  try { $buffer = New-Object char[] 64; $n = $reader.Read($buffer, 0, 64) } finally { $reader.Dispose() }
  $head = -join $buffer[0..([Math]::Max(0, $n - 1))]
  if ($head.TrimStart([char]0xFEFF) -notmatch '^\s*<\?xml') { Write-Progress2 'no XML in CAB'; exit 7 }
  $xml = Join-Path $x 'CatalogPC.xml'
  if ($files[0].FullName -ne $xml) { Move-Item -LiteralPath $files[0].FullName -Destination $xml }
  return $xml
}

function Get-Text($node) {
  if ($null -eq $node) { return '' }
  $d = $node.SelectSingleNode('Display')
  if ($d) { return $d.InnerText.Trim() }
  return $node.InnerText.Trim()
}

function ConvertTo-VersionKey([string]$v) {
  # 1.12.0 -> 000001.000012.000000 ; A12 -> A.000012 (sortable within one scheme)
  ($v -split '[.\-]' | ForEach-Object { if ($_ -match '^\d+$') { $_.PadLeft(6, '0') } elseif ($_ -match '^([A-Za-z]+)(\d+)$') { $Matches[1] + $Matches[2].PadLeft(6, '0') } else { $_ } }) -join '.'
}

if (-not $CatalogXml) { $CatalogXml = Get-Catalog -AllowOverride $RobotsOverride.IsPresent -NoNetwork $Offline.IsPresent -MaxAge $MaxAgeHours }
$doc = New-Object System.Xml.XmlDocument
$doc.XmlResolver = $null
$settings = New-Object System.Xml.XmlReaderSettings
$settings.DtdProcessing = 'Prohibit'
$settings.XmlResolver = $null
$reader = [System.Xml.XmlReader]::Create($CatalogXml, $settings)
try { $doc.Load($reader) } finally { $reader.Close() }
$stated = [datetime]::MinValue
if (-not [datetime]::TryParse($doc.DocumentElement.GetAttribute('dateTime'), $inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal, [ref]$stated)) {
  Write-Progress2 'STOP: the catalog states no date (Manifest/@dateTime), so the age of its rows is unknown; nothing written'
  exit 8
}
$base = $doc.DocumentElement.GetAttribute('baseLocation')
if (-not $base) { $base = 'downloads.dell.com' }

$bySys = @{}; $earliest = @{}; $skipBeta = 0; $brands = @{}
foreach ($sc in $doc.DocumentElement.SelectNodes('SoftwareComponent')) {
  $ct = $sc.SelectSingleNode('ComponentType')
  if (-not $ct -or $ct.GetAttribute('value') -ne 'BIOS') { continue }
  $ver = $sc.GetAttribute('vendorVersion'); if (-not $ver) { $ver = $sc.GetAttribute('dellVersion') }
  $name = Get-Text $sc.SelectSingleNode('Name')
  if ($ver -match '^[Xx]\d' -or $name -match '(?i)\bbeta\b') { $skipBeta++; continue }
  $dt = [datetime]::MinValue
  if (-not [datetime]::TryParse($sc.GetAttribute('dateTime'), $inv, [System.Globalization.DateTimeStyles]::AdjustToUniversal, [ref]$dt)) { continue }
  $url = 'https://' + $base.TrimEnd('/') + '/' + $sc.GetAttribute('path').TrimStart('/')
  foreach ($b in $sc.SelectNodes('SupportedSystems/Brand')) {
    $brand = Get-Text $b
    if ($brand -match '(?i)chromebook|edge gateway') { continue }
    foreach ($m in $b.SelectNodes('Model')) {
      $id = $m.GetAttribute('systemID').Trim().ToUpperInvariant()
      if ($id -notmatch '^[0-9A-F]{4}$') { continue }
      $model = Get-Text $m
      if ($model -notlike "$brand*") { $model = "$brand $model".Trim() }
      if (-not $earliest.ContainsKey($id) -or $dt -lt $earliest[$id]) { $earliest[$id] = $dt }
      $cand = [pscustomobject]@{ key = $id; model = $model; ver = $ver; date = $dt; url = $url; brand = $brand }
      $cur = $bySys[$id]
      if (-not $cur -or $dt -gt $cur.date -or ($dt -eq $cur.date -and (ConvertTo-VersionKey $ver) -gt (ConvertTo-VersionKey $cur.ver))) { $bySys[$id] = $cand }
    }
  }
}

$rows = @($bySys.Values | Where-Object { $earliest[$_.key] -ge $MinDate } | Sort-Object key)
if ($rows.Count -eq 0) { Write-Progress2 'STOP: no system found in the catalog; nothing written'; exit 9 }
$sb = New-Object System.Text.StringBuilder
[void]$sb.Append("vendor`tkey`tmodel`tbios_version`tbios_date`tsource_url`n")
foreach ($r in $rows) {
  $brands[$r.brand] = 1 + [int]$brands[$r.brand]
  $f = @('Dell', $r.key, $r.model, $r.ver, $r.date.ToString('yyyy-MM-dd', $inv), $r.url) | ForEach-Object { ($_ -replace "[`t`r`n]", ' ') }
  [void]$sb.Append(($f -join "`t") + "`n")
}
[System.IO.File]::WriteAllText($OutTsv, $sb.ToString(), (New-Object System.Text.UTF8Encoding($false)))
$asOf = $stated.ToString('yyyy-MM-dd', $inv)
[System.IO.File]::WriteAllText((Join-Path $root 'as_of.txt'), "$asOf`n", (New-Object System.Text.UTF8Encoding($false)))
Write-Progress2 ('wrote {0}: {1} rows (systems seen {2}, dropped pre-2020 {3}, beta skipped {4})' -f $OutTsv, $rows.Count, $bySys.Count, ($bySys.Count - $rows.Count), $skipBeta)
Write-Progress2 "the catalog states $asOf as its date (as_of.txt)"
Write-Progress2 ('brands: ' + (($brands.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ', '))
