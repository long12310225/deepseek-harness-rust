# dsh-desktop-app-rust

The DeepSeek Harness desktop application: a Tauri shell around the Rust harness
host and the pinned web client. This package installs the desktop application
for the current user and provides the `dsh-desktop` launcher.

## Install

```sh
npm install -g dsh-desktop-app-rust
dsh-desktop install
dsh-desktop
```

`npm install` runs the installer when lifecycle scripts are enabled. If the
install used `--ignore-scripts`, run `dsh-desktop install` once.

## Commands

```sh
dsh-desktop install      # install for the current user
dsh-desktop launch       # launch the installed application
dsh-desktop uninstall    # remove the application; user data is kept
dsh-desktop --version
```

The package installs one platform payload through npm optional dependencies:

| Platform | Package |
| --- | --- |
| Linux x64 | `dsh-desktop-app-rust-linux-x64` |
| macOS x64 | `dsh-desktop-app-rust-darwin-x64` |
| macOS arm64 | `dsh-desktop-app-rust-darwin-arm64` |
| Windows x64 | `dsh-desktop-app-rust-win32-x64` |

Linux payloads are `.deb` packages extracted under
`~/.local/opt/deepseek-harness` with a desktop entry under
`~/.local/share/applications`. macOS installs `DeepSeek Harness.app` under
`~/Applications`; Windows uses the per-user NSIS installer.

The macOS and Windows release artifacts are signed and notarized where the
release workflow has credentials. Pass `--require-signature` to make an invalid
signature fatal.

The desktop app uses Node 24 for the Cordis sidecar. The launcher passes the
current Node executable through `DSH_SIDECAR_NODE`.

User data lives under `DSH_HOME` (default `~/.dsh`) and is never removed by
`uninstall`.

## Project

- Source: <https://github.com/long12310225/deepseek-harness-rust>
- Issues: <https://github.com/long12310225/deepseek-harness-rust/issues>
- Install guide: <https://github.com/long12310225/deepseek-harness-rust/blob/main/docs/install.md>
- npm packaging notes: <https://github.com/long12310225/deepseek-harness-rust/blob/main/docs/npm.md>
- Chinese README: <https://github.com/long12310225/deepseek-harness-rust/blob/main/README.zh-CN.md>

## License

MIT. See `LICENSE` and `NOTICE` in this package.
