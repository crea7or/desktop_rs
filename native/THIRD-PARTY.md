# Phase 01 asset and library provenance

The native workspace is covered by the parent [MIT license](../LICENSE). The refresh icon in [refresh.svg](resources/refresh.svg) was drawn for the native preview. It contains no upstream product artwork or fonts. The preview uses fonts resolved by the OS and GPUI.

- GPUI and its platform crates are published by Zed Industries. The official 0.3.0 sources and license files are in the release tree. [GPUI v0.3.0](https://github.com/zed-industries/gpui/tree/v0.3.0)
- GPUI Component 1.0.0 and its base and asset dependencies come from GPUI Kit. The component is MIT or Apache-2.0 as published in its Cargo manifest. Its asset set has separate provenance in the upstream asset crate. [GPUI Kit](https://github.com/longbridge/gpui-kit)
- rusqlite is distributed under MIT and bundles SQLite, whose source is in the public domain. [rusqlite](https://github.com/rusqlite/rusqlite) · [SQLite copyright](https://sqlite.org/copyright.html)

The [lockfile](Cargo.lock) records the full transitive dependency graph. The [Windows candidate builder](packaging/windows/build-release.ps1) includes a target-filtered dependency inventory in the unsigned preview and keeps the symbol file separate. Review full redistribution notices and approval before using the stable channel. The package invokes host services for fonts, the Windows credential vault and system curl. The Copilot runtime is provisioned separately.

A preview packaged with `-GitArchive` includes PortableGit 2.56.1.2 with the upstream Git for Windows license and distribution files under `resources/git`. The pinned upstream archive supplies OpenSSH, Git LFS, and Git Credential Manager. [Git for Windows upstream release and source archives](https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.2)
