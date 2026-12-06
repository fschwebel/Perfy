# Behaviour tests of the test seams of PerfyAdmin.psm1 in an elevated session (R6-F06, BC-171): every parameter
# that only the tests pass (a folder, a name, a product list, a process list, a read) is refused when the session
# is elevated, before anything is read, changed or ended, and the production calls are not refused. Run by
# `cargo xtask check` in Windows PowerShell 5.1 and PowerShell 7, non-elevated: for the checks below the module's
# own Test-PerfyElevated answers yes (restored afterwards). Every call names test-only paths and names, and every
# call that could change something runs with -WhatIf, so a missing refusal changes nothing either.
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
$refusal = 'for non-elevated tests only'
# The block is refused for the named seam (the refusal text names it).
function Assert-Refused([string]$Seam, [scriptblock]$Block) {
    $why = ''
    try { $null = & $Block } catch { $why = $_.Exception.Message }
    Assert-That ($why.Contains($refusal) -and $why.Contains($Seam)) ('-' + $Seam + ' is refused when elevated: ' + $(if ($why -eq '') { 'no error' } else { $why }))
}
# The block (a production call, no seam) is not refused; it may fail for another reason on this machine.
function Assert-NotRefused([string]$Name, [scriptblock]$Block) {
    $why = ''
    try { $null = & $Block } catch { $why = $_.Exception.Message }
    Assert-That (-not $why.Contains($refusal)) ($Name + ' without a seam is not refused: ' + $why)
}

if (Test-PerfyElevated) { Write-Output 'ElevatedSeams tests must run non-elevated'; exit 1 }
$id = [guid]::NewGuid().ToString('N')
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-test-seams-' + $id)
$null = New-Item -ItemType Directory -Path $work
$reader = 'S-1-5-21-1111111111-2222222222-3333333333-1001'
$absent = 'perfytest' + $id
$pipe = 'perfy-test-' + $id
$hkcu = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Registry64)
$mod = Get-Module PerfyAdmin
& $mod {
    $script:RealElevated = ${function:Test-PerfyElevated}
    Set-Item -LiteralPath 'function:script:Test-PerfyElevated' -Value { $true }
}
try {
    Assert-That ([bool](& $mod { Test-PerfyElevated })) 'the module sees an elevated session for these checks'
    $result = Initialize-PerfyResult -Name 'seams'
    $location = @([pscustomobject]@{ name = 'test'; root = $hkcu; path = ('Software\perfy-test-' + $id); needsHive = $false })
    $listing = [ordered]@{ path = (Join-Path $work 'absent.exe'); wrappers = @(); staged = @() }

    # --- staging and host checks --------------------------------------------------------------------------------
    Assert-Refused 'CommandLine' { Assert-PerfyHost -CommandLine @('pwsh.exe', '-NoProfile') }
    Assert-Refused 'Root' { Assert-PerfyStaging -Staging $work -ReaderSid $reader -Root $work }
    Assert-Refused 'PinnedSha256' { Assert-PerfyElevatedTestPayload -Payload $work -PinnedSha256 @('0' * 64) }
    Assert-Refused 'Root' { Remove-PerfyOldStaging -Root $work -WhatIf }
    Assert-Refused 'OwnerSid' { Remove-PerfyOldStaging -OwnerSid @($reader) -WhatIf }
    # R474-F2: the staging folders the uninstall judges, by the cleanup's rule.
    Assert-Refused 'Root' { Get-PerfyStagingFolderState -Root $work }
    Assert-Refused 'OwnerSid' { Get-PerfyStagingFolderState -OwnerSid @($reader) }
    # --- probe steps ----------------------------------------------------------------------------------------------
    Assert-Refused 'Root' { Initialize-PerfyProbeFolder -Root $work -WhatIf }
    Assert-Refused 'ServiceSid' { Initialize-PerfyProbeFolder -Root $work -ServiceSid 'S-1-5-80-1-2-3-4-5' -WhatIf }
    Assert-Refused 'InstalledService' { Initialize-PerfyProbeFolder -InstalledService 'PerfyTestAbsent' -WhatIf }
    Assert-Refused 'ProgramFiles' { Install-PerfyProbeImage -Source (Join-Path $work 'absent.exe') -ExpectedSha256 ('0' * 64) -ProgramFiles $work -WhatIf }
    Assert-Refused 'ServiceSid' { Install-PerfyProbeImage -Source (Join-Path $work 'absent.exe') -ExpectedSha256 ('0' * 64) -ProgramFiles $work -ServiceSid 'S-1-5-80-1-2-3-4-5' -WhatIf }
    Assert-Refused 'Name' { Get-PerfyServiceConfig -Name $absent }
    Assert-Refused 'Name' { Wait-PerfyServiceStopped -Name $absent -WhatIf }
    # --- MSI steps and their reads --------------------------------------------------------------------------------
    Assert-Refused 'Root' { Get-PerfyRelatedProduct -Root $hkcu }
    Assert-Refused 'Path' { Get-PerfyRelatedProduct -Path @('Software\perfy-test-' + $id) }
    Assert-Refused 'UpgradeCode' { Get-PerfyRelatedProduct -UpgradeCode '{11111111-2222-4333-8444-555555555555}' }
    Assert-Refused 'Root' { Get-PerfyDataTreeProblem -Root $work }
    Assert-Refused 'Owners' { Get-PerfyDataTreeProblem -Owners @('S-1-5-18') }
    Assert-Refused 'Admins' { Get-PerfyDataTreeProblem -Admins @('S-1-5-18') }
    Assert-Refused 'Service' { Get-PerfyDataTreeProblem -Service 'S-1-5-80-1-2-3-4-5' }
    Assert-Refused 'Ran' { Get-PerfyMsiLogProblem -Text '' -Ran @() }
    Assert-Refused 'NotRan' { Get-PerfyMsiLogProblem -Text '' -NotRan @() }
    Assert-Refused 'Location' { Assert-PerfyInstallerPolicyClear -Result $result -ReaderSid $reader -Location $location }
    foreach ($splat in @(@{ PolicyLocation = $location }, @{ Products = [string[]]@() }, @{ InstalledFeatures = [string[]]@('Core') })) {
        $name = @($splat.Keys)[0]
        Assert-Refused $name { Invoke-PerfyMsiInstallStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -WhatIf @splat }
        Assert-Refused $name { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -WhatIf @splat }
    }
    Assert-Refused 'HoldEvents' { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -HoldEvents @() -WhatIf }
    Assert-Refused 'PriorMarks' { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -PriorMarks ([ordered]@{}) -WhatIf }
    Assert-Refused 'BrokerPipe' { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -BrokerPipe $pipe -WhatIf }
    Assert-Refused 'BrokerService' { Invoke-PerfyMsiUpgradeStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -BrokerService $absent -WhatIf }
    Assert-Refused 'PolicyLocation' { Invoke-PerfyMsiUninstallStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -PolicyLocation $location -WhatIf }
    Assert-Refused 'Products' { Invoke-PerfyMsiUninstallStep -Result $result -Staging $work -ReaderSid $reader -ResultFolder $work -Products ([string[]]@()) -WhatIf }
    Assert-Refused 'Name' { Get-PerfyBrokerPipeProblem -Name $pipe }
    Assert-Refused 'BrokerService' { Get-PerfyBrokerPipeProblem -BrokerService $absent }
    Assert-Refused 'Name' { Wait-PerfyBrokerClient -Name $pipe -TimeoutSeconds 0 }
    Assert-Refused 'Read' { Wait-PerfyServiceStarted -Version '0.1.0' -Read { [ordered]@{ exists = $false } } }
    Assert-Refused 'StartOf' { Wait-PerfyServiceStarted -Version '0.1.0' -StartOf { param($Id) $null = $Id; '' } }
    Assert-Refused 'LogFolder' { Wait-PerfyServiceStarted -Version '0.1.0' -LogFolder $work }
    Assert-Refused 'PollMilliseconds' { Wait-PerfyServiceStarted -Version '0.1.0' -PollMilliseconds 10 }
    Assert-Refused 'Seconds' { Wait-PerfyServiceStarted -Version '0.1.0' -Seconds 0 }
    Assert-Refused 'Read' { Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -Read { @() } }
    Assert-Refused 'List' { Add-PerfyLateMarkedHelperProblem -Result ([ordered]@{ steps = (New-Object System.Collections.ArrayList) }) -BrokerId 0 -List { param($Id) $null = $Id; @() } }
    Assert-Refused 'ReadHold' { Invoke-PerfyPawnioReenableStep -Result ([ordered]@{ steps = @() }) -ReadHold { @() } -WhatIf }
    # R474-F1: the broker and helper reads of the re-enable steps.
    Assert-Refused 'ReadBroker' { Invoke-PerfyRmsdkReenableStep -Result ([ordered]@{ steps = @() }) -ReadBroker { [ordered]@{ exists = $false } } -WhatIf }
    Assert-Refused 'ListHelpers' { Invoke-PerfyRmsdkReenableStep -Result ([ordered]@{ steps = @() }) -ListHelpers { param($Id) $null = $Id; @() } -WhatIf }
    Assert-Refused 'ReadMitigation' { Invoke-PerfyPawnioReenableStep -Result ([ordered]@{ steps = @() }) -ReadMitigation { param($Id) $null = $Id; @{} } -WhatIf }
    Assert-Refused 'HelperSeconds' { Invoke-PerfyPawnioReenableStep -Result ([ordered]@{ steps = @() }) -HelperSeconds 0 -WhatIf }
    Assert-Refused 'PollMilliseconds' { Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -PollMilliseconds 10 }
    Assert-Refused 'ConfirmMilliseconds' { Wait-PerfyBrokerEvidence -Since ([DateTime]::Now) -TimeoutSeconds 0 -ConfirmMilliseconds 10 }
    Assert-Refused 'ConfirmMilliseconds' { Wait-PerfyHelperEvidence -Source rmsdk -Since ([DateTime]::Now) -TimeoutSeconds 0 -ConfirmMilliseconds 10 }
    Assert-Refused 'List' { Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 0 -List { param($Id) $null = $Id; @() } }
    Assert-Refused 'Mitigation' { Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 0 -Mitigation { param($Id) $null = $Id; @{} } }
    Assert-Refused 'PollMilliseconds' { Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 0 -PollMilliseconds 10 }
    Assert-Refused 'Seconds' { Invoke-PerfyHelperMitigationCheck -Result $result -BrokerId 0 -Seconds 0 }
    Assert-Refused 'Folder' { Test-PerfyRmsdkFolder -Folder $work }
    Assert-Refused 'Folder' { Test-PerfyPawnioFolder -Folder $work }
    Assert-Refused 'Identity' { Get-PerfyReaderSid -Identity ([System.Security.Principal.WindowsIdentity]::GetCurrent()) }
    # --- the SG4 C4 evidence ----------------------------------------------------------------------------------------
    Assert-Refused 'Name' { Get-PerfyPresentMonProcess -Name ('perfy-test-' + $id + '.exe') }
    Assert-Refused 'Folder' { Get-PerfyCollectorLogLine -Since ([DateTime]::UtcNow) -Text 'x' -Folder $work }
    Assert-Refused 'Read' { Invoke-PerfyServiceStopWindow -Evidence ([ordered]@{}) -Read { param($ev) $ev.read = $true } -WhatIf }
    Assert-Refused 'Name' { Invoke-PerfyServiceStopWindow -Evidence ([ordered]@{}) -Name $absent -WhatIf }
    Assert-Refused 'StopSeconds' { Invoke-PerfyServiceStopWindow -Evidence ([ordered]@{}) -StopSeconds 2 -WhatIf }
    # Item 361: the measurement of every PresentMon child and the wait for the frame-rate summary.
    $firstChild = [ordered]@{ id = 0; parentId = 0; commandLine = '' }
    Assert-Refused 'List' { Measure-PerfyPresentMonChild -CollectorId 0 -First $firstChild -Seconds 60 -List { @() } }
    Assert-Refused 'CpuTime' { Measure-PerfyPresentMonChild -CollectorId 0 -First $firstChild -Seconds 60 -CpuTime { param($Id) $null = $Id; [long]-1 } }
    Assert-Refused 'PollMilliseconds' { Measure-PerfyPresentMonChild -CollectorId 0 -First $firstChild -Seconds 60 -PollMilliseconds 10 }
    Assert-Refused 'Seconds' { Measure-PerfyPresentMonChild -CollectorId 0 -First $firstChild -Seconds 1 }
    Assert-Refused 'LogFolder' { Wait-PerfyFpsSummary -Since ([DateTime]::UtcNow) -Seconds 0 -LogFolder $work }
    Assert-Refused 'PollMilliseconds' { Wait-PerfyFpsSummary -Since ([DateTime]::UtcNow) -Seconds 0 -PollMilliseconds 10 }
    # --- the agent after an upgrade (BC-185) ---------------------------------------------------------------------------
    $since = [DateTime]::UtcNow
    Assert-Refused 'Name' { Get-PerfyAgentProcess -Name ($absent + '.exe') }
    Assert-Refused 'Read' { Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Read { @() } }
    Assert-Refused 'Readers' { Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid $reader -Readers @($reader) }
    Assert-Refused 'Read' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -Read { @() } }
    Assert-Refused 'LogFolder' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -LogFolder $work }
    Assert-Refused 'PollMilliseconds' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -PollMilliseconds 10 }
    Assert-Refused 'Readers' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -Readers @($reader) }
    Assert-Refused 'UserSeconds' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -UserSeconds 0 }
    Assert-Refused 'ConnectSeconds' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid $reader -Since $since -ConnectSeconds 0 }
    # --- the frame-timing step (DEC-121) -----------------------------------------------------------------------------
    Assert-Refused 'Products' { Invoke-PerfyFrameTimingStep -Result $result -ReaderSid $reader -Products ([string[]]@()) -WhatIf }
    Assert-Refused 'InstalledFeatures' { Invoke-PerfyFrameTimingStep -Result $result -ReaderSid $reader -InstalledFeatures ([string[]]@('Core')) -WhatIf }
    # --- staged tasks and the PawnIO batch --------------------------------------------------------------------------
    Assert-Refused 'List' { Stop-PerfyListedProcess -List $listing -WhatIf }
    Assert-Refused 'Expected' { Get-PerfyPawnioPayloadProblem -Payload $work -Expected @{} }
    Assert-Refused 'Expected' { Install-PerfyPawnioModuleFolder -Payload $work -Expected @{} -WhatIf }
    Assert-Refused 'SystemRoot' { Resolve-PerfyDriverImagePath -ImagePath 'System32\drivers\x.sys' -SystemRoot $work }
    Assert-Refused 'Folder' { Get-PerfyPawnioLibProblem -Folder $work }
    Assert-Refused 'Sha256' { Get-PerfyPawnioLibProblem -Sha256 ('0' * 64) }
    Assert-Refused 'MutexName' { Get-PerfyPawnioHelperObservation -Exe (Join-Path $work 'absent.exe') -MutexName @($pipe) }
    Assert-Refused 'Name' { Get-PerfyPawnioMutexProblem -Before @{} -During @{} -Name @($pipe) }
    Assert-Refused 'TestSeam' { Invoke-PerfyPawnioBatchStep -Result $result -Staging $work -ResultFolder $work -TestSeam @{} -WhatIf }
    # --- the DNS Client log steps (SG6D-F08) ---------------------------------------------------------------------------
    Assert-Refused 'Log' { Get-PerfyDnsLogEnabled -Log $pipe }
    Assert-Refused 'Log' { Get-PerfyDnsLogRecordCount -Log $pipe }
    Assert-Refused 'Root' { Get-PerfyAdminStateFolder -Root $work -Create -WhatIf }
    Assert-Refused 'Admin' { Get-PerfyAdminStateFolder -Admin $reader -Create -WhatIf }
    Assert-Refused 'Root' { Save-PerfyDnsLogState -EnabledBefore $false -Root $work -WhatIf }
    Assert-Refused 'Root' { Read-PerfyDnsLogState -Root $work }
    Assert-Refused 'Admin' { Remove-PerfyDnsLogState -Admin $reader -WhatIf }
    Assert-Refused 'Root' { Invoke-PerfyDnsLogStep -Result $result -Tmp $work -Root $work -WhatIf }
    Assert-Refused 'Admin' { Invoke-PerfyDnsLogStep -Result $result -Tmp $work -Enable -Admin $reader -WhatIf }
    # --- the shared state markers (N3-F07R-03) -------------------------------------------------------------------------
    Assert-Refused 'Root' { Save-PerfyAdminStateMarker -Name 'x.json' -State @{ kind = 'k'; version = 1 } -Label 'x' -Action 'x' -Root $work -WhatIf }
    Assert-Refused 'Admin' { Save-PerfyAdminStateMarker -Name 'x.json' -State @{ kind = 'k'; version = 1 } -Label 'x' -Action 'x' -Admin $reader -WhatIf }
    Assert-Refused 'Root' { Read-PerfyAdminStateMarker -Name 'x.json' -Kind 'k' -Label 'x' -Root $work }
    Assert-Refused 'Admin' { Read-PerfyAdminStateMarker -Name 'x.json' -Kind 'k' -Label 'x' -Admin $reader }
    # --- the DD2 membership record (BC-2620) ----------------------------------------------------------------------------
    Assert-Refused 'Root' { Save-PerfyLogUsersState -MemberSid $reader -ListedBefore $true -Root $work -WhatIf }
    Assert-Refused 'Admin' { Read-PerfyLogUsersState -MemberSid $reader -Admin $reader }
    Assert-Refused 'Root' { Remove-PerfyLogUsersState -MemberSid $reader -Root $work -WhatIf }
    Assert-Refused 'Root' { Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Root $work -WhatIf }
    Assert-Refused 'Admin' { Invoke-PerfyUserLogUsersStep -Result $result -ReaderSid $reader -Revert -Admin $reader -WhatIf }
    # --- the operating-system calls of the standard-account steps (N4-PS-03, N4-PS-04, BC-2622) -------------------------
    Assert-Refused 'TestSeam' { Remove-PerfyStandardTestAccount -Result $result -ResultFolder $work -TestSeam @{} -WhatIf }
    Assert-Refused 'TestSeam' { Stop-PerfyAccountProcess -Sid $reader -TestSeam @{} -WhatIf }
    Assert-Refused 'TestSeam' { New-PerfyStandardTestAccount -Result $result -Bundle $work -TestSeam @{} -WhatIf }
    # --- the standard-user cases and the Windows Sandbox feature (SG6D-F07; N4-PS-08) ------------------------------------
    foreach ($splat in @(@{ Root = $work }, @{ Stamp = '20261016T120000Z' }, @{ Hex = '0123abcd' }, @{ Products = [string[]]@() }, @{ Admin = $reader })) {
        $name = @($splat.Keys)[0]
        Assert-Refused $name { New-PerfyStandardTestAccount -Result $result -Bundle $work -WhatIf @splat }
    }
    Assert-Refused 'Accounts' { Get-PerfyStandardTestAccount -Accounts @() }
    Assert-Refused 'Admin' { Test-PerfyStandardFolder -Path $work -Admin $reader }
    Assert-Refused 'Processes' { Get-PerfyAccountProcess -Sid $reader -Processes @() }
    Assert-Refused 'Root' { Remove-PerfyStandardTestAccount -Result $result -ResultFolder $work -Root $work -WhatIf }
    Assert-Refused 'Admin' { Remove-PerfyStandardTestAccount -Result $result -ResultFolder $work -Admin $reader -WhatIf }
    Assert-Refused 'Feature' { Get-PerfySandboxFeatureState -Feature ('perfy-test-' + $id) }

    # --- the production calls, without a seam, are not refused -------------------------------------------------------
    Assert-NotRefused 'Assert-PerfyHost' { Assert-PerfyHost }
    Assert-NotRefused 'Stop-PerfyListedProcess -Path' { Stop-PerfyListedProcess -Path (Join-Path $work 'absent.exe') -WhatIf }
    Assert-NotRefused 'Stop-PerfyStagedProcess' { Stop-PerfyStagedProcess -Path (Join-Path $work 'absent.exe') -WhatIf }
    Assert-NotRefused 'Invoke-PerfyServiceStopWindow' { Invoke-PerfyServiceStopWindow -Evidence ([ordered]@{}) -EtwBefore @('A') -WhatIf }
    Assert-NotRefused 'Get-PerfyMsiLogProblem' { Get-PerfyMsiLogProblem -Text '' }
    Assert-NotRefused 'Get-PerfyPresentMonProcess' { Get-PerfyPresentMonProcess }
    Assert-NotRefused 'Wait-PerfyFpsSummary' { Wait-PerfyFpsSummary -Since ([DateTime]::UtcNow) -Targets @('1') -Seconds 0 }
    Assert-NotRefused 'Get-PerfyAgentProcess' { Get-PerfyAgentProcess }
    # The production limits named explicitly are not refused (the call then stops at the SID check, before any wait).
    Assert-NotRefused 'Invoke-PerfyAgentConnectedStep' { Invoke-PerfyAgentConnectedStep -Result $result -ReaderSid 'S-1-5-18' -Since ([DateTime]::UtcNow) -UserSeconds 300 -ConnectSeconds 60 }
    Assert-NotRefused 'Read-PerfyAgentAfterUpgrade' { Read-PerfyAgentAfterUpgrade -Result $result -ReaderSid 'S-1-5-18' }
    Assert-NotRefused 'Invoke-PerfyFrameTimingStep' { Invoke-PerfyFrameTimingStep -Result $result -ReaderSid 'S-1-5-18' -WhatIf }
    Assert-NotRefused 'Test-PerfyRmsdkFolder' { Test-PerfyRmsdkFolder }
    Assert-NotRefused 'Test-PerfyPawnioFolder' { Test-PerfyPawnioFolder }
    Assert-NotRefused 'Get-PerfyBrokerPipeProblem' { Get-PerfyBrokerPipeProblem }
    Assert-NotRefused 'Get-PerfyRelatedProduct' { Get-PerfyRelatedProduct }
    Assert-NotRefused 'Get-PerfyServiceConfig' { Get-PerfyServiceConfig }
    Assert-NotRefused 'Get-PerfyPawnioLibProblem' { Get-PerfyPawnioLibProblem }
    Assert-NotRefused 'Get-PerfyPawnioPayloadProblem' { Get-PerfyPawnioPayloadProblem -Payload $work }
    Assert-NotRefused 'Get-PerfyPawnioMutexProblem' { Get-PerfyPawnioMutexProblem -Before @{} -During @{} }
    Assert-NotRefused 'Resolve-PerfyDriverImagePath' { Resolve-PerfyDriverImagePath -ImagePath 'System32\drivers\x.sys' }
    Assert-NotRefused 'Assert-PerfyInstallerPolicyClear' { Assert-PerfyInstallerPolicyClear -Result (Initialize-PerfyResult -Name 'seams') -ReaderSid $reader }
    Assert-NotRefused 'Get-PerfyDnsLogEnabled' { Get-PerfyDnsLogEnabled }
    Assert-NotRefused 'Read-PerfyDnsLogState' { Read-PerfyDnsLogState }
    Assert-NotRefused 'Read-PerfyAdminStateMarker' { Read-PerfyAdminStateMarker -Name ('perfy-test-' + $id + '.json') -Kind 'k' -Label 'x' }
    Assert-NotRefused 'Read-PerfyLogUsersState' { Read-PerfyLogUsersState -MemberSid $reader }
    Assert-NotRefused 'Invoke-PerfyDnsLogStep' { Invoke-PerfyDnsLogStep -Result (Initialize-PerfyResult -Name 'seams') -Tmp $work -WhatIf }
    Assert-NotRefused 'Remove-PerfyStandardTestAccount' { Remove-PerfyStandardTestAccount -Result (Initialize-PerfyResult -Name 'seams') -ResultFolder $work -WhatIf }
    Assert-NotRefused 'Get-PerfyStandardTestAccount' { Get-PerfyStandardTestAccount }
    Assert-NotRefused 'Test-PerfyStandardFolder' { Test-PerfyStandardFolder -Path $work }
    Assert-NotRefused 'Get-PerfySandboxFeatureState' { Get-PerfySandboxFeatureState }
}
catch {
    $null = $failures.Add('exception: ' + $_.Exception.Message + ' at ' + $_.InvocationInfo.PositionMessage)
}
finally {
    & $mod { Set-Item -LiteralPath 'function:script:Test-PerfyElevated' -Value $script:RealElevated }
    $hkcu.Dispose()
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
Assert-That (-not (Test-PerfyElevated)) 'the real elevation check is back'
Assert-That (-not [bool](& $mod { Test-PerfyElevated })) 'the module sees the real session again'

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'ElevatedSeams tests passed'
exit 0
