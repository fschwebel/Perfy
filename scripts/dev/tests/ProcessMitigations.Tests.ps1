# Non-elevated behaviour tests for scripts\dev\process-mitigations.ps1 (SG6D-F05). Run by `cargo xtask check` in Windows
# PowerShell 5.1 and PowerShell 7. The script reads this session's own processes only. With the test seams it judges
# its own shell process as an agent (no Perfy set: exit 1 with the names of the missing mitigations) and a name no process
# has (exit 2); with its defaults it starts in both shells (BC-190) and ends with 0, 1 or 2 whatever runs.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$failures = New-Object System.Collections.ArrayList
function Assert-That([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $null = $failures.Add($Message) }
}

$script = Join-Path (Split-Path -Parent $PSScriptRoot) 'process-mitigations.ps1'
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('perfy-mitigations-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
try {
    foreach ($shell in @((Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'), [System.Diagnostics.Process]::GetCurrentProcess().Path)) {
        $image = [System.IO.Path]::GetFileNameWithoutExtension($shell)
        $json = Join-Path $work ($image + '.json')
        $missing = 'perfy-test-' + [guid]::NewGuid().ToString('N')
        $out = & $shell -NoProfile -NonInteractive -File $script -Self -OutJson $json 2>&1 | Out-String
        $code = $LASTEXITCODE
        Assert-That ($code -eq 1) ('a shell without the Perfy set fails the Agent check in ' + $shell + ' (exit ' + $code + '): ' + $out)
        Assert-That ($out.Contains('(Agent): ') -and $out.Contains('Agent: BinarySignature.MicrosoftSignedOnly is')) ('the line names the role and the missing mitigation in ' + $shell + ': ' + $out)
        $record = (Get-Content -LiteralPath $json -Raw -Encoding UTF8) | ConvertFrom-Json
        $first = @($record.processes)[0]
        Assert-That ((@($record.processes).Count -ge 1) -and ($first.role -ceq 'Agent') -and (-not $first.ok)) ('the record lists the processes read in ' + $shell)
        $none = & $shell -NoProfile -NonInteractive -File $script -Agent $missing -Window $missing 2>&1 | Out-String
        Assert-That (($LASTEXITCODE -eq 2) -and $none.Contains('runs in this session')) ('a name no process has exits with 2 in ' + $shell + ': ' + $none)
        $default = & $shell -NoProfile -NonInteractive -File $script 2>&1 | Out-String
        Assert-That (@(0, 1, 2) -contains $LASTEXITCODE) ('the defaults bind and the check ends with 0, 1 or 2 in ' + $shell + ': ' + $default)
        Assert-That (-not $default.Contains('Cannot bind argument')) ('the default parameters bind in ' + $shell + ': ' + $default)
    }
}
finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Output ('FAILED: ' + $f) }
    exit 1
}
Write-Output 'ProcessMitigations tests passed'
exit 0
