[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$ScratchRoot,
    [Parameter(Mandatory)][string]$Git,
    [int[]]$ToastBodyPoint,
    [switch]$VerifyReconnect
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $ScratchRoot).ProviderPath
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$env:TEMP = $root
$env:TMP = $root
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_CONFIG_GLOBAL = 'NUL'
$profile = Join-Path $root 'profile'
if (Test-Path -LiteralPath $profile) { throw 'Use a fresh fixture directory.' }
$identity = 'HKCU:\Software\Classes\AppUserModelId\org.desktopnative.checkfixture'
$protocol = 'HKCU:\Software\Classes\desktop-native-toast-fixture'
$commandKey = "$protocol\shell\open\command"
if (Test-Path -LiteralPath $identity) { throw 'The test notification identity is already registered.' }
if (Test-Path -LiteralPath $protocol) { throw 'The test notification protocol is already registered.' }

foreach ($name in 'watched', 'unrelated') {
    $path = Join-Path $root $name
    & $Git init --quiet -b main $path
    if ($LASTEXITCODE) { throw 'Could not initialize the fixture repository.' }
    & $Git -C $path -c user.name=Fixture -c user.email=fixture@example.invalid commit --quiet --allow-empty -m Fixture
    if ($LASTEXITCODE) { throw 'Could not prepare the fixture branch.' }
}
& $Git -C (Join-Path $root 'watched') remote add origin https://checks.example.invalid/fixture/watched.git
if ($LASTEXITCODE) { throw 'Could not configure the watched repository.' }
Set-Content -LiteralPath (Join-Path $root '.notification-fixture') -Value 'Windows check fixture'

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants
$helpers = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows-preview.ps1') -Raw
$first = $helpers.IndexOf('function Wait-For')
$last = $helpers.IndexOf('function Has-Exited')
. ([ScriptBlock]::Create($helpers.Substring($first, $last - $first)))
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NotificationCenterInput {
    [DllImport("user32.dll")] private static extern void keybd_event(byte key, byte scan, uint flags, nuint extra);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] private static extern void mouse_event(uint flags, uint x, uint y, uint data, nuint extra);
    [StructLayout(LayoutKind.Sequential)] private struct Point { public int X; public int Y; }
    public static void Open() {
        keybd_event(0x5b, 0, 0, 0);
        keybd_event(0x4e, 0, 0, 0);
        keybd_event(0x4e, 0, 2, 0);
        keybd_event(0x5b, 0, 2, 0);
    }
    public static void Click(int x, int y) {
        if (!GetCursorPos(out Point old) || !SetCursorPos(x, y)) throw new InvalidOperationException("The test could not access the Windows pointer.");
        mouse_event(2, 0, 0, 0, 0);
        mouse_event(4, 0, 0, 0, 0);
        SetCursorPos(old.X, old.Y);
    }
}
'@

function Invoke-ToastHistory([string]$Action) {
    $legacy = @'
$manager = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime]
$id = 'org.desktopnative.checkfixture'
if ('ACTION' -eq 'clear') {
    $manager::History.Clear($id)
} elseif ('ACTION' -eq 'tag') {
    foreach ($toast in $manager::History.GetHistory($id)) { $toast.Tag }
} else {
    @($manager::History.GetHistory($id)).Count
}
'@
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($legacy.Replace('ACTION', $Action)))
    & "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand $encoded
    if ($LASTEXITCODE) { throw 'Could not read or clear the disposable Windows toast history.' }
}

function Test-CheckReconnect {
    Invoke-Control 'Cancel' 'dialog-close'
    Invoke-Control 'watched' 'current-repository'
    Select-Control 'unrelated'
    $null = Control 'unrelated'
    Set-Content -LiteralPath (Join-Path $root 'second-failure') -Value 'second failure'
    Wait-ForMarker 'check-16-read' 32
    $tag = Wait-For 'one native toast for the second attempt' {
        $tags = @(Invoke-ToastHistory 'tag')
        if ($tags.Count -gt 1) { throw 'Windows retained duplicate fixture toasts.' }
        if ($tags.Count -eq 1) { $tags[0] }
    }
    if ($tag -notmatch '^check-\d+-\d+$') { throw 'Expected one typed check activation tag.' }
    Set-Content -LiteralPath (Join-Path $root 'deny-checks') -Value 'deny check authorization'
    Wait-ForMarker 'denied-read' 32
    $null = Wait-For 'withdrawal of the denied notice' {
        (Invoke-ToastHistory 'count') -eq 0 -and !(Find-Control '' 'open-github-failed-check')
    }
    $log = Join-Path $profile 'diagnostics.log'
    $activations = @(Select-String -LiteralPath $log -Pattern '^activation_received$').Count
    $link = 'desktop-native-toast-fixture://check/' + $tag
    $stale = Start-Process -FilePath $exe -ArgumentList @('--profile', "`"$profile`"", '--link', "`"$link`"") -WorkingDirectory $root -WindowStyle Hidden -PassThru -Wait
    if ($stale.ExitCode) { throw 'The owner refused the stale activation envelope.' }
    $null = Wait-For 'the owner to receive the withdrawn activation' {
        @(Select-String -LiteralPath $log -Pattern '^activation_received$').Count -gt $activations
    }
    if (!(Find-Control 'unrelated') -or (Find-Control '#9 Controlled native toast routing')) { throw 'A withdrawn notice routed to the inaccessible PR.' }
    Remove-Item -LiteralPath (Join-Path $root 'check-16-read')
    Remove-Item -LiteralPath (Join-Path $root 'deny-checks')
    Wait-ForMarker 'check-16-read' 32
    Start-Sleep -Milliseconds 750
    if ((Invoke-ToastHistory 'count') -ne 0 -or (Find-Control '' 'open-github-failed-check')) { throw 'Reconnect replayed an already seen failure.' }
    Set-Content -LiteralPath (Join-Path $root 'third-failure') -Value 'new failure after reconnect'
    Wait-ForMarker 'check-17-read' 32
    $newTag = Wait-For 'the first new toast after reconnect' { Invoke-ToastHistory 'tag' }
    if ($newTag -eq $tag -or !(Find-Control 'unrelated')) { throw 'Reconnect reused the old notice or changed the worktree.' }
    Write-Output 'PASS Windows withdrew the denied toast, ignored its stale activation and notified only for a new failure after reconnect.'
    Set-Content -LiteralPath (Join-Path $root 'pause-check-read') -Value 'hold an in-flight background poll'
    Wait-ForMarker 'check-read-paused' 32
    Invoke-Control 'unrelated' 'current-repository'
    Select-Control 'watched'
    Invoke-Control '' 'current-branch'
    Select-Control 'Pull requests'
    Invoke-Control 'Public access' 'github-account-public'
    Wait-ForMarker 'assignment-cancelled-read' 25
    Remove-Item -LiteralPath (Join-Path $root 'pause-check-read')
    $null = Wait-For 'withdrawal after repository reassignment' {
        (Invoke-ToastHistory 'count') -eq 0 -and !(Find-Control '' 'open-github-failed-check')
    }
    Write-Output 'PASS Windows changed a worktree assignment during a check poll, withdrew the notice and cancelled the previous account read.'
}

function Open-NotificationCenter {
    $property = [Windows.Automation.PropertyCondition]::new($element::ClassNameProperty, 'Shell_TrayWnd')
    $taskbar = $element::RootElement.FindFirst([Windows.Automation.TreeScope]::Children, $property)
    $control = $taskbar.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ClassName -eq 'SystemTray.OmniButton' -and $_.Current.Name -like 'Clock *' } |
        Select-Object -First 1
    $invoke = $null
    if ($control -and $control.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        $invoke.Invoke()
    } else {
        [NotificationCenterInput]::Open()
    }
}

function Find-ToastAtScreenPoint {
    $screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $walker = [Windows.Automation.TreeWalker]::RawViewWalker
    foreach ($y in 100..180) {
        $point = [Windows.Point]::new($screen.Right - 300, $screen.Top + $y)
        try { $target = $element::FromPoint($point) } catch { continue }
        for ($level = 0; $target -and $level -lt 6; $level++) {
            if ($target.Current.ProcessId -ne $process.Id -and
                $target.Current.Name -like '*A pull request check failed*') {
                return $point
            }
            $target = $walker.GetParent($target)
        }
    }
}

function Wait-ForMarker([string]$Name, [int]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    do {
        if (Test-Path -LiteralPath (Join-Path $root $Name)) { return }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $deadline)
    throw "The controlled API did not record $Name."
}

function Find-NativeToastAction {
    $action = [Windows.Automation.PropertyCondition]::new($element::NameProperty, 'View checks')
    $walker = [Windows.Automation.TreeWalker]::ControlViewWalker
    $shell = @(Get-Process -Name explorer,ShellExperienceHost,ShellHost,StartMenuExperienceHost -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
    $tops = $element::RootElement.FindAll([Windows.Automation.TreeScope]::Children, [Windows.Automation.Condition]::TrueCondition)
    foreach ($toast in $tops | Where-Object { $_.Current.ProcessId -in $shell } | ForEach-Object {
        $_.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) | Where-Object {
            $_.Current.Name -like '*A pull request check failed*'
        }
    }) {
        $container = $toast
        for ($i = 0; $i -lt 6 -and $container; $i++) {
            if ($container.Current.ProcessId -ne $toast.Current.ProcessId) { break }
            $expand = $null
            if ($container.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand) -and
                $expand.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Collapsed) {
                $expand.Expand()
            }
            $target = $container.FindFirst($descendants, $action)
            $pattern = $null
            if ($target -and $target.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
                return $pattern
            }
            $container = $walker.GetParent($container)
        }
    }
}

Invoke-ToastHistory 'clear'
$options = @('--profile', "`"$profile`"", '--git', "`"$Git`"", '--exercise-notifications', "`"$root`"", '--open', ('"' + (Join-Path $root 'unrelated') + '"'))
$process = $null
try {
    New-Item -Path $protocol -Force | Out-Null
    Set-Item -LiteralPath $protocol -Value 'URL:Desktop Native notification fixture'
    New-ItemProperty -LiteralPath $protocol -Name 'URL Protocol' -Value '' -PropertyType String | Out-Null
    New-Item -Path $commandKey -Force | Out-Null
    Set-Item -LiteralPath $commandKey -Value ('"' + $exe + '" --profile "' + $profile + '" --link "%1"')
    $process = Start-Process -FilePath $exe -ArgumentList $options -WorkingDirectory $root -PassThru -WindowStyle Normal `
        -RedirectStandardError (Join-Path $root 'app.err') -RedirectStandardOutput (Join-Path $root 'app.out')
    $window = Window-Of $process
    $null = Control 'unrelated'
    Invoke-Control 'Menu' 'application-menu'
    Invoke-Control 'Preferences…'
    $null = Control 'Preferences'
    Wait-ForMarker 'baseline-read' 40
    if (Find-NativeToastAction) { throw 'The baseline unexpectedly produced a native toast.' }
    Set-Content -LiteralPath (Join-Path $root 'fail-check') -Value 'fail the check'
    Wait-ForMarker 'failure-read' 115
    $toastAction = $null
    $bannerDeadline = (Get-Date).AddSeconds(3)
    do {
        $toastAction = Find-NativeToastAction
        if (!$toastAction) { Start-Sleep -Milliseconds 120 }
    } while (!$toastAction -and (Get-Date) -lt $bannerDeadline)
    if (!$toastAction) {
        $count = Invoke-ToastHistory 'count'
        if ($count -ne 1) { throw "Expected one controlled toast in Windows history, found $count." }
        Write-Output 'PASS Windows notification history contains the controlled toast'
        Open-NotificationCenter
        Start-Sleep -Milliseconds 800
        $toastAction = Find-NativeToastAction
        if (!$toastAction) {
            if ($ToastBodyPoint.Count -eq 2) {
                # A visually verified notification body location for shells that hide the XAML tree from UI Automation.
                [NotificationCenterInput]::Click($ToastBodyPoint[0], $ToastBodyPoint[1])
            } else {
                $point = Wait-For 'the controlled toast in Windows notification center' { Find-ToastAtScreenPoint }
                [NotificationCenterInput]::Click([int]$point.X, [int]$point.Y)
            }
        }
    }
    Write-Output 'PASS Windows displayed the controlled failed-check toast'
    if ($toastAction) { $toastAction.Invoke() }
    [void](Wait-For 'the toast activation forwarded from Windows' {
        Select-String -LiteralPath (Join-Path $profile 'diagnostics.log') -Pattern '^activation_received$' -Quiet
    })
    $null = Control 'Preferences'
    if (Find-Control '' 'github-pull-title') { throw 'The notification replaced an open modal.' }
    Invoke-Control 'Close' 'dialog-close'
    $deadline = (Get-Date).AddSeconds(24)
    do {
        $pull = Find-Control '' 'github-pull-title'
        $title = Find-Control '#9 Controlled native toast routing'
        if ((Find-Control 'watched') -and ($title -or ($pull -and $pull.Current.Name -eq '#9 Controlled native toast routing'))) {
            Write-Output 'PASS Windows toast click queued behind Preferences and opened PR 9 in the watched worktree'
            if ($VerifyReconnect) { Test-CheckReconnect }
            return
        }
        Start-Sleep -Milliseconds 100
    } while ((Get-Date) -lt $deadline)
    $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) | Where-Object {
        $_.Current.Name -match 'watched|unrelated|pull request|Controlled|check|fixture' -or $_.Current.AutomationId -eq 'github-pull-title'
    } | ForEach-Object { Write-Output "$($_.Current.AutomationId) | $($_.Current.Name)" }
    throw 'The activated toast did not navigate to the watched pull request.'
} finally {
    if ($process) { $process.Refresh() }
    if ($process -and !$process.HasExited) {
        Stop-Process -InputObject $process -Force
        [void]$process.WaitForExit(10000)
    }
    try { Invoke-ToastHistory 'clear' } finally {
        if (Test-Path -LiteralPath $identity) { Remove-Item -LiteralPath $identity }
        foreach ($key in @($commandKey, "$protocol\shell\open", "$protocol\shell", $protocol)) {
            if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key }
        }
    }
}
