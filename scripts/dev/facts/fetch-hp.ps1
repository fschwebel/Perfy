# fetch-hp.ps1 - build hp.tsv (HP client BIOS facts) from HP's official catalogs.
# PowerShell 7. ASCII only. Resumable: raw files are cached under .\raw and reused.
#
# Sources (official HP domains only):
#   https://hpia.hpcloud.hp.com/ref/platformList.cab  HP Image Assistant platform list
#       (Authenticode-signed CAB, signer must be "CN=HP Inc."; expanded with System32 expand.exe)
#   https://ftp.hp.com/pub/pcbios/<ID>/<ID>.xml        per-platform BIOS release list (unsigned XML
#       over HTTPS; the same file HP CMSL Get-HPBIOSUpdates reads); bios_date = Rel/@Date, the ROM date
#       (matches the SoftPaq CVA ROM line and what Win32_BIOS.ReleaseDate reports)
#   Fallback when that XML is 404: the signed HPIA reference file
#       https://hpia.hpcloud.hp.com/ref/<id>/<id>_<64|arm64>_<10.0|11.0>.<release>.cab (lowercase, newest OS
#       listed for the platform); UpdateInfo entries with Category 'BIOS*' in Solutions and
#       Solutions-Superseded; bios_date = BiosDetail/BiosDate (ROM date), else DateReleased.
#
# Key: platform ID = SystemID in platformList.xml = Win32_BaseBoard.Product (4 hex digits), uppercased.
# Release-year rule (1 and 2 must hold):
#   1. the oldest Windows build HP Image Assistant lists for the platform is >= $MinBuild
#      (default 17763 = Windows 10 1809; platforms launched before 2019 list older builds), OR the
#      platform ID is >= $MinId (default 0x8700; HP assigns IDs roughly in sequence and IDs from
#      0x8700 belong to 2020+ programs, e.g. ProBook 640 G7 = 882C lists Windows 10 1709), and
#   2. the earliest BIOS release still listed is on or after $Cutoff (default 2019-10-01, so that a
#      2020 launch whose launch BIOS is dated late 2019 is kept). HP prunes old BIOS releases from
#      its lists, so rule 2 alone lets 2012-2019 platforms through; rule 1 removes them.
# Release entries dated before 2000 (placeholder 0001-01-01) are ignored.
# Newest BIOS = latest date, ties broken by version. The catalogs carry production releases only.
#
# Usage: pwsh -NoProfile -File fetch-hp.ps1 [-Refresh] [-Cutoff 2019-10-01] [-MinBuild 17763] [-MinId 0x8700]
#   [-OutDir <dir>]  default target\facts\oem\hp (gitignored): raw\ cache, hp.tsv, progress.txt, excluded.txt
#   -Refresh  re-download everything (otherwise cached files are reused)

[CmdletBinding()]
param(
    [switch]$Refresh,
    [string]$Cutoff = '2019-10-01',
    [int]$MinBuild = 17763,
    [int]$MinId = 0x8700,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
# BC-190: $PSScriptRoot is empty in a param() default under Windows PowerShell 5.1, so the default is set here.
if ($OutDir -eq '') { $OutDir = Join-Path $PSScriptRoot '..\..\..\target\facts\oem\hp' }
$Inv = [Globalization.CultureInfo]::InvariantCulture
$Root = $OutDir
$Raw = Join-Path $Root 'raw'
$BiosDir = Join-Path $Raw 'bios'
$RefDir = Join-Path $Raw 'ref'
$Progress = Join-Path $Root 'progress.txt'
$Ua = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'
$Expand = Join-Path $env:SystemRoot 'System32\expand.exe'
New-Item -ItemType Directory -Force -Path $Raw, $BiosDir, $RefDir | Out-Null

function Write-Progress2([string]$Msg) {
    $line = '{0} {1}' -f [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', $Inv), $Msg
    Add-Content -Path $Progress -Value $line -Encoding ascii
}

$script:LastRequest = [DateTime]::MinValue
function Get-Official([string]$Uri, [string]$OutFile) {
    # At most 1 request per second; stop on 403/429 after one backoff retry.
    for ($attempt = 1; $attempt -le 2; $attempt++) {
        $wait = 1100 - ([DateTime]::UtcNow - $script:LastRequest).TotalMilliseconds
        if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
        $script:LastRequest = [DateTime]::UtcNow
        $tmp = "$OutFile.part"
        $r = Invoke-WebRequest -Uri $Uri -UserAgent $Ua -OutFile $tmp -PassThru -SkipHttpErrorCheck `
            -TimeoutSec 60 -MaximumRedirection 0
        $code = [int]$r.StatusCode
        if ($code -eq 200) { Move-Item -Force $tmp $OutFile; return 200 }
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
        if ($code -in 403, 429) {
            Write-Progress2 "HTTP $code on $Uri (attempt $attempt)"
            if ($attempt -eq 1) { Start-Sleep -Seconds 120; continue }
            throw "Stopped: HTTP $code from $Uri. Cache is kept; re-run later to resume."
        }
        return $code
    }
}

function Get-Fetched([string]$Url, [string]$File) {
    # Cached download. A marker <name>.404 (any non-200 status) records a miss. True when $File exists.
    $m = [IO.Path]::ChangeExtension($File, '.404')
    if ($Refresh) {
        foreach ($x in $File, $m) { if (Test-Path -LiteralPath $x) { Remove-Item -LiteralPath $x -Force } }
    }
    if (-not (Test-Path -LiteralPath $File) -and -not (Test-Path -LiteralPath $m)) {
        $c = Get-Official $Url $File
        if ($c -ne 200) { Set-Content -LiteralPath $m -Value "$c" -Encoding ascii }
    }
    return (Test-Path -LiteralPath $File)
}

function Test-HpSignature([string]$Path) {
    $s = Get-AuthenticodeSignature -FilePath $Path
    return ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -match '^CN=HP Inc\.,')
}

function Expand-Cab([string]$Cab, [string]$Dir) {
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    & $Expand $Cab "-F:*" $Dir | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "expand.exe failed on ${Cab}: $LASTEXITCODE" }
    return (Get-ChildItem -File -LiteralPath $Dir | Sort-Object LastWriteTime -Descending | Select-Object -First 1)
}

$settings = [Xml.XmlReaderSettings]::new()
$settings.DtdProcessing = 'Prohibit'
$settings.XmlResolver = $null
function Read-Xml([string]$Path) {
    $rd = [Xml.XmlReader]::Create($Path, $settings)
    try { $doc = [Xml.XmlDocument]::new(); $doc.XmlResolver = $null; $doc.Load($rd); $doc } finally { $rd.Dispose() }
}

function Get-VerKey([string]$v) { (($v -split '[^0-9A-Za-z]+') | ForEach-Object { $_.PadLeft(8, '0') }) -join '.' }

# 1. Platform list (signed CAB)
$cab = Join-Path $Raw 'platformList.cab'
if ($Refresh -or -not (Test-Path $cab)) {
    $c = Get-Official 'https://hpia.hpcloud.hp.com/ref/platformList.cab' $cab
    if ($c -ne 200) { throw "platformList.cab: HTTP $c" }
}
if (-not (Test-HpSignature $cab)) { throw 'platformList.cab: Authenticode signature is not Valid or not HP Inc.' }
$sig = Get-AuthenticodeSignature -FilePath $cab
$sigNote = 'platformList.cab Authenticode {0}; signer {1}; thumbprint {2}; SHA-256 {3}' -f $sig.Status,
    $sig.SignerCertificate.Subject, $sig.SignerCertificate.Thumbprint, (Get-FileHash -Algorithm SHA256 $cab).Hash
Set-Content -Path (Join-Path $Raw 'signature.txt') -Value $sigNote -Encoding ascii
$inner = Expand-Cab $cab (Join-Path $Raw 'x')
$pl = Read-Xml $inner.FullName
$platforms = @($pl.ImagePal.Platform)
Write-Progress2 "platform list: $($platforms.Count) platforms; $sigNote"

# 2. Per-platform BIOS releases
$cutDate = [DateTime]::ParseExact($Cutoff, 'yyyy-MM-dd', $Inv)
$rows = [Collections.Generic.List[string]]::new()
$missing = [Collections.Generic.List[string]]::new()
$bad = [Collections.Generic.List[string]]::new()
$old = 0; $oldOs = 0; $fromRef = 0
$attrs = @{}
$i = 0
foreach ($p in $platforms) {
    $i++
    $id = ([string]$p.SystemID).Trim().ToUpperInvariant()
    $idl = $id.ToLowerInvariant()
    if ($id -notmatch '^[0-9A-F]{4}$') { $bad.Add("bad id '$id'"); continue }
    if ($i % 50 -eq 0) { Write-Progress2 "processed $i / $($platforms.Count)" }
    $oses = @($p.OS | Where-Object { [int]$_.OSBuildId -gt 0 })
    $minB = if ($oses) { ($oses | ForEach-Object { [int]$_.OSBuildId } | Measure-Object -Minimum).Minimum } else { 0 }
    $parsed = @()
    $url = "https://ftp.hp.com/pub/pcbios/$id/$id.xml"
    $f = Join-Path $BiosDir "$id.xml"
    if (Get-Fetched $url $f) {
        try { $bx = Read-Xml $f } catch { $bad.Add("$id unparsable pcbios XML"); continue }
        if (([string]$bx.BIOS.SysId).Trim().ToUpperInvariant() -ne $id) { $bad.Add("$id SysId mismatch"); continue }
        $rels = @($bx.BIOS.Rel | Where-Object { $_ })
        foreach ($r in $rels) { foreach ($a in $r.Attributes) { $attrs[$a.Name] = 1 } }
        $parsed = @(foreach ($r in $rels) {
                $dt = [DateTime]::MinValue
                if ([DateTime]::TryParseExact([string]$r.Date, 'yyyy-MM-dd', $Inv, 'None', [ref]$dt) -and ([string]$r.Ver).Trim()) {
                    [pscustomobject]@{ Ver = ([string]$r.Ver).Trim(); Date = $dt }
                }
            })
    } else {
        $os = $oses | Sort-Object { [int]$_.OSBuildId } | Select-Object -Last 1
        if (-not $os) { $missing.Add($id); continue }
        $osv = if ([string]$os.IsWindows11 -eq 'true') { '11.0' } else { '10.0' }
        $arch = ([string]$os.OSArchitecture).Trim().ToLowerInvariant()
        if ($arch -notin '64', 'arm64') { $missing.Add($id); continue }
        $name = '{0}_{1}_{2}.{3}.cab' -f $idl, $arch, $osv, ([string]$os.OSReleaseIdFilename).Trim().ToLowerInvariant()
        $url = "https://hpia.hpcloud.hp.com/ref/$idl/$name"
        $rc = Join-Path $RefDir $name
        if (-not (Get-Fetched $url $rc)) { $missing.Add($id); continue }
        if (-not (Test-HpSignature $rc)) { $bad.Add("$id reference CAB signature not Valid/HP Inc."); continue }
        $rf = Expand-Cab $rc (Join-Path $RefDir "$idl.x")
        try { $rd = Read-Xml $rf.FullName } catch { $bad.Add("$id unparsable reference XML"); continue }
        $parsed = @(foreach ($u in $rd.SelectNodes('/ImagePal/Solutions/UpdateInfo | /ImagePal/Solutions-Superseded/UpdateInfo')) {
                if ([string]$u.Category -notmatch '^BIOS' -or [string]$u.Name -notmatch 'BIOS') { continue }
                $dt = [DateTime]::MinValue
                $romDate = [string]$u.SelectSingleNode('DetailFileInformation/BiosDetail/BiosDate').InnerText
                $ok = [DateTime]::TryParseExact($romDate.Trim(), 'MM/dd/yyyy', $Inv, 'None', [ref]$dt)
                if (-not $ok) { $ok = [DateTime]::TryParseExact([string]$u.DateReleased, 'yyyy-MM-dd', $Inv, 'None', [ref]$dt) }
                if ($ok -and ([string]$u.Version).Trim()) {
                    [pscustomobject]@{ Ver = ([string]$u.Version).Trim(); Date = $dt }
                }
            })
        if ($parsed.Count -gt 0) { $fromRef++ }
    }
    if ($parsed.Count -eq 0) { $bad.Add("$id no dated BIOS release"); continue }
    $parsed = @($parsed | Where-Object { $_.Date.Year -ge 2000 })   # drop placeholder dates such as 0001-01-01
    if ($parsed.Count -eq 0) { $bad.Add("$id no plausible BIOS date"); continue }
    if ($minB -lt $MinBuild -and [Convert]::ToInt32($id, 16) -lt $MinId) { $oldOs++; continue }
    $first = ($parsed | Sort-Object Date | Select-Object -First 1).Date
    if ($first -lt $cutDate) { $old++; continue }
    $newest = $parsed | Sort-Object @{ e = 'Date'; Descending = $true }, @{ e = { Get-VerKey $_.Ver }; Descending = $true } |
        Select-Object -First 1
    $names = @($p.ProductName | ForEach-Object { if ($_ -is [string]) { $_ } else { $_.'#text' } } |
            ForEach-Object { ($_ -replace '[\t\r\n]+', ' ').Trim() } | Where-Object { $_ } | Sort-Object -Unique)
    $model = $names -join '; '
    $rows.Add(('HP', $id, $model, $newest.Ver, $newest.Date.ToString('yyyy-MM-dd', $Inv), $url) -join "`t")
}

# 3. Output
if ($rows.Count -eq 0) { throw 'No system was found in the catalogs: nothing was written. Read progress.txt.' }
$out = Join-Path $Root 'hp.tsv'
$text = (@("vendor`tkey`tmodel`tbios_version`tbios_date`tsource_url") + ($rows | Sort-Object)) -join "`n"
[IO.File]::WriteAllText($out, $text + "`n", [Text.UTF8Encoding]::new($false))
$summary = ('rows={0} from_hpia_ref={1} excluded_min_os_build={2} excluded_first_bios_before_cutoff={3} ' +
    'no_bios_source={4} errors={5} pcbios_rel_attributes={6}') -f $rows.Count, $fromRef, $oldOs, $old,
    $missing.Count, $bad.Count, (($attrs.Keys | Sort-Object) -join ',')
Write-Progress2 "done: $summary"
Set-Content -Path (Join-Path $Root 'excluded.txt') -Encoding ascii -Value (
    @("no BIOS source (pcbios XML and HPIA reference both non-200): $($missing -join ' ')") + $bad)
$summary
