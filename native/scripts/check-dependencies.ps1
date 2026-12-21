$ErrorActionPreference = 'Stop'
$native = Join-Path $PSScriptRoot '..'
$policy = @{
    'desktop-diff' = @()
    'desktop-core' = @('desktop-diff')
    'desktop-git' = @('desktop-core', 'desktop-platform')
    'desktop-github' = @('desktop-core')
    'desktop-storage' = @('desktop-core')
    'desktop-platform' = @('desktop-core')
    'desktop-ui' = @('desktop-core')
    'desktop-native' = @('desktop-core', 'desktop-git', 'desktop-github', 'desktop-storage', 'desktop-platform', 'desktop-ui')
}
$metadata = cargo metadata --manifest-path (Join-Path $native 'Cargo.toml') --no-deps --locked --format-version 1
if ($LASTEXITCODE) { throw 'Cargo metadata failed' }
$packages = ($metadata | ConvertFrom-Json).packages
if ((($packages.name | Sort-Object) -join ' ') -ne (($policy.Keys | Sort-Object) -join ' ')) {
    throw 'Review dependency policy for the current workspace members.'
}
foreach ($package in $packages) {
    $owner = $package.name
    $edges = @($package.dependencies.name | Where-Object { $policy.ContainsKey($_) } | Sort-Object -Unique)
    if (($edges -join ' ') -ne (($policy[$owner] | Sort-Object) -join ' ')) {
        throw "$owner has unexpected workspace edges: $edges"
    }
    $names = $package.dependencies.name
    if ($owner -notin @('desktop-native', 'desktop-ui') -and ($names -like 'gpui*')) {
        throw "$owner directly depends on GPUI."
    }
    if ($owner -ne 'desktop-storage' -and 'rusqlite' -in $names) {
        throw "$owner directly depends on SQLite."
    }
    if ($owner -ne 'desktop-platform' -and ($names | Where-Object { $_ -in @('windows', 'windows-sys', 'libc', 'directories') })) {
        throw "$owner directly depends on a host adapter."
    }
}
$lock = Get-Content -LiteralPath (Join-Path $native 'Cargo.lock') -Raw
foreach ($name in 'gpui', 'gpui_platform') {
    $matches = [regex]::Matches($lock, "(?m)^name = `"$name`"\r?\nversion = `"([^`"]+)`"")
    if ($matches.Count -ne 1 -or $matches[0].Groups[1].Value -ne '0.3.0') {
        throw "The lockfile must resolve exactly one $name at 0.3.0."
    }
}
Write-Output 'Workspace dependency direction and paired GPUI versions verified.'
