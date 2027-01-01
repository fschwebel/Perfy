#Requires -Version 7.0
<#
.SYNOPSIS
  Builds lenovo.tsv (vendor, key, model, bios_version, bios_date, source_url) from the official
  Lenovo CDRT model catalog https://download.lenovo.com/cdrt/td/catalogv2.xml.

.DESCRIPTION
  Default: works from the cached raw\catalogv2.xml under -OutDir (default target\facts\oem\lenovo,
  gitignored), with no network access.
  -Refresh: re-downloads the catalog. download.lenovo.com/robots.txt disallows "/" for all user agents
  (only some PDF paths are allowed), so -Refresh stops unless -OverrideRobotsTxt is also given; that
  override is the owner's decision, not the script's.

  Key: Lenovo machine type = first 4 characters of the SMBIOS type 1 product name
  (Win32_ComputerSystemProduct.Name, same string as Win32_ComputerSystem.Model on Lenovo systems).

  Scope rule (release 2017+, decided 2026-11-12; 2020+ before): the catalog carries no launch
  date and drops superseded packs, so the earliest SCCM pack date (<SCCM date="...">) cannot date a
  platform (a 2016 ThinkPad T460s and a 2017 T470 both start on 2017-05-31, a 2018 L380 on 2019-04-09)
  and the oldest listed Windows 10 release cannot either (both list 1703 first). What separates them is
  how long Lenovo kept publishing packs: the 2016 (Skylake) platforms stop at Windows 10 1903 or 1909,
  the 2017 (Kaby Lake) and later ones reach 2004 or later. A model is kept when the earliest date of its
  SCCM packs is on or after -Since (2017-01-01) AND
    (a) it lists a pack for Windows 11, or for Windows 10 2004 or later (a release other than "*" and
        1507 to 1909), or
    (b) it lists no Windows 10 pack for "*" or 1803 or earlier (the 2020 rule, kept so that the file stays
        a superset of the 2020 scope: late desktops such as the ThinkCentre M820z whose packs stop at 1909).
  The BIOS date is the newest release and cannot date the platform. Known residuals: over-inclusions
  (2016 platforms that pass (b)): ThinkPad T460p, ThinkPad 13 (20GJ, 20GK); under-inclusions (2017-2019
  models that fail both): ThinkCentre and ThinkStation desktops whose packs stop at 1909 or earlier and
  list 1803 or older (M710 and M910 families, M715, M910z, M810z, P320, P330 first generation) and
  models with only a generic "*" pack (ThinkPad 13 2nd Gen 20J1/20J2, ThinkStation P320 Tiny).

  Signature: the catalog carries an enveloped XML-DSig signature with an X.509 certificate. The script
  verifies the signature with that certificate, requires the subject O=Lenovo, CN=Lenovo, and builds the
  certificate chain against the Windows trust store (revocation not checked: offline).
#>
[CmdletBinding()]
param(
    [switch]$Refresh,
    [switch]$OverrideRobotsTxt,
    [string]$Since = '2017-01-01',
    [string]$OutDir = ''
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\oem\lenovo' }

$Root = $OutDir
$Raw = Join-Path $Root 'raw'
$CatalogUrl = 'https://download.lenovo.com/cdrt/td/catalogv2.xml'
$CatalogFile = Join-Path $Raw 'catalogv2.xml'
$OutTsv = Join-Path $Root 'lenovo.tsv'
$Summary = Join-Path $Root 'summary.txt'
$Progress = Join-Path $Root 'progress.txt'
$UserAgent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$Inv = [System.Globalization.CultureInfo]::InvariantCulture
New-Item -ItemType Directory -Force $Raw | Out-Null

function Write-Progress2([string]$Text) {
    $line = '{0} {1}' -f [DateTime]::UtcNow.ToString('o', $Inv), $Text
    Add-Content -Path $Progress -Value $line -Encoding ascii
}

function Get-Web([string]$Url, [string]$OutFile) {
    Start-Sleep -Seconds 1   # at most 1 request per second
    $r = Invoke-WebRequest -Uri $Url -UserAgent $UserAgent -OutFile $OutFile -PassThru -SkipHttpErrorCheck `
        -MaximumRedirection 0   # no web session: no cookies are kept
    if ($r.StatusCode -in 403, 429) { throw "HTTP $($r.StatusCode) from ${Url}: stopping (back off before retrying)." }
    if ($r.StatusCode -ne 200) { throw "HTTP $($r.StatusCode) from $Url" }
}

function Test-RobotsAllowed([string]$RobotsText, [string]$Path) {
    # Longest-match rule over the "User-agent: *" group; supports '*' and '$'.
    $best = $null; $bestLen = -1; $inStar = $false
    foreach ($line in ($RobotsText -split "`n")) {
        $l = ($line -replace '#.*$', '').Trim()
        if ($l -match '^(?i)user-agent:\s*(.+)$') { $inStar = ($Matches[1].Trim() -eq '*'); continue }
        if (-not $inStar) { continue }
        if ($l -match '^(?i)(allow|disallow):\s*(.*)$') {
            $kind = $Matches[1].ToLowerInvariant(); $pat = $Matches[2].Trim()
            if (-not $pat) { continue }
            $rx = '^' + ([regex]::Escape($pat) -replace '\\\*', '.*' -replace '\\\$$', '$')
            if ($Path -match $rx -and $pat.Length -gt $bestLen) { $best = $kind; $bestLen = $pat.Length }
        }
    }
    return ($best -ne 'disallow')
}

# 1. Fetch (only with -Refresh)
if ($Refresh) {
    $robotsFile = Join-Path $Raw 'robots-download.lenovo.com.txt'
    Get-Web 'https://download.lenovo.com/robots.txt' $robotsFile
    $allowed = Test-RobotsAllowed (Get-Content $robotsFile -Raw) '/cdrt/td/catalogv2.xml'
    if (-not $allowed -and -not $OverrideRobotsTxt) {
        Write-Progress2 'refresh refused: robots.txt disallows /cdrt/td/catalogv2.xml'
        throw 'download.lenovo.com/robots.txt disallows /cdrt/td/catalogv2.xml. Re-run with -OverrideRobotsTxt only if the user decided so; otherwise run without -Refresh to use the cache.'
    }
    $tmp = "$CatalogFile.part"
    Get-Web $CatalogUrl $tmp
    Move-Item -Force $tmp $CatalogFile
    Write-Progress2 "refreshed catalog ($((Get-Item $CatalogFile).Length) bytes)"
}
if (-not (Test-Path $CatalogFile)) { throw "No cached catalog at $CatalogFile; run with -Refresh." }

# 2. Verify the XML-DSig signature
Add-Type -AssemblyName System.Security.Cryptography.Xml
$doc = [System.Xml.XmlDocument]::new()
$doc.PreserveWhitespace = $true
$doc.XmlResolver = $null
$doc.Load($CatalogFile)
$ns = [System.Xml.XmlNamespaceManager]::new($doc.NameTable)
$ns.AddNamespace('ds', 'http://www.w3.org/2000/09/xmldsig#')
$sigNodes = $doc.SelectNodes('/*/ds:Signature', $ns)
if ($sigNodes.Count -ne 1) { throw "Expected one enveloped signature, found $($sigNodes.Count)" }
$certNodes = $sigNodes[0].SelectNodes('ds:KeyInfo/ds:X509Data/ds:X509Certificate', $ns)
if ($certNodes.Count -lt 1) { throw 'Signature has no X.509 certificate' }
$cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new([Convert]::FromBase64String($certNodes[0].InnerText))
$signed = [System.Security.Cryptography.Xml.SignedXml]::new($doc)
$signed.LoadXml($sigNodes[0])
$refs = @($signed.SignedInfo.References)
if ($refs.Count -ne 1 -or $refs[0].Uri -ne '') { throw 'Signature does not cover the whole document' }
$sigOk = $signed.CheckSignature($cert, $true)
$chain = [System.Security.Cryptography.X509Certificates.X509Chain]::new()
$chain.ChainPolicy.RevocationMode = 'NoCheck'
$chainOk = $chain.Build($cert)
$subjOk = ($cert.Subject -match '(^|, )CN=Lenovo(,|$)') -and ($cert.Subject -match '(^|, )O=Lenovo(,|$)')
$sigInfo = 'signature={0} chain={1} subjectOk={2} subject="{3}" issuer="{4}" notAfter={5} thumbprint={6} sigAlg={7} sha256(file)={8}' -f `
    $sigOk, $chainOk, $subjOk, $cert.Subject, $cert.Issuer, $cert.NotAfter.ToUniversalTime().ToString('yyyy-MM-dd', $Inv),
    $cert.Thumbprint, $signed.SignedInfo.SignatureMethod, (Get-FileHash $CatalogFile -Algorithm SHA256).Hash
if (-not ($sigOk -and $chainOk -and $subjOk)) { throw "Catalog signature check failed: $sigInfo" }

# 3. Parse
$sinceDate = [DateTime]::ParseExact($Since, 'yyyy-MM-dd', $Inv)
function ConvertTo-Date([string]$s) {
    $d = [DateTime]::MinValue
    if ([DateTime]::TryParseExact($s, 'yyyy-MM-dd', $Inv, 'None', [ref]$d)) { return $d }
    return $null
}
$suspicious = '(?i)\b(ignore (all|previous)|instruction|assistant|you are|system prompt|prompt)\b'
$problems = [System.Collections.Generic.List[string]]::new()
$rows = [System.Collections.Generic.List[object]]::new()
$nModels = 0; $nKept = 0; $nOldOs = 0
$OldWin10 = @('*', '1507', '1511', '1607', '1703', '1709', '1803')
$PreWin10_2004 = $OldWin10 + @('1809', '1903', '1909')
foreach ($m in $doc.SelectNodes('/ModelList/Model')) {
    $nModels++
    $rawName = $m.GetAttribute('name')
    if ($rawName -match $suspicious) { $problems.Add("instruction-like text in model name: $rawName") }
    $packDates = @($m.SelectNodes('SCCM') | ForEach-Object { ConvertTo-Date $_.GetAttribute('date') } | Where-Object { $_ })
    if ($packDates.Count -eq 0) { $problems.Add("no dated SCCM pack: $rawName"); continue }
    $first = ($packDates | Measure-Object -Minimum).Minimum
    if ($first -lt $sinceDate) { continue }
    # The catalog drops superseded packs, so old platforms can show only recent pack dates (see the scope
    # rule above): (a) packs for Windows 11 or Windows 10 2004 and later mark a platform from 2017 on; (b) no
    # pack for Windows 10 "*" (any) or 1803 and earlier is the 2020 rule, kept as a superset.
    $win10 = @($m.SelectNodes('SCCM') | Where-Object { $_.GetAttribute('os') -eq 'win10' } |
            ForEach-Object { $_.GetAttribute('version').ToUpperInvariant() })
    $win11 = @($m.SelectNodes('SCCM') | Where-Object { $_.GetAttribute('os') -like 'win11*' })
    $recent = ($win11.Count -gt 0) -or (@($win10 | Where-Object { $_ -notin $PreWin10_2004 }).Count -gt 0)
    $noOld = @($win10 | Where-Object { $_ -in $OldWin10 }).Count -eq 0
    if (-not ($recent -or $noOld)) { $nOldOs++; continue }
    $nKept++
    $bios = $m.SelectSingleNode('BIOS')
    if (-not $bios) { $problems.Add("no BIOS: $rawName"); continue }
    $ver = $bios.GetAttribute('version').Trim()
    $bdate = ConvertTo-Date $bios.GetAttribute('date')
    $url = $bios.InnerText.Trim()
    if (-not $bdate) { $problems.Add("bad BIOS date: $rawName"); continue }
    if ($url -notmatch '^https://download\.lenovo\.com/') { $problems.Add("BIOS URL off the official domain: $rawName $url"); continue }
    if ($ver -match '(?i)beta') { $problems.Add("beta BIOS skipped: $rawName $ver"); continue }
    # Marketing name: drop the trailing machine-type list ("Type 21AH 21AJ", "20E3 20E4").
    $model = ($rawName -replace '\s+Type\s+.*$', '' -replace '(\s+\d[0-9A-Za-z]{3})+$', '' -replace '\s{2,}', ' ').Trim()
    foreach ($t in $m.SelectNodes('Types/Type')) {
        $key = $t.InnerText.Trim().ToUpperInvariant()
        if ($key -notmatch '^[0-9A-Z]{4}$') { $problems.Add("bad machine type '$key' in $rawName"); continue }
        $rows.Add([pscustomobject]@{ key = $key; model = $model; ver = $ver; date = $bdate; url = $url; first = $first })
    }
}

# 4. One row per key; distinct model names are joined with " / ". When the models sharing a key point to
#    different BIOS images, no single BIOS release applies to the machine type: the row keeps the model
#    names with bios_version, bios_date and source_url set to "-", so Perfy names the system but makes no
#    BIOS claim for it (a newest-date pick would call the other model's current BIOS outdated).
$out = [System.Collections.Generic.List[string]]::new()
$out.Add("vendor`tkey`tmodel`tbios_version`tbios_date`tsource_url")
$nDup = 0; $nConflict = 0
foreach ($g in ($rows | Group-Object key | Sort-Object Name)) {
    $sorted = @($g.Group | Sort-Object @{ e = 'date'; Descending = $true }, @{ e = 'ver'; Descending = $true })
    $best = $sorted[0]
    $names = @($g.Group.model | Sort-Object -Unique)
    if ($g.Count -gt 1) {
        $nDup++
        if (@($g.Group.ver | Sort-Object -Unique).Count -gt 1) {
            $nConflict++
            $problems.Add("key $($g.Name) has different BIOS images: " + (($sorted | ForEach-Object { "$($_.model)=$($_.ver)@$($_.date.ToString('yyyy-MM-dd', $Inv))" }) -join '; '))
        }
    }
    $conflict = @($g.Group.ver | Sort-Object -Unique).Count -gt 1
    $fields = if ($conflict) { @('Lenovo', $g.Name, ($names -join ' / '), '-', '-', '-') }
    else { @('Lenovo', $g.Name, ($names -join ' / '), $best.ver, $best.date.ToString('yyyy-MM-dd', $Inv), $best.url) }
    $out.Add(($fields | ForEach-Object { $_ -replace "[`t`r`n]", ' ' }) -join "`t")
}
if ($out.Count -le 1) { throw 'No system was found in the catalog: nothing was written. Read progress.txt.' }
[System.IO.File]::WriteAllText($OutTsv, (($out -join "`n") + "`n"), [System.Text.UTF8Encoding]::new($false))

$sum = @(
    "catalog: $CatalogUrl"
    "cached: $CatalogFile"
    $sigInfo
    "models in catalog: $nModels; kept (first SCCM pack >= $Since, and a pack for Windows 11 or Windows 10 >= 2004, or no Windows 10 pack for '*' or <= 1803): $nKept; dropped by the Windows 10 version test: $nOldOs"
    "rows (one per key): $($out.Count - 1); keys listed under several models: $nDup (different BIOS: $nConflict)"
    "problems: $($problems.Count)"
) + $problems
Set-Content -Path $Summary -Value $sum -Encoding utf8
Write-Progress2 "built lenovo.tsv rows=$($out.Count - 1) problems=$($problems.Count)"
$sum | Select-Object -First 12
