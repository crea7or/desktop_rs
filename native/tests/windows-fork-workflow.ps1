[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$ScratchRoot,
    [Parameter(Mandatory)][string]$Git,
    [switch]$PublicationOnly
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $ScratchRoot).ProviderPath
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$profile = Join-Path $root 'profile'
if (Test-Path -LiteralPath $profile) { throw 'Use a fresh fixture directory.' }
$env:TEMP = $root
$env:TMP = $root
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_CONFIG_GLOBAL = 'NUL'
$env:DESKTOP_NATIVE_GITHUB_ENTERPRISE = 'https://checks.example.invalid'
foreach ($name in 'watched', 'unrelated') {
    $path = Join-Path $root $name
    & $Git init --quiet -b main $path
    if ($LASTEXITCODE) { throw 'Could not initialize the fixture repository.' }
    Set-Content -LiteralPath (Join-Path $path 'README.md') -Value 'Fixture'
    & $Git -C $path add README.md
    if ($LASTEXITCODE) { throw 'Could not stage the fixture file.' }
    & $Git -C $path -c user.name=Fixture -c user.email=fixture@example.invalid commit --quiet -m Fixture
    if ($LASTEXITCODE) { throw 'Could not prepare the fixture branch.' }
}
& $Git -C (Join-Path $root 'watched') remote add origin https://checks.example.invalid/fixture/watched.git
if ($LASTEXITCODE) { throw 'Could not configure the controlled remote.' }
& $Git -C (Join-Path $root 'watched') branch feature/approval-link
if ($LASTEXITCODE) { throw 'Could not configure the linked branch.' }
Set-Content -LiteralPath (Join-Path $root '.notification-fixture') -Value 'Isolated workflow fixture'
Set-Content -LiteralPath (Join-Path $root 'fork-workflow') -Value 'Enable the fake approval endpoint'
Set-Content -LiteralPath (Join-Path $root 'publication-check') -Value 'Use the isolated first-push failure'

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants
$helpers = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows-preview.ps1') -Raw
$first = $helpers.IndexOf('function Wait-For')
$last = $helpers.IndexOf('function Has-Exited')
. ([ScriptBlock]::Create($helpers.Substring($first, $last - $first)))
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FixtureWindowClick {
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
    [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr hwnd, ref Point point);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);
}
'@

function Close-Foldout {
    # A click outside a toolbar foldout closes it, as in Desktop: post one near the bottom right.
    $handle = [IntPtr]$window.Current.NativeWindowHandle
    $bounds = $window.Current.BoundingRectangle
    $point = [FixtureWindowClick+Point]::new()
    $point.X = [int]($bounds.Right - 40)
    $point.Y = [int]($bounds.Bottom - 40)
    if (![FixtureWindowClick]::ScreenToClient($handle, [ref]$point)) { throw 'The fixture window has no client area.' }
    $location = [IntPtr]::new(($point.Y -shl 16) -bor ($point.X -band 65535))
    if (![FixtureWindowClick]::PostMessage($handle, 0x201, [IntPtr]::new(1), $location) -or
        ![FixtureWindowClick]::PostMessage($handle, 0x202, [IntPtr]::Zero, $location)) {
        throw 'Could not click outside the foldout.'
    }
    $null = Wait-For 'the foldout to close' { !(Find-Control '' 'pull-requests') }
}

function Click-Control([string]$Id) {
    $target = Wait-For "clickable $Id" {
        $control = Find-Control '' $Id
        if ($control -and $control.Current.IsEnabled) { $control }
    }
    $bounds = $target.Current.BoundingRectangle
    $point = [FixtureWindowClick+Point]::new()
    $point.X = [int]($bounds.X + $bounds.Width / 2)
    $point.Y = [int]($bounds.Y + $bounds.Height / 2)
    $handle = [IntPtr]$window.Current.NativeWindowHandle
    if ($bounds.Width -le 0 -or ![FixtureWindowClick]::ScreenToClient($handle, [ref]$point)) {
        throw "The clickable point for $Id was unavailable."
    }
    $location = [IntPtr]::new(($point.Y -shl 16) -bor ($point.X -band 65535))
    if (![FixtureWindowClick]::PostMessage($handle, 0x201, [IntPtr]::new(1), $location) -or
        ![FixtureWindowClick]::PostMessage($handle, 0x202, [IntPtr]::Zero, $location)) {
        throw "Could not click $Id in the fixture window."
    }
}

function Send-Link([string]$Suffix) {
    $link = 'desktop-native://openrepo?url=https%3A%2F%2Fchecks.example.invalid%2Ffixture%2Fwatched' + $Suffix
    $forward = Start-Process -FilePath $exe -ArgumentList @('--profile', "`"$profile`"", '--link', "`"$link`"") -WorkingDirectory $root -WindowStyle Hidden -PassThru -Wait
    if ($forward.ExitCode) { throw 'The owner did not accept the link envelope.' }
}

function Test-PublicationReconnect {
    $tip = & $Git -C (Join-Path $root 'watched') rev-parse HEAD
    Invoke-Control 'Publish repository…' 'github-publish-repository'
    Invoke-Control 'Create private repository' 'github-create-repository'
    $null = Control 'fixture/watched · Private'
    Click-Control 'connect-published-remote'
    $null = Control 'Confirm local Git action'
    Invoke-Control 'Confirm' 'confirm-local-action'
    $null = Wait-For 'the controlled rejection of the first push' { Test-Path -LiteralPath (Join-Path $root 'initial-push-rejected') }
    Invoke-Control '' 'current-branch'
    Select-Control 'Pull requests'
    Invoke-Control 'Publish repository…' 'github-publish-repository'
    Invoke-Control 'Connect existing…' 'github-connect-existing'
    $null = Control 'fixture/watched · Private'
    if (!(Test-Path -LiteralPath (Join-Path $root 'repository-reconnected')) -or
        @(Get-Content -LiteralPath (Join-Path $root 'repository-create-attempts')).Count -ne 1 -or
        (& $Git -C (Join-Path $root 'watched') rev-parse HEAD) -ne $tip) {
        throw 'Reconnect did not preserve the original repository, visibility and local commit.'
    }
    Write-Output 'PASS Windows reconnected to the same private repository after its first push was rejected, without a second creation.'
}

$options = @('--profile', "`"$profile`"", '--git', "`"$Git`"", '--exercise-notifications', "`"$root`"", '--open', ('"' + (Join-Path $root 'unrelated') + '"'))
$process = Start-Process -FilePath $exe -ArgumentList $options -WorkingDirectory $root -PassThru -WindowStyle Normal `
    -RedirectStandardError (Join-Path $root 'app.err') -RedirectStandardOutput (Join-Path $root 'app.out')
try {
    $window = Window-Of $process
    $null = Control 'unrelated'
    Invoke-Control 'unrelated' 'current-repository'
    Select-Control 'watched'
    $null = Control 'watched'
    Invoke-Control '' 'current-branch'
    Select-Control 'Pull requests'
    if ($PublicationOnly) {
        Test-PublicationReconnect
        return
    }
    Invoke-Control '#9 Controlled native toast routing' 'github-pull-9'
    $null = Control 'Controlled native toast routing #9'
    Invoke-Control 'Review fork workflows…' 'list-fork-workflows'
    $null = Wait-For 'the controlled Actions lookup' { Test-Path -LiteralPath (Join-Path $root 'workflow-read') }
    Invoke-Control 'Fixture fork build · run 77 · attempt 1' 'select-fork-workflow-0'
    $receipt = Join-Path $root 'approved-workflow'
    if (Test-Path -LiteralPath $receipt) { throw 'The approval request was sent before confirmation.' }
    Invoke-Control 'Approve workflow run' 'approve-reviewed-fork-workflow'
    $null = Wait-For 'the checked workflow approval receipt' {
        (Test-Path -LiteralPath $receipt) -and (Get-Content -LiteralPath $receipt -Raw).Trim() -eq '77'
    }
    $null = Control 'Controlled native toast routing #9'
    Write-Output 'PASS Windows PR review approved exactly one controlled fork workflow after confirmation.'
    # The pull requests foldout has no Cancel: a click outside closes it, so links open again.
    Close-Foldout
    Send-Link '&branch=feature%2Fapproval-link&filepath=README.md'
    Send-Link '&branch=feature%2Fapproval-link&filepath=README.md'
    $null = Control 'Linked branch: feature/approval-link'
    $file = Control 'Show linked file in folder'
    if ($file.Current.IsEnabled) { throw 'File reveal was enabled on the wrong branch.' }
    Invoke-Control 'Review linked branch checkout…' 'review-linked-branch'
    $null = Control 'Confirm local Git action'
    Invoke-Control 'Cancel' 'dialog-close'
    if ((& $Git -C (Join-Path $root 'watched') branch --show-current) -ne 'main') { throw 'Reviewing a branch link silently changed the checked-out ref.' }
    Send-Link '&branch=main&filepath=README.md'
    $null = Wait-For 'contained-file reveal on the checked-out branch' {
        $control = Find-Control '' 'reveal-linked-file'
        if ($control -and $control.Current.IsEnabled) { $control }
    }
    Write-Output 'PASS Windows deduplicated a branch/file link, required checkout review and enabled the contained file on its checked-out branch.'
} finally {
    $process.Refresh()
    if (!$process.HasExited) {
        Stop-Process -InputObject $process -Force
        [void]$process.WaitForExit(10000)
    }
}
