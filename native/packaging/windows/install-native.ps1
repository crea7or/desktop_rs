[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Install','Repair','Upgrade','Rollback','Uninstall')][string]$Action,
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA 'Programs/Desktop Native'),
    [string]$Archive,
    [string]$ExpectedSha256,
    [string]$PublisherThumbprint,
    [string]$ShortcutDirectory = [Environment]::GetFolderPath('Programs'),
    [switch]$NoShortcut,
    [switch]$RegisterLinks
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release-common.ps1')
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Get-NativeAbsolutePath $InstallRoot).TrimEnd('\')
$parent = Split-Path $root -Parent
if (!$parent -or $root -eq [IO.Path]::GetPathRoot($root).TrimEnd('\')) {
    throw 'Choose a dedicated application directory below a Windows volume root.'
}
New-Item -Path $parent -ItemType Directory -Force | Out-Null
for ($check = Get-Item -LiteralPath $parent -Force; $check; $check = $check.Parent) {
    if (Test-NativeReparsePoint $check) { throw 'Choose an installation path without reparse points.' }
}
$previous = "$root.previous"
$repairOriginal = "$root.repair"
$pendingPath = "$root.pending.json"
$installedExe = Join-Path $root $NativeExecutable
$shortcutDescription = 'Desktop Native per-user installation'
$protocol = 'HKCU:\Software\Classes\desktop-native'
$registerLink = Join-Path $PSScriptRoot 'register-preview-link.ps1'
$leasePath = "$root.install.lock"
if ((Test-Path -LiteralPath $leasePath) -and (Test-NativeReparsePoint (Get-Item -LiteralPath $leasePath -Force))) {
    throw 'The installation lease is not an ordinary file.'
}
$lease = [IO.File]::Open($leasePath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)

function Read-Receipt([string]$Directory, [switch]$AllowDamaged) {
    $item = Get-Item -LiteralPath $Directory -Force
    if (!$item.PSIsContainer -or (Test-NativeReparsePoint $item)) { throw 'The installation directory is not owned.' }
    $file = Get-Item -LiteralPath (Join-Path $Directory $NativeReceipt) -Force
    if ($file.PSIsContainer -or $file.Length -gt 8192 -or (Test-NativeReparsePoint $file)) {
        throw 'The installation receipt is invalid.'
    }
    $receipt = Get-Content -LiteralPath $file.FullName -Encoding UTF8 -Raw | ConvertFrom-Json
    $manifest = Read-NativeManifest $Directory
    if ($receipt.schema -cne 1 -or $receipt.product -cne $NativeProduct -or $receipt.root -ine $root -or
        $receipt.version -ne $manifest.version -or $receipt.channel -cne $manifest.channel -or
        $receipt.architecture -cne $manifest.architecture -or $receipt.links -isnot [bool] -or
        $receipt.archiveSha256 -notmatch '^[0-9a-f]{64}$' -or
        ($receipt.channel -eq 'stable' -and $receipt.publisher -notmatch '^[0-9a-f]{40}$') -or
        ($receipt.shortcut -and (![IO.Path]::IsPathRooted($receipt.shortcut) -or
            (Split-Path $receipt.shortcut -Leaf) -ine 'Desktop Native.lnk'))) {
        throw 'The directory does not belong to this installation.'
    }
    Assert-NativeTree $Directory $manifest -Installed -AllowDamaged:$AllowDamaged
    $receipt
}

function Assert-Closed {
    $open = Get-Process -Name 'desktop-native' -ErrorAction SilentlyContinue | Where-Object {
        (!$_.Path) -or ((Split-Path $_.Path -Parent) -in @($root, $previous))
    }
    if ($open) { throw 'Quit Desktop Native before changing its installation. The running app was left open.' }
    if (Test-Path -LiteralPath $installedExe -PathType Leaf) {
        # Permit read-only scanners after the app exits. A competing writer or
        # process that denies read access still prevents the swap.
        $sharing = [IO.FileShare]::Read -bor [IO.FileShare]::Delete
        try {
            $file = [IO.File]::Open($installedExe, [IO.FileMode]::Open, [IO.FileAccess]::Read, $sharing)
            $file.Dispose()
        } catch [IO.IOException] {
            throw 'The installed executable is locked. Quit Desktop Native and retry maintenance.'
        }
    }
}

function Assert-Integration($Receipt) {
    if ($Receipt.shortcut) {
        $directory = Split-Path $Receipt.shortcut -Parent
        if (Test-Path -LiteralPath $directory) {
            $item = Get-Item -LiteralPath $directory -Force
            if (!$item.PSIsContainer -or (Test-NativeReparsePoint $item)) { throw 'The shortcut directory is unavailable.' }
        }
    }
    if ($Receipt.shortcut -and (Test-Path -LiteralPath $Receipt.shortcut)) {
        $item = Get-Item -LiteralPath $Receipt.shortcut -Force
        if ($item.PSIsContainer -or (Test-NativeReparsePoint $item)) { throw 'The shortcut path belongs to another entry.' }
        $shell = New-Object -ComObject WScript.Shell
        $shortcut = $shell.CreateShortcut($Receipt.shortcut)
        if ($shortcut.TargetPath -ine $installedExe -or $shortcut.Arguments -or $shortcut.Description -cne $shortcutDescription) {
            throw 'A different shortcut already uses this name.'
        }
    }
    if ($Receipt.links -and (Test-Path -LiteralPath $protocol)) {
        $key = Get-Item -LiteralPath "$protocol\shell\open\command" -ErrorAction SilentlyContinue
        if (!$key -or $key.GetValue('') -cne ('"' + $installedExe + '" --link "%1"')) {
            throw 'Another installation owns the desktop-native link handler.'
        }
    }
}

function Set-Integration($Receipt) {
    Assert-Integration $Receipt
    if ($Receipt.shortcut -and !(Test-Path -LiteralPath $Receipt.shortcut)) {
        New-Item -Path (Split-Path $Receipt.shortcut -Parent) -ItemType Directory -Force | Out-Null
        $shell = New-Object -ComObject WScript.Shell
        $shortcut = $shell.CreateShortcut($Receipt.shortcut)
        $shortcut.TargetPath = $installedExe
        $shortcut.WorkingDirectory = $root
        $shortcut.Description = $shortcutDescription
        $shortcut.Save()
    }
    if ($Receipt.links) { & $registerLink -Executable $installedExe }
}

function Remove-Integration($Receipt) {
    Assert-Integration $Receipt
    if ($Receipt.links) { & $registerLink -Executable $installedExe -Unregister }
    if ($Receipt.shortcut -and (Test-Path -LiteralPath $Receipt.shortcut)) { Remove-Item -LiteralPath $Receipt.shortcut }
}

function Test-InstalledResources([string]$Directory) {
    $process = Start-Process -FilePath (Join-Path $Directory $NativeExecutable) -ArgumentList '--check-install' -WorkingDirectory $Directory -WindowStyle Hidden -PassThru
    try {
        if (!$process.WaitForExit(15000)) {
            Stop-Process -InputObject $process -Force
            throw 'The application resource check timed out.'
        }
        if ($process.ExitCode -ne 0) { throw 'The app could not load its installed resources.' }
    } finally {
        $process.Dispose()
    }
}

function Clear-PrivateDirectory([string]$Path) {
    if (!$Path -or !(Test-Path -LiteralPath $Path)) { return }
    $absolute = (Resolve-Path -LiteralPath $Path).ProviderPath
    if ($absolute -ine $Path -or (Split-Path $absolute -Parent) -ine $parent -or
        (Test-NativeReparsePoint (Get-Item -LiteralPath $absolute -Force))) {
        throw 'An installation path changed before cleanup.'
    }
    Remove-Item -LiteralPath $absolute -Recurse -Force
}

function Assert-SignedCandidate([string]$Directory, [string]$Thumbprint) {
    if ($Thumbprint -notmatch '^[0-9a-fA-F]{40}$') { throw 'A stable install requires a trusted publisher thumbprint.' }
    $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $Directory $NativeExecutable)
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $Thumbprint) {
        throw 'The stable application was not signed by the pinned publisher.'
    }
}

function Read-Pending {
    if (!(Test-Path -LiteralPath $pendingPath)) { return }
    $file = Get-Item -LiteralPath $pendingPath -Force
    if ($file.PSIsContainer -or $file.Length -gt 8192 -or (Test-NativeReparsePoint $file)) {
        throw 'The installation activation record is invalid.'
    }
    $record = Get-Content -LiteralPath $pendingPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($record.product -cne $NativeProduct -or $record.root -ine $root -or
        $record.name -cnotmatch '^\.desktop-native-[a-f0-9]{32}$') {
        throw 'An interrupted activation could not be matched to this installation.'
    }
    $directory = Join-Path $parent $record.name
    if (!(Test-Path -LiteralPath $directory)) {
        # Cleanup completed before the activation record was deleted.
        if (Test-Path -LiteralPath $root) { $null = Read-Receipt $root }
        Remove-Item -LiteralPath $pendingPath
        return
    }
    $null = @(Get-NativeItems $directory)
    $owner = Get-Content -LiteralPath (Join-Path $directory 'owner.txt') -Raw -Encoding UTF8
    if ($owner.Trim() -cne "$NativeProduct $root") { throw 'The activation staging directory is not owned.' }
    $directory
}

$scratch = $null
$parked = $null
$keepScratch = $false
$hasPending = $false
try {
    Assert-Closed
    $interrupted = Read-Pending
    if ($interrupted -and (Test-Path -LiteralPath $root) -and
        !(Test-Path -LiteralPath (Join-Path $interrupted 'candidate'))) {
        $activatedReceipt = Read-Receipt $root
        try {
            if ($activatedReceipt.channel -eq 'stable') { Assert-SignedCandidate $root $activatedReceipt.publisher }
            Test-InstalledResources $root
            Set-Integration $activatedReceipt
        } catch {
            if (!(Test-Path -LiteralPath $previous) -and !(Test-Path -LiteralPath $repairOriginal)) {
                Remove-Integration $activatedReceipt
            }
            Move-Item -LiteralPath $root -Destination (Join-Path $interrupted 'candidate')
        }
    }
    if (Test-Path -LiteralPath $repairOriginal) {
        $restored = Read-Receipt $repairOriginal -AllowDamaged
        if (Test-Path -LiteralPath $root) {
            $null = Read-Receipt $root
            Clear-PrivateDirectory $repairOriginal
        } else {
            Assert-Integration $restored
            Move-Item -LiteralPath $repairOriginal -Destination $root
            Set-Integration $restored
        }
    }
    if (!(Test-Path -LiteralPath $root) -and (Test-Path -LiteralPath $previous)) {
        $restored = Read-Receipt $previous
        Assert-Integration $restored
        if ($restored.channel -eq 'stable') { Assert-SignedCandidate $previous $restored.publisher }
        Test-InstalledResources $previous
        Move-Item -LiteralPath $previous -Destination $root
        Set-Integration $restored
    }
    if ($interrupted) {
        $retired = Join-Path $interrupted 'retired'
        if ((Test-Path -LiteralPath $retired) -and !(Test-Path -LiteralPath $previous)) {
            $null = Read-Receipt $retired
            Move-Item -LiteralPath $retired -Destination $previous
        }
        Clear-PrivateDirectory $interrupted
        Remove-Item -LiteralPath $pendingPath
    }
    $current = if (Test-Path -LiteralPath $root) { Read-Receipt $root -AllowDamaged:($Action -eq 'Repair') }
    if ($Action -eq 'Install' -and $current) { throw 'Use Repair or Upgrade for an existing installation.' }
    if ($Action -ne 'Install' -and !$current) { throw 'No owned Desktop Native installation was found.' }
    if ($current) { Assert-Integration $current }
    if (Test-Path -LiteralPath $previous) { $null = Read-Receipt $previous }

    if ($Action -eq 'Uninstall') {
        Remove-Integration $current
        Clear-PrivateDirectory $root
        Clear-PrivateDirectory $previous
        Write-Output 'Uninstalled Desktop Native. Its profiles and repositories are still available.'
        return
    }

    $scratch = Join-Path $parent ('.desktop-native-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    "$NativeProduct $root" | Set-Content -LiteralPath (Join-Path $scratch 'owner.txt') -Encoding UTF8
    $stage = Join-Path $scratch 'candidate'
    if ($Action -eq 'Rollback') {
        if (!(Test-Path -LiteralPath $previous)) { throw 'No verified previous installation is available.' }
        $candidate = Read-Receipt $previous
        Copy-Item -LiteralPath $previous -Destination $stage -Recurse
        if ($candidate.channel -eq 'stable') { Assert-SignedCandidate $stage $current.publisher }
    } else {
        if (!$Archive -or $ExpectedSha256 -notmatch '^[0-9a-fA-F]{64}$') {
            throw 'Supply the package and its independently obtained SHA-256 checksum.'
        }
        $zip = Join-Path $scratch 'input.zip'
        $uri = $null
        if ([Uri]::TryCreate($Archive, [UriKind]::Absolute, [ref]$uri) -and $uri.Scheme -in @('http', 'https')) {
            if ($uri.UserInfo -or ($uri.Scheme -ne 'https' -and !$uri.IsLoopback)) {
                throw 'Use HTTPS or a loopback-only test endpoint without URL credentials.'
            }
            Invoke-WebRequest -Uri $uri -OutFile $zip -UseBasicParsing -TimeoutSec 45 -MaximumRedirection 0
        } else {
            Copy-Item -LiteralPath (Resolve-Path -LiteralPath $Archive).ProviderPath -Destination $zip
        }
        if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $ExpectedSha256) {
            throw 'The archive checksum does not match the reviewed package.'
        }
        New-Item -ItemType Directory -Path $stage | Out-Null
        Expand-NativePackage $zip $stage
        $manifest = Read-NativeManifest $stage
        Assert-NativeTree $stage $manifest
        $architecture = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
        if ($manifest.architecture -ne $architecture) { throw 'This package architecture does not match Windows.' }
        if ($current -and ($manifest.channel -ne $current.channel -or $manifest.architecture -ne $current.architecture)) {
            throw 'Choose a package for the installed channel and architecture.'
        }
        if ($Action -eq 'Repair' -and ([version]$manifest.version -ne [version]$current.version -or
            $ExpectedSha256 -ne $current.archiveSha256)) { throw 'Repair requires the exact installed package.' }
        if ($Action -eq 'Upgrade' -and [version]$manifest.version -le [version]$current.version) {
            throw 'Upgrade requires a newer package.'
        }
        $publisher = if ($current) { $current.publisher } else { $PublisherThumbprint }
        if ($manifest.channel -eq 'stable') { Assert-SignedCandidate $stage $publisher }
        $candidate = [pscustomobject]@{
            schema = 1
            product = $NativeProduct
            root = $root
            channel = $manifest.channel
            architecture = $manifest.architecture
            version = $manifest.version
            archiveSha256 = $ExpectedSha256
            publisher = $publisher
            shortcut = if ($current) { $current.shortcut } elseif (!$NoShortcut) {
                Join-Path (Get-NativeAbsolutePath $ShortcutDirectory) 'Desktop Native.lnk'
            }
            links = if ($current) { $current.links } else { [bool]$RegisterLinks }
        }
        $candidate | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage $NativeReceipt) -Encoding UTF8
    }
    Assert-Integration $candidate
    Test-InstalledResources $stage
    Assert-Closed
    $journal = Join-Path $scratch 'pending.json'
    @{ product = $NativeProduct; root = $root; name = (Split-Path $scratch -Leaf) } |
        ConvertTo-Json | Set-Content -LiteralPath $journal -Encoding UTF8
    [IO.File]::Move($journal, $pendingPath)
    $hasPending = $true

    $original = if ($Action -eq 'Repair') { $repairOriginal } else { $previous }
    $movedOriginal = $false
    $activated = $false
    try {
        if ($Action -ne 'Repair' -and (Test-Path -LiteralPath $previous)) {
            $parked = Join-Path $scratch 'retired'
            Move-Item -LiteralPath $previous -Destination $parked
        }
        if ($current) {
            Move-Item -LiteralPath $root -Destination $original
            $movedOriginal = $true
        }
        Move-Item -LiteralPath $stage -Destination $root
        $activated = $true
        Test-InstalledResources $root
        Set-Integration $candidate
    } catch {
        $keepScratch = $true
        if ($activated) {
            if (!$current) { Remove-Integration $candidate }
            Move-Item -LiteralPath $root -Destination $stage
        }
        if ($movedOriginal) { Move-Item -LiteralPath $original -Destination $root }
        if ($parked -and (Test-Path -LiteralPath $parked)) { Move-Item -LiteralPath $parked -Destination $previous }
        $keepScratch = $false
        throw
    }
    if ($Action -eq 'Repair') { Clear-PrivateDirectory $repairOriginal }
    Write-Output "Desktop Native $($candidate.version) is installed at $root."
} finally {
    try {
        if (!$keepScratch) {
            Clear-PrivateDirectory $scratch
            if ($hasPending) { Remove-Item -LiteralPath $pendingPath }
        }
    } finally {
        $lease.Dispose()
    }
}
