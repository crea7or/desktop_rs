# Working on Desktop Native

This repository holds Desktop Native, an unofficial port of GitHub Desktop from Electron to Rust
and GPUI. It started as a fork, so most files by number are GitHub Desktop's, but the work happens
in `native/`.

| Path | Use |
| --- | --- |
| `native/` | The port. Make changes here. |
| `app/` | GitHub Desktop's Electron sources. Read them to learn how something should look and behave. Do not change, build or test them. |
| `docs/`, `script/`, `eslint-rules/`, `package.json` | GitHub Desktop's documentation and tooling. They do not apply to the port. |

Read [`native/README.md`](native/README.md) for the features and commands, and the
[contributing guide](.github/CONTRIBUTING.md) before preparing a pull request.

## Matching GitHub Desktop

- The port aims to look and work like GitHub Desktop. Before changing the interface, find the same
  feature in `app/src/ui` and its styles in `app/styles`, and take the wording, sizes and behavior
  from there.
- Where the port differs on purpose, usually to protect the user's files, keep the difference and
  explain it in a comment.
- Only Windows is ported. Keep `core`, `storage` and `platform` building on Linux; CI tests them.

## Code

Workspace crates, under `native/crates/`:

| Crate | Owns |
| --- | --- |
| `diff` | Parsing and projecting diffs. |
| `core` | Shared types, preferences and the service traits. No GUI, SQLite or operating system calls. |
| `git` | Git commands, their output and index changes. |
| `github` | The GitHub API. |
| `storage` | SQLite and the profile. |
| `platform` | Operating system calls and process control. |
| `ui` | The GPUI interface. It reaches everything else through the traits in `core`. |
| `desktop` | The application, `desktop-native`. It connects the services to the interface. |

`native/scripts/check-dependencies.ps1` enforces these boundaries. Do not add a dependency between
crates to get around it.

- Run Git, network and file work on the background executor, never while drawing or handling input.
- Drawing runs often. Do not copy or scan whole histories, diffs or file lists there; keep derived
  data with its source and draw only the visible rows.
- Writes to a repository take its write lease and check that what the user reviewed is still true.
  Find a worktree while holding the lease, not before.
- Never lose the user's work. A destructive action needs a confirmation or a recovery copy, and a
  commit must not include something the user cannot see without saying so.
- Give every control an accessible name and role. The interface tests find controls by them.
- Use the helpers and colors in `crates/ui/src/controls.rs` instead of new one-off styles.
- Text styles come from `crates/ui/src/typography.rs`. Do not set a font size in a view.
- Comments explain why, in plain words. Keep files in UTF-8 with LF line endings.

## Checks

Run these from `native/` in PowerShell 7. While working, run only the tests that cover the change;
run all of them before a pull request.

```powershell
cargo fmt --all -- --check
./scripts/check-dependencies.ps1
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

- Interface tests are in `crates/ui/src/shell/tests.rs` and use the in-memory demo repositories in
  `crates/ui/src/demo.rs`. Git tests are in `crates/git/tests` and need Git 2.48 or newer.
- `tests/windows-preview.ps1` drives a packaged build with UI Automation. `native/README.md` says
  how to package and run it. Look at the running application after changing the interface.
- Set `CARGO_TARGET_DIR`, `TEMP` and `TMP` if build output should stay outside the repository.
- Use made-up names and addresses such as `mona@example.com` in fixtures, never real ones.
- Say plainly what was not checked.

## Do not

- Add GitHub's logos, icons or illustrations to the port.
- Add third-party code or assets without listing them in `native/THIRD-PARTY.md`.
- Change the pinned toolchain, GPUI or gpui-component versions as part of other work.
