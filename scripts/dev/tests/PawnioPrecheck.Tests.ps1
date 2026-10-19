# Non-elevated behaviour tests for scripts\dev\pawnio-batch-precheck.ps1 (M9.18). Run by `cargo xtask check` in Windows
# PowerShell 5.1 and PowerShell 7. BC-190: the script must start in both shells with its default parameters (5.1 leaves
# $PSScriptRoot empty in a param() default under -File). It reads the PawnIO driver and file pins only; on a machine
# without PawnIO it exits 1 with its problems, which is a valid outcome here: only a start failure is a defect.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$script = Join-Path (Split-Path -Parent $PSScriptRoot) 'pawnio-batch-precheck.ps1'
foreach ($shell in @((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'), [System.Diagnostics.Process]::GetCurrentProcess().Path)) {
    $out = & $shell -NoProfile -NonInteractive -File $script 2>&1 | Out-String
    $code = $LASTEXITCODE
    Assert-That (($code -eq 0) -or ($code -eq 1)) ('the precheck ends with 0 or 1 in ' + $shell + ', not ' + $code + ': ' + $out)
    Assert-That (-not $out.Contains('Cannot bind argument')) ('the default parameters bind in ' + $shell + ': ' + $out)
    Assert-That ($out.Contains('perfy-broker.exe')) ('the default broker path is used in ' + $shell + ': ' + $out)
}

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'PawnioPrecheck tests passed'
exit 0
