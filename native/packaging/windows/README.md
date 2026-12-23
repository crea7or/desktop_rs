# Desktop Native for Windows

## Build and inspect a candidate

From the source checkout, run the locked preview build with PowerShell 7 and the toolchain pinned in `native/rust-toolchain.toml`. Provide the official PortableGit archive for the target Windows architecture. The package builder checks its pinned SHA-256 before extraction. The build uses the `optimized` Cargo profile, which makes the executable about a third smaller than `--release` and needs several gigabytes of free memory. Set the Cargo directories and temporary directory explicitly when building in isolated scratch space. [Git for Windows 2.56.1.windows.2](https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.2)

~~~powershell
.\build-release.ps1 -CandidateDirectory $candidate -GitArchive $portableGit -Architecture x64
~~~

The candidate directory contains the preview ZIP, its SHA-256, a locked Windows dependency inventory and a PDB for private symbol retention. The ZIP includes resources, notices and the pinned Git, LFS, SSH and Credential Manager components supplied by PortableGit. Keep the three maintenance scripts together. Trusted distribution must provide the ZIP hash and the maintenance scripts through an approved channel. A hash supplied alongside an untrusted download cannot establish publisher identity.

The optional stable packaging path accepts a separately signed executable, bundled Git and the dependency inventory. Stable installation requires a valid Authenticode signature and the previously trusted certificate thumbprint. Production signing, distribution rights and controlled enrollment remain release qualifications. [Microsoft Authenticode verification](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.security/get-authenticodesignature)

## Install, update and roll back

The per-user install defaults to Local AppData under Programs/Desktop Native. The native profile lives separately under the Desktop Native application-data identity. Use the Start Menu shortcut, or directly invoke the installed executable with **open**, **clone** or **--link**. Pass **-InstallRoot** consistently if you use a custom location. **-RegisterLinks** opts in to the per-user **desktop-native** protocol on initial install. Existing GitHub Desktop protocol and profile files remain independently owned.

~~~powershell
.\install-native.ps1 -Action Install -Archive $localZip -ExpectedSha256 $reviewedHash
.\install-native.ps1 -Action Upgrade -Archive $nextZipOrHttpsUrl -ExpectedSha256 $reviewedNextHash
.\install-native.ps1 -Action Rollback
.\install-native.ps1 -Action Repair -Archive $localZip -ExpectedSha256 $reviewedHash
.\install-native.ps1 -Action Uninstall
~~~

Quit the app before maintenance. The installer keeps one verified previous payload, tests the staged resource layout before activation and verifies the newly active installation. Repair uses the original package hash. Uninstall refuses unknown entries under the installation folder and leaves native profiles, repositories and credentials available. Repair or rollback that restores an older binary may require a compatible profile schema. Keep a separate profile backup before changing versions. No repository reset is part of rollback.

The preview uses explicit archive selection for updates. Enterprise distribution can stage and approve ZIPs through existing management tooling. Automatic discovery, background update banners, an MSI/MSIX deployment and a machine-wide installer are outside this preview's supported distribution surfaces.

## Preview and import a GitHub Desktop profile

1. Close GitHub Desktop before copying its profile to a disposable test location. Use the reference application's **GitHub Desktop** renderer with that copy in an isolated, signed-out Windows account or VM. Keep the pristine original closed while extracting. The reviewed script needs the main app renderer's existing **Database** IndexedDB database and local storage, so launch the reference build against the copy before loading the script.
2. Open the main renderer DevTools with **Ctrl+Shift+I** in the reference Windows client. Evaluate [legacy-profile-export.js](legacy-profile-export.js) and call **downloadDesktopNativeLegacyProfile()**. Keep the exported JSON local. It contains worktree paths and aliases. The script reads the repository table in a read-only transaction and emits an allowlist.
3. Preview the export using an explicit, separate native profile and a new report path. Review source IDs marked duplicate, unavailable, deferred or stale. Apply using a second report path. Use the findings report after an exit code of zero.

~~~powershell
$options = @('--profile', ('"' + $nativeProfile + '"'))
$preview = @('--preview-legacy', ('"' + $export + '"')) + $options + @('--report', ('"' + $previewJson + '"'))
$apply = @('--import-legacy', ('"' + $export + '"')) + $options + @('--report', ('"' + $applyJson + '"'))
(Start-Process -FilePath $installedExe -ArgumentList $preview -Wait -PassThru).ExitCode
(Start-Process -FilePath $installedExe -ArgumentList $apply -Wait -PassThru).ExitCode
~~~

On success, the native profile receives verified local worktrees and aliases, explicitly missing local registrations, and supported theme and tab-width settings when there are no saved native settings. The last selected source entry is considered first for insertion. Existing native registrations and settings take precedence. Linked worktree identities come from Git and the filesystem. The importer skips network paths, inaccessible folders and input outside the supported schema. Review omitted entries and add them through **Open Folder** or **Locate repository…**. Source account associations and workflow preferences are counted as omissions. Re-enter editor and terminal settings and sign in separately. Drafts, secrets, provider data, caches, and recovery state stay in the original profile. Finish any legacy Git operation in its owning client before switching.

Keep the previous binary, the compatible native profile backup and the separate Electron profile during an opt-in pilot. Stop rollout after data loss, cross-account exposure, repeated startup failures, or broken local recovery. Keep the affected profiles and repository state intact while reviewing logs and reproducing against disposables. The native application has no default telemetry upload. Its local lifecycle log rotates at startup once it reaches 512 KiB and retains one previous generation.
