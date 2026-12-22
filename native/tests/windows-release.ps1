[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CandidateDirectory,
    [Parameter(Mandatory)][string]$ScratchRoot,
    [Parameter(Mandatory)][string]$Electron,
    [switch]$ExerciseWindow,
    [switch]$ExerciseLinks
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$candidate = (Resolve-Path -LiteralPath $CandidateDirectory).ProviderPath
$parent = (Resolve-Path -LiteralPath $ScratchRoot).ProviderPath
$root = Join-Path $parent ('release-test-' + [guid]::NewGuid().ToString('N'))
New-Item -Path $root -ItemType Directory | Out-Null
$installer = Join-Path $candidate 'install-native.ps1'
$archive = @(Get-ChildItem -LiteralPath $candidate -Filter 'desktop-native-*-preview.zip')
if ($archive.Count -ne 1) { throw 'Expected exactly one preview ZIP in the candidate directory.' }
$archive = $archive[0].FullName
$hash = (Get-FileHash -LiteralPath $archive).Hash
$install = Join-Path $root 'installed'
$shortcuts = Join-Path $root 'shortcuts'
$profile = Join-Path $root 'native-profile'
$exe = Join-Path $install 'desktop-native.exe'
$icon = Join-Path $install 'resources/refresh.svg'
$shortcut = Join-Path $shortcuts 'Desktop Native.lnk'
$fixture = Join-Path $PSScriptRoot 'legacy-profile-fixture.cjs'
$exporter = Join-Path $PSScriptRoot '../packaging/windows/legacy-profile-export.js'
$oldTemp = $env:TEMP
$oldTmp = $env:TMP
$env:TEMP = $root
$env:TMP = $root
$window = $null
$server = $null
$handler = 'HKCU:\Software\Classes\desktop-native'

function Require([bool]$Condition, [string]$Message) {
    if (!$Condition) { throw $Message }
}

function Reject([scriptblock]$Action, [string]$Message, [string]$Pattern) {
    try { & $Action } catch {
        if ($Pattern -and $_.Exception.Message -notmatch $Pattern) { throw }
        Write-Host "Rejected $Message."
        return
    }
    throw "Expected rejection of $Message."
}

function Run-Program([string]$Program, [string[]]$Arguments, [int]$Expected = 0) {
    $argumentsQuoted = $Arguments | ForEach-Object { '"' + $_ + '"' }
    $process = Start-Process -FilePath $Program -ArgumentList $argumentsQuoted -WorkingDirectory $root -WindowStyle Hidden -PassThru
    try {
        if (!$process.WaitForExit(90000)) {
            Stop-Process -InputObject $process -Force
            throw "Timed out running $(Split-Path $Program -Leaf)."
        }
        Require ($process.ExitCode -eq $Expected) "Expected exit $Expected from $(Split-Path $Program -Leaf), got $($process.ExitCode)."
    } finally { $process.Dispose() }
}

function Run-Git([string[]]$Arguments) {
    & $git @Arguments
    Require ($LASTEXITCODE -eq 0) "Bundled Git failed: $Arguments"
}

function Change-Manifest([string]$Path, [scriptblock]$Change) {
    Copy-Item -LiteralPath $archive -Destination $Path
    $zip = [IO.Compression.ZipFile]::Open($Path, [IO.Compression.ZipArchiveMode]::Update)
    try {
        $entry = $zip.GetEntry('package-manifest.json')
        $reader = [IO.StreamReader]::new($entry.Open())
        try { $manifest = $reader.ReadToEnd() | ConvertFrom-Json } finally { $reader.Dispose() }
        & $Change $manifest $zip
        $entry.Delete()
        $writer = [IO.StreamWriter]::new($zip.CreateEntry('package-manifest.json').Open())
        try { $writer.Write(($manifest | ConvertTo-Json -Depth 8)) } finally { $writer.Dispose() }
    } finally { $zip.Dispose() }
}

function Receipt-Version {
    (Get-Content -LiteralPath (Join-Path $install '.desktop-native-install.json') -Raw | ConvertFrom-Json).version
}

function Snapshot([string]$Directory) {
    $items = Get-ChildItem -LiteralPath $Directory -File -Recurse -Force |
        Sort-Object FullName | ForEach-Object { Get-FileHash -LiteralPath $_.FullName }
    ($items | ForEach-Object { $_.Path.Substring($Directory.Length) + ' ' + $_.Hash }) -join [Environment]::NewLine
}

function Wait-Condition([scriptblock]$Condition, [string]$Message) {
    $deadline = (Get-Date).AddSeconds(25)
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 100
    } while ((Get-Date) -lt $deadline)
    throw $Message
}

try {
    Write-Host "Disposable release fixture $root"
    $routingBefore = if (Test-Path -LiteralPath "$handler\shell\open\command") {
        (Get-Item -LiteralPath "$handler\shell\open\command").GetValue('')
    }
    $testOwnLink = $ExerciseLinks -and !(Test-Path -LiteralPath $handler)
    if ($ExerciseLinks -and !$testOwnLink) { Write-Host 'An existing protocol registration limits this run to preservation checks.' }
    Reject { & $installer -Action Install -InstallRoot $install -Archive $archive -ExpectedSha256 ('0' * 64) -NoShortcut } 'untrusted archive hash' 'archive checksum'
    & $installer -Action Install -InstallRoot $install -Archive $archive -ExpectedSha256 $hash -ShortcutDirectory $shortcuts -RegisterLinks:$testOwnLink
    if ($testOwnLink) {
        $routing = (Get-Item -LiteralPath "$handler\shell\open\command").GetValue('')
        Require ($routing -ceq ('"' + $exe + '" --link "%1"')) 'The protocol command points to an unexpected executable.'
        Reject { & (Join-Path $candidate 'register-preview-link.ps1') -Executable (Join-Path $root 'other.exe') } 'foreign protocol ownership'
    }
    $version = Receipt-Version
    Require (Test-Path -LiteralPath $shortcut) 'The per-user shortcut was not installed.'
    $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
    Require ($target -eq $exe) 'The shortcut does not point at the installed CLI.'
    $git = Join-Path $install 'resources/git/cmd/git.exe'
    Run-Git @('--version')
    $local = Join-Path $root ('r' + [char]0x00E9 + 'po')
    $remote = Join-Path $root 'remote.git'
    $linked = Join-Path $root 'linked'
    $missing = Join-Path $root 'missing'
    Run-Git @('init','-q','--initial-branch=main',$local)
    Run-Git @('init','-q','--bare','--initial-branch=main',$remote)
    Set-Content -LiteralPath (Join-Path $local 'fixture.txt') 'local content'
    Run-Git @('-C',$local,'add','fixture.txt')
    Run-Git @('-C',$local,'-c','user.name=Release Fixture','-c','user.email=fixture@example.invalid','commit','-qm','Release fixture')
    Run-Git @('-C',$local,'push',$remote,'HEAD:refs/heads/main')
    Run-Git @('-C',$local,'fetch',$remote,'refs/heads/main')
    Run-Git @('-C',$local,'worktree','add','-qb','linked',$linked)
    $repoBefore = (& $git -C $local rev-parse HEAD)

    $input = Join-Path $root 'rows.json'
    @(
        @{ id=1; path=$local; alias='Primary'; login='synthetic-account'; accountEndpoint='https://example.invalid'; workflowPreferences=@{pushAfterCommit=$true} },
        @{ id=2; path=$linked; alias='Linked'; gitDir=(Join-Path $root 'stale.git'); gitHubRepositoryID=13 },
        @{ id=3; path=$missing; alias='Missing'; missing=$true },
        @{ id=4; path=$local.ToUpperInvariant(); alias='Duplicate' },
        @{ id=5; path='\\example.invalid\share\repository'; alias='Deferred network' },
        @{ id=6; path=$root; alias='Not a worktree'; missing=$true }
    ) | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $input -Encoding utf8NoBOM
    Set-Content -LiteralPath (Join-Path $root 'legacy-fixture.html') '<!doctype html><title>Legacy migration fixture</title>'
    Run-Program $Electron @($fixture,'seed',$root,$input)
    $source = Join-Path $root 'electron-source'
    $sourceBefore = Snapshot $source
    Copy-Item -LiteralPath $source -Destination (Join-Path $root 'electron-copy') -Recurse
    $export = Join-Path $root 'legacy.json'
    Run-Program $Electron @($fixture,'export',$root,$export,$exporter)
    $raw = Get-Content -LiteralPath $export -Raw
    Require ($raw -notmatch 'synthetic-account|https://example.invalid|phase09-synthetic') 'The export included excluded account or local storage values.'
    $preview = Join-Path $root 'preview.json'
    Run-Program $exe @('--preview-legacy',$export,'--profile',$profile,'--report',$preview)
    Require (!(Test-Path -LiteralPath $profile)) 'Preview created a native profile.'
    $previewed = Get-Content -LiteralPath $preview -Raw | ConvertFrom-Json
    Require ($previewed.registrations -eq 3 -and $previewed.missing_registrations -eq 1 -and
        $previewed.imported_settings -and $previewed.existing_or_duplicate[0] -eq 4 -and
        $previewed.stale_worktree_hints[0] -eq 2 -and $previewed.omitted_associations -eq 2 -and
        $previewed.deferred_network[0] -eq 5 -and $previewed.unavailable[0] -eq 6 -and
        $previewed.omitted_workflow_state -eq 1) "Unexpected preview: $($previewed | ConvertTo-Json -Compress)"
    $import = Join-Path $root 'import.json'
    Run-Program $exe @('--import-legacy',$export,'--profile',$profile,'--report',$import)
    Require ((Get-Content -LiteralPath $import -Raw | ConvertFrom-Json).registrations -eq 3) 'Import did not register three worktrees.'
    $db = Join-Path $profile 'desktop-native.sqlite3'
    $databaseHash = (Get-FileHash -LiteralPath $db).Hash
    $repeat = Join-Path $root 'repeat.json'
    Run-Program $exe @('--import-legacy',$export,'--profile',$profile,'--report',$repeat)
    Require ((Get-Content -LiteralPath $repeat -Raw | ConvertFrom-Json).registrations -eq 0) 'Repeat import added duplicate repositories.'
    Require ((Get-FileHash -LiteralPath $db).Hash -eq $databaseHash) 'A repeat import changed the native database.'
    $older = Join-Path $root 'older.json'
    $newer = Join-Path $root 'newer.json'
    $broken = Join-Path $root 'broken.json'
    $raw.Replace('"indexed_db_version": 110','"indexed_db_version": 10') | Set-Content -LiteralPath $older
    $raw.Replace('"indexed_db_version": 110','"indexed_db_version": 120') | Set-Content -LiteralPath $newer
    Set-Content -LiteralPath $broken '{"format":1,'
    Run-Program $exe @('--preview-legacy',$older,'--profile',$profile,'--report',(Join-Path $root 'older-preview.json'))
    Run-Program $exe @('--import-legacy',$newer,'--profile',$profile,'--report',(Join-Path $root 'newer-import.json')) 1
    Run-Program $exe @('--import-legacy',$broken,'--profile',$profile,'--report',(Join-Path $root 'broken-import.json')) 1
    Run-Program $exe @('--import-legacy',$export,'--profile',$source,'--report',(Join-Path $root 'refused.json')) 1
    Require ((Snapshot $source) -ceq $sourceBefore) 'The original Electron source profile changed.'
    Require ((Get-FileHash -LiteralPath $db).Hash -eq $databaseHash) 'Rejected imports changed the native database.'

    $wrong = Join-Path $root 'wrong-architecture.zip'
    Change-Manifest $wrong { param($manifest) $manifest.architecture = 'arm64' }
    Reject { & $installer -Action Upgrade -InstallRoot $install -Archive $wrong -ExpectedSha256 ((Get-FileHash $wrong).Hash) } 'wrong architecture' 'architecture'
    $unsigned = Join-Path $root 'unsigned-stable.zip'
    Change-Manifest $unsigned { param($manifest) $manifest.channel = 'stable' }
    Reject { & $installer -Action Install -InstallRoot (Join-Path $root 'stable') -Archive $unsigned -ExpectedSha256 ((Get-FileHash $unsigned).Hash) -PublisherThumbprint ('0' * 40) -NoShortcut } 'unsigned stable package' 'not signed'

    $resourceHash = (Get-FileHash -LiteralPath $icon).Hash
    Set-Content -LiteralPath $icon 'damaged resource'
    Move-Item -LiteralPath $install -Destination "$install.repair"
    & $installer -Action Repair -InstallRoot $install -Archive $archive -ExpectedSha256 $hash
    Require ((Get-FileHash -LiteralPath $icon).Hash -eq $resourceHash) 'Repair failed to recover the installed resource.'
    Require (!(Test-Path -LiteralPath "$install.repair")) 'Repair left a pending original.'
    $unrelated = Join-Path $install 'unrelated.txt'
    Set-Content -LiteralPath $unrelated 'keep'
    Reject { & $installer -Action Uninstall -InstallRoot $install } 'unowned file during uninstall'
    Require ((Get-Content -LiteralPath $unrelated) -eq 'keep') 'Uninstall removed an unrelated file.'
    Remove-Item -LiteralPath $unrelated

    if ($ExerciseWindow) {
        $window = Start-Process -FilePath $exe -ArgumentList @('--profile',('"' + $profile + '"'),'open',('"' + $local + '"')) -WorkingDirectory $root -WindowStyle Normal -PassThru
        Wait-Condition {
            $window.Refresh()
            if ($window.HasExited) { throw "Installed app exited: $($window.ExitCode)." }
            $window.MainWindowHandle -ne 0
        } 'The installed app did not open a native window.'
        $diagnostics = Get-Content -LiteralPath (Join-Path $profile 'diagnostics.log') -Raw
        Require ($diagnostics -match '(?m)^git_origin=application resources lfs_available=true$') 'The installed app did not select bundled Git with LFS.'
        Add-Type -AssemblyName UIAutomationClient
        Add-Type -AssemblyName UIAutomationTypes
        # MainWindowHandle can name the process's ConPTY console window: find GPUI's window.
        $automation = [Windows.Automation.AutomationElement]::RootElement.FindFirst(
            [Windows.Automation.TreeScope]::Children,
            [Windows.Automation.AndCondition]::new(
                [Windows.Automation.PropertyCondition]::new(
                    [Windows.Automation.AutomationElement]::ProcessIdProperty, $window.Id),
                [Windows.Automation.PropertyCondition]::new(
                    [Windows.Automation.AutomationElement]::ClassNameProperty, 'Zed::Window')))
        Require ($null -ne $automation) 'The installed app window was not found.'
        function Installed-Control([string]$Name) {
            $property = [Windows.Automation.PropertyCondition]::new(
                [Windows.Automation.AutomationElement]::NameProperty, $Name)
            $automation.FindFirst([Windows.Automation.TreeScope]::Descendants, $property)
        }
        foreach ($label in @('Continue locally', 'Continue', 'Keep reporting off', 'Finish local setup')) {
            Wait-Condition { Installed-Control $label } "The installed app did not expose '$label'."
            (Installed-Control $label).GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        }
        foreach ($label in @('Primary', 'Changes', 'History')) {
            Wait-Condition { Installed-Control $label } "The installed app did not open the imported worktree or expose '$label'."
        }
        Reject { & $installer -Action Repair -InstallRoot $install -Archive $archive -ExpectedSha256 $hash } 'maintenance while the app is open' 'Quit Desktop Native'
        Run-Program $exe @('--import-legacy',$export,'--profile',$profile,'--report',(Join-Path $root 'busy.json')) 1
        Require ($window.CloseMainWindow()) 'Could not request normal native exit.'
        Require ($window.WaitForExit(15000)) 'The installed app did not exit.'
        $window.Dispose()
        $window = $null
        $databaseHash = (Get-FileHash -LiteralPath $db).Hash
    }

    $next = Join-Path $root 'upgrade.zip'
    $nextVersion = "$version.1"
    $failedVersion = "$version.2"
    $probe = Join-Path $root 'startup-failure.exe'
    $probeSource = Join-Path $root 'startup-failure.cs'
    Set-Content -LiteralPath $probeSource 'public class StartupFailure { public static int Main() { return 7; } }'
    $compiler = Join-Path $env:SystemRoot 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
    & $compiler '/nologo' '/noconfig' '/platform:x64' '/target:winexe' "/out:$probe" $probeSource
    Require ($LASTEXITCODE -eq 0) 'Could not compile the controlled new-version health failure.'
    $unhealthy = Join-Path $root 'unhealthy.zip'
    Change-Manifest $unhealthy {
        param($manifest, $zip)
        $manifest.version = $failedVersion
        $application = $manifest.files | Where-Object path -eq 'desktop-native.exe'
        $application.size = (Get-Item -LiteralPath $probe).Length
        $application.sha256 = (Get-FileHash -LiteralPath $probe).Hash.ToLowerInvariant()
        $zip.GetEntry('desktop-native.exe').Delete()
        $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $probe, 'desktop-native.exe')
    }
    Reject { & $installer -Action Upgrade -InstallRoot $install -Archive $unhealthy -ExpectedSha256 ((Get-FileHash $unhealthy).Hash) } 'new version that fails its startup health check' 'load its installed resources'
    Require ((Receipt-Version) -eq $version) 'A failed candidate displaced a usable installation.'
    Change-Manifest $next { param($manifest) $manifest.version = $nextVersion }
    $nextHash = (Get-FileHash -LiteralPath $next).Hash
    $ready = Join-Path $root 'update-port'
    $server = Start-Job -ArgumentList $ready,$next -ScriptBlock {
        param($ready,$archivePath)
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
        $listener.Start()
        try {
            Set-Content -LiteralPath $ready $listener.LocalEndpoint.Port
            for ($request = 0; $request -lt 2; $request++) {
                $client = $listener.AcceptTcpClient()
                try {
                    $stream = $client.GetStream()
                    $reader = [IO.StreamReader]::new($stream)
                    do { $line = $reader.ReadLine() } while ($line)
                    $file = [IO.File]::OpenRead($archivePath)
                    try {
                        $header = "HTTP/1.1 200 OK$([char]13)$([char]10)Content-Length: $($file.Length)$([char]13)$([char]10)Connection: close$([char]13)$([char]10)$([char]13)$([char]10)"
                        $headerBytes = [Text.Encoding]::ASCII.GetBytes($header)
                        $stream.Write($headerBytes,0,$headerBytes.Length)
                        if ($request -eq 0) {
                            $bytes = [byte[]]::new(128)
                            $read = $file.Read($bytes,0,$bytes.Length)
                            $stream.Write($bytes,0,$read)
                        } else { $file.CopyTo($stream) }
                    } finally { $file.Dispose() }
                } finally { $client.Dispose() }
            }
        } finally { $listener.Stop() }
    }
    Wait-Condition { Test-Path -LiteralPath $ready } 'Loopback update server failed to start.'
    $url = "http://127.0.0.1:$(Get-Content -LiteralPath $ready)/update.zip"
    Reject { & $installer -Action Upgrade -InstallRoot $install -Archive $url -ExpectedSha256 $nextHash } 'interrupted local update download'
    Require ((Receipt-Version) -eq $version) 'A broken transfer changed the active version.'
    & $installer -Action Upgrade -InstallRoot $install -Archive $url -ExpectedSha256 $nextHash
    Require ((Receipt-Version) -eq $nextVersion) 'The upgrade did not activate the expected version.'
    & $installer -Action Rollback -InstallRoot $install
    Require ((Receipt-Version) -eq $version) 'The rollback did not restore the previous payload.'
    $interrupted = Join-Path $root ('.desktop-native-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $interrupted,(Join-Path $interrupted 'candidate') | Out-Null
    "org.desktop-native.windows $install" | Set-Content -LiteralPath (Join-Path $interrupted 'owner.txt')
    Move-Item -LiteralPath "$install.previous" -Destination (Join-Path $interrupted 'retired')
    Move-Item -LiteralPath $install -Destination "$install.previous"
    @{ product='org.desktop-native.windows'; root=$install; name=(Split-Path $interrupted -Leaf) } |
        ConvertTo-Json | Set-Content -LiteralPath "$install.pending.json"
    & $installer -Action Repair -InstallRoot $install -Archive $archive -ExpectedSha256 $hash
    Require ((Receipt-Version) -eq $version -and !(Test-Path -LiteralPath $interrupted) -and
        !(Test-Path -LiteralPath "$install.pending.json") -and (Test-Path -LiteralPath "$install.previous")) 'Interrupted activation lost a verified payload.'
    Require ((Get-FileHash -LiteralPath $db).Hash -eq $databaseHash) 'Package maintenance changed the native profile.'

    & $installer -Action Uninstall -InstallRoot $install
    Require (!(Test-Path -LiteralPath $exe) -and !(Test-Path -LiteralPath $shortcut)) 'Uninstall left the CLI or shortcut.'
    Require ((Get-Content -LiteralPath (Join-Path $local '.git/refs/heads/main') -Raw).Trim() -ceq $repoBefore) 'Uninstall changed the Git repository.'
    $routingAfter = if (Test-Path -LiteralPath "$handler\shell\open\command") {
        (Get-Item -LiteralPath "$handler\shell\open\command").GetValue('')
    }
    Require ($routingBefore -ceq $routingAfter) 'Package maintenance touched an unrelated protocol handler.'
    if ($testOwnLink) { Require (!(Test-Path -LiteralPath $handler)) 'Uninstall left an owned protocol handler.' }
    Require (((Snapshot $source) -ceq $sourceBefore) -and (Get-FileHash -LiteralPath $db).Hash -eq $databaseHash) 'Uninstall changed a profile.'
    Write-Host 'Controlled Windows installation, bundled Git, legacy migration, update, rollback and uninstall passed.'
} finally {
    if ($window) {
        if (!$window.HasExited) { Stop-Process -InputObject $window -Force }
        $window.Dispose()
    }
    if ($server) { Remove-Job -Job $server -Force }
    if ($testOwnLink -and (Test-Path -LiteralPath "$handler\shell\open\command")) {
        $routing = (Get-Item -LiteralPath "$handler\shell\open\command").GetValue('')
        if ($routing -ceq ('"' + $exe + '" --link "%1"')) {
            & (Join-Path $candidate 'register-preview-link.ps1') -Executable $exe -Unregister
        }
    }
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
}
