# PSScriptAnalyzer settings for every script in this repository (ASCII only).
# Scripts must run on Windows PowerShell 5.1 and PowerShell 7.
@{
    Severity     = @('Error', 'Warning', 'Information')
    ExcludeRules = @()
    Rules        = @{
        PSUseCompatibleSyntax = @{
            Enable         = $true
            TargetVersions = @('5.1', '7.0')
        }
    }
}
