# Prints the SID of the signed-in user for the staged admin flow's -ReaderSid (AGENTS.md section 6). Run it in
# the user's own, non-elevated PowerShell window (Windows PowerShell 5.1 or PowerShell 7): under Administrator
# protection an elevated window runs as a separate system-managed account, so an elevated token is refused.
# `cargo xtask stage` reads the same value itself; this script is for checking it by hand.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') { Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m) }
Import-Module ($PSScriptRoot + '\PerfyAdmin.psm1') -Force
Write-Output (Get-PerfyReaderSid)
