$NativeProduct = 'org.desktop-native.windows'
$NativeExecutable = 'desktop-native.exe'
$NativeManifest = 'package-manifest.json'
$NativeReceipt = '.desktop-native-install.json'

function Get-NativeAbsolutePath([string]$Path) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Test-NativeReparsePoint($Item) {
    ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0
}

function Assert-NativePath([string]$Path) {
    # A portable archive must have one spelling for each Win32 path.
    if (!$Path -or $Path.Length -gt 512 -or $Path -match '[\\:\x00-\x1f<>|"*?]' -or $Path.StartsWith('/')) {
        throw 'The package contains an invalid path.'
    }
    foreach ($segment in $Path.Split('/')) {
        if (!$segment -or $segment -in @('.', '..') -or $segment -match '[ .]$' -or
            $segment -match '^(CON|PRN|AUX|NUL|COM[1-9¹²³]|LPT[1-9¹²³])(?:\.|$)') {
            throw 'The package contains an unsupported Windows path.'
        }
    }
}

function Get-NativeFileArchitecture([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw 'Expected a Windows executable.' }
        $reader.BaseStream.Position = 0x3C
        $offset = $reader.ReadUInt32()
        if ($offset -gt $reader.BaseStream.Length - 6) { throw 'Invalid Windows executable header.' }
        $reader.BaseStream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x00004550) { throw 'Invalid Windows PE header.' }
        switch ($reader.ReadUInt16()) {
            0x8664 { 'x64' }
            0xAA64 { 'arm64' }
            default { throw 'Unsupported Windows executable architecture.' }
        }
    } finally {
        $reader.Dispose()
    }
}

function Get-NativeItems([string]$Root) {
    $first = Get-Item -LiteralPath $Root -Force
    if (!$first.PSIsContainer -or (Test-NativeReparsePoint $first)) {
        throw 'The package root must be an ordinary directory.'
    }
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($first.FullName)
    while ($pending.Count) {
        foreach ($entry in Get-ChildItem -LiteralPath ($pending.Pop()) -Force) {
            if (Test-NativeReparsePoint $entry) { throw 'Reparse points are unavailable in package directories.' }
            if ($entry.PSIsContainer) { $pending.Push($entry.FullName) }
            $entry
        }
    }
}

function Get-NativeRelativePath([string]$Root, [string]$FullName) {
    $FullName.Substring($Root.TrimEnd('\').Length + 1).Replace('\', '/')
}

function Read-NativeManifest([string]$Root) {
    $path = Join-Path $Root $NativeManifest
    $file = Get-Item -LiteralPath $path -Force
    if ($file.PSIsContainer -or (Test-NativeReparsePoint $file) -or $file.Length -gt 16MB) {
        throw 'Invalid package manifest.'
    }
    $manifest = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
    $count = @($manifest.files).Count
    if ($manifest.schema -cne 1 -or $manifest.product -cne $NativeProduct -or
        $manifest.executable -cne $NativeExecutable -or $manifest.architecture -cnotin @('x64', 'arm64') -or
        $manifest.version -cnotmatch '^\d{1,5}\.\d{1,5}\.\d{1,5}(\.\d{1,5})?$' -or
        $manifest.channel -cnotin @('preview', 'stable') -or $manifest.bundledGit -isnot [bool] -or
        $count -lt 1 -or $count -gt 25000 -or $null -eq $manifest.directories -or
        ($manifest.bundledGit -and $manifest.gitVersion -cne '2.56.1.windows.2') -or
        ($manifest.channel -eq 'stable' -and !$manifest.bundledGit)) {
        throw 'The package manifest is unsupported.'
    }
    $manifest
}

function Assert-NativeTree([string]$Root, $Manifest, [switch]$Installed, [switch]$AllowDamaged) {
    $expected = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in $Manifest.files) {
        Assert-NativePath $entry.path
        if ($entry.path -in @($NativeManifest, $NativeReceipt) -or $entry.sha256 -notmatch '^[0-9a-f]{64}$' -or
            $entry.size -isnot [ValueType] -or $entry.size -lt 0 -or $entry.size -gt 1GB -or
            $expected.ContainsKey($entry.path)) {
            throw 'The package manifest contains an invalid or duplicate file.'
        }
        $expected.Add($entry.path, $entry)
    }
    $directories = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($path in $Manifest.directories) {
        Assert-NativePath $path
        if (!$directories.Add($path) -or $expected.ContainsKey($path)) { throw 'Invalid manifest directory.' }
    }
    $required = @($NativeExecutable, 'resources/refresh.svg', 'LICENSE', 'THIRD-PARTY.md')
    if ($Manifest.bundledGit) { $required += 'resources/git/cmd/git.exe' }
    if ($Manifest.channel -eq 'stable') { $required += 'dependencies.json' }
    foreach ($path in $required) {
        if (!$expected.ContainsKey($path)) { throw "The package is missing $path." }
    }
    foreach ($file in Get-NativeItems $Root) {
        $path = Get-NativeRelativePath $Root $file.FullName
        if ($file.PSIsContainer) {
            if (!$directories.Remove($path)) { throw "Unexpected directory in the installation or package: $path" }
            continue
        }
        if ($path -ceq $NativeManifest -or ($Installed -and $path -ceq $NativeReceipt)) { continue }
        if (!$expected.ContainsKey($path)) { throw "Unexpected file in the installation or package: $path" }
        $entry = $expected[$path]
        if (!$AllowDamaged -and ($entry.size -ne $file.Length -or
            $entry.sha256 -ne (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash)) {
            throw "Package verification failed for $path."
        }
        [void]$expected.Remove($path)
    }
    if (!$AllowDamaged) {
        if ($expected.Count -or $directories.Count) { throw 'Items declared by the package manifest are missing.' }
        if ((Get-NativeFileArchitecture (Join-Path $Root $NativeExecutable)) -ne $Manifest.architecture) {
            throw 'The executable architecture disagrees with the package.'
        }
    }
}

function Expand-NativePackage([string]$Archive, [string]$Destination) {
    $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        if ($zip.Entries.Count -gt 26000) { throw 'The package contains too many entries.' }
        $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $expanded = 0L
        foreach ($entry in $zip.Entries) {
            $path = $entry.FullName.Replace('\', '/').TrimEnd('/')
            Assert-NativePath $path
            $expanded += $entry.Length
            if (!$names.Add($path) -or $entry.Length -gt 1GB -or $expanded -gt 2GB -or
                ((($entry.ExternalAttributes -shr 16) -band 0xf000) -eq 0xa000) -or
                ($entry.ExternalAttributes -band 0x400)) {
                throw 'The archive contains an unsupported or duplicated entry.'
            }
        }
        # The caller creates a fresh ordinary directory on the installation volume.
        [IO.Compression.ZipFileExtensions]::ExtractToDirectory($zip, $Destination)
    } finally {
        $zip.Dispose()
    }
}
