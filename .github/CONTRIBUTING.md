# Contributing to Desktop Native

Desktop Native is an unofficial port of [GitHub Desktop](https://github.com/desktop/desktop) to
Rust and GPUI. It is not made or supported by GitHub, so please do not send problems with the port
to the GitHub Desktop project.

## Reporting a problem

Search the [open issues](https://github.com/crea7or/desktop_rs/issues), then open a
[bug report](https://github.com/crea7or/desktop_rs/issues/new?template=bug_report.yaml). Steps that
reproduce the problem help most. Only Windows is supported for now.

Do not open a public issue for a security problem. Follow the [security policy](../SECURITY.md).

## Suggesting a change

The port aims to look and work like GitHub Desktop. A
[feature request](https://github.com/crea7or/desktop_rs/issues/new?template=feature_request.yaml)
for something GitHub Desktop has and the port lacks fits best. The
[README](../README.md#what-works) lists what is not ported yet.

## Changing the code

Open an issue before starting anything large, so the approach can be agreed first.

- Make changes in [`native/`](../native/). [`app/`](../app/) and [`docs/`](../docs/) are GitHub
  Desktop's own. They are kept as the reference and are not changed here.
- For UI work, compare with GitHub Desktop and its sources in `app/src/ui` and `app/styles`.
- Keep to the crate boundaries described in
  [`native/README.md`](../native/README.md#ownership-and-portability). A script checks them.
- Add a test for a bug you fix where a test is practical.
- List new third-party code and assets in [`native/THIRD-PARTY.md`](../native/THIRD-PARTY.md). Do
  not add GitHub's logos or illustrations.

[`native/README.md`](../native/README.md#build-on-windows) explains what to install. Run its checks
from the `native` folder before opening a pull request:

```powershell
cargo fmt --all -- --check
./scripts/check-dependencies.ps1
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Open the pull request against `development`. CI runs the same checks on Windows, then packages the
application and drives it with UI Automation.

Contributions are accepted under the repository's [MIT license](../LICENSE).
