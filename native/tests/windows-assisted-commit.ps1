[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$ScratchRoot,
    [Parameter(Mandatory)][string]$Git,
    [switch]$CopilotTransport,
    [switch]$Suggestions
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $ScratchRoot).ProviderPath
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$profile = Join-Path $root 'profile'
$copilotRuns = Join-Path $profile 'cache/copilot-runs'
$repo = Join-Path $root 'repo'
$mode = Join-Path $root 'mode'
$requests = Join-Path $root 'requests.log'
if ($Suggestions -and !$CopilotTransport) { throw 'Suggestions requires the SDK transport fixture.' }
if (Test-Path -LiteralPath $repo) { throw 'Use a fresh fixture directory.' }
$env:TEMP = $root
$env:TMP = $root
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_CONFIG_GLOBAL = 'NUL'
$env:GIT_OPTIONAL_LOCKS = '0'

function Invoke-Git {
    $result = & $Git -C $repo @args
    if ($LASTEXITCODE) { throw "Git fixture command failed: $args" }
    $result
}

New-Item -ItemType Directory -Path $repo | Out-Null
Invoke-Git init --quiet -b main
Invoke-Git config --local user.name 'Fixture'
Invoke-Git config --local user.email 'fixture@example.invalid'
Invoke-Git config --local commit.gpgsign false
Invoke-Git config --local core.autocrlf false
Invoke-Git config --local core.hooksPath fixture-no-hooks
foreach ($name in '1-first.txt', '2-second.txt') {
    Set-Content -LiteralPath (Join-Path $repo $name) -Value 'Base'
}
Invoke-Git add -- .
Invoke-Git commit --quiet -m Base
Set-Content -LiteralPath (Join-Path $repo '1-first.txt') -Value 'First selected text'
Set-Content -LiteralPath (Join-Path $repo '2-second.txt') -Value 'Second selected text'
Set-Content -LiteralPath $mode -Value 'valid'
$tip = Invoke-Git rev-parse HEAD
$index = Join-Path $repo '.git/index'
$indexSum = (Get-FileHash -LiteralPath $index).Hash

function Assert-Unchanged {
    if ((Invoke-Git rev-parse HEAD) -ne $tip -or (Get-FileHash -LiteralPath $index).Hash -ne $indexSum) {
        throw 'Review or decline changed the branch or index.'
    }
    foreach ($name in 'index.lock', 'desktop-native-index-recovery') {
        if (Test-Path -LiteralPath (Join-Path $repo ".git/$name")) {
            throw "A cancelled or rejected plan left $name."
        }
    }
}

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$element = [Windows.Automation.AutomationElement]
$descendants = [Windows.Automation.TreeScope]::Descendants
$helpers = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows-preview.ps1') -Raw
$first = $helpers.IndexOf('function Wait-For')
$last = $helpers.IndexOf('function Has-Exited')
. ([ScriptBlock]::Create($helpers.Substring($first, $last - $first).Replace('.AddSeconds(8)', '.AddSeconds(25)')))

function Start-Proposal {
    Invoke-Control 'Propose commits' 'assisted-commit'
    $null = Control 'Review proposal request'
    Invoke-Control 'Request proposal' 'request-assisted-plan'
}

$options = @('--profile', "`"$profile`"", '--git', "`"$Git`"", '--open', "`"$repo`"")
if ($CopilotTransport) {
    $runtime = Join-Path $root 'copilot-fixture.exe'
    Add-Type -Path (Join-Path $PSScriptRoot 'copilot-transport-fixture.cs') -ReferencedAssemblies 'System.Web.Extensions' `
        -OutputAssembly $runtime -OutputType ConsoleApplication
    $env:DESKTOP_NATIVE_COPILOT_TOKEN = 'controlled-copilot-token'
    $env:GH_TOKEN = 'ambient-token-must-not-inherit'
    $options += @('--copilot-cli', "`"$runtime`"", '--copilot-account', 'fixture-account')
} else {
    $options += @('--assisted-fixture', "`"$root`"")
}
$process = Start-Process -FilePath $exe -ArgumentList $options -WorkingDirectory $root -PassThru -WindowStyle Normal `
    -RedirectStandardError (Join-Path $root 'app.err') -RedirectStandardOutput (Join-Path $root 'app.out')
try {
    $window = Window-Of $process
    Invoke-Control 'Continue locally'
    Invoke-Control 'Continue'
    Invoke-Control 'Keep reporting off'
    Invoke-Control 'Finish local setup'
    Invoke-Control 'Propose commits' 'assisted-commit'
    $null = Control 'Review proposal request'
    if ($CopilotTransport) {
        $null = Wait-For 'provider account and selected scope in consent' {
            $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.Name -match '(?s)GitHub Copilot \(@fixture-account\).*selected changed text' } |
                Select-Object -First 1
        }
    }
    Invoke-Control 'Cancel' 'dialog-close'
    if ((Test-Path -LiteralPath $requests) -or (Test-Path -LiteralPath (Join-Path $root 'runtime-started'))) {
        throw 'Declining consent called the provider.'
    }
    Assert-Unchanged

    if ($Suggestions) {
        $draft = Control 'Commit summary'
        $value = $draft.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
        $value.SetValue('Existing draft stays local')
        Invoke-Control 'Suggest commit message' 'suggest-commit-message'
        $null = Control 'Request Copilot suggestion'
        Invoke-Control 'Request suggestion' 'request-copilot-suggestion'
        $null = Control 'Review commit message'
        $null = Control 'Suggested test message'
        Assert-Unchanged
        Invoke-Control 'Cancel' 'dialog-close'
        $draft = Control 'Commit summary'
        $value = $draft.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
        if ($value.Current.Value -ne 'Existing draft stays local') { throw 'Declining a message changed the draft.' }
        Invoke-Control 'Suggest commit message' 'suggest-commit-message'
        Invoke-Control 'Request suggestion' 'request-copilot-suggestion'
        $null = Control 'Review commit message'
        Invoke-Control 'Use in draft' 'use-suggested-message'
        $null = Wait-For 'suggested draft text' {
            $control = Find-Control 'Commit summary'
            $pattern = $null
            $control -and $control.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$pattern) -and
                $pattern.Current.Value -eq 'Suggested test message'
        }
        Assert-Unchanged
        if ((Get-Content -LiteralPath (Join-Path $root 'model-request.json') -Raw) -match 'Existing draft stays local') {
            throw 'The commit draft was sent to the provider.'
        }
    }

    if (!$CopilotTransport) {
        Set-Content -LiteralPath $mode -Value 'wait'
        Start-Proposal
        $null = Wait-For 'pending fixture provider request' { Test-Path -LiteralPath $requests }
        Invoke-Control 'Cancel' 'dialog-close'
        $null = Wait-For 'provider cancellation' { Test-Path -LiteralPath (Join-Path $root 'cancelled') }
        Assert-Unchanged

        foreach ($case in @(
            @{ Mode = 'malformed'; Message = 'The provider returned a malformed assisted plan.' },
            @{ Mode = 'stale'; Message = 'The assisted plan belongs to a different selection.' },
            @{ Mode = 'duplicate'; Message = 'The assisted plan assigns the same change more than once.' },
            @{ Mode = 'incomplete'; Message = 'The assisted plan omits part of the selected changes.' }
        )) {
            Set-Content -LiteralPath $mode -Value $case.Mode
            Start-Proposal
            $null = Control $case.Message
            Assert-Unchanged
        }
    }
    if ($CopilotTransport) {
        Set-Content -LiteralPath $mode -Value 'wait-plan'
        Start-Proposal
        $null = Wait-For 'a pending real SDK planner request' { Test-Path -LiteralPath (Join-Path $root 'waiting-plan') }
        foreach ($id in 'current-repository', 'commit-local') {
            $control = Find-Control '' $id
            if (!$control -or $control.Current.IsEnabled) { throw "The pending plan left $id available." }
        }
        Invoke-Control 'Cancel' 'dialog-close'
        Assert-Unchanged
        Set-Content -LiteralPath $mode -Value 'uncertain'
        Start-Proposal
        $null = Wait-For 'review of the single fallback commit' {
            $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.Name -match '(?s)one commit covering the selection.*Reviewed fallback commit.*1-first.txt.*2-second.txt' } |
                Select-Object -First 1
        }
        Assert-Unchanged
        Invoke-Control 'Cancel' 'dialog-close'
    }

    Set-Content -LiteralPath $mode -Value 'valid'
    Start-Proposal
    $null = Control 'Review proposed commits'
    $null = Wait-For 'ordered titles and paths in the proposal review' {
        $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
            Where-Object { $_.Current.Name -match '(?s)1\. First proposed commit.*1-first\.txt.*2\. Second proposed commit.*2-second\.txt' } |
            Select-Object -First 1
    }
    Assert-Unchanged
    Invoke-Control 'Cancel' 'dialog-close'
    Assert-Unchanged
    Start-Proposal
    $null = Control 'Review proposed commits'
    Assert-Unchanged
    Invoke-Control 'Apply proposed commits' 'confirm-local-action'
    $null = Control 'Saved 2 assisted commits locally.'
    $subjects = @(Invoke-Git log -3 --format=%s)
    if (($subjects -join '|') -ne 'Second proposed commit|First proposed commit|Base' -or
        (Invoke-Git status --porcelain) -or
        (Invoke-Git diff-tree --no-commit-id --name-only -r 'HEAD^') -ne '1-first.txt' -or
        (Invoke-Git diff-tree --no-commit-id --name-only -r HEAD) -ne '2-second.txt') {
        throw 'Apply did not create the reviewed ordered trees and messages.'
    }
    if ($CopilotTransport) {
        $model = Get-Content -LiteralPath (Join-Path $root 'model-request.json') -Raw | ConvertFrom-Json
        $promptText = $model.params.prompt
        if ($promptText -notmatch 'First selected text' -or $promptText -notmatch 'Second selected text' -or
            $promptText -match '1-first\.txt|2-second\.txt|controlled-copilot-token|ambient-token-must-not-inherit') {
            throw 'The Copilot transport received unexpected data.'
        }
        $create = Get-Content -LiteralPath (Join-Path $root 'session-create.json') -Raw | ConvertFrom-Json
        if ($create.params.enableConfigDiscovery -ne $false -or @($create.params.tools.availableTools).Count -ne 0) {
            throw 'The Copilot session did not disable discovery and tools.'
        }
        if (Get-ChildItem -LiteralPath $copilotRuns -Directory -Filter 'desktop-native-copilot-*') {
            throw 'A completed Copilot run left private working state.'
        }
        Write-Output 'PASS normal Windows build used the SDK process after consent, reviewed selected-only output, and applied two commits.'
    } else {
        foreach ($line in Get-Content -LiteralPath $requests) {
            if ($line -notmatch '^\d+ change-1 change-2$') {
                throw 'The controlled provider received data outside the opaque ID contract.'
            }
        }
        Write-Output 'PASS Windows Changes consent, request cancellation, malformed plans, decline, ordered review and explicit apply.'
    }
    if ($Suggestions) {
        $paths = @('1-first.txt', '2-second.txt', '3-omitted.txt')
        Set-Content -LiteralPath (Join-Path $repo $paths[2]) -Value 'Third base'
        Invoke-Git add -- $paths[2]
        Invoke-Git commit --quiet -m 'Third base'
        Invoke-Git branch incoming
        for ($position = 0; $position -lt $paths.Count; $position++) {
            Set-Content -LiteralPath (Join-Path $repo $paths[$position]) -Value "Current-side sentinel $position"
        }
        Invoke-Git commit --quiet -am 'Current side'
        Invoke-Git switch --quiet incoming
        for ($position = 0; $position -lt $paths.Count; $position++) {
            Set-Content -LiteralPath (Join-Path $repo $paths[$position]) -Value "Incoming-side sentinel $position"
        }
        Invoke-Git commit --quiet -am 'Incoming side'
        Invoke-Git switch --quiet main
        $prior = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & $Git -C $repo merge incoming 2>&1 | Out-Null
        $merge = $LASTEXITCODE
        $ErrorActionPreference = $prior
        if ($merge -ne 1) { throw 'Could not prepare a merge conflict.' }
        $tip = Invoke-Git rev-parse HEAD
        $indexSum = (Get-FileHash -LiteralPath $index).Hash
        $original = @{}
        foreach ($name in $paths) {
            $original[$name] = (Get-FileHash -LiteralPath (Join-Path $repo $name)).Hash
        }
        function Assert-ConflictFilesUnchanged([string[]]$Names) {
            foreach ($name in $Names) {
                if ((Get-FileHash -LiteralPath (Join-Path $repo $name)).Hash -ne $original[$name]) {
                    throw "Unexpected working-file change to $name."
                }
            }
        }
        Set-Content -LiteralPath $mode -Value 'wait-conflict'
        Invoke-Control 'Suggest conflict resolutions' 'suggest-all-conflicts'
        Invoke-Control 'Request suggestion' 'request-copilot-suggestion'
        $null = Wait-For 'a pending conflict suggestion' { Test-Path -LiteralPath (Join-Path $root 'waiting-conflict') }
        Invoke-Control 'Cancel' 'dialog-close'
        $null = Wait-For 'the cancelled Copilot process to stop' {
            !(Get-ChildItem -LiteralPath $copilotRuns -Directory -Filter 'desktop-native-copilot-*')
        }
        Assert-Unchanged
        Assert-ConflictFilesUnchanged $paths
        Set-Content -LiteralPath $mode -Value 'selective-conflicts'
        Invoke-Control 'Suggest conflict resolutions' 'suggest-all-conflicts'
        Invoke-Control 'Request suggestion' 'request-copilot-suggestion'
        $null = Control 'Review conflict suggestions'
        $model = Get-Content -LiteralPath (Join-Path $root 'model-request.json') -Raw | ConvertFrom-Json
        $conflictPayload = ($model.params.prompt -split "\n\n", 2)[1] | ConvertFrom-Json
        if (@($conflictPayload.files).Count -ne 3 -or $model.params.prompt -match '1-first\.txt|2-second\.txt|3-omitted\.txt') {
            throw 'The SDK did not send the three conflicts under opaque file IDs.'
        }
        $apply = Find-Control '' 'confirm-local-action'
        if (!$apply -or $apply.Current.IsEnabled) { throw 'The batch offered to apply files before selection.' }
        $omitted = Find-Control '' 'include-conflict-suggestion-2'
        if (!$omitted -or $omitted.Current.IsEnabled -or $omitted.Current.Name -notmatch '3-omitted.txt') {
            throw 'The omitted file was not shown as unavailable for selection.'
        }
        Invoke-Control 'Preview second resolution' 'preview-conflict-suggestion-1'
        $null = Wait-For 'the second file preview bound to its own proposal' {
            $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.Name -match 'Combined fixture resolution 2' } |
                Select-Object -First 1
        }
        $firstChoice = (Control 'Apply 1-first.txt').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
        $firstChoice.Toggle()
        $firstChoice.Toggle()
        $secondChoice = (Control 'Apply 2-second.txt').GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
        $secondChoice.Toggle()
        Assert-Unchanged
        Assert-ConflictFilesUnchanged $paths
        Invoke-Control 'Apply selected resolutions' 'confirm-local-action'
        $null = Wait-For 'only the second file was resolved' {
            (Get-Content -LiteralPath (Join-Path $repo $paths[1]) -Raw).Trim() -eq 'Combined fixture resolution 2'
        }
        Assert-Unchanged
        Assert-ConflictFilesUnchanged @($paths[0], $paths[2])
        if (!(Test-Path -LiteralPath (Join-Path $repo '.git/MERGE_HEAD'))) { throw 'Assistance ended the merge.' }
        if (Test-Path -LiteralPath (Join-Path $root 'unexpected-method')) { throw 'The SDK fixture saw an unexpected method.' }
        Write-Output 'PASS multi-file conflict review paired reversed suggestions with the right files and applied only the selected resolution.'

        Add-Type -AssemblyName System.Windows.Forms
        $keyboard = New-Object -ComObject WScript.Shell
        function Send-AppShortcut([string]$Shortcut) {
            if (!$keyboard.AppActivate($process.Id)) { throw 'The test app could not receive the shortcut.' }
            [System.Windows.Forms.SendKeys]::SendWait($Shortcut)
        }
        function Open-ConflictPreference {
            Invoke-Control 'Menu' 'application-menu'
            Invoke-Control 'Preferences' 'menu-prefs'
            $null = Control 'Preferences'
            $toggle = Wait-For 'the Integrations controls' {
                $item = Find-Control 'Always use Copilot for conflict suggestions'
                if ($item) { return $item }
                $tab = Find-Control 'Integrations'
                $selection = $null
                if ($tab -and $tab.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selection)) {
                    $selection.Select()
                }
            }
            $toggle.GetCurrentPattern(
                [Windows.Automation.TogglePattern]::Pattern
            )
        }
        $pending = Join-Path $root 'waiting-conflict'
        Remove-Item -LiteralPath $pending -ErrorAction SilentlyContinue
        Set-Content -LiteralPath $mode -Value 'wait-conflict'
        $null = Open-ConflictPreference
        $null = Wait-For 'quota from the controlled SDK peer' {
            $reported = $window.FindAll($descendants, [Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.Name -like '*premium interactions: 40% remaining*' } |
                Select-Object -First 1
            if ($reported) { return $reported }
            $refresh = Find-Control '' 'refresh-copilot-quota'
            $invoke = $null
            if ($refresh -and $refresh.Current.IsEnabled -and $refresh.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
                $invoke.Invoke()
            }
        }
        $preference = (Control 'Always use Copilot for conflict suggestions').GetCurrentPattern(
            [Windows.Automation.TogglePattern]::Pattern
        )
        if ($preference.Current.ToggleState -ne [Windows.Automation.ToggleState]::Off) {
            throw 'Conflict assistance should require consent on a new profile.'
        }
        $preference.Toggle()
        Invoke-Control 'Close' 'dialog-close'
        $null = Wait-For 'an automatic request for the active conflict step' { Test-Path -LiteralPath $pending }
        if (Find-Control '' 'request-copilot-suggestion') { throw 'The opted-in request asked for consent again.' }
        Invoke-Control 'Cancel' 'dialog-close'
        $null = Wait-For 'the automatic request to cancel' {
            !(Get-ChildItem -LiteralPath $copilotRuns -Directory -Filter 'desktop-native-copilot-*')
        }
        Remove-Item -LiteralPath $pending
        $refreshProbe = Join-Path $repo 'zz-refresh-probe.txt'
        Set-Content -LiteralPath $refreshProbe -Value 'Refresh probe'
        Send-AppShortcut '{F5}'
        $null = Control 'Include zz-refresh-probe.txt in commit'
        if ((Test-Path -LiteralPath $pending) -or (Find-Control '' 'copilot-suggestion-working')) {
            throw 'Refreshing restarted the cancelled suggestion.'
        }
        Remove-Item -LiteralPath $refreshProbe
        Assert-Unchanged
        Assert-ConflictFilesUnchanged @($paths[0], $paths[2])

        $preference = Open-ConflictPreference
        if ($preference.Current.ToggleState -ne [Windows.Automation.ToggleState]::On) {
            throw 'The profile lost its conflict assistance preference.'
        }
        $preference.Toggle()
        Invoke-Control 'Close' 'dialog-close'
        Invoke-Control 'Suggest conflict resolutions' 'suggest-all-conflicts'
        $null = Control 'Request suggestion'
        if (Test-Path -LiteralPath $pending) { throw 'Revoked consent still sent conflict content.' }
        Invoke-Control 'Cancel' 'dialog-close'
        Write-Output 'PASS always-use consent started review only, did not repeat after cancel, and could be revoked.'

        Remove-Item -LiteralPath $pending -ErrorAction SilentlyContinue
        Set-Content -LiteralPath $mode -Value 'wait-conflict'
        Invoke-Control 'Suggest conflict resolutions' 'suggest-all-conflicts'
        Invoke-Control 'Request suggestion' 'request-copilot-suggestion'
        $null = Wait-For 'an active Copilot request before restart' { Test-Path -LiteralPath $pending }
        $activeRun = Get-ChildItem -LiteralPath $copilotRuns -Directory -Filter 'desktop-native-copilot-*'
        if (@($activeRun).Count -ne 1) { throw 'Expected one private runtime directory.' }
        $owner = @(Get-Content -LiteralPath (Join-Path $activeRun.FullName 'runtime-owner'))
        $childId = [int]$owner[1]
        Stop-Process -InputObject $process -Force
        if (!$process.WaitForExit(10000)) { throw 'The disposable app did not exit.' }
        $null = Wait-For 'the isolated SDK process to exit with its owner' {
            !(Get-Process -Id $childId -ErrorAction SilentlyContinue)
        }
        if (!(Test-Path -LiteralPath $activeRun.FullName)) { throw 'The force-exit fixture lost its pending cleanup state.' }
        $process = Start-Process -FilePath $exe -ArgumentList $options -WorkingDirectory $root -PassThru -WindowStyle Normal -RedirectStandardError (Join-Path $root 'restart.err') -RedirectStandardOutput (Join-Path $root 'restart.out')
        $window = Window-Of $process
        $null = Wait-For 'startup cleanup of the inactive SDK run' { !(Test-Path -LiteralPath $activeRun.FullName) }
        Assert-Unchanged
        Write-Output 'PASS reopening the profile cleaned up the inactive Copilot run after forced exit.'

    }
} finally {
    $process.Refresh()
    if (!$process.HasExited) {
        Stop-Process -InputObject $process -Force
        [void]$process.WaitForExit(10000)
    }
}
