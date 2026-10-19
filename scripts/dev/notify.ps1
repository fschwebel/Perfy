# Shows a Windows toast notification for the end of a long run (AGENTS.md section 12, docs/dev/runs/). Runs only
# under Windows PowerShell 5.1 (powershell.exe): the WinRT toast API is not available in PowerShell 7
# (docs/dev/conventions.md section 6). Non-elevated; nothing is written.
# Usage:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\notify.ps1 -Title 'Perfy' -Message 'Run ended'
# -WhatIf prints the notification instead of showing it. Exit code: 0 shown (or printed); 2 not Windows
# PowerShell, or an empty title.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Title,
    [string]$Message = ''
)

$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSEdition -ne 'Desktop') {
    Write-Output 'notify.ps1 runs only under Windows PowerShell 5.1 (powershell.exe)'
    exit 2
}
if ($Title.Trim().Length -eq 0) {
    Write-Output 'the title is empty'
    exit 2
}
if (-not $PSCmdlet.ShouldProcess(($Title + ': ' + $Message), 'show a toast notification')) {
    Write-Output ('notification: ' + $Title + ': ' + $Message)
    exit 0
}
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$texts = $template.GetElementsByTagName('text')
$null = $texts.Item(0).AppendChild($template.CreateTextNode($Title))
$null = $texts.Item(1).AppendChild($template.CreateTextNode($Message))
$toast = New-Object Windows.UI.Notifications.ToastNotification $template
# The application ID of Windows PowerShell, registered by Windows; a toast needs a registered ID to be shown.
$appId = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast)
exit 0
