# Desktop Native - Copilot instructions

This repository is an unofficial port of GitHub Desktop to Rust and GPUI. Follow
[AGENTS.md](../AGENTS.md), which has the layout, code rules and checks.

In short:

- Change the Rust workspace in `native/`. The TypeScript, React and Electron code in `app/` is
  GitHub Desktop's, kept only as the reference for how the port should look and behave.
- Do not run npm or suggest TypeScript changes.
- Check changes from `native/` with `cargo fmt --all -- --check`,
  `./scripts/check-dependencies.ps1`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --locked`.
- Report security problems as described in [SECURITY.md](../SECURITY.md), not in public issues.
