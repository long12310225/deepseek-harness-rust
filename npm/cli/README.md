# dsh-cli-rust

DeepSeek Harness is an agent harness for headless automation, SDK-style
embedding, the web client, and plugin profiles. This package installs the
native `dsh` command for your platform.

The npm name is `dsh-cli-rust`; npm rejects the shorter `dsh-cli` name because
it is too similar to the existing `dshcli` package.

## Install

```sh
npm install -g dsh-cli-rust
dsh --version
```

Use it without a global install:

```sh
npx dsh-cli-rust --version
```

## Usage

```sh
dsh --help
dsh --profile headless "summarize this repository"
dsh --profile web
dsh --profile sdk
```

The package installs one native binary through npm optional dependencies:

| Platform | Package |
| --- | --- |
| Linux x64 | `dsh-cli-linux-x64` |
| Linux arm64 | `dsh-cli-linux-arm64` |
| macOS x64 | `dsh-cli-darwin-x64` |
| macOS arm64 | `dsh-cli-darwin-arm64` |
| Windows x64 | `dsh-cli-win32-x64` |

Windows also ships `windows-acl-run.exe` beside `dsh.exe` for the sandbox
runner. Node 24.22.3 or newer is required for the optional Cordis plugin
sidecar.

## Project

- Source: <https://github.com/long12310225/deepseek-harness-rust>
- Issues: <https://github.com/long12310225/deepseek-harness-rust/issues>
- Install guide: <https://github.com/long12310225/deepseek-harness-rust/blob/main/docs/install.md>
- Chinese README: <https://github.com/long12310225/deepseek-harness-rust/blob/main/README.zh-CN.md>

## License

MIT. See `LICENSE` and `NOTICE` in this package.
