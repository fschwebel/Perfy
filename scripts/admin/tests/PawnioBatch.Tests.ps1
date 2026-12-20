# Behaviour tests of the staged PawnIO batch (m9-pawnio-batch; M9.18, security-architecture.md 6.2, SG5). Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7, non-elevated. Nothing of PawnIO is loaded or
# opened and no production bus mutex is named: the whole step runs with -WhatIf and the -TestSeam (fake module
# files, a fake PawnIOLib.dll, Local\perfy-test-<uuid> mutexes, no driver check), so the result does not depend on
# whether PawnIO or Perfy is installed (BC-97). Valid on a machine where Perfy is installed and running.
$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Set-StrictMode -Version 3.0
Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'PerfyAdmin.psm1') -Force

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}
function Assert-Throw([scriptblock]$Block, [string]$Message) {
    $threw = $false
    try { $null = & $Block } catch { $threw = $true }
    Assert-That $threw $Message
}
function Get-ModuleValue([scriptblock]$Block) { return (& (Get-Module PerfyAdmin) $Block) }

if (Test-PerfyElevated) { Write-Output 'PawnioBatch tests must run non-elevated'; exit 1 }
$id = [guid]::NewGuid().ToString('N')
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-pawniobatch-' + $id)
$null = New-Item -ItemType Directory -Path $work
$repo = Join-Path $PSScriptRoot '..\..\..'
$held = New-Object System.Collections.ArrayList
try {
    # --- pins and design strings are the Rust ones (BC-72) --------------------------------------------------------
    $pins = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\pins.rs'))
    Assert-That ($pins.Contains('driver_sha256: sha256("' + (Get-ModuleValue { $script:PawnioDriverSha256 }) + '")')) 'the driver pin is pins.rs driver_sha256'
    Assert-That ($pins.Contains('lib_sha256: sha256("' + (Get-ModuleValue { $script:PawnioLibSha256 }) + '")')) 'the PawnIOLib.dll pin is pins.rs lib_sha256'
    Assert-That ($pins.Contains('driver_service: "' + (Get-ModuleValue { $script:PawnioDriverService }) + '"')) 'the driver service is pins.rs driver_service'
    $hostRs = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\broker\host.rs'))
    Assert-That ($hostRs.Contains('pub const BUS_MUTEX_SDDL: &str = "' + (Get-ModuleValue { $script:PawnioBusMutexDacl }) + '";')) 'the bus mutex descriptor is host.rs BUS_MUTEX_SDDL'
    $wire = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-wire\src\broker.rs'))
    foreach ($g in (Get-ModuleValue { $script:PawnioGroups })) { Assert-That ($wire.Contains('BoardGroup::' + $g + ',')) ('the group ' + $g + ' is a BoardGroup') }
    $board = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-model\src\board.rs'))
    $labels = Get-ModuleValue { $script:PawnioValueLabels }
    # BC-276: the labels are the names of the MSI profile's table in board.rs, input by input (an input without a
    # name, or a gap() the profile does not read, is temp<i>, vin<i> or fan<i>); the fan duties share the fan names.
    $msi = $board.Substring($board.IndexOf('pub const MSI: Profile'))
    $msi = $msi.Substring(0, $msi.IndexOf('};'))
    foreach ($kind in @(@('temperatures', 'SuperIoTemperature', 'temp'), @('voltages', 'SuperIoVoltage', 'vin'), @('fans', 'SuperIoFanSpeed', 'fan'), @('fans', 'SuperIoFanDuty', 'fan'))) {
        $list = $msi.Substring($msi.IndexOf($kind[0] + ': &['))
        $list = $list.Substring(0, $list.IndexOf('],'))
        $inputs = @([regex]::Matches($list, '\b(?:[tvf]_?\((0x[0-9A-F]+)(?:, (?:Some\(0x[0-9A-F]+\)|None|[0-9.]+))?(?:, "([^"]*)")?\)|gap\(\))') | ForEach-Object { $_ })
        $want = @(for ($i = 0; $i -lt $inputs.Count; $i++) { if ($inputs[$i].Groups[2].Success) { $inputs[$i].Groups[2].Value } else { $kind[2] + $i } })
        Assert-That (($inputs.Count -gt 0) -and ((@($labels[$kind[1]]) -join '|') -ceq ($want -join '|'))) ($kind[1] + ' labels are the board.rs names: ' + ($want -join ', '))
    }

    # --- console arguments -------------------------------------------------------------------------------------------
    $pipe = Get-PerfyDevPipeName
    Assert-That ($pipe -cmatch ('\Aperfy-dev-' + $PID + '-[0-9a-f]{16}\z')) ('a perfy-dev pipe name: ' + $pipe)
    $a = Get-PerfyPawnioBatchArgument -Pipe $pipe
    Assert-That (($a -join '|') -ceq ('--console|--pipe|' + $pipe + '|--pawnio-dir|C:\Program Files\PawnIO|--duration-s|120')) ('batch arguments: ' + ($a -join '|'))
    Assert-Throw { Get-PerfyPawnioBatchArgument -Pipe 'Perfy.Broker.v1' } 'the service pipe name is refused'
    Assert-Throw { Get-PerfyPawnioBatchArgument -Pipe 'perfy-dev-1-xyz' } 'a pipe name that is not perfy-dev-<pid>-<hex> is refused'

    # --- payload, module copies and the as-user stage command ---------------------------------------------------------
    $staging = Join-Path $work 'PerfyAdmin-20261005T120000Z-0123abcd'
    $payload = Join-Path $staging 'bundle\payload'
    $results = Join-Path $staging 'results'
    $null = New-Item -ItemType Directory -Path $payload
    $null = New-Item -ItemType Directory -Path $results
    [System.IO.File]::WriteAllText((Join-Path $payload 'perfy-broker.exe'), 'not a real executable')
    $fakeModules = [ordered]@{}
    foreach ($n in 'LpcIO.bin', 'AMDFamily17.bin', 'SmbusPIIX4.bin', 'COPYING') {
        [System.IO.File]::WriteAllText((Join-Path $payload $n), ('fake ' + $n))
        $fakeModules[$n] = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $payload $n)).Hash
    }
    Assert-That (@(Get-PerfyPawnioPayloadProblem -Payload $payload -Expected $fakeModules).Count -eq 0) 'the payload with its expected hashes passes'
    $p = (Get-PerfyPawnioPayloadProblem -Payload $payload) -join '; '
    Assert-That ($p.Contains('LpcIO.bin has SHA-256') -and $p.Contains('not the pin')) ('files that are not the pinned modules are refused: ' + $p)
    $bad = [ordered]@{}
    foreach ($k in $fakeModules.Keys) { $bad[$k] = $fakeModules[$k] }
    $bad['Extra.bin'] = ('0' * 64)
    Assert-That (((Get-PerfyPawnioPayloadProblem -Payload $payload -Expected $bad) -join ';').Contains('lacks Extra.bin')) 'a missing module file is reported'
    Assert-That (((Get-PerfyPawnioPayloadProblem -Payload $results -Expected $fakeModules) -join ';').Contains('lacks perfy-broker.exe')) 'a missing broker is reported'
    $folder = Install-PerfyPawnioModuleFolder -Payload $payload -Expected $fakeModules -WhatIf
    Assert-That (($folder -ceq (Join-Path $payload 'pawnio')) -and -not (Test-Path -LiteralPath $folder)) 'the module folder under -WhatIf is named and not created'
    $command = Get-PerfyPawnioStageCommand -Broker (Join-Path $payload 'perfy-broker.exe') -Modules $payload -Expected $fakeModules
    Assert-That ($command.StartsWith('cargo xtask stage m9-pawnio-batch --payload ') -and ([regex]::Matches($command, '--payload ').Count -eq 5) -and $command.Contains('LpcIO.bin=' + $fakeModules['LpcIO.bin'])) ('the stage command: ' + $command)
    Assert-Throw { Get-PerfyPawnioStageCommand -Broker (Join-Path $payload 'perfy-broker.exe') -Modules $payload } 'module files that are not the pins stop the precheck'

    # --- the PawnIO driver and PawnIOLib.dll -------------------------------------------------------------------------
    Assert-That ((Resolve-PerfyDriverImagePath -ImagePath '\SystemRoot\System32\DriverStore\FileRepository\pawnio.inf_amd64_0\PawnIO.sys' -SystemRoot 'C:\Windows') -ceq 'C:\Windows\System32\DriverStore\FileRepository\pawnio.inf_amd64_0\PawnIO.sys') 'a \SystemRoot image path'
    Assert-That ((Resolve-PerfyDriverImagePath -ImagePath 'System32\drivers\x.sys' -SystemRoot 'C:\Windows') -ceq 'C:\Windows\System32\drivers\x.sys') 'a System32 image path'
    Assert-That ((Resolve-PerfyDriverImagePath -ImagePath '\??\C:\Program Files\PawnIO\PawnIO.sys') -ceq 'C:\Program Files\PawnIO\PawnIO.sys') 'a \??\ image path'
    Assert-Throw { Resolve-PerfyDriverImagePath -ImagePath '\Device\HarddiskVolume3\x.sys' } 'a device path is refused'
    Assert-Throw { Resolve-PerfyDriverImagePath -ImagePath '\SystemRoot\..\x.sys' } 'a path with .. is refused'
    $pin = Get-ModuleValue { $script:PawnioDriverSha256 }
    $running = [ordered]@{ exists = $true; state = 'Running'; startMode = 'Auto' }
    Assert-That (@(Get-PerfyPawnioDriverProblem -Driver $running -ImageSha256 $pin).Count -eq 0) 'the running pinned driver passes'
    Assert-That (((Get-PerfyPawnioDriverProblem -Driver ([ordered]@{ exists = $true; state = 'Stopped'; startMode = 'Manual' }) -ImageSha256 $pin) -join ';').Contains('not Running')) 'a stopped driver is refused'
    Assert-That (((Get-PerfyPawnioDriverProblem -Driver $running -ImageSha256 ('A' * 64)) -join ';').Contains('not the pin')) 'another driver image is refused'
    Assert-That (((Get-PerfyPawnioDriverProblem -Driver ([ordered]@{ exists = $false }) -ImageSha256 '') -join ';').Contains('does not exist')) 'a missing driver is refused'
    $lib = Join-Path $work 'pawnio-folder'
    $null = New-Item -ItemType Directory -Path $lib
    Assert-That ((Get-PerfyPawnioLibProblem -Folder $lib).Contains('missing')) 'a folder without PawnIOLib.dll is refused'
    [System.IO.File]::WriteAllText((Join-Path $lib 'PawnIOLib.dll'), 'fake library')
    $libHash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $lib 'PawnIOLib.dll')).Hash
    Assert-That ((Get-PerfyPawnioLibProblem -Folder $lib).Contains('not the pinned build')) 'another PawnIOLib.dll is refused'
    Assert-That ((Get-PerfyPawnioLibProblem -Folder $lib -Sha256 $libHash) -eq '') 'the expected PawnIOLib.dll passes'

    # --- mutexes (Local\perfy-test names only) -----------------------------------------------------------------------
    $names = @(('Local\perfy-test-' + $id + '-a'), ('Local\perfy-test-' + $id + '-b'))
    $s = Get-PerfyMutexState -Name $names
    Assert-That ((-not $s[$names[0]].exists) -and (-not $s[$names[1]].exists)) 'absent mutexes are absent'
    $null = $held.Add((New-Object System.Threading.Mutex($false, $names[0])))
    $s = Get-PerfyMutexState -Name $names
    Assert-That ($s[$names[0]].exists -and ($s[$names[0]].dacl -cmatch '\AD:') -and -not $s[$names[1]].exists) ('an existing mutex and its DACL: ' + ($s | ConvertTo-Json -Compress))
    Assert-Throw { Get-PerfyMutexState -Name @('Global\a b') } 'a name with a space is refused'
    # BC-275: other monitoring tools create the bus mutexes with a NULL DACL, which reads back as an empty access
    # section ('' from GetSecurityDescriptorSddlForm). .NET cannot create a NULL-DACL mutex (MutexSecurity turns
    # D:NO_ACCESS_CONTROL into a default DACL), so the conversion and the judgement are tested directly.
    Assert-That ((ConvertTo-PerfyCanonicalDacl -Sddl '') -ceq 'D:NO_ACCESS_CONTROL') 'an empty access section is a NULL DACL'
    # R16-F02: the explicit SDDL forms of a NULL DACL (sc.exe sdshow, any SDDL source) keep their meaning; only P of
    # the control flags is kept, as for any DACL.
    foreach ($case in @(@('D:NO_ACCESS_CONTROL', 'D:NO_ACCESS_CONTROL'), @('D:PNO_ACCESS_CONTROL', 'D:PNO_ACCESS_CONTROL'), @('O:SYG:SYD:NO_ACCESS_CONTROL', 'D:NO_ACCESS_CONTROL'), @('D:AINO_ACCESS_CONTROL', 'D:NO_ACCESS_CONTROL'), @('D:PAINO_ACCESS_CONTROL', 'D:PNO_ACCESS_CONTROL'))) {
        $got = ConvertTo-PerfyCanonicalDacl -Sddl $case[0]
        Assert-That ($got -ceq $case[1]) ('NULL DACL ' + $case[0] + ' gives ' + $case[1] + ', got ' + $got)
    }
    Assert-That ((Get-PerfySddlDacl -Sddl 'O:SYG:SYD:NO_ACCESS_CONTROL') -ceq 'D:NO_ACCESS_CONTROL') 'a NULL DACL read from sdshow text'
    $preNull = [ordered]@{ ($names[0]) = [ordered]@{ exists = $true; dacl = 'D:NO_ACCESS_CONTROL' }; ($names[1]) = [ordered]@{ exists = $true; dacl = 'D:NO_ACCESS_CONTROL' } }
    Assert-That (@(Get-PerfyPawnioMutexProblem -Before $preNull -During $preNull -Name $names).Count -eq 0) 'mutexes another tool created with a NULL DACL before the batch pass'
    $want = ConvertTo-PerfyCanonicalDacl -Sddl (Get-ModuleValue { $script:PawnioBusMutexDacl })
    $before = [ordered]@{ ($names[0]) = [ordered]@{ exists = $true; dacl = 'D:(A;;0x1f0001;;;WD)' }; ($names[1]) = [ordered]@{ exists = $false; dacl = '' } }
    $during = [ordered]@{ ($names[0]) = [ordered]@{ exists = $true; dacl = 'D:(A;;0x1f0001;;;WD)' }; ($names[1]) = [ordered]@{ exists = $true; dacl = $want } }
    Assert-That (@(Get-PerfyPawnioMutexProblem -Before $before -During $during -Name $names).Count -eq 0) 'a mutex created by the broker with its descriptor, and one that existed before, pass'
    $during[$names[1]] = [ordered]@{ exists = $true; dacl = 'D:(A;;0x1f0001;;;WD)' }
    Assert-That (((Get-PerfyPawnioMutexProblem -Before $before -During $during -Name $names) -join ';').Contains('was created with')) 'a new mutex with another descriptor is reported'
    $during[$names[1]] = [ordered]@{ exists = $false; dacl = '' }
    Assert-That (((Get-PerfyPawnioMutexProblem -Before $before -During $during -Name $names) -join ';').Contains('did not exist')) 'a mutex missing during the run is reported'
    Assert-That (((Get-PerfyPawnioMutexProblem -Before $before -During $null -Name $names) -join ';').Contains('not read')) 'no observation is reported'

    # --- service and driver digests ---------------------------------------------------------------------------------
    $live = Get-PerfyServiceDigest
    Assert-That (($live.services.Count -gt 10) -and ($live.drivers.Count -gt 10)) 'the live digest lists services and drivers'
    $same = Compare-PerfyServiceDigest -Before $live -After $live
    Assert-That ((@($same.services).Count -eq 0) -and (@($same.drivers).Count -eq 0)) 'a digest equals itself'
    $a = [pscustomobject]@{ services = @{ 'Svc1' = 'Running|Auto'; 'Svc2' = 'Stopped|Manual' }; drivers = @{ 'Drv' = 'Running|System' } }
    $b = [pscustomobject]@{ services = @{ 'Svc1' = 'Stopped|Auto'; 'Svc3' = 'Running|Manual' }; drivers = @{ 'Drv' = 'Running|System' } }
    $d = Compare-PerfyServiceDigest -Before $a -After $b
    Assert-That ((@($d.services) -join '|') -ceq 'Svc1: Running|Auto -> Stopped|Auto|Svc2: removed|Svc3: added Running|Manual') ('service differences: ' + (@($d.services) -join '|'))
    Assert-That (@($d.drivers).Count -eq 0) 'unchanged drivers'

    # --- the console output, the value table and the plausibility ----------------------------------------------------
    $console = @(
        ('perfy-broker: serving \\.\pipe\' + $pipe),
        'pawnio: Starting starting the helper',
        'pawnio: Starting devices io=D592@0A20 ccd=2 dimm=51,53',
        'perfy-broker: pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege)',
        'pawnio: Running ',
        'pawnio: CpuTemperature: 0=48.5 1=44 2=45.25',
        'pawnio: SuperIoVoltage: 0=12.096 1=5.04 4=1.1 8=3.344',
        'pawnio: SuperIoFanSpeed: 0=812 1=2350',
        'pawnio: SuperIoFanDuty: 0=0.3019608',
        'pawnio: SuperIoTemperature: 0=41 1=33.5',
        'pawnio: DimmTemperature: 1=38.25 3=39',
        'pawnio: CpuTemperature: contended',
        'pawnio: CpuTemperature: 0=50 1=45 2=46',
        'something else'
    ) -join "`r`n"
    $summary = ConvertFrom-PerfyPawnioConsole -Text $console
    Assert-That ($summary.running -and ($summary.modules -eq 24) -and ($summary.privileges -ceq 'SeChangeNotifyPrivilege')) 'the verified start is read'
    Assert-That ($summary.devices -ceq 'devices io=D592@0A20 ccd=2 dimm=51,53') ('the devices line: ' + $summary.devices)
    Assert-That (($summary.lines['CpuTemperature'] -eq 3) -and ($summary.contended['CpuTemperature'] -eq 1)) 'board and contended lines are counted'
    # DEC-118: pawnio-devices passes on ccd=1..8 in the devices line, or on ccd=? (the PCI bus contended at the
    # helper's start) when the Running data holds a temperature of at least one CCD; the detail says which way.
    $check = Get-PerfyPawnioDeviceCheck -Summary $summary
    Assert-That ($check.ok -and ($check.detail -ceq 'devices io=D592@0A20 ccd=2 dimm=51,53; CCDs from the devices line')) ('ccd=2 passes on the devices line: ' + $check.detail)
    $late = ConvertFrom-PerfyPawnioConsole -Text ($console.Replace('ccd=2 dimm', 'ccd=? dimm'))
    $check = Get-PerfyPawnioDeviceCheck -Summary $late
    Assert-That ($check.ok -and ($check.detail -ceq 'devices io=D592@0A20 ccd=? dimm=51,53; ccd=? at start (bus contended), CCDs from the Running data: CCD0, CCD1')) ('ccd=? passes on the CCD temperatures of the Running data: ' + $check.detail)
    $tctlOnly = ConvertFrom-PerfyPawnioConsole -Text "pawnio: Starting devices io=D592@0A20 ccd=? dimm=51,53`r`npawnio: CpuTemperature: 0=48.5`r`npawnio: CpuTemperature: contended"
    $check = Get-PerfyPawnioDeviceCheck -Summary $tctlOnly
    Assert-That ((-not $check.ok) -and ($check.detail -ceq 'devices io=D592@0A20 ccd=? dimm=51,53; ccd=? at start and no CCD temperature in the Running data')) ('ccd=? with Tctl only fails: ' + $check.detail)
    # Item 342: a CPU whose CCD layout is not checked (ccd=unchecked) passes on its Tctl, and fails without it.
    $unchecked = ConvertFrom-PerfyPawnioConsole -Text "pawnio: Starting devices io=D592@0A20 ccd=unchecked dimm=51,53`r`npawnio: CpuTemperature: 0=48.5"
    $check = Get-PerfyPawnioDeviceCheck -Summary $unchecked
    Assert-That ($check.ok -and ($check.detail -ceq 'devices io=D592@0A20 ccd=unchecked dimm=51,53; CCD layout unchecked, Tctl only')) ('ccd=unchecked passes on Tctl: ' + $check.detail)
    $uncheckedNoTctl = ConvertFrom-PerfyPawnioConsole -Text "pawnio: Starting devices io=D592@0A20 ccd=unchecked dimm=51,53`r`npawnio: DimmTemperature: 1=38.25"
    $check = Get-PerfyPawnioDeviceCheck -Summary $uncheckedNoTctl
    Assert-That ((-not $check.ok) -and ($check.detail -ceq 'devices io=D592@0A20 ccd=unchecked dimm=51,53; CCD layout unchecked and no Tctl in the Running data')) ('ccd=unchecked without Tctl fails: ' + $check.detail)
    foreach ($line in 'devices io=? ccd=2 dimm=51,53', 'devices io=D592@0A20 ccd=0 dimm=51,53', 'devices io=? ccd=unchecked dimm=51,53', 'devices io=D592@0A20 ccd=2', 'devices io=? ccd=? dimm=51,53') {
        $s = ConvertFrom-PerfyPawnioConsole -Text ('pawnio: Starting ' + $line + "`r`npawnio: CpuTemperature: 0=48.5 1=44")
        $check = Get-PerfyPawnioDeviceCheck -Summary $s
        Assert-That ((-not $check.ok) -and ($check.detail -ceq $line)) ('the io= and dimm= requirements are unchanged: ' + $line + ' -> ' + $check.detail)
    }
    $check = Get-PerfyPawnioDeviceCheck -Summary (ConvertFrom-PerfyPawnioConsole -Text '')
    Assert-That ((-not $check.ok) -and ($check.detail -ceq 'no devices line')) ('no devices line fails: ' + $check.detail)
    # A contended line adds a hint without naming a holder (the mutexes are observed by name only); none, no hint.
    $hint = Get-PerfyPawnioContendedDetail -Contended 11 -Total 66
    Assert-That ($hint -ceq '11 of 66 board lines contended; another hardware monitoring tool may have held the same bus: close every other hardware monitoring tool, including board vendor utilities and their background services, then run the batch again') ('the contended detail: ' + $hint)
    Assert-That ((Get-PerfyPawnioContendedDetail -Contended 0 -Total 66) -ceq '0 of 66 board lines contended') 'no hint without a contended line'
    $tctlValues = @($summary.values['CpuTemperature'][0])
    Assert-That (($tctlValues.Count -eq 2) -and ($tctlValues[0] -eq 48.5) -and ($tctlValues[1] -eq 50)) 'values are kept in order'
    Assert-That (@($summary.states) -contains 'pawnio: Starting starting the helper') 'other states are listed'
    $empty = ConvertFrom-PerfyPawnioConsole -Text ''
    Assert-That ((-not $empty.running) -and ($empty.devices -eq '')) 'empty output shows nothing'
    # SG5-F10: the run passes only with a verified start, no Unavailable or Disabled state after it, and Running
    # as the last state; the verified-start line is matched whole.
    Assert-That (($summary.lastState -ceq 'Running') -and (@(Get-PerfyPawnioRunningProblem -Summary $summary).Count -eq 0)) ('a clean run passes: ' + ((Get-PerfyPawnioRunningProblem -Summary $summary) -join '; '))
    Assert-That (((Get-PerfyPawnioRunningProblem -Summary $empty) -join ';').Contains('no verified start')) 'no verified start fails'
    $later = @(
        $console,
        'perfy-broker: pawnio: Unavailable (Transient): LpcIO failed: HRESULT 0x8007001f',
        'pawnio: Unavailable (Transient) LpcIO failed: HRESULT 0x8007001f',
        'pawnio: Running '
    ) -join "`r`n"
    $recovered = ConvertFrom-PerfyPawnioConsole -Text $later
    $found = (Get-PerfyPawnioRunningProblem -Summary $recovered) -join '; '
    Assert-That (($recovered.lastState -ceq 'Running') -and $found.Contains('after the verified start: perfy-broker: pawnio: Unavailable (Transient)')) ('an Unavailable state after the start fails the run even when it recovered: ' + $found)
    $disabled = ConvertFrom-PerfyPawnioConsole -Text ($console + "`r`nperfy-broker: pawnio: Disabled (UnexpectedSideEffect): UnexpectedSideEffect: 1 side effect(s): service x")
    $found = (Get-PerfyPawnioRunningProblem -Summary $disabled) -join '; '
    Assert-That (($disabled.lastState -ceq 'Disabled') -and $found.Contains('after the verified start') -and $found.Contains('the last PawnIO state is Disabled')) ('a Disabled state after the start fails the run: ' + $found)
    $tail = ConvertFrom-PerfyPawnioConsole -Text 'perfy-broker: pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege) and more'
    Assert-That (-not $tail.running) 'a verified-start line with trailing text is not a verified start'
    $budgeted = ConvertFrom-PerfyPawnioConsole -Text "perfy-broker: pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege) (3 earlier state events left out)`r`npawnio: Running "
    Assert-That ($budgeted.running -and (@(Get-PerfyPawnioRunningProblem -Summary $budgeted).Count -eq 0)) 'the event budget note after a verified start is accepted'
    # BC-2512 (DEC-154): foreign changes named after a verified start are accepted.
    $foreign = ConvertFrom-PerfyPawnioConsole -Text "perfy-broker: pawnio: Running after a passed side-effect check (modules=24; privileges=SeChangeNotifyPrivilege); foreign changes ignored: service VendorFake disappeared`r`npawnio: Running "
    Assert-That ($foreign.running -and (@(Get-PerfyPawnioRunningProblem -Summary $foreign).Count -eq 0)) 'foreign changes after a verified start are accepted'
    $before = ConvertFrom-PerfyPawnioConsole -Text ("pawnio: Unavailable (DriverNotRunning) the driver service is not running`r`n" + $console)
    Assert-That (@(Get-PerfyPawnioRunningProblem -Summary $before).Count -eq 0) 'states before the verified start are not judged'
    $rows = @(Get-PerfyPawnioValueRow -Summary $summary)
    $tctl = @($rows | Where-Object { ($_.group -ceq 'CpuTemperature') -and ($_.index -eq 0) })[0]
    Assert-That (($tctl.label -ceq 'Tctl') -and ($tctl.last -eq 50) -and ($tctl.min -eq 48.5) -and ($tctl.samples -eq 2)) ('the Tctl row: ' + ($tctl | ConvertTo-Json -Compress))
    $dimm = @($rows | Where-Object { $_.group -ceq 'DimmTemperature' })
    Assert-That ((($dimm | ForEach-Object { $_.label }) -join ',') -ceq 'DIMM 0x51,DIMM 0x53') 'DIMM rows are named by SMBus address'
    $csv = ConvertTo-PerfyPawnioValueCsv -Row $rows
    Assert-That ($csv.StartsWith("group,index,label,unit,last,min,max,samples,hwinfo`r`n")) 'the CSV header'
    Assert-That ($csv.Contains('CpuTemperature,0,"Tctl",degC,50,48.5,50,2,') -and $csv.Contains('SuperIoVoltage,0,"+12 V",V,12.096,12.096,12.096,1,')) ('invariant numbers whatever the locale: ' + $csv)
    Assert-That (@(Get-PerfyPawnioPlausibilityProblem -Row $rows).Count -eq 0) ('plausible values pass: ' + ((Get-PerfyPawnioPlausibilityProblem -Row $rows) -join '; '))
    $odd = ConvertFrom-PerfyPawnioConsole -Text "pawnio: CpuTemperature: 0=12`r`npawnio: SuperIoVoltage: 0=9.5 4=1.1"
    $found = (Get-PerfyPawnioPlausibilityProblem -Row @(Get-PerfyPawnioValueRow -Summary $odd)) -join '; '
    Assert-That ($found.Contains('CpuTemperature Tctl is 12') -and $found.Contains('SuperIoVoltage +12 V is 9.5')) ('implausible values are reported: ' + $found)
    # SG5-F12: the rows the comparison needs must be there, and every value of the window is judged.
    Assert-That ($found.Contains('SuperIoVoltage +5 V (input 1) has no value') -and $found.Contains('SuperIoVoltage +3.3 V (input 8) has no value') -and $found.Contains('no DIMM temperature has a value') -and -not $found.Contains('Vcore')) ('missing rows are reported: ' + $found)
    $missing = (Get-PerfyPawnioPlausibilityProblem -Row @()) -join '; '
    foreach ($need in '+12 V', '+5 V', 'Vcore', '+3.3 V', 'Tctl', 'no DIMM') { Assert-That ($missing.Contains($need)) ('an empty run lacks ' + $need + ': ' + $missing) }
    $window = ConvertFrom-PerfyPawnioConsole -Text ($console + "`r`npawnio: SuperIoVoltage: 0=10.2 1=5.04 4=1.1 8=3.344`r`npawnio: SuperIoVoltage: 0=12.1 1=5.04 4=1.1 8=3.344`r`npawnio: DimmTemperature: 1=95 3=39`r`npawnio: DimmTemperature: 1=38 3=39")
    $found = (Get-PerfyPawnioPlausibilityProblem -Row @(Get-PerfyPawnioValueRow -Summary $window)) -join '; '
    Assert-That ($found.Contains('SuperIoVoltage +12 V is 10.2') -and $found.Contains('DimmTemperature DIMM 0x51 is 95')) ('a value out of range earlier in the window is reported although the last one is in range: ' + $found)

    # 335 (BC-276): the rows pawnio-plausible requires are those of the Super I/O layout the helper read, which its first
    # status names (item 309, ING-04): the 800-series rows only on an MSI 800-series board; the generic and common
    # layouts read +12 V and +5 V only. A run that states no layout keeps the strictest requirement.
    $statusMsi = 'pawnio: Starting detecting the devices; Super I/O layout MSI 800-series'
    $statusGeneric = 'pawnio: Starting detecting the devices; Super I/O layout generic'
    $statusCommon = 'pawnio: Starting detecting the devices; layout common; SMBIOS error 0x00000005'
    $statusCommonKnown = 'pawnio: Starting detecting the devices; Super I/O layout common'
    foreach ($case in @(@($statusMsi, 'MSI 800-series'), @($statusGeneric, 'generic'), @($statusCommon, 'common'), @($statusCommonKnown, 'common'), @('pawnio: Starting detecting the devices', ''), @('pawnio: Starting devices io=D592@0A20 ccd=2 dimm=51,53', ''), @('pawnio: Starting detecting the devices; Super I/O layout unheard-of', ''))) {
        $got = [string](ConvertFrom-PerfyPawnioConsole -Text $case[0]).layout
        Assert-That ($got -ceq $case[1]) ('the layout of "' + $case[0] + '" is "' + $case[1] + '", got "' + $got + '"')
    }
    $layoutRun = {
        param([string]$Status, [string]$Voltages, [string]$Cpu = '0=48.5 1=44', [string]$Dimm = '1=38.25 3=39')
        $lines = @($Status, ('pawnio: CpuTemperature: ' + $Cpu), ('pawnio: DimmTemperature: ' + $Dimm), 'pawnio: SuperIoFanSpeed: 0=812 1=2350')
        if ($Voltages -ne '') { $lines += ('pawnio: SuperIoVoltage: ' + $Voltages) }
        $s = ConvertFrom-PerfyPawnioConsole -Text ($lines -join "`r`n")
        return (@(Get-PerfyPawnioPlausibilityProblem -Row @(Get-PerfyPawnioValueRow -Summary $s) -Layout ([string]$s.layout)) -join '; ')
    }
    $msiVolts = '0=12.096 1=5.04 4=1.1 8=3.344'
    $sharedVolts = '0=12.096 1=5.04'
    foreach ($case in @(@('MSI 800-series rows pass', $statusMsi, $msiVolts), @('generic rows without +3.3 V and Vcore pass', $statusGeneric, $sharedVolts), @('common rows without +3.3 V and Vcore pass', $statusCommon, $sharedVolts), @('a generic board holding the shared rails only passes', $statusGeneric, '0=11.9 1=5.1'))) {
        $found = & $layoutRun $case[1] $case[2]
        Assert-That ($found -ceq '') ($case[0] + ': ' + $found)
    }
    $found = & $layoutRun $statusMsi $sharedVolts
    Assert-That ($found.Contains('SuperIoVoltage Vcore (input 4) has no value') -and $found.Contains('SuperIoVoltage +3.3 V (input 8) has no value')) ('the 800-series layout still requires Vcore and +3.3 V: ' + $found)
    foreach ($case in @(@($statusGeneric, 'generic'), @($statusCommon, 'common'))) {
        $found = & $layoutRun $case[0] '0=12.096'
        Assert-That ($found.Contains('SuperIoVoltage +5 V (input 1) has no value') -and -not $found.Contains('Vcore') -and -not $found.Contains('+3.3 V')) ('the ' + $case[1] + ' layout requires +5 V and no more: ' + $found)
        $found = & $layoutRun $case[0] ''
        Assert-That ($found.Contains('SuperIoVoltage +12 V (input 0) has no value') -and $found.Contains('SuperIoVoltage +5 V (input 1) has no value')) ('a run without Super I/O voltage fails on the ' + $case[1] + ' layout: ' + $found)
        $found = & $layoutRun $case[0] '0=9.5 1=5.04'
        Assert-That ($found.Contains('SuperIoVoltage +12 V is 9.5')) ('an implausible rail fails on the ' + $case[1] + ' layout: ' + $found)
        $found = & $layoutRun $case[0] $sharedVolts '0=12 1=44'
        Assert-That ($found.Contains('CpuTemperature Tctl is 12')) ('an implausible Tctl fails on the ' + $case[1] + ' layout: ' + $found)
        $found = & $layoutRun $case[0] $sharedVolts '0=48.5' '1=95 3=39'
        Assert-That ($found.Contains('DimmTemperature DIMM 0x51 is 95')) ('an implausible DIMM fails on the ' + $case[1] + ' layout: ' + $found)
        $found = & $layoutRun $case[0] $sharedVolts '0=48.5' ''
        Assert-That ($found.Contains('no DIMM temperature has a value')) ('a missing DIMM fails on the ' + $case[1] + ' layout: ' + $found)
        $found = & $layoutRun $case[0] $msiVolts
        Assert-That ($found.Contains('has a value but the ' + $case[1] + ' layout does not read it')) ('a row the layout does not read is a problem on the ' + $case[1] + ' layout: ' + $found)
    }
    $found = & $layoutRun $statusMsi '0=12.096 1=5.04 4=2.6 8=3.344'
    Assert-That ($found.Contains('SuperIoVoltage Vcore is 2.6')) ('an implausible Vcore fails on the 800-series layout: ' + $found)
    $found = & $layoutRun $statusMsi ''
    Assert-That ($found.Contains('SuperIoVoltage Vcore (input 4) has no value') -and $found.Contains('SuperIoVoltage +12 V (input 0) has no value')) ('a run without Super I/O voltage fails on the 800-series layout: ' + $found)
    # Without a stated layout (the status was not printed) the strictest requirement applies, so that a lost line
    # never turns a run without Vcore into a pass; an unknown layout name is a problem too.
    $noStatus = ConvertFrom-PerfyPawnioConsole -Text ("pawnio: SuperIoVoltage: " + $sharedVolts + "`r`npawnio: CpuTemperature: 0=48.5`r`npawnio: DimmTemperature: 1=38.25")
    $found = (Get-PerfyPawnioPlausibilityProblem -Row @(Get-PerfyPawnioValueRow -Summary $noStatus) -Layout ([string]$noStatus.layout)) -join '; '
    Assert-That ($found.Contains('Vcore (input 4) has no value') -and $found.Contains('+3.3 V (input 8) has no value')) ('no stated layout keeps the 800-series requirement: ' + $found)
    $found = (Get-PerfyPawnioPlausibilityProblem -Row @(Get-PerfyPawnioValueRow -Summary $noStatus) -Layout 'bogus') -join '; '
    Assert-That ($found.Contains('unknown Super I/O layout bogus')) ('an unknown layout name is reported: ' + $found)
    # BC-276: the module's layout table is the one of board.rs: each profile's name and the voltage inputs it reads
    # (a gap() is not read), under the labels of the MSI numbering; the judged rails are labels of that numbering.
    $layoutTable = Get-ModuleValue { $script:PawnioLayoutVoltages }
    $voltageLabels = @($labels['SuperIoVoltage'])
    $profileBlock = {
        param([string]$Name)
        $text = $board.Substring($board.IndexOf('pub const ' + $Name + ': Profile'))
        return $text.Substring(0, $text.IndexOf('};'))
    }
    foreach ($p in @(@('MSI', 'MSI 800-series'), @('GENERIC', 'generic'), @('COMMON', 'common'))) {
        $block = & $profileBlock $p[0]
        Assert-That ($block.Contains('layout: "' + $p[1] + '",')) ('board.rs ' + $p[0] + ' has the layout name ' + $p[1])
        if ($block.Contains('voltages: GENERIC.voltages,')) { $block = & $profileBlock 'GENERIC' }
        $list = $block.Substring($block.IndexOf('voltages: &['))
        $list = $list.Substring(0, $list.IndexOf('],'))
        $entries = @([regex]::Matches($list, '\b(?:[vf]_?\(0x[0-9A-F]+[^)]*\)|gap\(\))') | ForEach-Object { $_.Value })
        $read = New-Object System.Collections.ArrayList
        for ($i = 0; $i -lt $entries.Count; $i++) {
            if ($entries[$i].StartsWith('gap')) { continue }
            $null = $read.Add($voltageLabels[$i])
            if ($entries[$i] -cmatch '"([^"]*)"') { Assert-That ($Matches[1] -ceq $voltageLabels[$i]) ('board.rs ' + $p[0] + ' voltage ' + $i + ' is named ' + $Matches[1] + ', the module says ' + $voltageLabels[$i]) }
        }
        Assert-That (($entries.Count -gt 0) -and ($layoutTable.Contains($p[1])) -and ((@($layoutTable[$p[1]]) -join '|') -ceq ($read -join '|'))) ('the module reads the voltages of the ' + $p[1] + ' layout as board.rs ' + $p[0] + ' does: ' + ($read -join ', '))
    }
    Assert-That (@($layoutTable.Keys).Count -eq 3) 'the module knows the three board.rs layouts'
    foreach ($rail in (Get-ModuleValue { $script:PawnioJudgedVoltages })) { Assert-That ($voltageLabels -ccontains $rail) ('the judged rail ' + $rail + ' is a voltage label') }

    # --- the PawnIO helper's mitigations -------------------------------------------------------------------------------
    $all = [ordered]@{}
    foreach ($n in ((Get-ModuleValue { $script:HelperMitigationsOn }) + (Get-ModuleValue { $script:PawnioHelperMitigationsExtra }))) { $all[$n] = 'ON' }
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $all -Role PawnioHelper).Count -eq 0) 'the PawnIO helper set passes'
    $x = [ordered]@{}
    foreach ($k in $all.Keys) { $x[$k] = $all[$k] }
    $x['DynamicCode.BlockDynamicCode'] = 'OFF'
    Assert-That (((Get-PerfyMitigationProblem -Mitigation $x -Role PawnioHelper) -join ';').Contains('BlockDynamicCode is OFF')) 'dynamic code allowed is reported'
    $x['DynamicCode.BlockDynamicCode'] = 'ON'
    $x['CFG.StrictControlFlowGuard'] = 'ON'
    Assert-That (((Get-PerfyMitigationProblem -Mitigation $x -Role PawnioHelper) -join ';').Contains('StrictControlFlowGuard is ON')) 'strict CFG is reported'
    Assert-That (@(Get-PerfyMitigationProblem -Mitigation $all -Role Helper).Count -gt 0) 'the rmsdk helper role still refuses the Win32k disable'

    # --- the whole step with -WhatIf and the test seam: nothing runs, the command is recorded --------------------------
    $seam = @{ modules = $fakeModules; pawnioFolder = $lib; libSha256 = $libHash; mutexes = $names; skipDriverCheck = $true }
    $result = Initialize-PerfyResult -Name 'm9-pawnio-batch'
    Invoke-PerfyPawnioBatchStep -Result $result -Staging $staging -ResultFolder $results -TestSeam $seam -WhatIf
    $batch = @($result.steps | Where-Object { $_.name -ceq 'pawnio-batch' })
    Assert-That (($batch.Count -eq 1) -and $batch[0].detail.Contains('perfy-broker.exe --console --pipe perfy-dev-') -and $batch[0].detail.Contains('--pawnio-dir "C:\Program Files\PawnIO" --duration-s 120 (output: ' + $results + '\pawnio-console-')) ('-WhatIf records the command: ' + ($result.steps | ConvertTo-Json -Compress))
    Assert-That (@($result.steps | Where-Object { ($_.name -ceq 'pawnio-lib') -and $_.ok }).Count -eq 1) 'the PawnIOLib.dll check passes with the seam'
    Assert-That ((-not (Test-Path -LiteralPath (Join-Path $payload 'pawnio'))) -and (@(Get-ChildItem -LiteralPath $results).Count -eq 0)) '-WhatIf creates no module folder and no output'
    Assert-That (($result.task.state -ceq 'not run') -and ($null -eq $result.task.deleted)) 'no task is registered'
    $result = Initialize-PerfyResult -Name 'm9-pawnio-batch'
    Assert-Throw { Invoke-PerfyPawnioBatchStep -Result $result -Staging $staging -ResultFolder $results -TestSeam @{ modules = $bad; pawnioFolder = $lib; libSha256 = $libHash; mutexes = $names; skipDriverCheck = $true } -WhatIf } 'a payload that is not the pinned one stops the step'
    Assert-That ($result.Contains('stopBatch')) 'an exception stops the batch'
    $result = Initialize-PerfyResult -Name 'm9-pawnio-batch'
    Assert-Throw { Invoke-PerfyPawnioBatchStep -Result $result -Staging $staging -ResultFolder $results -TestSeam @{ modules = $fakeModules; pawnioFolder = $lib; mutexes = $names; skipDriverCheck = $true } -WhatIf } 'a PawnIOLib.dll that is not the pinned build stops the step'
    Assert-That (@($result.steps | Where-Object { ($_.name -ceq 'pawnio-lib') -and -not $_.ok }).Count -eq 1) 'the failed library check is recorded'
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    foreach ($h in $held) { $h.Dispose() }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'PawnioBatch tests passed'
exit 0
