# Captures GitHub Desktop's surfaces with the same names as windows-capture-surfaces.ps1, for
# the P11.19 side-by-side comparison. Attaches to a running GitHub Desktop that already has the
# fixture repository selected, drives it over UI Automation and restores it after each surface.
# The window must stay unobscured, because pixels are copied from the screen.
#
#   pwsh tests/windows-capture-desktop.ps1 -Out <folder>
param(
    [Parameter(Mandatory)] [string]$Out,
    [string]$ProcessName = 'GitHubDesktop'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CaptureDesktop {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out Rect rect, int size);
}
'@
[void][CaptureDesktop]::SetThreadDpiAwarenessContext([IntPtr]-4)
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$process = Get-Process $ProcessName | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $process) { throw "$ProcessName is not running." }
$handle = $process.MainWindowHandle
$window = $element::FromHandle($handle)
$titleBarBottom = $window.Current.BoundingRectangle.Top + 40

function Find([string]$Pattern, [switch]$BelowTitleBar) {
    $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object {
            ($_.Current.AutomationId -like $Pattern -or $_.Current.Name -like $Pattern) -and
            (-not $BelowTitleBar -or $_.Current.BoundingRectangle.Top -gt $titleBarBottom)
        } |
        Select-Object -First 1
}
# Runs the first of Invoke, Select or Expand that the control supports, waiting for it.
function Act([string]$Pattern) {
    $deadline = (Get-Date).AddSeconds(8)
    do {
        $target = Find $Pattern
        if ($target) {
            $control = $null
            if ($target.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$control)) {
                $control.Expand(); Start-Sleep -Milliseconds 800; return
            }
            if ($target.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$control)) {
                $control.Select(); Start-Sleep -Milliseconds 800; return
            }
            if ($target.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$control)) {
                $control.Invoke(); Start-Sleep -Milliseconds 800; return
            }
        }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $deadline)
    throw "No control matches '$Pattern'."
}
function Menu([string]$Bar, [string]$Item) {
    Act $Bar
    Act $Item
}
# Closes menus, foldouts and dialogs. Dialog buttons are only taken below the title bar, so the
# window's own Close button is never pressed.
function Reset-Desktop {
    foreach ($attempt in 1..3) {
        $collapsed = $false
        foreach ($control in $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition)) {
            $state = $null
            if ($control.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$state) -and
                $state.Current.ExpandCollapseState -eq 'Expanded') {
                try { $state.Collapse(); $collapsed = $true } catch {}
            }
        }
        $dismiss = Find 'Cancel' -BelowTitleBar
        if (-not $dismiss) { $dismiss = Find 'Close' -BelowTitleBar }
        if ($dismiss) {
            $dismiss.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
            Start-Sleep -Milliseconds 600
        } elseif (-not $collapsed) {
            return
        }
        Start-Sleep -Milliseconds 400
    }
}
function Save([string]$Name) {
    $rect = New-Object CaptureDesktop+Rect
    [void][CaptureDesktop]::DwmGetWindowAttribute($handle, 9, [ref]$rect, 16)
    $bitmap = New-Object System.Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bitmap.Size)
    $bitmap.Save((Join-Path $Out "$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose()
    $bitmap.Dispose()
    Write-Output "captured $Name"
}

# GitHub Desktop's Windows names for the surfaces in windows-capture-surfaces.ps1.
$surfaces = [ordered]@{
    'changes'                = { Act 'Changes*' }
    'history'                = { Act 'History' }
    'branches-foldout'       = { Act 'Current branch*' }
    'repository-list'        = { Act 'Current repository*' }
    'file-menu'              = { Act 'File' }
    'repository-menu'        = { Act 'Repository' }
    'preferences-accounts'   = { Menu 'File' 'Options*'; Act 'Accounts' }
    'preferences-appearance' = { Menu 'File' 'Options*'; Act 'Appearance' }
    'preferences-prompts'    = { Menu 'File' 'Options*'; Act 'Prompts' }
    'repository-settings'    = { Menu 'Repository' 'Repository settings*' }
    'ignored-files'          = { Menu 'Repository' 'Repository settings*'; Act 'Ignored files' }
    'merge-dialog'           = { Menu 'Branch' 'Merge into current branch*' }
    'clone-dialog'           = { Menu 'File' 'Clone repository*' }
    'create-dialog'          = { Menu 'File' 'New repository*' }
    'about'                  = { Menu 'Help' 'About GitHub Desktop*' }
}
foreach ($name in $surfaces.Keys) {
    try {
        Reset-Desktop
        & $surfaces[$name]
        Start-Sleep -Milliseconds 2000
        Save $name
    } catch {
        Write-Warning "skipped ${name}: $($_.Exception.Message)"
    }
}
Reset-Desktop
Act 'Changes*'
