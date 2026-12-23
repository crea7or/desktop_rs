[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$ScratchRoot,
    # Multiplies every wait, for slower machines such as CI runners starting a cold executable.
    [ValidateRange(1, 10)][int]$TimeoutScale = 1
)

$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$root = (Resolve-Path -LiteralPath $ScratchRoot).ProviderPath
$profile = Join-Path $root 'process-profile'
if (Test-Path -LiteralPath $profile) { throw 'Use a fresh test directory.' }
$oldTemp = $env:TEMP
$oldTmp = $env:TMP
$env:TEMP = $root
$env:TMP = $root
$processes = [Collections.Generic.List[Diagnostics.Process]]::new()

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants

function Start-Preview {
    param([string]$Label, [string[]]$Options = @(), [switch]$Visible)
    $windowStyle = if ($Visible) { 'Normal' } else { 'Hidden' }
    $commandLine = @('--profile', ('"' + $profile + '"'), '--exercise-simulated') + $Options
    $process = Start-Process -FilePath $exe -ArgumentList $commandLine -WorkingDirectory $root `
        -WindowStyle $windowStyle -PassThru -RedirectStandardError (Join-Path $root "$Label.err") `
        -RedirectStandardOutput (Join-Path $root "$Label.out")
    $processes.Add($process)
    $process
}

function Wait-For {
    param([string]$Description, [scriptblock]$Condition)
    $deadline = (Get-Date).AddSeconds(8 * $TimeoutScale)
    do {
        $result = & $Condition
        if ($result) { return $result }
        Start-Sleep -Milliseconds 40
    } while ((Get-Date) -lt $deadline)
    if (Get-Variable -Name window -ErrorAction SilentlyContinue) {
        $controls = $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { "$($_.Current.AutomationId) | $($_.Current.Name) | enabled=$($_.Current.IsEnabled)" }
        Write-Information ($controls -join [Environment]::NewLine) -InformationAction Continue
    }
    throw "Timed out waiting for $Description."
}

function Find-Control {
    param([string]$Name, [string]$Id)
    $property = if ($Id) {
        [Windows.Automation.PropertyCondition]::new($element::AutomationIdProperty, $Id)
    } else {
        [Windows.Automation.PropertyCondition]::new($element::NameProperty, $Name)
    }
    $window.FindFirst($descendants, $property)
}

function Control {
    param([string]$Name)
    Wait-For $Name { Find-Control $Name }
}

function Expand-Control {
    param([string]$Name, [string]$Id)
    $pattern = Wait-For "expandable $Name" {
        $target = Find-Control $Name $Id
        $expandable = $null
        if ($target -and $target.Current.IsEnabled -and $target.TryGetCurrentPattern(
            [Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expandable
        )) { $expandable }
    }
    $pattern.Expand()
}

function Invoke-Control {
    param([string]$Name, [string]$Id)
    $pattern = Wait-For "invokable $Name" {
        $target = Find-Control $Name $Id
        $invokable = $null
        if ($target -and $target.Current.IsEnabled -and $target.TryGetCurrentPattern(
            [Windows.Automation.InvokePattern]::Pattern, [ref]$invokable
        )) { $invokable }
    }
    $pattern.Invoke()
}

function Select-Control {
    param([string]$Name)
    $pattern = Wait-For "selectable $Name" {
        $target = Find-Control $Name
        $selectable = $null
        if ($target -and $target.Current.IsEnabled -and $target.TryGetCurrentPattern(
            [Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectable
        )) { $selectable }
    }
    $pattern.Select()
}

function Choose-Control {
    param([string]$Name)
    $target = Wait-For "enabled $Name" {
        $found = Find-Control $Name
        if ($found -and $found.Current.IsEnabled) { $found }
    }
    $pattern = $null
    if ($target.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
        $pattern.Select()
    } elseif ($target.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
    } else {
        $target.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    }
}

function Assert-Chosen {
    param([string]$Name)
    [void](Wait-For "$Name chosen" {
        $target = Find-Control $Name
        $pattern = $null
        if ($target -and $target.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern) -and $pattern.Current.IsSelected) { return $target }
        if ($target -and $target.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern) -and $pattern.Current.ToggleState -eq [Windows.Automation.ToggleState]::On) { return $target }
    })
}

function Window-Of {
    param([Diagnostics.Process]$Process)
    # The process also owns a visible ConPTY console window, which MainWindowHandle can
    # return instead of the app window: look for GPUI's window class.
    $owned = [Windows.Automation.AndCondition]::new(
        [Windows.Automation.PropertyCondition]::new($element::ProcessIdProperty, $Process.Id),
        [Windows.Automation.PropertyCondition]::new($element::ClassNameProperty, 'Zed::Window'))
    # Resolve the window again until it exposes content: an element resolved before GPUI
    # registers its accessibility provider comes from the default window proxy and never
    # gains children.
    Wait-For 'native window' {
        if ($Process.HasExited) { throw "Native process exited early: $($Process.ExitCode)." }
        $found = $element::RootElement.FindFirst([Windows.Automation.TreeScope]::Children, $owned)
        if ($found -and $found.FindFirst($descendants, [Windows.Automation.Condition]::TrueCondition)) { $found }
    }
}

function Has-Exited {
    param([Diagnostics.Process]$Process, [int]$Expected = 0)
    if (!$Process.WaitForExit(8000 * $TimeoutScale) -or $Process.ExitCode -ne $Expected) {
        throw "Unexpected native process termination, expected exit $Expected."
    }
}

try {
    Has-Exited (Start-Preview 'install' @('--check-install'))
    $owner = Start-Preview 'first' @('--exercise-startup-delay', '--exercise-quit') -Visible
    $log = Join-Path $profile 'diagnostics.log'
    [void](Wait-For 'profile lease' { (Test-Path -LiteralPath $log) -and (Select-String -LiteralPath $log '^profile_owner_acquired$' -Quiet) })
    $client = Start-Preview 'during-startup'
    Has-Exited $client
    $window = Window-Of $owner
    [void](Control 'Window activated by another invocation')
    if (@(Select-String -LiteralPath $log '^activation_show_window$').Count -ne 1) {
        throw 'Startup activation was not delivered exactly once.'
    }
    Write-Output 'PASS startup activation and installed resource lookup'

    Invoke-Control 'Skip this step' 'welcome-skip'
    Invoke-Control 'Finish' 'identity-next'
    # The foundation demo serves in-memory repositories through the real services.
    Invoke-Control 'Choose a recent repository.' 'choose-demo'
    Select-Control 'Second project'
    $toggle = (Wait-For 'include all checkbox' { Find-Control '' 'include-visible' }).GetCurrentPattern(
        [Windows.Automation.TogglePattern]::Pattern)
    $states = [Windows.Automation.ToggleState]
    [void](Wait-For 'all files included' { $toggle.Current.ToggleState -eq $states::On })
    (Find-Control '' 'include-change-1').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    [void](Wait-For 'mixed checkbox' { $toggle.Current.ToggleState -eq $states::Indeterminate })
    $toggle.Toggle()
    [void](Wait-For 'checked checkbox' { $toggle.Current.ToggleState -eq $states::On })
    $null = Control 'Commit summary'
    $null = Control 'Commit description'
    Invoke-Control 'main' 'current-branch'
    Select-Control 'integration'
    $null = Control 'Switch to integration and carry working changes if Git can keep them.'
    Invoke-Control 'Cancel' 'dialog-close'
    $prefix = [Windows.Automation.AutomationElement]::NameProperty
    $visibleRows = @($window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object {
            # Rows can be recycled while the list is read; skip elements that vanish.
            try { $_.GetCurrentPropertyValue($prefix) -like 'Untracked*fixture-*.txt' } catch { $false }
        })
    if ($visibleRows.Count -lt 2 -or $visibleRows.Count -ge 1000) {
        throw "Expected a virtualized subset of 1,000 rows, observed $($visibleRows.Count)."
    }
    Select-Control 'History'
    $null = Control 'Describe the example'
    Select-Control 'Graph'
    $null = Control 'Describe the example, checked out, main, prototype, Mona Lisa'
    $null = Control 'Add the example files, Mona Lisa, integration splits off here'
    Select-Control 'Changes'
    $null = Control 'Commit summary'
    Invoke-Control 'Second project' 'current-repository'
    Select-Control 'Unavailable project'
    $null = Control 'Action could not be completed'
    $null = Control 'The simulated repository is unavailable. Select another repository or retry.'
    Invoke-Control 'Close' 'dialog-close'
    Write-Output "PASS onboarding, repository, branch, $($visibleRows.Count) exposed rows of 1,000, tabs, form, mixed toggle, branch confirmation and error dialog"

    Expand-Control 'File' 'menu-bar-file'
    Invoke-Control 'Options…'
    Select-Control 'Appearance'
    Assert-Chosen 'Theme: System'
    Choose-Control 'Theme: Dark'
    Assert-Chosen 'Theme: Dark'
    Invoke-Control 'Save' 'save-preferences'
    Write-Output 'PASS changed theme in Options'
    Expand-Control 'File' 'menu-bar-file'
    Invoke-Control 'Quit' 'menu-quit'
    $null = Control 'Quit Desktop Native?'
    Has-Exited (Start-Preview 'during-quit')
    Invoke-Control 'Cancel' 'dialog-close'
    if ($owner.HasExited -or @(Select-String -LiteralPath $log '^activation_show_window$').Count -ne 2) {
        throw 'Cancel quit did not retain the original owner and route one activation.'
    }

    Stop-Process -Id $owner.Id -Force
    $owner.WaitForExit()
    $restart = Start-Preview 'restart' -Visible
    $window = Window-Of $restart
    $null = Control "Let's get started!"
    Expand-Control 'File' 'menu-bar-file'
    Invoke-Control 'Options…'
    Select-Control 'Appearance'
    Assert-Chosen 'Theme: Dark'
    Invoke-Control 'Reset this section'
    Assert-Chosen 'Theme: System'
    Invoke-Control 'Save' 'save-preferences'
    Invoke-Control 'Choose a recent repository.' 'choose-demo'
    Select-Control 'Example project'
    Expand-Control 'File' 'menu-bar-file'
    Invoke-Control 'Quit' 'menu-quit'
    Has-Exited $restart
    if (@(Select-String -LiteralPath $log '^profile_owner_acquired$').Count -ne 2) {
        throw 'Abrupt owner recovery elected an unexpected number of owners.'
    }
    Has-Exited (Start-Preview 'graphics-injected' @('--simulate-graphics-failure')) 1
    if (!(Select-String -LiteralPath $log '^startup_graphics_unavailable injected=true$' -Quiet)) {
        throw 'The injected graphics error was not diagnosed.'
    }
    Write-Output 'PASS activation during quit, cancellation, abrupt exit recovery, restart and injected graphics diagnostic'
} finally {
    foreach ($process in $processes) {
        $process.Refresh()
        if (!$process.HasExited -and $process.Path -eq $exe) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            [void]$process.WaitForExit(3000)
        }
        $process.Dispose()
    }
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
}
