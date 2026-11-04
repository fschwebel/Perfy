# Guides the user through one M10 acceptance scenario (S1-S7, docs/dev/testing.md section 12) at a time: it states
# the preconditions, stores a start mark and a stop mark around the workload (perfy mark, or perfy run for the
# build), keeps the time, exports the window as CSV (perfy export) and writes a result JSON that
# `cargo xtask calibrate` reads (run A calibrates the [P] thresholds, run B must match it within 10 points).
# Run it non-elevated, from the repository root, in a console window of the user's session:
#
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\scenarios.ps1 -List
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\scenarios.ps1 -Scenario S1 -Run A
#
# Workloads: the script itself starts only what the plan lets it start: S2 (cargo build --release -j32 --offline of
# this repository into a new target folder, after a confirmation) and S6 (a sequential write to -TargetDir, by
# default D:\perfy-scenario, up to the approved -CapGb, deleted afterwards). Every other workload (S3 benchmark,
# S4 LLM, S5 memory stress, S7 all-core stress) is started by the user; the script waits for Enter once it runs.
#
# No stress test writes to an SSD (DEC-108): S6 refuses a -TargetDir whose volume is not entirely on physical disks
# of media type HDD (ScenarioDisk.psm1: Get-Volume and Get-Partition give the disk numbers, Get-PhysicalDisk
# their media type; SSD, SCM and Unspecified are refused), and the S5 and S7 instructions name stress modes that keep their data in memory.
# S2, an ordinary build, keeps its normal build output.
#
# -WhatIf prints and records the plan (preconditions, label, commands) without a mark, a workload, a wait or an
# export. -Unattended skips the prompts, the S1 warm-up and the scenarios' own start delays (behaviour tests).
# -Seconds overrides the duration. -StartDelay (0 to 600 s) sets the time between Enter and the start mark of a
# workload that the user starts: S3a and S3b wait 45 s by default, so that the user presses Enter first, then
# switches to the full-screen benchmark, and the window starts after the scene in the usual case (M10A-F05: the S3a
# loading screen took 26 s once). Nothing checks that the scene runs when the window starts: a longer loading screen
# is still inside the window. The console beeps at the start and stop marks. The preconditions state the delay and
# the window length of the run.
# -AssumeMediaType replaces the S6 disk lookup with the given media types, comma-separated, one per disk (behaviour
# tests only; the result records it).
# Result: <OutDir>\<scenario>-<run>-<UTC>.json and .csv (OutDir: target\scenarios in the repository).
# Exit code: 0 done; 1 a step failed (mark, workload, export); 2 a precondition failed (elevated session, perfy.exe
# missing, S6 without -CapGb, an S6 target that is not on an HDD, an existing result file, -StartDelay above 0 for
# S1, S2 or S6, whose window the script starts itself).
[CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Run')]
param(
    [Parameter(ParameterSetName = 'Run', Mandatory)]
    [ValidateSet('S1', 'S2', 'S3a', 'S3b', 'S4', 'S4c', 'S5', 'S6', 'S7')][string]$Scenario,
    [Parameter(ParameterSetName = 'Run')][ValidateSet('A', 'B')][string]$Run = 'A',
    [Parameter(ParameterSetName = 'List', Mandatory)][switch]$List,
    [string]$Perfy = '',
    [string]$ExportPerfy = '',
    [string]$OutDir = '',
    [ValidateRange(0, 86400)][int]$Seconds = 0,
    [ValidateRange(0, 600)][int]$StartDelay = 0,
    [double]$CapGb = 0,
    [string]$TargetDir = 'D:\perfy-scenario',
    [ValidatePattern('^(HDD|SSD|SCM|Unspecified)(,(HDD|SSD|SCM|Unspecified))*$')][string]$AssumeMediaType = '',
    [switch]$Unattended,
    [switch]$Yes
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Import-Module (Join-Path $PSScriptRoot 'ScenarioDisk.psm1') -Force

# The scenarios: preconditions, workload, duration (0: the workload's own) and the expected labels, as
# docs/dev/testing.md section 12 states them. Shares marked provisional are not in the plan; calibrate reports them
# as such. `of`: all seconds of the window, or the active (not IDLE) seconds. In a precondition, {length} is the
# window length of the run, {away} that length and the S1 warm-up, and {start} the S3a and S3b start instruction
# for the start delay of the run (N4-TLS-10).
$scenarios = [ordered]@{
    S1  = [ordered]@{
        title    = 'Idle desktop for 10 min, user away'
        seconds  = 600
        startDelay = 0
        workload = 'none'
        pre      = @(
            'Close every application window (browser, launchers, chat, IDE); leave Perfy running.',
            'No download, update or scan running (pause Windows Update and cloud sync for the run).',
            'Screen and sleep timeouts above 15 min (Settings, System, Power), so the PC stays awake.',
            'After pressing Enter, leave the PC: no mouse or keyboard input for {away}.'
        )
        expected = @(
            [ordered]@{ kind = 'state'; labels = @('IDLE'); min = 0.90; of = 'all'; source = 'testing.md' }
        )
    }
    S2  = [ordered]@{
        title    = 'cargo build --release -j32 --offline of the Perfy workspace into a new target folder'
        seconds  = 0
        startDelay = 0
        workload = 'build'
        pre      = @(
            'Mains power; close other applications; start no other heavy work during the build.',
            'The build uses all 32 logical processors for a few minutes; the new target folder is deleted afterwards.'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('CPU_ALL'); min = 0.60; of = 'active'; source = 'testing.md' },
            [ordered]@{ kind = 'dominant'; labels = @('GPU', 'VRAM', 'NET', 'DISK'); max = 0.05; of = 'active'; source = 'testing.md' }
        )
    }
    S3a = [ordered]@{
        title    = 'GPU benchmark at 3840x2160, vsync, FRTC and Radeon Chill off'
        seconds  = 180
        startDelay = 45
        workload = 'user'
        pre      = @(
            'AMD Software (Adrenalin), Graphics: Radeon Chill off, Frame Rate Target Control off, Wait for Vertical Refresh: Always off.',
            'In the benchmark: 3840x2160 full screen, vsync off, no frame cap; a scene that loops for at least {length}.',
            'Perfy frame timing enabled (FrameTiming feature installed); close other applications.',
            '{start}'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('GPU'); min = 0.70; of = 'all'; source = 'testing.md' }
        )
    }
    S3b = [ordered]@{
        title    = 'The same GPU benchmark with vsync on'
        seconds  = 180
        startDelay = 45
        workload = 'user'
        pre      = @(
            'As S3a, but vsync on in the benchmark and Wait for Vertical Refresh: Off, unless application specifies (or Always on).',
            'Radeon Chill and FRTC stay off; same scene and resolution as S3a.',
            '{start}'
        )
        expected = @(
            [ordered]@{ kind = 'state'; labels = @('CAPPED'); min = 0.70; of = 'all'; source = 'testing.md' }
        )
    }
    S4  = [ordered]@{
        title    = 'LLM larger than VRAM (model plus context over 16 GB), full GPU offload'
        seconds  = 120
        startDelay = 0
        workload = 'user'
        pre      = @(
            'LM Studio or Ollama with a model whose weights plus context exceed 16 GB (for example a 27-32B model at Q4 with a 16k context).',
            'Full GPU offload: every layer on the GPU (LM Studio: GPU offload at the maximum; Ollama: num_gpu 999).',
            'Ask for a long answer (for example 2000 words), then press Enter here as soon as tokens stream (the window lasts {length}).'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('VRAM'); min = 0.50; of = 'all'; source = 'testing.md' }
        )
    }
    S4c = [ordered]@{
        title    = 'S4 control run: the same model with partial GPU offload'
        seconds  = 120
        startDelay = 0
        workload = 'user'
        pre      = @(
            'The S4 model with about half of its layers on the GPU (LM Studio: GPU offload slider at half; Ollama: num_gpu at half the layers).',
            'Ask for a long answer, then press Enter here as soon as tokens stream (the window lasts {length}).'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('CPU_ALL', 'MEM_BW'); min = 0.50; of = 'active'; source = 'provisional share; testing.md: CPU_ALL or MEM_BW' },
            [ordered]@{ kind = 'dominant'; labels = @('VRAM'); max = 0.0; of = 'all'; source = 'testing.md: never VRAM' }
        )
    }
    S5  = [ordered]@{
        title    = 'Memory stress keeping available memory below 5 % for 60 s'
        seconds  = 120
        startDelay = 0
        workload = 'user'
        pre      = @(
            'Save your work and close other applications: memory stays short for about 3 minutes.',
            'Use a stress mode that only allocates and touches memory and writes no file (no SSD writes, DEC-108), for example in WSL: stress-ng --vm 1 --vm-bytes <RAM minus 3 GB> --vm-keep --timeout 150s (anonymous memory; no --hdd, --io, --iomix or --sync-file stressor and no --log-file).',
            'Keep the size within physical memory: beyond it Windows writes to the page file, and WSL to its swap file, both disk writes. In WSL the VM memory limit (.wslconfig memory=) must be above the size.',
            'Press Enter here once available memory is below 5 % (the window lasts {length}; the line shows available memory).'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('MEM', 'COMMIT'); min = 0.50; of = 'active'; source = 'provisional share; testing.md: MEM, plus COMMIT if commit exceeds 90 %' }
        )
    }
    S6  = [ordered]@{
        title    = 'Sequential write to the SMR disk until the throughput halves or the approved cap'
        seconds  = 0
        startDelay = 0
        workload = 'write'
        pre      = @(
            'The approved write cap is given with -CapGb; the folder -TargetDir must be new and is deleted afterwards.',
            'The target must be on the hard disk (HDD): the script refuses a volume on an SSD, SCM or a disk of unknown media type.',
            'No other use of that disk during the run (no game or copy on it).'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('DISK'); min = 0.50; of = 'active'; source = 'provisional share; testing.md: DISK D: dominant, smr_cliff only if the cliff appears' }
        )
    }
    S7  = [ordered]@{
        title    = 'All-core AVX-512 stress for 120 s (power limit)'
        seconds  = 120
        startDelay = 0
        workload = 'user'
        pre      = @(
            'Mains power; the installed service with the Ryzen Master SDK (Perfy shows PPT and Tctl).',
            'Start an all-core AVX-512 stress on 32 threads in a mode that keeps its data in memory and writes no file during the run (no SSD writes, DEC-108): the y-cruncher stress test (not a computation in swap mode), or the Prime95 torture test with small FFTs and AVX-512 (not GIMPS work, which writes save files).',
            'Press Enter here once every core is loaded (the window lasts {length}); stop the stress right after.'
        )
        expected = @(
            [ordered]@{ kind = 'dominant'; labels = @('CPU_ALL'); min = 0.70; of = 'active'; source = 'provisional share; testing.md: CPU_ALL' },
            [ordered]@{ kind = 'tag'; labels = @('ppt_limit', 'probable_power_limit'); min = 0.50; of = 'active'; source = 'provisional share; testing.md: power-limit tag' }
        )
    }
}

if ($List) {
    foreach ($id in $scenarios.Keys) {
        $s = $scenarios[$id]
        $length = 'its own length'
        if ($s.seconds -gt 0) { $length = ($s.seconds.ToString($inv) + ' s') }
        $delay = ''
        if ($s.startDelay -gt 0) { $delay = ('; start delay ' + $s.startDelay.ToString($inv) + ' s') }
        Write-Output ('{0,-4} {1} ({2}; workload: {3}{4})' -f $id, $s.title, $length, $s.workload, $delay)
    }
    exit 0
}

$def = $scenarios[$Scenario]
$started = [DateTime]::UtcNow
$stamp = $started.ToString('yyyyMMddTHHmmssZ', $inv)
if ($OutDir -eq '') { $OutDir = Join-Path $repo 'target\scenarios' }
if ($Perfy -eq '') { $Perfy = Join-Path $env:ProgramFiles 'Perfy\perfy.exe' }
if ($ExportPerfy -eq '') {
    # The installed perfy.exe exports (since M10.2) and is the build the service admits: a perfy.exe built from this
    # repository is refused by the service when its build differs (ProtocolMismatch), so it is used only when no
    # perfy.exe is installed.
    $ExportPerfy = $Perfy
    if (-not (Test-Path -LiteralPath $Perfy -PathType Leaf)) {
        foreach ($candidate in @('target\x86_64-pc-windows-msvc\release\perfy.exe', 'target\x86_64-pc-windows-msvc\debug\perfy.exe')) {
            $p = Join-Path $repo $candidate
            if (Test-Path -LiteralPath $p -PathType Leaf) { $ExportPerfy = $p; break }
        }
    }
}
$base = Join-Path $OutDir ($Scenario + '-' + $Run + '-' + $stamp)
$resultPath = $base + '.json'
$csvPath = $base + '.csv'
# A mark label: ASCII letters, digits and spaces, at most 64 characters (perfy --help).
$label = 'M10 ' + $Scenario + ' ' + $Run + ' ' + $started.ToString('yyyyMMddTHHmmss', $inv)
# (PowerShell names are case-insensitive: the window length must not reuse the name of -Seconds.)
$windowSeconds = $def.seconds
if ($Seconds -gt 0) { $windowSeconds = $Seconds }
# Seconds between Enter and the start mark: -StartDelay when given, else the scenario's own delay, which
# -Unattended skips as it skips the S1 warm-up.
$delaySeconds = 0
if ($PSBoundParameters.ContainsKey('StartDelay')) {
    $delaySeconds = $StartDelay
} elseif (-not $Unattended) {
    $delaySeconds = $def.startDelay
}

# A span in the words of the preconditions: whole minutes, else seconds.
function Format-Span([int]$Total) {
    if ($Total -ge 60 -and $Total % 60 -eq 0) {
        $minutes = [int]($Total / 60)
        if ($minutes -eq 1) { return '1 minute' }
        return ($minutes.ToString($inv) + ' minutes')
    }
    return ($Total.ToString($inv) + ' s')
}

# The preconditions with the values of this run (N4-TLS-10): the start instruction follows the start delay, and the
# window length follows -Seconds.
$windowText = 'the length of the workload'
if ($windowSeconds -gt 0) { $windowText = Format-Span $windowSeconds }
$startText = 'Start the scene first, then press Enter here as soon as it runs: the window starts at Enter and lasts ' + $windowText + '.'
if ($delaySeconds -gt 0) {
    $startText = 'Press Enter here first, then switch to the benchmark and start the scene: the window starts ' + $delaySeconds.ToString($inv) + ' s after Enter (-StartDelay changes it) and lasts ' + $windowText + '.'
}
$away = Format-Span ($windowSeconds + 60)
$preconditions = @($def.pre | ForEach-Object { $_.Replace('{start}', $startText).Replace('{length}', $windowText).Replace('{away}', $away) })

$steps = New-Object System.Collections.ArrayList
$result = [ordered]@{
    schema      = 1
    script      = 'scenarios.ps1'
    gitRevision = $null
    scenario    = $Scenario
    run         = $Run
    title       = $def.title
    label       = $label
    whatIf      = [bool]$WhatIfPreference
    unattended  = [bool]$Unattended
    startUtc    = $null
    endUtc      = $null
    seconds     = $null
    startDelay  = $delaySeconds
    preconditions = $preconditions
    expected    = $def.expected
    workload    = [ordered]@{ kind = $def.workload; command = $null; exitCode = $null; detail = $null }
    targetMedia = $null
    perfy       = $Perfy
    exportPerfy = $ExportPerfy
    csv         = $null
    steps       = $steps
    exitCode    = 0
}

function Add-Step([string]$Name, [bool]$Ok, [string]$Detail) {
    $null = $steps.Add([ordered]@{ name = $Name; ok = $Ok; detail = $Detail })
    $mark = 'ok'
    if (-not $Ok) { $mark = 'FAILED' }
    Write-Output ('  [' + $mark + '] ' + $Name + ': ' + $Detail)
}

function Write-Result([int]$Code) {
    $result.exitCode = $Code
    if (-not (Test-Path -LiteralPath $OutDir)) { $null = New-Item -ItemType Directory -Path $OutDir -WhatIf:$false }
    $json = $result | ConvertTo-Json -Depth 8
    [System.IO.File]::WriteAllText($resultPath, $json, (New-Object System.Text.UTF8Encoding $false))
    Write-Output ('result: ' + $resultPath)
    exit $Code
}

# Progress lines from functions that return a value go straight to the console, not to the pipeline.
function Write-Line([string]$Text) {
    [Console]::Out.WriteLine($Text)
}

function Get-UtcText([DateTime]$Time) {
    return $Time.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
}

# Whole seconds: the window starts at the second of the start mark and ends after the second of the stop mark.
function Get-WindowEnd([DateTime]$Time) {
    return (Get-WindowStart $Time).AddSeconds(1)
}

function Get-WindowStart([DateTime]$Time) {
    return [DateTime]::new($Time.Ticks - ($Time.Ticks % [TimeSpan]::TicksPerSecond), [DateTimeKind]::Utc)
}

function Invoke-Perfy([string]$Exe, [string[]]$Arguments) {
    # Windows PowerShell 5.1 turns standard error lines of a native command into errors: they are text here.
    $ErrorActionPreference = 'Continue'
    $out = & $Exe @Arguments 2>&1
    return @{ code = $LASTEXITCODE; text = (($out | ForEach-Object { [string]$_ }) -join ' ') }
}

function Wait-Enter([string]$Prompt) {
    if ($Unattended) { return }
    $null = Read-Host -Prompt $Prompt
}

# Available physical memory, percent of the total (CIM, not localized).
function Get-AvailablePercent {
    try {
        $os = Get-CimInstance -ClassName Win32_OperatingSystem
        return [Math]::Round(100.0 * $os.FreePhysicalMemory / $os.TotalVisibleMemorySize, 1)
    } catch { return $null }
}

function Test-StopKey {
    try {
        while ([Console]::KeyAvailable) {
            $k = [Console]::ReadKey($true)
            if ($k.Key -eq [ConsoleKey]::Q) { return $true }
        }
    } catch { return $false }
    return $false
}

# Waits $Total seconds, printing the time every 10 s; q stops early. Returns the seconds waited.
function Wait-Window([int]$Total) {
    $begin = [DateTime]::UtcNow
    $next = 0
    while ($true) {
        $elapsed = ([DateTime]::UtcNow - $begin).TotalSeconds
        if ($elapsed -ge $Total) { break }
        if (Test-StopKey) { Write-Line '  stopped early (q)'; break }
        if ($elapsed -ge $next) {
            $line = ('  {0}: {1,4:0} s of {2} s' -f $Scenario, $elapsed, $Total)
            if ($Scenario -eq 'S5') { $line += ('  available memory {0} %' -f (Get-AvailablePercent)) }
            Write-Line $line
            $next += 10
        }
        Start-Sleep -Milliseconds 200
    }
    return [int][Math]::Round(([DateTime]::UtcNow - $begin).TotalSeconds)
}

# Waits $Total seconds between Enter and the start mark, printing the time left every 10 s, while the user switches
# to a full-screen workload.
function Wait-Delay([int]$Total) {
    $begin = [DateTime]::UtcNow
    $next = 0
    while ($true) {
        $elapsed = ([DateTime]::UtcNow - $begin).TotalSeconds
        if ($elapsed -ge $Total) { break }
        if ($elapsed -ge $next) {
            Write-Line ('  the window starts in ' + ($Total - $next).ToString($inv) + ' s')
            $next += 10
        }
        Start-Sleep -Milliseconds 200
    }
}

# One short beep at the start and at the stop mark of a workload that the user runs, whose window may hide the
# console. A process without a console cannot beep; that is not a failure.
function Invoke-Beep {
    if ($Unattended) { return }
    try {
        [Console]::Beep(880, 200)
    } catch {
        Write-Verbose ('no beep: ' + $_.Exception.Message)
    }
}

# S6: writes 64 MiB blocks (write-through) to a new file under $Dir until the cap, or until the throughput of the
# last 10 s falls below half of the first 30 s, or 30 min; then deletes the folder.
function Invoke-SequentialWrite([string]$Dir, [double]$Gb) {
    $block = 64MB
    $cap = [long]([Math]::Floor($Gb * 1GB / $block)) * $block
    $buffer = New-Object byte[] $block
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($buffer)
    $rng.Dispose()
    $null = New-Item -ItemType Directory -Path $Dir
    $file = Join-Path $Dir 'fill.bin'
    $written = [long]0
    $samples = New-Object System.Collections.ArrayList
    $begin = [DateTime]::UtcNow
    $reason = 'cap reached'
    $stream = New-Object System.IO.FileStream ($file, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None, 4096, [System.IO.FileOptions]::WriteThrough)
    try {
        $windowStart = $begin
        $windowBytes = [long]0
        while ($written -lt $cap) {
            $stream.Write($buffer, 0, $block)
            $written += $block
            $windowBytes += $block
            $now = [DateTime]::UtcNow
            $span = ($now - $windowStart).TotalSeconds
            if ($span -ge 5) {
                $rate = $windowBytes / $span
                $null = $samples.Add($rate)
                Write-Line ('  S6: {0:0.0} GB written, {1:0} MB/s' -f ($written / 1GB), ($rate / 1MB))
                $windowStart = $now
                $windowBytes = 0
                # First 30 s: six 5-s rates; then the last two against their median.
                if ($samples.Count -ge 8) {
                    $first = @($samples[0..5] | Sort-Object)
                    $baseline = ($first[2] + $first[3]) / 2
                    $recent = ($samples[$samples.Count - 1] + $samples[$samples.Count - 2]) / 2
                    if ($recent -lt 0.5 * $baseline) { $reason = 'throughput below half of the first 30 s'; break }
                }
                if (Test-StopKey) { $reason = 'stopped early (q)'; break }
            }
            if (($now - $begin).TotalMinutes -ge 30) { $reason = '30 min limit'; break }
        }
    } finally {
        $stream.Dispose()
    }
    $rates = @($samples | ForEach-Object { [Math]::Round($_ / 1MB, 1) })
    Remove-Item -LiteralPath $Dir -Recurse -Force
    return [ordered]@{ bytes = $written; reason = $reason; ratesMBps = $rates; deleted = (-not (Test-Path -LiteralPath $Dir)) }
}

try { $result.gitRevision = (& git -C $repo rev-parse HEAD 2>$null) } catch { $result.gitRevision = $null }

Write-Output ('Scenario ' + $Scenario + ', run ' + $Run + ': ' + $def.title)
Write-Output ('Label: ' + $label)
Write-Output 'Preconditions:'
foreach ($p in $preconditions) { Write-Output ('  - ' + $p) }
Write-Output 'Expected:'
foreach ($e in $def.expected) {
    $bound = ''
    if ($e.Contains('min')) { $bound = ('>= {0:0} %' -f (100 * $e.min)) } else { $bound = ('<= {0:0} %' -f (100 * $e.max)) }
    Write-Output ('  - {0} {1} {2} of {3} seconds ({4})' -f $e.kind, ($e.labels -join ' or '), $bound, $e.of, $e.source)
}

# Preconditions that the script checks.
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = (New-Object System.Security.Principal.WindowsPrincipal $identity).IsInRole([System.Security.Principal.SecurityIdentifier]'S-1-5-32-544')
if ($elevated) {
    Add-Step -Name 'non-elevated session' -Ok $false -Detail 'run the scenarios from the non-elevated session of the reader (marks carry its SID)'
    Write-Result 2
}
if (Test-Path -LiteralPath $resultPath) {
    Add-Step -Name 'result file' -Ok $false -Detail ('exists already: ' + $resultPath)
    Write-Result 2
}
if (-not $WhatIfPreference -and -not (Test-Path -LiteralPath $Perfy -PathType Leaf)) {
    Add-Step -Name 'perfy.exe' -Ok $false -Detail ('not found: ' + $Perfy)
    Write-Result 2
}
# A start delay is for a workload that the user starts after Enter: S1 has its warm-up, S2 and S6 start their own.
if ($StartDelay -gt 0 -and $def.workload -ne 'user') {
    $userScenarios = @($scenarios.Keys | Where-Object { $scenarios[$_].workload -eq 'user' }) -join ', '
    Add-Step -Name 'start delay' -Ok $false -Detail ('-StartDelay applies to the workloads that the user starts (' + $userScenarios + '); ' + $Scenario + ' starts its window itself')
    Write-Result 2
}
$buildDir = $null
if ($def.workload -eq 'build') {
    $buildDir = Join-Path $OutDir ('S2-build-' + $Run + '-' + $stamp)
    $result.workload.command = ('cargo build --release -j32 --offline --locked --target-dir "' + $buildDir + '"')
}
if ($def.workload -eq 'write') {
    if ($CapGb -le 0) {
        Add-Step -Name 'write cap' -Ok $false -Detail 'S6 needs the approved write cap: -CapGb <GB>'
        Write-Result 2
    }
    if (Test-Path -LiteralPath $TargetDir) {
        Add-Step -Name 'target folder' -Ok $false -Detail ('exists already (it is deleted after the run, so it must be new): ' + $TargetDir)
        Write-Result 2
    }
    # S6 writes only to a hard disk (DEC-108): every physical disk behind the target volume must be an HDD.
    if ($AssumeMediaType -ne '') {
        $assumed = $AssumeMediaType.Split(',')
        $disks = @(for ($i = 0; $i -lt $assumed.Count; $i++) { [pscustomobject]@{ Disk = $i; MediaType = $assumed[$i] } })
        $result.targetMedia = [ordered]@{ lookup = 'assumed (-AssumeMediaType, behaviour tests)'; disks = $disks }
    } else {
        try {
            $disks = @(Get-TargetDisk -Path $TargetDir)
        } catch {
            Add-Step -Name 'target disk' -Ok $false -Detail ('the media type of the target volume cannot be read: ' + $_.Exception.Message)
            Write-Result 2
        }
        $result.targetMedia = [ordered]@{ lookup = 'Get-Volume, Get-Partition, Get-PhysicalDisk'; disks = $disks }
    }
    $verdict = Test-HddTarget -Disk $disks
    Add-Step -Name 'target disk' -Ok $verdict.Ok -Detail $verdict.Detail
    if (-not $verdict.Ok) { Write-Result 2 }
    $result.workload.command = ('write 64 MiB blocks (write-through) to ' + (Join-Path $TargetDir 'fill.bin') + ' up to ' + $CapGb.ToString($inv) + ' GB, then delete the folder')
}

if (-not $PSCmdlet.ShouldProcess($label, 'store marks around the scenario workload and export its window')) {
    $length = 'the length of the workload'
    if ($windowSeconds -gt 0) { $length = $windowSeconds.ToString($inv) + ' s' }
    if ($delaySeconds -gt 0) { $length += (' after a ' + $delaySeconds.ToString($inv) + ' s start delay') }
    Add-Step -Name 'plan' -Ok $true -Detail ('what if: no mark, no workload, no wait, no export; window: ' + $length)
    Write-Result 0
}
# perfy export writes into an existing folder only.
if (-not (Test-Path -LiteralPath $OutDir)) { $null = New-Item -ItemType Directory -Path $OutDir }

if ($def.workload -eq 'build' -and -not $Yes -and -not $Unattended) {
    $answer = Read-Host -Prompt ('Start ' + $result.workload.command + ' now? Type yes')
    if ($answer -ne 'yes') {
        Add-Step -Name 'confirmation' -Ok $false -Detail 'the build was not confirmed'
        Write-Result 2
    }
}
if ($def.workload -eq 'write' -and -not $Yes -and -not $Unattended) {
    $answer = Read-Host -Prompt ('Write up to ' + $CapGb.ToString($inv) + ' GB to ' + $TargetDir + ' now? Type yes')
    if ($answer -ne 'yes') {
        Add-Step -Name 'confirmation' -Ok $false -Detail 'the write was not confirmed'
        Write-Result 2
    }
}
if ($Scenario -eq 'S1' -and -not $Unattended) {
    Wait-Enter 'Press Enter, then leave the PC (the window starts after a 60 s warm-up)'
    Write-Output '  warm-up: 60 s'
    $null = Wait-Window 60
} elseif ($def.workload -eq 'user' -and $delaySeconds -gt 0) {
    Wait-Enter ('Press Enter, then switch to the workload: the window starts ' + $delaySeconds.ToString($inv) + ' s later')
    Wait-Delay $delaySeconds
} elseif ($def.workload -eq 'user') {
    Wait-Enter 'Press Enter as soon as the workload runs'
}

$failed = $false
if ($def.workload -eq 'build') {
    # perfy run stores both marks with the label, the wall time, the exit code and the CPU time of the tree.
    $start = [DateTime]::UtcNow
    $result.startUtc = Get-UtcText (Get-WindowStart $start)
    $runArgs = @('run', '--label', $label, '--', 'cargo', 'build', '--release', '-j32', '--offline', '--locked', '--target-dir', $buildDir)
    Push-Location -LiteralPath $repo
    try {
        & $Perfy @runArgs
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    $end = [DateTime]::UtcNow
    $result.workload.exitCode = $code
    Add-Step -Name 'perfy run' -Ok ($code -eq 0) -Detail ('exit code ' + $code + ' after ' + [int]($end - $start).TotalSeconds + ' s')
    if ($code -ne 0) { $failed = $true }
    if (Test-Path -LiteralPath $buildDir) { Remove-Item -LiteralPath $buildDir -Recurse -Force }
    Add-Step -Name 'delete the build folder' -Ok (-not (Test-Path -LiteralPath $buildDir)) -Detail $buildDir
} else {
    $m = Invoke-Perfy $Perfy @('mark', 'start', $label)
    $start = [DateTime]::UtcNow
    $result.startUtc = Get-UtcText (Get-WindowStart $start)
    Add-Step -Name 'mark start' -Ok ($m.code -eq 0) -Detail $m.text
    if ($m.code -ne 0) { Write-Result 1 }
    if ($def.workload -eq 'user') { Invoke-Beep }
    if ($def.workload -eq 'write') {
        try {
            $w = Invoke-SequentialWrite $TargetDir $CapGb
            $result.workload.exitCode = 0
            $result.workload.detail = $w
            Add-Step -Name 'sequential write' -Ok $w.deleted -Detail ($w.reason + '; ' + $w.bytes.ToString($inv) + ' bytes; folder deleted: ' + $w.deleted)
            if (-not $w.deleted) { $failed = $true }
        } catch {
            $result.workload.exitCode = 1
            Add-Step -Name 'sequential write' -Ok $false -Detail $_.Exception.Message
            $failed = $true
            if (Test-Path -LiteralPath $TargetDir) { Remove-Item -LiteralPath $TargetDir -Recurse -Force }
        }
    } else {
        $waited = Wait-Window $windowSeconds
        Add-Step -Name 'window' -Ok $true -Detail ($waited.ToString($inv) + ' s')
    }
    $m = Invoke-Perfy $Perfy @('mark', 'stop', $label)
    $end = [DateTime]::UtcNow
    Add-Step -Name 'mark stop' -Ok ($m.code -eq 0) -Detail $m.text
    if ($m.code -ne 0) { $failed = $true }
    if ($def.workload -eq 'user') {
        Invoke-Beep
        Write-Output '  Stop the workload now.'
    }
}
$windowEnd = Get-WindowEnd $end
$result.endUtc = Get-UtcText $windowEnd
$result.seconds = [int]($windowEnd - (Get-WindowStart $start)).TotalSeconds

# The window as CSV (every series; perfy export keeps raw data for 30 days, so this can be repeated later).
$e = Invoke-Perfy $ExportPerfy @('export', '--from', $result.startUtc, '--to', $result.endUtc, '--out', $csvPath)
if ($e.code -eq 0) {
    $result.csv = $csvPath
    Add-Step -Name 'export' -Ok $true -Detail $e.text
} else {
    Add-Step -Name 'export' -Ok $false -Detail ($e.text + ' (repeat later: <perfy.exe with export> export --from ' + $result.startUtc + ' --to ' + $result.endUtc + ' --out ' + $csvPath + ')')
    $failed = $true
}
Write-Output ('Result: {0} run {1}, {2} to {3} ({4} s), {5}' -f $Scenario, $Run, $result.startUtc, $result.endUtc, $result.seconds, $(if ($failed) { 'a step failed' } else { 'recorded' }))
if ($failed) { Write-Result 1 }
Write-Result 0
