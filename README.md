# Desktop Native

Desktop Native is an unofficial port of [GitHub Desktop](https://github.com/desktop/desktop)
from Electron, TypeScript and React to [Rust](https://www.rust-lang.org/) and
[GPUI](https://www.gpui.rs/). It aims to look and work like GitHub Desktop 4 while running as a
native application.

> [!IMPORTANT]
> This project is not made, endorsed or supported by GitHub. Report problems with the port in
> [crea7or/desktop_rs](https://github.com/crea7or/desktop_rs/issues), not to the GitHub Desktop
> project.

> [!WARNING]
> Desktop Native is an early preview (version 0.1.0). Only Windows is ported so far. macOS and
> Linux builds compile and pass the headless tests, but they have not been ported or checked
> and are not ready to use.

## Platform status

| Platform | Status |
| --- | --- |
| Windows 10 and 11, x64 | Preview. Built, packaged and tested on screen with UI Automation. |
| Windows on ARM64 | Can be packaged (`-Architecture arm64`), not tested. |
| macOS | Not ported. Compiles in CI. It has no native menu bar yet, and display, input, accessibility and packaging are unchecked. |
| Linux (X11 and Wayland) | Not ported. Compiles in CI. Display, input, accessibility and packaging are unchecked. |

## What works

On Windows the preview covers GitHub Desktop's main workflows:

- **Repositories:** add a local repository, create one or clone by URL; a repository list with
  ahead/behind counts; repository settings for remotes, `.gitignore` and the commit identity.
- **Changes:** changed files with filters, a diff view (unified or split, with whitespace and
  context options), line and hunk inclusion, discarding with recovery copies, stashes, and the
  commit form with co-authors, amend and Undo.
- **History:** the commit list with branch comparison (ahead and behind), the selected
  commit's files and diffs, and multi-commit selection.
- **Branches:** create, rename, delete and switch branches; merge, squash and rebase; fetch,
  pull, push and publish.
- **GitHub:** device sign-in, pull requests with checks, publishing a repository and opening a
  pull request in the browser. Sign-in needs a separately registered OAuth application, and
  GitHub Enterprise Server is enabled through an environment variable; see
  [`native/README.md`](native/README.md#github-pull-requests).
- **Options:** Desktop's Accounts, Integrations, Copilot, Git, Appearance (light, dark, system
  and high-contrast themes), Notifications, Prompts, Advanced and Accessibility pages.

Not yet ported: Enterprise sign-in from the welcome screen and Options, the Fork behavior
settings, release notes and automatic updates, and the macOS and Linux applications.

## Getting it

No builds are published yet. Build the preview from source on Windows:

1. Install [Git](https://git-scm.com/) 2.48 or newer,
   [rustup](https://rustup.rs/), the MSVC C++ Build Tools and the Windows 10 or 11 SDK.
   Rustup installs the pinned Rust toolchain from
   [`native/rust-toolchain.toml`](native/rust-toolchain.toml).
2. Build and package it from the `native` folder:

   ```powershell
   cd native
   cargo build --release -p desktop-native --locked
   ./packaging/windows/package-preview.ps1 -Executable target/release/desktop-native.exe -Destination $env:TEMP\desktop-native-preview.zip
   ```

3. Extract the ZIP and run `desktop-native.exe` from the extracted folder.

[`native/README.md`](native/README.md) covers the full feature guide, command-line options,
tests and the checks to run before a change. The
[Windows packaging guide](native/packaging/windows/README.md) covers release candidates with
bundled Git, the per-user install script, and importing a GitHub Desktop profile.

## Repository layout

| Path | Contents |
| --- | --- |
| [`native/`](native/) | The port: a Rust workspace with `core`, `storage`, `git`, `platform`, `diff`, `github`, `ui` and the `desktop` application. |
| [`app/`](app/) | GitHub Desktop's original Electron sources, kept as the reference the port is compared against. The port also reads its MIT license template and style sheets from here. |
| [`docs/`](docs/) | GitHub Desktop's original documentation. It describes the Electron application, not the port. |

## Contributing

Open issues and pull requests in
[crea7or/desktop_rs](https://github.com/crea7or/desktop_rs). Run the checks listed in
[`native/README.md`](native/README.md#build-on-windows) before sending a change.
[`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md) and [`docs/`](docs/) are GitHub
Desktop's own and describe the Electron project.

## License

**[MIT](LICENSE)**, as for GitHub Desktop. Third-party code and assets used by the port are
listed in [`native/THIRD-PARTY.md`](native/THIRD-PARTY.md).

The port uses its own logo and icon. The MIT license does not grant rights to GitHub's
trademarks, which include the logos kept with the original sources in
[`app/static/logos`](app/static/logos). GitHub® and its stylized versions and the Invertocat
mark are GitHub's trademarks or registered trademarks; follow GitHub's
[logo guidelines](https://github.com/logos) when using them.
