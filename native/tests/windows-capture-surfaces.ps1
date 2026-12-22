# Captures the native app's main surfaces as PNGs for side-by-side comparison with GitHub
# Desktop (P11.19). Drives the app over UI Automation, so it does not move the pointer.
#
#   pwsh tests/windows-capture-surfaces.ps1 -Exe <desktop-native.exe> -Out <folder> `
#       -ProfileDirectory <profile> -Repository <repository>
#
# The repository should have local changes, history and a second branch. Each surface is
# saved as <Out>\<name>.png; a surface whose control is missing is reported and skipped.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [Parameter(Mandatory)] [string]$Out,
    [Parameter(Mandatory)] [string]$ProfileDirectory,
    [Parameter(Mandatory)] [string]$Repository,
    # Optional window bounds in physical pixels. Without them the window is maximized on the
    # monitor it opens on. Pass the same bounds as the Electron capture when pairing.
    [Nullable[int]]$Left = $null,
    [Nullable[int]]$Top = $null,
    [Nullable[int]]$Width = $null,
    [Nullable[int]]$Height = $null
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CaptureWindow {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr window, int x, int y, int width, int height, bool repaint);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out Rect rect, int size);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
}
'@

# Per-monitor DPI awareness, so window bounds and screen copies are in physical pixels. The
# thread-level call works even when the host process already chose its awareness.
[void][CaptureWindow]::SetThreadDpiAwarenessContext([IntPtr]-4)
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants
New-Item -ItemType Directory -Force -Path $Out | Out-Null

function Find([string]$Pattern) {
    $script:window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.AutomationId -like $Pattern -or $_.Current.Name -like $Pattern } |
        Select-Object -First 1
}
function Act([string]$Pattern, [string]$Verb = 'invoke') {
    $uiaPattern = switch ($Verb) {
        'invoke' { [Windows.Automation.InvokePattern]::Pattern }
        'expand' { [Windows.Automation.ExpandCollapsePattern]::Pattern }
        'select' { [Windows.Automation.SelectionItemPattern]::Pattern }
    }
    # The window can appear before the repository has loaded: wait for a matching control
    # that supports the action.
    $deadline = (Get-Date).AddSeconds(8)
    do {
        $control = $null
        $target = Find $Pattern
        if ($target -and $target.TryGetCurrentPattern($uiaPattern, [ref]$control)) { break }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $deadline)
    if (-not $control) { throw "No control matches '$Pattern' with $Verb." }
    switch ($Verb) {
        'invoke' { $control.Invoke() }
        'expand' { $control.Expand() }
        'select' { $control.Select() }
    }
    Start-Sleep -Milliseconds 700
}
function Menu([string]$Bar, [string]$Item) {
    Act $Bar 'expand'
    Act $Item
}
function Save([string]$Name) {
    # DWMWA_EXTENDED_FRAME_BOUNDS: the visible frame, without a maximized window's hidden border.
    $rect = New-Object CaptureWindow+Rect
    [void][CaptureWindow]::DwmGetWindowAttribute($script:handle, 9, [ref]$rect, 16)
    $bitmap = New-Object System.Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    # Copies the window's pixels from the screen, so the window must be unobscured. PrintWindow
    # does not return GPUI's swap chain reliably on a monitor with another scale.
    $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bitmap.Size)
    $bitmap.Save((Join-Path $Out "$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose()
    $bitmap.Dispose()
    Write-Output "captured $Name"
}

# Surface name, then the steps that open it. Each surface starts from a fresh launch, so
# no menu, foldout or dialog carries over.
$surfaces = [ordered]@{
    'changes'                = { Act 'Changes' 'select' }
    'history'                = { Act 'History' 'select' }
    'branches-foldout'       = { Act 'current-branch' }
    'repository-list'        = { Act 'current-repository' }
    'file-menu'              = { Act 'menu-bar-file' 'expand' }
    'repository-menu'        = { Act 'menu-bar-repository' 'expand' }
    'preferences-accounts'   = { Menu 'menu-bar-file' 'Options*'; Act 'Accounts' 'select' }
    'preferences-appearance' = { Menu 'menu-bar-file' 'Options*'; Act 'Appearance' 'select' }
    'preferences-prompts'    = { Menu 'menu-bar-file' 'Options*'; Act 'Prompts' 'select' }
    'repository-settings'    = { Menu 'menu-bar-repository' 'Repository settings*' }
    'ignored-files'          = { Menu 'menu-bar-repository' 'Repository settings*'; Act 'Ignored files' 'select' }
    'merge-dialog'           = { Menu 'menu-bar-branch' 'Merge into current branch*' }
    'clone-dialog'           = { Menu 'menu-bar-file' 'Clone repository*' }
    'create-dialog'          = { Menu 'menu-bar-file' 'New repository*' }
    'about'                  = { Menu 'menu-bar-help' 'About*' }
}
foreach ($name in $surfaces.Keys) {
    $process = Start-Process -FilePath $Exe -PassThru `
        -ArgumentList '--profile', ('"' + $ProfileDirectory + '"'), '--open', ('"' + $Repository + '"')
    try {
        $script:window = $null
        $deadline = (Get-Date).AddSeconds(20)
        while (-not $script:window -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 200
            # The process also owns a console window: take the one GPUI draws in.
            $script:window = $element::RootElement.FindFirst([Windows.Automation.TreeScope]::Children,
                (New-Object Windows.Automation.AndCondition(
                    (New-Object Windows.Automation.PropertyCondition($element::ProcessIdProperty, $process.Id)),
                    (New-Object Windows.Automation.PropertyCondition($element::ClassNameProperty, 'Zed::Window')))))
        }
        if (-not $script:window) { throw 'The app window did not appear.' }
        $script:handle = [IntPtr]$script:window.Current.NativeWindowHandle
        # Let the window finish its own placement before fixing its position and size.
        Start-Sleep -Milliseconds 1500
        $rect = New-Object CaptureWindow+Rect
        [void][CaptureWindow]::GetWindowRect($script:handle, [ref]$rect)
        if ($null -eq $Left -and $null -eq $Width) {
            # Maximized on its monitor, the window's bounds are exactly what it draws.
            [void][CaptureWindow]::ShowWindow($script:handle, 3)
        } else {
            $x = if ($null -ne $Left) { $Left } else { $rect.Left }
            $y = if ($null -ne $Top) { $Top } else { $rect.Top }
            $w = if ($null -ne $Width) { $Width } else { $rect.Right - $rect.Left }
            $h = if ($null -ne $Height) { $Height } else { $rect.Bottom - $rect.Top }
            [void][CaptureWindow]::MoveWindow($script:handle, $x, $y, $w, $h, $true)
        }
        Start-Sleep -Seconds 2
        # A new profile opens on the welcome flow: skip sign-in and keep Git's identity.
        foreach ($step in 'Skip this step', 'Finish') {
            if (Find $step) { Act $step }
        }
        & $surfaces[$name]
        # Let loading text settle and animations finish.
        Start-Sleep -Milliseconds 3500
        Save $name
    } catch {
        Write-Warning "skipped ${name}: $($_.Exception.Message)"
    } finally {
        if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
        $process.WaitForExit()
    }
}
