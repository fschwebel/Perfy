# Renders the Perfy application icon (M5.9) from assets\icon\perfy.svg (full artwork: 256, 128, 64, 48 and 32 px)
# and assets\icon\perfy-small.svg (small artwork: 24, 20 and 16 px) to assets\icon\png\perfy-<size>.png with the
# installed Microsoft Edge in headless mode: software rendering, device scale factor 1, transparent background.
# Development tool, run non-elevated; it writes only under the repository's target\icon-render and the output folder.
#
# Every render uses a fresh Edge profile under target\icon-render, web requests go to a closed local port (the page is
# a local file and loads nothing else) and background networking is off. (--host-resolver-rules is not used: with it,
# Edge 154 took the 128 px screenshot before the image was painted.) A render that does not finish within the
# timeout is stopped (only the Edge processes of that profile) and retried. Each size is rendered until two renders in a
# row give the same bytes, so that a screenshot of a partly rasterised image is never kept.
#
# Each screenshot is checked (PNG signature, IHDR of the expected size, 8-bit RGBA, not interlaced) and reduced to its
# IHDR, IDAT and IEND chunks: no text, time, gamma, colour-profile or physical-size chunk is kept, so the files carry
# no metadata and are byte-identical between runs of the same Edge version. The ICO, the .res and the window icon are
# then built from the PNGs by `cargo xtask icon`.
#
# Usage: powershell.exe -NoProfile -File scripts\dev\render-icon.ps1 [-Edge <msedge.exe>] [-OutDir <folder>]
# Output: one line per size with the SHA-256 of the PNG. Exit code 0 on success, 1 on any failure.
[CmdletBinding()]
param(
    [string]$Edge = '',
    [string]$OutDir = '',
    [int]$TimeoutSeconds = 30
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($Edge -eq '') {
    $Edge = Join-Path -Path ${env:ProgramFiles(x86)} -ChildPath 'Microsoft\Edge\Application\msedge.exe'
}
if ($OutDir -eq '') {
    $OutDir = Join-Path -Path $Repo -ChildPath 'assets\icon\png'
}
$Work = Join-Path -Path $Repo -ChildPath 'target\icon-render'
$TimeoutMs = $TimeoutSeconds * 1000

# Size in pixels and the artwork used at that size.
$Renders = @(
    @{ Size = 256; Svg = 'perfy.svg' },
    @{ Size = 128; Svg = 'perfy.svg' },
    @{ Size = 64; Svg = 'perfy.svg' },
    @{ Size = 48; Svg = 'perfy.svg' },
    @{ Size = 32; Svg = 'perfy.svg' },
    @{ Size = 24; Svg = 'perfy-small.svg' },
    @{ Size = 20; Svg = 'perfy-small.svg' },
    @{ Size = 16; Svg = 'perfy-small.svg' }
)

# Chunks kept in the committed PNGs (critical chunks of an RGBA image).
$KeptChunks = @('IHDR', 'IDAT', 'IEND')

function ConvertTo-QuotedArgument([string]$Value) {
    if ($Value -notmatch '[\s"]') { return $Value }
    return '"' + ($Value -replace '"', '\"') + '"'
}

function Get-BigEndianUInt32([byte[]]$Bytes, [int]$Offset) {
    return ([uint32]$Bytes[$Offset] -shl 24) -bor ([uint32]$Bytes[$Offset + 1] -shl 16) -bor
        ([uint32]$Bytes[$Offset + 2] -shl 8) -bor [uint32]$Bytes[$Offset + 3]
}

function Get-StrippedPng([byte[]]$Bytes, [int]$Size) {
    $signature = [byte[]](0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    if ($Bytes.Length -lt 8) { throw 'the screenshot is not a PNG file' }
    for ($i = 0; $i -lt 8; $i++) {
        if ($Bytes[$i] -ne $signature[$i]) { throw 'the screenshot is not a PNG file' }
    }
    $out = New-Object -TypeName System.IO.MemoryStream
    $out.Write($signature, 0, 8)
    $offset = 8
    $sawEnd = $false
    while ($offset + 12 -le $Bytes.Length) {
        $length = [int](Get-BigEndianUInt32 -Bytes $Bytes -Offset $offset)
        $type = [System.Text.Encoding]::ASCII.GetString($Bytes, $offset + 4, 4)
        $total = 12 + $length
        if ($length -lt 0 -or $offset + $total -gt $Bytes.Length) { throw ('truncated PNG chunk ' + $type) }
        if ($type -ceq 'IHDR') {
            $width = Get-BigEndianUInt32 -Bytes $Bytes -Offset ($offset + 8)
            $height = Get-BigEndianUInt32 -Bytes $Bytes -Offset ($offset + 12)
            $depth = $Bytes[$offset + 16]
            $colour = $Bytes[$offset + 17]
            $interlace = $Bytes[$offset + 20]
            if ($width -ne $Size -or $height -ne $Size) {
                throw ('the screenshot is ' + $width + ' x ' + $height + ' px, expected ' + $Size + ' x ' + $Size)
            }
            if ($depth -ne 8 -or $colour -ne 6 -or $interlace -ne 0) {
                throw ('the screenshot is not 8-bit RGBA without interlacing (depth ' + $depth + ', colour type ' +
                    $colour + ', interlace ' + $interlace + ')')
            }
        }
        if ($KeptChunks -ccontains $type) { $out.Write($Bytes, $offset, $total) }
        $offset += $total
        if ($type -ceq 'IEND') {
            $sawEnd = $true
            break
        }
    }
    if (-not $sawEnd) { throw 'the PNG has no IEND chunk' }
    return , $out.ToArray()
}

function Invoke-ProfileProcessCleanup([string]$ProfileDir) {
    $pattern = '*' + $ProfileDir + '*'
    $processes = @(Get-CimInstance -ClassName Win32_Process -Filter "Name = 'msedge.exe'" |
            Where-Object { $null -ne $_.CommandLine -and $_.CommandLine -like $pattern })
    foreach ($p in $processes) {
        try { Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop } catch { Write-Verbose ('already gone: ' + $p.ProcessId) }
    }
}

function Invoke-EdgeScreenshot([string]$Page, [int]$Size, [string]$Png, [string]$ProfileDir) {
    $arguments = @(
        '--headless=new', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=1',
        '--default-background-color=00000000', ('--window-size=' + $Size + ',' + $Size),
        ('--screenshot=' + $Png), ('--user-data-dir=' + $ProfileDir),
        '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--disable-default-apps',
        '--disable-background-networking', '--disable-component-update', '--disable-sync', '--no-pings',
        '--disable-domain-reliability', '--disable-client-side-phishing-detection',
        '--proxy-server=127.0.0.1:9', ([System.Uri]$Page).AbsoluteUri
    )
    $info = New-Object -TypeName System.Diagnostics.ProcessStartInfo
    $info.FileName = $Edge
    $info.Arguments = (@($arguments | ForEach-Object { ConvertTo-QuotedArgument -Value $_ }) -join ' ')
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    $finished = $process.WaitForExit($TimeoutMs)
    if (-not $finished) {
        Invoke-ProfileProcessCleanup -ProfileDir $ProfileDir
        return $false
    }
    $null = $stdout.Result
    $null = $stderr.Result
    # The browser process may leave helpers behind for a moment; none may keep the profile open.
    Invoke-ProfileProcessCleanup -ProfileDir $ProfileDir
    return (Test-Path -LiteralPath $Png -PathType Leaf)
}

function Get-RenderedPng([string]$Page, [int]$Size) {
    $shot = Join-Path -Path $Work -ChildPath ('shot-' + $Size + '.png')
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        if (Test-Path -LiteralPath $shot) { Remove-Item -LiteralPath $shot -Force }
        $profileDir = Join-Path -Path $Work -ChildPath ('profile-' + $Size + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $done = Invoke-EdgeScreenshot -Page $Page -Size $Size -Png $shot -ProfileDir $profileDir
        if (Test-Path -LiteralPath $profileDir) {
            Remove-Item -LiteralPath $profileDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        if ($done) { return , (Get-StrippedPng -Bytes ([System.IO.File]::ReadAllBytes($shot)) -Size $Size) }
    }
    throw ('Edge did not render ' + $Size + ' px in 3 attempts')
}

try {
    if (-not (Test-Path -LiteralPath $Edge -PathType Leaf)) { throw ('Microsoft Edge not found: ' + $Edge) }
    $null = New-Item -ItemType Directory -Path $Work -Force
    $null = New-Item -ItemType Directory -Path $OutDir -Force
    $sha = [System.Security.Cryptography.SHA256]::Create()
    foreach ($render in $Renders) {
        $size = $render.Size
        $svg = Join-Path -Path $Repo -ChildPath ('assets\icon\' + $render.Svg)
        if (-not (Test-Path -LiteralPath $svg -PathType Leaf)) { throw ('missing source ' + $svg) }
        $page = Join-Path -Path $Work -ChildPath ('render-' + $size + '.html')
        $html = '<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;' +
            'background:transparent;overflow:hidden}img{display:block;width:' + $size + 'px;height:' + $size +
            'px}</style></head><body><img src="' + ([System.Uri]$svg).AbsoluteUri + '" alt=""></body></html>'
        [System.IO.File]::WriteAllText($page, $html, (New-Object -TypeName System.Text.UTF8Encoding -ArgumentList $false))
        # Two renders in a row must give the same bytes: a screenshot taken before the image was fully
        # rasterised differs from the next one and is not used.
        $png = $null
        $previous = $null
        for ($round = 1; $round -le 4 -and $null -eq $png; $round++) {
            $current = Get-RenderedPng -Page $page -Size $size
            if ($null -ne $previous -and [System.Linq.Enumerable]::SequenceEqual([byte[]]$previous, [byte[]]$current)) {
                $png = $current
            }
            $previous = $current
        }
        if ($null -eq $png) { throw ('two renders of ' + $size + ' px never agreed in 4 rounds') }
        $target = Join-Path -Path $OutDir -ChildPath ('perfy-' + $size + '.png')
        [System.IO.File]::WriteAllBytes($target, $png)
        $hash = -join ($sha.ComputeHash($png) | ForEach-Object { $_.ToString('x2', [System.Globalization.CultureInfo]::InvariantCulture) })
        Write-Output ('perfy-' + $size + '.png ' + $png.Length + ' bytes sha256 ' + $hash)
    }
}
catch {
    Write-Output ('render-icon: ' + $_.Exception.Message)
    exit 1
}
exit 0
