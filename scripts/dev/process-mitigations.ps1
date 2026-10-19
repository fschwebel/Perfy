# Mitigations of the Perfy processes of this session against the matrix (SG6-05, SG6D-F05; security-architecture.md
# section 5). Run non-elevated, by the user: it reads the agent (supervisor and worker, role Agent) and the window
# (role Window) with Get-ProcessMitigation, the reader's own processes. The collector, the broker, its helpers and
# PresentMon run as services and are read by the staged install and upgrade steps (collector-mitigations,
# broker-mitigations, the helper and PresentMon records). Read only: nothing is opened for writing or changed.
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\process-mitigations.ps1 [-OutJson <file>]
# -Agent and -Window are test seams (the image names judged with each role); -Self judges only this script's own
# process, as an agent (test seam).
# Exit codes: 0 every process matches, 1 a process does not, 2 run elevated or no such process runs.
[CmdletBinding()]
param(
    [string]$OutJson = '',
    [string[]]$Agent = @('perfy-agent'),
    [string[]]$Window = @('perfy'),
    [switch]$Self
)

$ErrorActionPreference = 'Stop'
$global:PSModuleAutoLoadingPreference = 'None'
foreach ($m in 'Management', 'Utility', 'Security') {
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.' + $m)
}
Import-Module (Join-Path $PSScriptRoot '..\admin\PerfyAdmin.psm1') -Force

if (Test-PerfyElevated) {
    Write-Output 'run this check as the user, not elevated'
    exit 2
}
$session = [System.Diagnostics.Process]::GetCurrentProcess().SessionId
$records = New-Object System.Collections.ArrayList
$failed = $false
$images = New-Object System.Collections.ArrayList
if ($Self) { $Agent = @([System.Diagnostics.Process]::GetCurrentProcess().ProcessName); $Window = @() }
foreach ($a in @($Agent)) { $null = $images.Add([ordered]@{ image = [string]$a; role = 'Agent' }) }
foreach ($w in @($Window)) { $null = $images.Add([ordered]@{ image = [string]$w; role = 'Window' }) }
foreach ($pair in $images) {
    $image = $pair.image
    $role = $pair.role
    if ($image -eq '') { continue }
    $found = if ($Self) { @(Get-Process -Id $PID) } else { @(Get-Process -Name $image -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session }) }
    foreach ($p in $found) {
        $problems = @()
        try {
            $mitigation = Get-PerfyProcessMitigation -Id $p.Id
            $problems = @(Get-PerfyMitigationProblem -Mitigation $mitigation -Role $role)
        }
        catch { $problems = @('cannot be read: ' + $_.Exception.Message) }
        if ($problems.Count -gt 0) { $failed = $true }
        $null = $records.Add([ordered]@{ image = $image; processId = $p.Id; role = $role; ok = ($problems.Count -eq 0); problems = [string[]]$problems })
        $line = $image + ' ' + $p.Id + ' (' + $role + '): '
        if ($problems.Count -eq 0) { Write-Output ($line + 'matches the matrix') } else { Write-Output ($line + ($problems -join '; ')) }
    }
}
if ($OutJson -ne '') {
    $json = ConvertTo-Json -InputObject ([ordered]@{ utc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', [System.Globalization.CultureInfo]::InvariantCulture); processes = @($records) }) -Depth 5
    [System.IO.File]::WriteAllText($OutJson, $json, (New-Object System.Text.UTF8Encoding($false)))
}
if ($records.Count -eq 0) {
    Write-Output ('no process named ' + ((@($Agent) + @($Window) | Where-Object { $_ -ne '' }) -join ' or ') + ' runs in this session')
    exit 2
}
if ($failed) { exit 1 }
exit 0
