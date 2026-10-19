# As-user precheck of the staged PawnIO batch (M9.18; security-architecture.md 6.2 step 1). Run non-elevated, by
# the user, before the batch is staged. Read only: nothing of PawnIO is loaded or opened.
# Checks: the PawnIO driver RUNNING with the pinned image, PawnIOLib.dll with the pinned SHA-256, the module files
# (fetched with `cargo xtask tools pawnio-modules-fetch`, outside the repository) against the pins. Prints the
# staging command with the SHA-256 of each payload file; the perfy-broker.exe hash must equal the one
# `cargo xtask hardening` prints for the audited release build. The exposure check of the user's own account is
# `perfy-collector doctor` (its PawnIO device line, DEC-105 Q2; a refused open is the expected result).
# Exit codes: 0 ready, 1 a check failed, 2 run elevated.
[CmdletBinding()]
param(
    [string]$Broker = '',
    [string]$Modules = (Join-Path $env:LOCALAPPDATA 'Perfy-tools\pawnio-modules-0.2.11')
)

$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 leaves $PSScriptRoot empty in a param() default when the script runs with -File (BC-190),
# so the default broker path is set here.
if ($Broker -eq '') { $Broker = Join-Path $PSScriptRoot '..\..\target\x86_64-pc-windows-msvc\release\perfy-broker.exe' }
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Import-Module (Join-Path $PSScriptRoot '..\admin\PerfyAdmin.psm1') -Force

if (Test-PerfyElevated) {
    Write-Output 'run this precheck as the user, not elevated'
    exit 2
}
$problems = New-Object System.Collections.ArrayList
foreach ($p in @(Get-PerfyPawnioDriverProblem -Driver (Get-PerfyDriverState -Name 'PawnIO') -ImageSha256 (Get-PerfyDriverImageHash -Name 'PawnIO'))) { $null = $problems.Add($p) }
$lib = Get-PerfyPawnioLibProblem
if ($lib -ne '') { $null = $problems.Add($lib) }
$command = ''
try { $command = Get-PerfyPawnioStageCommand -Broker $Broker -Modules $Modules }
catch { $null = $problems.Add($_.Exception.Message) }
if ($problems.Count -gt 0) {
    foreach ($p in $problems) { Write-Output ('FAILED: ' + $p) }
    exit 1
}
Write-Output 'PawnIO driver, PawnIOLib.dll and the module files match the pins.'
Write-Output ('Staging command: ' + $command)
exit 0
