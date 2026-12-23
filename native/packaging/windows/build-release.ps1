[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CandidateDirectory,
    [Parameter(Mandatory)][string]$GitArchive,
    [ValidateSet('x64','arm64')][string]$Architecture = 'x64',
    [string]$Version
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release-common.ps1')
$workspace = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).ProviderPath
$candidate = Get-NativeAbsolutePath $CandidateDirectory
if (Test-Path -LiteralPath $candidate) { throw 'Choose a new candidate directory.' }
$gitArchivePath = (Resolve-Path -LiteralPath $GitArchive).ProviderPath
$target = @{ x64='x86_64-pc-windows-msvc'; arm64='aarch64-pc-windows-msvc' }[$Architecture]
$oldDebug = $env:CARGO_PROFILE_OPTIMIZED_DEBUG
Push-Location -LiteralPath $workspace
try {
    $env:CARGO_PROFILE_OPTIMIZED_DEBUG = 'line-tables-only'
    $hostTarget = (& rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
    $targetArgs = @()
    if ($hostTarget -ne $target) { $targetArgs = @('--target', $target) }
    & cargo build --locked --profile optimized -p desktop-native @targetArgs
    if ($LASTEXITCODE -ne 0) { throw 'The locked native release build failed.' }
    $metadataJson = (& cargo metadata --locked --format-version 1 --filter-platform $target) -join [Environment]::NewLine
    if ($LASTEXITCODE -ne 0) { throw 'Could not resolve the locked dependencies.' }
    $metadata = ConvertFrom-Json $metadataJson
    $buildRoot = $metadata.target_directory
    if ($targetArgs) { $buildRoot = Join-Path $buildRoot $target }
    $release = Join-Path $buildRoot 'optimized'
    $pdb = Join-Path $release 'desktop_native.pdb'
    if (!(Test-Path -LiteralPath $pdb -PathType Leaf)) {
        $pdb = Join-Path $release 'desktop-native.pdb'
    }
    if (!(Test-Path -LiteralPath $pdb -PathType Leaf)) { throw 'The release symbol file was not produced.' }
    $app = $metadata.packages | Where-Object name -eq 'desktop-native'
    $nodes = @{}
    foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }
    $reachable = [Collections.Generic.HashSet[string]]::new()
    $queue = [Collections.Generic.Queue[string]]::new()
    $queue.Enqueue($app.id)
    while ($queue.Count) {
        $id = $queue.Dequeue()
        if (!$reachable.Add($id)) { continue }
        foreach ($dependency in $nodes[$id].deps) {
            if ($dependency.dep_kinds | Where-Object { $_.kind -ne 'dev' }) { $queue.Enqueue($dependency.pkg) }
        }
    }
    $inventory = @(
        $metadata.packages | Where-Object { $reachable.Contains($_.id) } |
            Sort-Object name, version, source | Select-Object name, version, license, source
    )
    $appVersion = if ($Version) { $Version } else { $app.version }
    New-Item -ItemType Directory -Path $candidate | Out-Null
    $inventoryPath = Join-Path $candidate 'dependencies.json'
    ConvertTo-Json -InputObject $inventory | Set-Content -LiteralPath $inventoryPath -Encoding UTF8
    Copy-Item -LiteralPath $pdb -Destination $candidate
    Copy-Item -LiteralPath @(
        (Join-Path $PSScriptRoot 'install-native.ps1'),
        (Join-Path $PSScriptRoot 'release-common.ps1'),
        (Join-Path $PSScriptRoot 'register-preview-link.ps1'),
        (Join-Path $PSScriptRoot 'legacy-profile-export.js'),
        (Join-Path $PSScriptRoot 'README.md')
    ) -Destination $candidate
    $archive = Join-Path $candidate "desktop-native-$appVersion-windows-$Architecture-preview.zip"
    $parameters = @{
        Executable = Join-Path $release 'desktop-native.exe'
        Destination = $archive
        GitArchive = $gitArchivePath
        DependencyInventory = $inventoryPath
        Architecture = $Architecture
        Version = $appVersion
    }
    $hash = & (Join-Path $PSScriptRoot 'package-preview.ps1') @parameters
    ('{0}  {1}' -f $hash.Hash.ToLowerInvariant(), (Split-Path $archive -Leaf)) |
        Set-Content -LiteralPath (Join-Path $candidate 'SHA256SUMS.txt') -Encoding ASCII
    $hash
} finally {
    Pop-Location
    $env:CARGO_PROFILE_OPTIMIZED_DEBUG = $oldDebug
}
