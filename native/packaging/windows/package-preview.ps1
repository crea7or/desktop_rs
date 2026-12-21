[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Destination,
    [string]$GitArchive,
    [string]$DependencyInventory,
    [string]$Version,
    [ValidateSet('preview', 'stable')][string]$Channel = 'preview',
    [ValidateSet('x64', 'arm64')][string]$Architecture = 'x64'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release-common.ps1')
Add-Type -AssemblyName System.IO.Compression.FileSystem
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$native = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).ProviderPath
$resources = Join-Path $native 'resources'
$license = Join-Path $native '../LICENSE'
$notices = Join-Path $native 'THIRD-PARTY.md'
$linkRegistration = Join-Path $PSScriptRoot 'register-preview-link.ps1'
$destinationPath = Get-NativeAbsolutePath $Destination
if ((Test-Path -LiteralPath $destinationPath) -or [IO.Path]::GetExtension($destinationPath) -ine '.zip') {
    throw 'Choose a new .zip archive path.'
}
if ((Get-NativeFileArchitecture $exe) -ne $Architecture) { throw 'The executable architecture must match the package.' }
if (!$Version) {
    $manifest = Get-Content -LiteralPath (Join-Path $native 'Cargo.toml') -Raw
    $Version = [regex]::Match($manifest, '(?m)^version\s*=\s*"([0-9.]+)"').Groups[1].Value
}
if ($Version -notmatch '^\d{1,5}\.\d{1,5}\.\d{1,5}(\.\d{1,5})?$') { throw 'Choose a numeric package version.' }
if ($Channel -eq 'stable' -and (!$GitArchive -or !$DependencyInventory)) {
    throw 'Stable packages require bundled Git and a dependency inventory.'
}

# Both PortableGit artifacts include Git, OpenSSH, LFS, GCM, their runtime and notices.
# https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.2
$pin = @{
    x64 = '61c3b2828a05e801c8b0f70abfd6df3d8af8c25dfd117d96aadb28f6f326f391'
    arm64 = '6f417e0941afd7fb2db81ffea2984bb77b8df23e595cb183bc38fb3b6d43e30e'
}[$Architecture]
$archivePath = $null
if ($GitArchive) {
    $archivePath = (Resolve-Path -LiteralPath $GitArchive).ProviderPath
    if ((Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash -ne $pin) {
        throw "Expected the official PortableGit 2.56.1.2 $Architecture archive with the pinned checksum."
    }
}

$tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).ProviderPath
$root = Join-Path $tempRoot ('desktop-native-package-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $payload = Join-Path $root 'payload'
    New-Item -ItemType Directory -Path $payload | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $payload $NativeExecutable)
    Copy-Item -LiteralPath @($resources, $license, $notices, $linkRegistration) -Destination $payload -Recurse
    if ($DependencyInventory) {
        Copy-Item -LiteralPath $DependencyInventory -Destination (Join-Path $payload 'dependencies.json')
    }
    if ($archivePath) {
        $gitRoot = Join-Path $payload 'resources/git'
        New-Item -ItemType Directory -Path $gitRoot | Out-Null
        $extract = Start-Process -FilePath $archivePath -ArgumentList ('-y -o"' + $gitRoot + '"') -WindowStyle Hidden -PassThru -Wait
        if ($extract.ExitCode -ne 0 -or !(Test-Path -LiteralPath (Join-Path $gitRoot 'cmd/git.exe') -PathType Leaf)) {
            throw 'The pinned Git archive could not be extracted.'
        }
    }
    $items = @(Get-NativeItems $payload | Sort-Object FullName)
    $metadata = [ordered]@{
        schema = 1
        product = $NativeProduct
        version = $Version
        channel = $Channel
        architecture = $Architecture
        executable = $NativeExecutable
        bundledGit = [bool]$archivePath
        gitVersion = if ($archivePath) { '2.56.1.windows.2' } else { $null }
        directories = @($items | Where-Object PSIsContainer | ForEach-Object { Get-NativeRelativePath $payload $_.FullName })
        files = @($items | Where-Object { !$_.PSIsContainer } | ForEach-Object {
            [ordered]@{
                path = Get-NativeRelativePath $payload $_.FullName
                size = $_.Length
                sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        })
    }
    $metadata | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $payload $NativeManifest) -Encoding UTF8
    $prepared = Join-Path $root 'preview.zip'
    [IO.Compression.ZipFile]::CreateFromDirectory($payload, $prepared)
    [IO.File]::Copy($prepared, $destinationPath, $false)
    Get-FileHash -LiteralPath $destinationPath -Algorithm SHA256
} finally {
    if ((Resolve-Path -LiteralPath $root).ProviderPath -eq $root -and
        (Split-Path $root -Parent).TrimEnd('\') -eq $tempRoot.TrimEnd('\') -and
        !(Test-NativeReparsePoint (Get-Item -LiteralPath $root -Force))) {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
