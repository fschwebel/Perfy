# Runs ON THE RENTED INSTANCE ONLY (Windows Server 2025, g4dn.xlarge, Tesla T4), never on the development PC
# (runbook docs\dev\runs\nvidia-t4.md). Started by the user from the copied bundle folder in an elevated
# PowerShell, as the instance's Administrator:
#   -Phase Driver   checks the bundle against MANIFEST.txt, downloads the NVIDIA driver from AWS's bucket (the
#                   instance role reads it), installs it silently; then the user restarts the instance
#   -Phase Test     records nvidia-smi, installs the package (Core only: no broker, no PawnIO on a VM), runs the
#                   read-only NVML probe, opens the window, waits -Minutes while the service records, writes the
#                   hardware report, the report and a CSV export of the GPU series, and zips everything to the
#                   desktop for the user to copy back
# -DriverKind Gaming is the fallback when the GRID driver does not install on Windows Server 2025.
# Both test modes also save a hardware profile (results\profile, identifiers removed) for hardware support work.
# -ProbeOnly (with -Phase Test) installs nothing: it records nvidia-smi, extracts the package (msiexec /a, which has
# no launch condition, so any Windows version) and runs the read-only NVML probe from it; for a tester's PC or a
# rented desktop whose Windows build is below 22000 or where a service install is not wanted.
# Results go to a new folder under %LOCALAPPDATA%\PerfyNvidiaSession (a local long path: Perfy refuses to write
# where the file's final path differs from the one asked, such as a virtual or substituted drive), then to a zip
# on the desktop.
# This file is ASCII only and runs on Windows PowerShell 5.1 and PowerShell 7.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Driver', 'Test')][string]$Phase,
    [ValidateSet('Grid', 'Gaming')][string]$DriverKind = 'Grid',
    [ValidateRange(1, 60)][int]$Minutes = 10,
    [switch]$ProbeOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
Import-Module (Join-Path $PSScriptRoot 'NvidiaSession.psm1') -Force

$inv = [System.Globalization.CultureInfo]::InvariantCulture
$results = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) ('PerfyNvidiaSession\results-' + [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss', $inv))
$results = (New-Item -ItemType Directory -Path $results -Force).FullName
$enc = New-Object System.Text.UTF8Encoding($false)
function Write-Step([string]$Text) {
    $line = [DateTime]::UtcNow.ToString('HH:mm:ss', $inv) + ' ' + $Text
    Write-Output $line
    [System.IO.File]::AppendAllText((Join-Path $results 'session.log'), $line + "`r`n", $enc)
}

$principal = New-Object System.Security.Principal.WindowsPrincipal([System.Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $ProbeOnly -and -not $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'run this script in an elevated PowerShell on the instance'
}
$build = [Environment]::OSVersion.Version.Build
if ($build -lt 22000 -and -not $ProbeOnly) {
    throw ('Windows build ' + $build + ': the package needs build 22000 or later; run -Phase Test -ProbeOnly instead')
}

$manifest = Join-Path $PSScriptRoot 'MANIFEST.txt'
$hashes = @{}
foreach ($f in Get-ChildItem -LiteralPath $PSScriptRoot -File) {
    $hashes[$f.Name] = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
}
$problems = @(Test-NvBundle -ManifestLines ([System.IO.File]::ReadAllLines($manifest)) -ActualHashes $hashes)
if ($problems.Count -gt 0) { $problems | ForEach-Object { Write-Step ('bundle: ' + $_) }; throw 'the bundle does not match its manifest' }
$msi = @(Get-ChildItem -LiteralPath $PSScriptRoot -Filter 'perfy-*-x64.msi')
if ($msi.Count -ne 1) { throw 'expected exactly one perfy-*-x64.msi in the bundle' }

if ($Phase -eq 'Driver') {
    Write-Step ('driver phase, kind ' + $DriverKind)
    Import-Module AWSPowerShell
    $bucket = 'ec2-windows-nvidia-drivers'; $prefix = 'latest'
    if ($DriverKind -eq 'Gaming') { $bucket = 'nvidia-gaming'; $prefix = 'windows/latest' }
    $keys = @(Get-S3Object -BucketName $bucket -KeyPrefix $prefix -Region us-east-1 | ForEach-Object { [string]$_.Key })
    [System.IO.File]::WriteAllLines((Join-Path $results 'driver-keys.txt'), [string[]]$keys, $enc)
    $choice = Get-NvDriverChoice -Keys $keys
    if ($null -eq $choice -and $DriverKind -eq 'Gaming') {
        $exe = @($keys | Where-Object { $_ -match '\.exe$' })
        if ($exe.Count -gt 0) { $choice = @{ Key = $exe[-1]; Note = 'gaming driver: the newest installer listed' } }
    }
    if ($null -eq $choice) { throw ('no driver installer found in ' + $bucket + '/' + $prefix + ': see results\driver-keys.txt') }
    if ($choice.Note -ne '') { Write-Step $choice.Note }
    $local = Join-Path $env:TEMP (($choice.Key -split '/')[-1])
    Write-Step ('downloading ' + $choice.Key)
    Copy-S3Object -BucketName $bucket -Key $choice.Key -LocalFile $local -Region us-east-1 | Out-Null
    # R474-F9: the installer runs elevated, so its signature is checked first (Valid, signed by NVIDIA Corporation).
    $signature = Get-AuthenticodeSignature -FilePath $local
    $signer = if ($null -ne $signature.SignerCertificate) { [string]$signature.SignerCertificate.Subject } else { '' }
    $signatureProblem = Get-NvInstallerSignatureProblem -Status ([string]$signature.Status) -Subject $signer
    if ($signatureProblem -ne '') { throw ('the driver installer was not run: ' + $signatureProblem) }
    Write-Step ('installer signed by ' + $signer)
    Write-Step 'installing silently (several minutes)'
    $p = Start-Process -FilePath $local -ArgumentList @('-s', '-noreboot') -Wait -PassThru
    Write-Step ('installer exit code ' + $p.ExitCode)
    if ($DriverKind -eq 'Gaming') {
        $reg = 'HKLM:\SYSTEM\CurrentControlSet\Services\nvlddmkm\Global'
        if (-not (Test-Path -LiteralPath $reg)) { $null = New-Item -Path $reg -Force }
        $null = New-ItemProperty -Path $reg -Name 'vGamingMarketplace' -PropertyType DWord -Value 2 -Force
        Invoke-WebRequest -Uri 'https://nvidia-gaming.s3.amazonaws.com/GridSwCert-Archive/GridSwCert_2026_03_02.cert' `
            -OutFile (Join-Path $env:PUBLIC 'Documents\GridSwCert.txt') -UseBasicParsing
        Write-Step 'gaming driver registered'
    }
    Write-Step 'NEXT: restart the instance (Start, Power, Restart), reconnect, then run this script with -Phase Test'
    exit 0
}

function Save-Diagnostic {
    # Read-only evidence for a failed install (BC-2911-like rollbacks delete Perfy's own logs): the Service Control
    # Manager's and Windows Installer's events of the last 3 hours that name Perfy, Perfy's own events with their raw
    # text (readable even after the rollback removed the event source), and the descriptors of the folders Perfy's
    # admin-only rule checks. Each part runs on its own; a failure is written instead of stopping the script.
    $since = (Get-Date).AddHours(-3)
    $lines = New-Object System.Collections.ArrayList
    try {
        foreach ($e in @(Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Service Control Manager'; StartTime = $since } -ErrorAction Stop | Where-Object { $_.Message -match 'Perfy' } | Select-Object -First 30)) {
            $null = $lines.Add(('system ' + $e.TimeCreated.ToUniversalTime().ToString('o', $inv) + ' ' + $e.Id + ' ' + ($e.Message -replace '\s+', ' ')))
        }
    } catch { $null = $lines.Add('system events: ' + $_.Exception.Message) }
    try {
        foreach ($e in @(Get-WinEvent -LogName 'Application' -MaxEvents 5000 -ErrorAction Stop | Where-Object { $_.TimeCreated -ge $since -and ($_.ProviderName -eq 'Perfy' -or $_.ProviderName -eq 'MsiInstaller') } | Select-Object -First 40)) {
            $text = @($e.Properties | ForEach-Object { [string]$_.Value }) -join ' | '
            $null = $lines.Add(('application ' + $e.ProviderName + ' ' + $e.TimeCreated.ToUniversalTime().ToString('o', $inv) + ' ' + $e.Id + ' ' + ($text -replace '\s+', ' ')))
        }
    } catch { $null = $lines.Add('application events: ' + $_.Exception.Message) }
    foreach ($folder in @(($env:SystemDrive + '\'), $env:ProgramFiles, $env:ProgramData, [Environment]::SystemDirectory)) {
        try { $null = $lines.Add(('sddl ' + $folder + ' ' + (Get-Acl -LiteralPath $folder -ErrorAction Stop).Sddl)) }
        catch { $null = $lines.Add(('sddl ' + $folder + ': ' + $_.Exception.Message)) }
    }
    [System.IO.File]::WriteAllLines((Join-Path $results 'diagnostics.txt'), [string[]]@($lines), $enc)
    Write-Step ('diagnostics: ' + $lines.Count + ' lines in diagnostics.txt')
}

function Write-ProbeHint {
    $f = Join-Path $results 'probe-nvml.json'
    $json = ''
    if (Test-Path -LiteralPath $f) { $json = [System.IO.File]::ReadAllText($f) }
    $hint = Get-NvProbeHint -ProbeJson $json
    if ($hint -ne '') { Write-Step ('probe: ' + $hint) }
}

function Expand-PerfyPackage {
    # Extracts the package without installing it (administrative install, no launch condition) into a new temporary
    # folder and returns that folder.
    $x = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-extract-' + [guid]::NewGuid().ToString('N'))
    $p = Start-Process -FilePath (Join-Path ([Environment]::SystemDirectory) 'msiexec.exe') -Wait -PassThru -ArgumentList @(
        '/a', ('"' + $msi[0].FullName + '"'), '/qn', ('TARGETDIR="' + $x + '"'))
    # To the console only: a function's output is its return value (BC-2920).
    Write-Step ('extraction exit code ' + $p.ExitCode) | Out-Host
    return $x
}

function Invoke-Preflight([string]$Extracted) {
    # The package's read-only preflight (perfy-agent --preflight, item 166): Perfy's own verdicts on the folders its
    # checks walk, the token and the vendor libraries, before anything is installed. Packages before it answer with a
    # usage error (exit 2), which is said so.
    $agent = @(Get-ChildItem -LiteralPath $Extracted -Recurse -Filter 'perfy-agent.exe')
    if ($agent.Count -lt 1) { Write-Step 'preflight: perfy-agent.exe not found in the extracted package'; return }
    $out = Join-Path $results 'preflight.json'
    $p = Start-Process -FilePath $agent[0].FullName -ArgumentList @('--preflight', ('"' + $out + '"')) -Wait -PassThru -NoNewWindow `
        -RedirectStandardError (Join-Path $results 'preflight.stderr.txt')
    if ($p.ExitCode -eq 2) { Write-Step 'preflight: this package has no --preflight (older than item 166)'; return }
    Write-Step ('preflight exit code ' + $p.ExitCode)
    if (Test-Path -LiteralPath $out) {
        $hint = Get-NvPreflightHint -PreflightJson ([System.IO.File]::ReadAllText($out))
        if ($hint -ne '') { Write-Step ('preflight: ' + $hint) }
    }
}

function Save-HardwareProfile {
    # For hardware support work (2026-11-09): what this machine has, as Windows and the NVIDIA tools see it,
    # so that a part Perfy does not support fully here can be added later. Written to results\profile: system.txt
    # (CPU family, model and stepping, system, firmware and Windows versions), devices.csv (the devices of the classes
    # that matter for sensors, with their first hardware id and driver), thermal.txt (ACPI thermal zones) and, with
    # an NVIDIA driver, gpu-fields.txt (each nvidia-smi field, so "[Not Supported]" shows what the board does not
    # report) and nvidia-smi-q.txt. Every text goes through Get-NvRedactedText (no serial number, UUID or MAC
    # address); device instance paths are not recorded. Each part runs on its own; a failure is written instead.
    $dir = (New-Item -ItemType Directory -Path (Join-Path $results 'profile') -Force).FullName
    $save = { param([string]$Name, $Lines) [System.IO.File]::WriteAllLines((Join-Path $dir $Name), [string[]]@($Lines | ForEach-Object { Get-NvRedactedText -Text ([string]$_) }), $enc) }
    $sys = New-Object System.Collections.ArrayList
    try {
        foreach ($c in @(Get-CimInstance -ClassName Win32_Processor -ErrorAction Stop)) {
            $null = $sys.Add(('cpu ' + $c.Name + ' | ' + $c.Manufacturer + ' | ' + $c.Caption + ' | cores ' + $c.NumberOfCores + ' | threads ' + $c.NumberOfLogicalProcessors + ' | L2 ' + $c.L2CacheSize + ' KB | L3 ' + $c.L3CacheSize + ' KB | max ' + $c.MaxClockSpeed + ' MHz'))
        }
        $cs = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
        $null = $sys.Add(('system ' + $cs.Manufacturer + ' | ' + $cs.Model + ' | hypervisor ' + $cs.HypervisorPresent + ' | memory ' + ([double]$cs.TotalPhysicalMemory / 1GB).ToString('0.0', $inv) + ' GiB'))
        $b = Get-CimInstance -ClassName Win32_BIOS -ErrorAction Stop
        $null = $sys.Add(('firmware ' + $b.Manufacturer + ' | ' + $b.SMBIOSBIOSVersion + ' | SMBIOS ' + $b.SMBIOSMajorVersion + '.' + $b.SMBIOSMinorVersion))
        $os = Get-CimInstance -ClassName Win32_OperatingSystem -ErrorAction Stop
        $null = $sys.Add(('windows ' + $os.Caption + ' | ' + $os.Version))
    } catch { $null = $sys.Add('system: ' + $_.Exception.Message) }
    & $save 'system.txt' $sys
    $classes = @('Display', 'Processor', 'DiskDrive', 'SCSIAdapter', 'HDC', 'Net', 'System', 'Monitor', 'USB', 'Sensor', 'Battery', 'Firmware', 'HIDClass')
    try {
        $drivers = @{}
        foreach ($d in @(Get-CimInstance -ClassName Win32_PnPSignedDriver -ErrorAction Stop)) {
            if ($null -ne $d.DeviceID -and -not $drivers.ContainsKey([string]$d.DeviceID)) { $drivers[[string]$d.DeviceID] = ([string]$d.DriverProviderName + ' ' + [string]$d.DriverVersion) }
        }
        $rows = @(Get-CimInstance -ClassName Win32_PnPEntity -ErrorAction Stop | Where-Object { $classes -contains [string]$_.PNPClass } | Sort-Object PNPClass, Name | ForEach-Object {
            $id = ''
            if ($null -ne $_.HardwareID -and @($_.HardwareID).Count -gt 0) { $id = [string]@($_.HardwareID)[0] }
            $drv = ''
            if ($null -ne $_.DeviceID -and $drivers.ContainsKey([string]$_.DeviceID)) { $drv = $drivers[[string]$_.DeviceID] }
            [pscustomobject]@{ class = [string]$_.PNPClass; name = [string]$_.Name; status = [string]$_.Status; hardware_id = $id; driver = $drv }
        })
        & $save 'devices.csv' @($rows | ConvertTo-Csv -NoTypeInformation)
        Write-Step ('profile: ' + $rows.Count + ' devices') | Out-Host
    } catch { & $save 'devices.csv' @('devices: ' + $_.Exception.Message) }
    $thermal = New-Object System.Collections.ArrayList
    try {
        foreach ($z in @(Get-CimInstance -Namespace 'root/wmi' -ClassName MSAcpi_ThermalZoneTemperature -ErrorAction Stop)) {
            $null = $thermal.Add(('acpi ' + $z.InstanceName + ': ' + ([double]$z.CurrentTemperature / 10 - 273.15).ToString('0.0', $inv) + ' C'))
        }
    } catch { $null = $thermal.Add('acpi thermal zones: ' + $_.Exception.Message) }
    if ($thermal.Count -eq 0) { $null = $thermal.Add('acpi thermal zones: none') }
    & $save 'thermal.txt' $thermal
    if (Test-Path -LiteralPath $smi) {
        $fields = @('name', 'pci.device_id', 'pci.sub_device_id', 'driver_version', 'vbios_version', 'driver_model.current', 'pstate',
            'temperature.gpu', 'temperature.memory', 'power.draw', 'power.limit', 'enforced.power.limit', 'power.max_limit',
            'clocks.gr', 'clocks.sm', 'clocks.mem', 'clocks.video', 'clocks.max.gr', 'clocks.max.mem', 'fan.speed',
            'utilization.gpu', 'utilization.memory', 'utilization.encoder', 'utilization.decoder', 'memory.total', 'memory.used',
            'memory.reserved', 'ecc.mode.current', 'clocks_throttle_reasons.active', 'pcie.link.gen.current', 'pcie.link.gen.max',
            'pcie.link.width.current', 'encoder.stats.sessionCount', 'compute_mode', 'display_mode', 'persistence_mode')
        $values = New-Object System.Collections.ArrayList
        foreach ($f in $fields) {
            try { $v = @(& $smi ('--query-gpu=' + $f) '--format=csv,noheader' 2>&1 | ForEach-Object { [string]$_ }) -join ' / ' }
            catch { $v = 'error: ' + $_.Exception.Message }
            $null = $values.Add(($f + ': ' + $v))
        }
        & $save 'gpu-fields.txt' $values
        try { & $save 'nvidia-smi-q.txt' @(& $smi '-q' 2>&1 | ForEach-Object { [string]$_ }) }
        catch { & $save 'nvidia-smi-q.txt' @('nvidia-smi -q: ' + $_.Exception.Message) }
    }
    Write-Step 'profile: written to results\profile' | Out-Host
}

function Invoke-ProbeAlone {
    # Extracts the package without installing it, runs the preflight and the probe from the extracted perfy-agent.exe
    # and zips the results.
    $x = Expand-PerfyPackage
    Invoke-Preflight -Extracted $x
    $agent = @(Get-ChildItem -LiteralPath $x -Recurse -Filter 'perfy-agent.exe')
    if ($agent.Count -ge 1) {
        $p = Start-Process -FilePath $agent[0].FullName -ArgumentList @('--probe-nvml', ('"' + (Join-Path $results 'probe-nvml.json') + '"')) -Wait -PassThru -NoNewWindow `
            -RedirectStandardError (Join-Path $results 'probe-nvml.stderr.txt')
        Write-Step ('NVML probe exit code ' + $p.ExitCode)
        Write-ProbeHint
    } else {
        Write-Step 'perfy-agent.exe not found in the extracted package'
    }
    Remove-Item -LiteralPath $x -Recurse -Force -ErrorAction SilentlyContinue
    Save-HardwareProfile
    $zip = Join-Path ([Environment]::GetFolderPath('Desktop')) 'perfy-nvidia-results.zip'
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    Compress-Archive -Path (Join-Path $results '*') -DestinationPath $zip
    Write-Step ('NEXT: copy ' + $zip + ' to your PC (on the rented AWS instance: then press "Stop Perfy NVIDIA session")')
}

Write-Step 'test phase'
$smi = Join-Path ([Environment]::SystemDirectory) 'nvidia-smi.exe'
if (Test-Path -LiteralPath $smi) {
    $q = & $smi '--query-gpu=name,driver_version,driver_model.current,temperature.gpu,power.draw,utilization.gpu,memory.used,memory.total' '--format=csv'
    [System.IO.File]::WriteAllLines((Join-Path $results 'nvidia-smi.csv'), [string[]]@($q), $enc)
    Write-Step ('nvidia-smi: ' + (@($q) -join ' | '))
} elseif ($ProbeOnly) {
    Write-Step 'nvidia-smi.exe is missing: no NVIDIA driver here; the probe runs anyway'
} else {
    throw 'nvidia-smi.exe is missing: the driver is not installed (run -Phase Driver, or -DriverKind Gaming)'
}

if ($ProbeOnly) {
    Write-Step 'probe-only mode: nothing is installed'
    Invoke-ProbeAlone
    exit 0
}

# Packages up to 0.1.900 need the VC runtime (a launch condition); since DEC-186 they carry it. The package's own
# LaunchCondition table decides (read-only, through Windows Installer's COM object).
$conditions = @()
try {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($msi[0].FullName, 0))
    $view = $db.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $db, @('SELECT `Condition` FROM `LaunchCondition`'))
    $null = $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null)
    while ($true) {
        $rec = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
        if ($null -eq $rec) { break }
        $conditions += [string]$rec.GetType().InvokeMember('StringData', 'GetProperty', $null, $rec, @(1))
    }
} catch { Write-Step ('the launch conditions could not be read (' + $_.Exception.Message + '); the runtime is checked') ; $conditions = @('PERFY_VCRUNTIME140') }
$vcrt = Join-Path ([Environment]::SystemDirectory) 'vcruntime140.dll'
$vcVersion = ''
if (Test-Path -LiteralPath $vcrt) { $vcVersion = [string](Get-Item -LiteralPath $vcrt).VersionInfo.FileVersionRaw }
Write-Step ('System32 vcruntime140.dll: ' + $(if ($vcVersion -eq '') { 'missing' } else { $vcVersion }))
if ((Test-NvRuntimeCondition -Conditions $conditions) -and -not (Test-NvVcRuntime -FileVersion $vcVersion)) {
    Write-Step 'the package needs the Microsoft Visual C++ v14 runtime (x64) 14.51.36247.0 or newer: install vc_redist.x64.exe from https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist then run this script again; probing alone meanwhile'
    Invoke-ProbeAlone
    exit 1
}

# The preflight first: a folder Perfy's checks refuse makes the service refuse to start and the install roll back.
$x = Expand-PerfyPackage
Invoke-Preflight -Extracted $x
Remove-Item -LiteralPath $x -Recurse -Force -ErrorAction SilentlyContinue

$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$log = Join-Path $results 'msi-install.log'
Write-Step ('installing ' + $msi[0].Name + ' (Core)')
$p = Start-Process -FilePath (Join-Path ([Environment]::SystemDirectory) 'msiexec.exe') -Wait -PassThru -ArgumentList @(
    '/i', ('"' + $msi[0].FullName + '"'), '/qn', '/norestart', '/l*vx', ('"' + $log + '"'), ('READER_SID=' + $sid), 'ADDLOCAL=Core')
Write-Step ('msiexec exit code ' + $p.ExitCode)
if (@(0, 3010) -notcontains $p.ExitCode) {
    Write-Step 'the package did not install (msi-install.log); collecting the events, then extracting it to run the probe alone'
    Save-Diagnostic
    Invoke-ProbeAlone
    exit 1
}

$perfyDir = Join-Path $env:ProgramFiles 'Perfy'
$probe = Join-Path $results 'probe-nvml.json'
$p = Start-Process -FilePath (Join-Path $perfyDir 'perfy-agent.exe') -ArgumentList @('--probe-nvml', ('"' + $probe + '"')) -Wait -PassThru -NoNewWindow `
    -RedirectStandardError (Join-Path $results 'probe-nvml.stderr.txt')
Write-Step ('NVML probe exit code ' + $p.ExitCode)
Write-ProbeHint

$start = [DateTime]::UtcNow
Start-Process -FilePath (Join-Path $perfyDir 'perfy.exe')
Write-Step ('window opened; recording for ' + $Minutes + ' min (look at Now and Sensors meanwhile; screenshots welcome)')
for ($m = 1; $m -le $Minutes; $m++) {
    Start-Sleep -Seconds 60
    $t = & $smi '--query-gpu=temperature.gpu,power.draw,utilization.gpu' '--format=csv,noheader'
    Write-Step ('minute ' + $m + ': ' + (@($t) -join ' '))
}
$end = [DateTime]::UtcNow
$perfy = Join-Path $perfyDir 'perfy.exe'
& $perfy report --hardware --out (Join-Path $results 'hardware.md') | Out-Null
Write-Step ('hardware report exit code ' + $LASTEXITCODE)
& $perfy report --out (Join-Path $results 'report.md') | Out-Null
Write-Step ('report exit code ' + $LASTEXITCODE)
& $perfy export --from $start.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) --to $end.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv) `
    --metric 'gpu.*' --out (Join-Path $results 'gpu.csv') | Out-Null
Write-Step ('export exit code ' + $LASTEXITCODE)
Save-HardwareProfile

$zip = Join-Path ([Environment]::GetFolderPath('Desktop')) 'perfy-nvidia-results.zip'
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
Compress-Archive -Path (Join-Path $results '*') -DestinationPath $zip
Write-Step ('NEXT: copy ' + $zip + ' to your PC; on a machine you keep, uninstall Perfy from Settings, Apps; on the rented AWS instance, press "Stop Perfy NVIDIA session" on your PC')
