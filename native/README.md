# Desktop Native preview

Desktop Native is an unofficial Rust and GPUI port of [GitHub Desktop](https://github.com/desktop/desktop). It is not made, endorsed or supported by GitHub. The port's repository is [crea7or/desktop_rs](https://github.com/crea7or/desktop_rs).

The Rust and GPUI preview runs beside the reference Desktop application. **File ▸ Add local repository…** accepts a local Git working tree or subfolder. The repository selector reopens saved working trees. The active repository refreshes after external changes or when the window regains focus. Changes displays Git status and file diffs. History loads more commits as you scroll and shows the selected commit's changed paths. It returns to the newest commits when HEAD changes. The branch toolbar lists refs and offers switching to eligible local branches.

Install Git 2.48 or newer. The preview checks an explicit `--git` override, the planned bundled Git path under `resources/git`, and absolute PATH entries in that order. Use `open [folder]`, a positional folder or `--open <folder>` to open a repository. A second invocation forwards to the existing native profile. Relative paths resolve in the invoking directory. Use `clone [-b branch] <url or owner/name>` to populate the clone review form.

In History, use **Select branch to compare…** and choose a local or remote-tracking branch. **Ahead** shows commits found only on HEAD. **Behind** shows commits found only on the selected branch. Select a commit to inspect its changed paths. Clear the field to leave the comparison.

If a saved repository is missing, select it in Recent Repositories and choose **Locate…** to point the saved entry at a Git worktree, or remove the entry from the profile. Removing it leaves repository files on disk.

Use **Edit repository alias…** in the app menu to rename a saved entry. You can also drop one Git folder onto the preview. If a linked checkout disappears and the main checkout is still available, choose **Open main worktree** to open it separately.

Graph draws the branches as vertical lines, newest commits at the top: where they split off and where they are merged. Select a commit to see its changed paths and diffs. Point at a line to follow it and see its branch; Git keeps no name for a deleted branch, so such a line is named from its merge message when that has one. Choose the current and default branch, local branches or all branches, or select **Hide merged branches** to follow first parents only. Shift and the wheel move wide graphs sideways. History is read in parts: the first commits show at once, **Stop** keeps what was read and **Continue** goes on from there. Reading continues while another tab is open and pauses after each 500,000 commits. The commit relations are kept in the profile's `cache/graphs` folder, so opening the graph again reads only what is new. Hold Shift while choosing Refresh to read everything again.

Changes combines path and status filters and shows when filters hide included paths. Select a path to change its inclusion, which is held in the preview. In History and branch comparisons, hold Shift to select consecutive commits across nearby pages you have visited and see their combined changed paths. The selection is limited to 500 commits. Ctrl-click on Windows or Command-click on macOS toggles individual commits. Local only reflects the last known upstream or local remote-tracking refs. If History cannot load, Changes remains available and History offers Retry.

Select a file in Changes or History to review its diff. Choose **Split** or **Unified** in the diff options, Find in diff to navigate matches, and Expand context to show folded lines. Shift extends a text selection or a line-inclusion range according to the control used. Copy patch and Copy reverse patch export the selected changes for a supported regular text file. Changes and History keep separate whitespace preferences. Image diffs offer two-up, swipe, onion skin and difference views. Inspection and patch copying leave Git state and working files untouched.

## Local writes

In Changes, choose the included paths, enter a summary and select **Commit … to <branch>**. In a supported diff, click line numbers or a hunk handle to include or exclude lines. As in GitHub Desktop, the commit runs without a review; **Review commit…** appears instead for amends, signed commits, an unconfirmed identity, or when **Review commits before committing** is on. The review shows the selection and commit identity. With staging present, choose **Review unstaged selection…** to commit selected paths that do not overlap staging. Use **Review staged diff** in a staged file's context menu to inspect its staged version and **Review staged commit…** to commit the entire reviewed index while retaining unstaged edits. Amend and undo require a clean index. **Undo** under the commit button takes back the latest commit that is on no remote, tag or other branch.

The app menu's **Commit identity…** command switches between Git configuration and an explicitly supplied native identity. Assignments are stored for the current worktree in the preview profile. A managed identity affects native commit processes without changing Git's configuration. Choose the editor and shell in **Options → Integrations** (**Settings** on macOS). On Windows the lists show the installed ones; **Configure custom editor…** and **Configure custom shell…** take a path and arguments, where `%TARGET_PATH%` stands for the file or folder to open.

The app menu offers repository creation, local branch and tag actions, **Stashes…**, local Git identity, a Windows terminal and **Undo latest local commit…**. Applying a stash keeps its source entry. On Git's files ref backend, you can drop a uniquely identified native stash from the stack and retain it under the displayed recovery ref. Forgetting a repository removes its saved registration.

In Changes, **Discard selected lines…** keeps an original copy in Git metadata. On Windows, **Discard unstaged changes…** restores tracked files from the index. **Discard staged and working changes…** restores the selected paths from HEAD and archives the prior staged tree under the displayed recovery ref. **Discard all changes…** reviews all changed paths, including those hidden by filters. The workflow recycles existing regular files, keeps recovery copies and stops at the first failure. A staged rename requires a vacant source path. Ignored entries and nested submodule worktrees stay in place.

On Windows, the commit summary and description are checked with the system dictionaries for English and your preferred Windows languages. A word is underlined when none of them knows it. Right-click it for suggestions or to add it to your Windows dictionary. **Options ▸ Advanced ▸ Check spelling** turns this off. macOS and Linux have no spell checking yet.

Commit review displays when Git will sign with its configured signer. The app checks the policy again before starting the commit. Credential entry belongs to the configured signer.

The repository toolbar offers **Fetch**, **Pull**, and **Push** for direct HTTPS, SSH and local bare endpoints with standard branch tracking. It shows upstream divergence and reports object transfer progress when Git supplies it. Each one checks the branch and destination, then starts at once. Only a force push asks for confirmation, which **Options ▸ Prompts** can turn off. Pull requires a clean worktree. It merges when the branches have diverged, unless `pull.rebase` or `pull.ff` in your Git configuration says otherwise. For an unpublished branch, use **Publish branch** to create its upstream.

**Repository ▸ Repository settings… ▸ Remote** shows sanitized addresses and cached upstream state. It provides reviewed configuration edits, fetch with optional pruning and Push to a selected remote. Background fetch and Push after commit are off by default and can be enabled per registration. Open the branch picker to work with cached tracking branches and publish a local tag. Removing a remote from the client and deleting a server branch are separate actions.

Choose **Clone repository…** on Windows for a direct source and a new destination. You can specify a branch, choose a parent directory using the folder picker, or return to the populated form after a failed clone. Missing registrations have **Clone again**, which replaces that registration after publication and starts the replacement with fresh commit identity and synchronization preferences. Direct HTTPS clones can download LFS files and initialize top-level submodules from the same HTTPS origin before publication. The Remote settings provide explicit, repository-scoped LFS filter setup and hook repair.

HTTPS uses the configured Git credential helpers by default. In the Remote settings, Windows repositories can opt into **Use native HTTPS sign-in…**. The prompt can use credentials for the current operation or save them in Windows Credential Manager after the server accepts them. Saved credentials are scoped to the repository URL and account. You can also select Git Credential Manager or an external askpass. Configure an absolute `core.askPass` path for the latter.

SSH requires a trusted host key. **Approve SSH fetch host…** and **Approve SSH push host…** accept a public key obtained from the Git server administrator and show its SHA-256 fingerprint before approval. Approval applies to the repository and direction's reviewed host. Windows can use the system OpenSSH client if installed. HTTPS refuses embedded credentials and redirects. Fetch and Push pin the effective Git route after resolving configured URL rewrites. Explicit Git and environment proxy settings take precedence over Windows user proxy configuration.

## GitHub pull requests

Open **Pull requests** in the toolbar or branch picker. Select a PR or enter its number to review commits, changed files, and check runs. Checkout verifies the current PR head through the configured base remote and opens a local `pr/<number>` branch. Use **Preview pull request…** to change the base and review the range. Publish the reviewed branch through Git, then continue in the browser to submit the PR. An unpublished branch can be reviewed against its last fetched base first.

The Windows preview uses system curl for the GitHub API. To enable device sign-in, configure a separately registered OAuth application's public ID in `DESKTOP_NATIVE_GITHUB_CLIENT_IDS` as `https://github.com=<client-id>`. An Enterprise Server HTTPS origin can be enabled with `DESKTOP_NATIVE_GITHUB_ENTERPRISE` and its own client ID in the same list. Separate multiple entries with commas. Windows stores the session secret in Credential Manager and keeps assignment metadata in the preview profile. Git fetch and push use their existing credential configuration.

With an assigned account, **Browse repositories…** opens the authenticated clone list. **Publish repository…** reviews the owner and visibility before creating an empty GitHub repository. If creation succeeds and setup or the initial push fails, use **Connect existing…** with the same owner, name and visibility to verify that repository and resume local setup. **Review merged branches…** reports candidates based on the most recently fetched default branch.

The command `--link "desktop-native://openrepo?url=https%3A%2F%2Fgithub.com%2Fowner%2Frepo&pr=42"` opens a numeric PR intent for a matching registered worktree. A `branch` can request a reviewed checkout, and `filepath` offers an explicit reveal of a contained file when the requested ref is checked out. For a fork PR, use `pr=42&branch=pr%2F42`. On Windows, run `packaging/windows/register-preview-link.ps1 -Executable <installed exe>` to opt in to the per-user `desktop-native` protocol. Add `-Unregister` to remove that installation's registration.

With the protocol registered to the running executable and the default profile open, Windows notification clicks pass a local notice ID back to the app. Clicking the body or **View checks** waits for the current dialog or operation, then opens the watched PR if its worktree and account still match. The in-app notice remains available as a fallback.

**Repository and branch rules…** shows the default branch, active ruleset rules, and a verified fork parent you can review as an `upstream` remote. **Manage repositories…** shows assignments for registered repository groups on the selected account's host. **Use GitHub commit identity…** requires review and uses that identity only while the repository has the corresponding account assigned. **Add GitHub coauthors…** in Changes searches provider-supplied mentionables by login or name. It falls back to contributors for public access and servers without the mentionables endpoint.

In an open PR, select **Notify on failed checks** to watch for new failures while Desktop Native is running. A notification opens the reviewed PR under its assigned account. For an eligible failed check, use **Rerun…** to review and submit a rerun without leaving the app.

Use **Review fork workflows…** in a fork PR to inspect the exact Actions run and attempt before approving it. After a protected push rejection, the app can inspect the target branch's classic protection or start a new local branch from the retained commit. **Review merged branches…** reports cleanup candidates and lets you confirm one local branch at a time. Git and the remote are checked again before deletion.

Use **GitHub tutorial…** from the menu or the empty repository view to create a separate practice repository. Sign in to its account, review the verified commit identity, and follow the steps to publish a private repository and open your first PR. **Pause tutorial** saves your current step and assigned account for the next launch.

```powershell
& $extractedExecutable --profile $profileDir --git 'C:\Program Files\Git\cmd\git.exe' --open $workingFolder
```

## Assisted commit proposals

On Windows, open **Options → Copilot** to save a GitHub.com account or a named OpenAI-compatible HTTPS endpoint. Enter the runtime executable, choose an optional GitHub model or a required custom model, and supply the provider token. The native profile saves each provider's settings and Windows Credential Manager stores its credential. Select a saved entry to use it for later requests. Use **Refresh Copilot quota** for the selected GitHub account. **Open repository in Copilot app** hands the active worktree to an installed app. **App location** in **Options → Integrations** overrides discovery and is separate from the SDK runtime path.

For an explicit startup override, launch the profile owner with `--copilot-cli <absolute executable>` and `--copilot-account <GitHub.com login>`. Supply a Copilot-capable credential in the process environment as `DESKTOP_NATIVE_COPILOT_TOKEN`. The app pins Rust SDK 2.0.16 and expects the compatible Copilot 1.0.129 runtime distribution. Configure the executable from that distribution with its companion assets in place. The preview package does not provision the runtime. [Rust SDK](https://docs.rs/crate/copilot-sdk/2.0.16) · [Local runtime setup](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/local-cli)

Open **Propose commits** in Changes to review the provider and included paths. **Request proposal** authorizes sending selected text to that provider for the request. The payload uses opaque IDs and omits file paths, unchanged context, excluded changes, and binary content. Review the order, paths and proposed changed-line ranges before choosing **Apply proposed commits**. If grouping is uncertain, the review can offer a single commit covering the selection.

Use **Suggest commit message** to review a title and body for the included changes. **Use in draft** fills the editable commit fields. For a conflicted file, **Suggest resolution** can propose replacements for its conflict blocks or a choice for a modify/delete conflict. Review the result before applying it to the working file, then use **Mark as resolved** to stage it.

When multiple files are in conflict, **Suggest conflict resolutions** opens a batch review. Preview each proposal and check the files to update before choosing **Apply selected resolutions**.

## Build on Windows

See the [Windows packaging and migration guide](packaging/windows/README.md) for the per-user installer, repair, rollback, and the GitHub Desktop profile export and import. The locked Windows candidate includes the pinned Git distribution. The standalone executable uses an explicit Git override, a colocated bundle, or an installed Git executable.

Install the MSVC C++ Build Tools and Windows 10 or 11 SDK. The native shell uses Direct3D 11 and DirectWrite. Release shader compilation requires the SDK's `fxc.exe`. Rustup reads [rust-toolchain.toml](rust-toolchain.toml) and installs the pinned compiler, rustfmt and Clippy. The manifests use the official GPUI and platform release with a single GPUI package source. [GPUI Windows prerequisites](https://gpui.rs/docs/platforms/windows/) · [GPUI release v0.3.0](https://github.com/zed-industries/gpui/releases/tag/v0.3.0)

In PowerShell from this directory, set `$env:CARGO_TARGET_DIR` to the build directory and `$preview` to a fresh absolute archive path. Use a task-owned scratch directory for the archive, extracted preview, test profiles, and Cargo outputs. Set `TEMP` and `TMP` before running tests to place generated profiles in the same scratch directory.

```powershell
cargo fmt --all -- --check
./scripts/check-dependencies.ps1
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
./packaging/windows/package-preview.ps1 -Executable "$env:CARGO_TARGET_DIR/debug/desktop-native.exe" -Destination $preview
```

Extract the ZIP, then run the executable from the extracted directory. It needs no other files. The profile defaults to the local user application-data directory or a separate absolute directory passed with `--profile`. A new profile starts onboarding and stores preferences in SQLite. The console debug build supports `--check-install` to verify the installation, including any bundled Git, without starting the UI.

Pass `-GitArchive` with the official PortableGit 2.56.1.2 self-extracting archive to package the pinned Git, OpenSSH, Git LFS, Git Credential Manager and their runtime files under `resources/git`. The packaging script verifies the publisher's SHA-256 digest and the target executable architecture before extraction. Use `-Architecture arm64` with the ARM64 archive and executable. Windows x64 is the qualified preview target. The explicit `--git` option takes precedence over bundled Git. Unbundled development builds can use Git 2.48 or newer from PATH. [Git for Windows release and checksums](https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.2)

The Windows UI Automation smoke runs against the extracted debug executable from another working directory. Pass an existing empty scratch directory. The script starts and terminates its own test processes.

```powershell
./tests/windows-preview.ps1 -Executable $extractedExecutable -ScratchRoot $testDirectory
```

`--exercise-simulated` opens the foundation demo used by the Windows smoke script: four in-memory repositories served through the same repository services as Git (`crates/ui/src/demo.rs`), with writes refused. `--exercise-startup-delay`, `--exercise-quit`, and `--simulate-graphics-failure` are additional fixture switches.

## Controls

Tab and Shift+Tab move between controls. Enter or Space activates a focused button. Alt+A opens the in-window menu. On Windows, Ctrl+T opens the repository picker, Ctrl+P pushes, Ctrl+Shift+P pulls, Ctrl+O opens the folder picker, Ctrl+, opens Options, Ctrl+1, Ctrl+2 and Ctrl+3 switch views, and F5 refreshes the repository. After clicking the splitter, Left and Right resize the sidebar. Escape cancels an in-window picker or dialog and restores focus. Ctrl+Enter commits a nonempty draft once composition is complete.

GPUI owns windowing, rendering, accessibility and command dispatch. GPUI Component supplies retained text editing, selections, IME protocol, undo, spelling hooks, a spinner and tooltips. The shell owns command admission, picker selection, and confirmation rules. [Third-party and asset provenance](THIRD-PARTY.md)

## Ownership and portability

- [Core](crates/core/) owns typed preferences, session identities, cancellation and visible bounds. It has no dependency on GUI, SQLite or host APIs.
- [Storage](crates/storage/) owns SQLite and the profile schema. It preserves native path encodings for the registered worktree and its Git directory.
- [Git](crates/git/) owns Git command arguments, output parsing and index transitions. [Platform](crates/platform/) resolves the executable and owns process control, user-local paths and activation. Windows uses a current-user named pipe and the Unix adapter uses a private socket. The application coordinates whole operations by the physical common Git directory.
- [UI](crates/ui/) consumes the shared repository and session services. The [application](crates/desktop/) elects the profile owner and wires services to Git and SQLite.
- [Native CI](../.github/workflows/native-foundation.yml) checks, tests, packages and smoke-tests the application on Windows, the only ported platform. On Linux it tests only the core, storage and platform crates, which keeps them portable. The macOS and Linux applications are not built until those ports start. [GPUI platform requirements](https://gpui.rs/docs/platforms/)
