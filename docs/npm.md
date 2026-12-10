# npm packages

Two packages are published to <https://registry.npmjs.org>:

| Package | Command | Payload |
| --- | --- | --- |
| `dsh-cli-rust` | `npm install -g dsh-cli-rust` | one native `dsh` binary per platform |
| `dsh-desktop-app-rust` | `npm install -g dsh-desktop-app-rust` | a launcher that installs one desktop bundle per platform |

The registry rejects `dsh-cli` because it is too similar to the existing
`dshcli` package, and the `@dsh-rust` npm scope does not exist. The published
names are therefore `dsh-cli-rust` and `dsh-desktop-app-rust`. The CLI platform
packages keep the `dsh-cli-<platform>` names because only the main package is
name-checked.

## How the packages are built

The source manifests under `npm/` are templates and stay `"private": true`.
`scripts/stage-npm.mjs` writes the publishable manifests under `dist/npm/`,
sets the version from the root `package.json`, and fills the optional
dependencies:

- `dsh-cli-rust` depends on `dsh-cli-<platform>` packages. The platform package
  contains `bin/dsh` (or `bin/dsh.exe` and `bin/windows-acl-run.exe`), and the
  main package's `bin/dsh.js` executes it with inherited stdio and signals.
- `dsh-desktop-app-rust` depends on `dsh-desktop-app-rust-<platform>` packages. The
  platform package contains the signed installer and an `install.json`
  manifest with its size and SHA-256. The main package's `postinstall` installs
  it for the current user; `dsh-desktop install` repairs an install made with
  `--ignore-scripts`.

Linux CLI binaries use musl targets so one Linux package runs on both glibc
and musl hosts. The current Linux local publish used a GNU build; rebuild the
musl target before a fully portable release.

| Platform | CLI package | Desktop package |
| --- | --- | --- |
| Linux x64 | `dsh-cli-linux-x64` | `dsh-desktop-app-rust-linux-x64` |
| Linux arm64 | `dsh-cli-linux-arm64` | not built yet |
| macOS x64 | `dsh-cli-darwin-x64` | `dsh-desktop-app-rust-darwin-x64` |
| macOS arm64 | `dsh-cli-darwin-arm64` | `dsh-desktop-app-rust-darwin-arm64` |
| Windows x64 | `dsh-cli-win32-x64` | `dsh-desktop-app-rust-win32-x64` |

The desktop packages contain the `.dmg`/`.app.tar.gz`, NSIS `-setup.exe`, and
AppImage that the release workflow already builds and signs. A build without
signing credentials produces packages that install but trigger Gatekeeper or
SmartScreen warnings; use `--require-signature` to reject them. If an installer
exceeds npm's package-size limit, replace the artifact bytes with a download in
`install.mjs`; the `install.json` manifest keeps the same shape.

The CLI binaries are built by the npm workflow. Add Developer ID signing and
notarization on macOS and Authenticode signing on Windows before a production
release; otherwise Gatekeeper and SmartScreen may warn even though npm itself
accepts the package.

## Staging locally

```sh
# CLI platform package
node scripts/stage-npm.mjs cli-platform \
  --platform linux-x64 \
  --target x86_64-unknown-linux-musl \
  --binary target/x86_64-unknown-linux-musl/release/dsh

# Main CLI package
node scripts/stage-npm.mjs cli-main

# Desktop platform package from built installers
node scripts/stage-npm.mjs desktop-platform \
  --platform darwin-arm64 \
  --artifacts dist/pkg/mac-arm64

# Main desktop package
node scripts/stage-npm.mjs desktop-main
```

Everything is written under `dist/npm/`. Inspect a package with:

```sh
npm pack --dry-run dist/npm/dsh-cli-rust
npm pack --dry-run dist/npm/dsh-desktop-app-rust
```

## Publishing

Publishing needs the release tag and its desktop installers on GitHub. The
release workflow attaches them to the GitHub Release; the npm workflow then
downloads them, stages every package, and publishes in dependency order:
platform packages first, then `dsh-cli-rust`, then `dsh-desktop-app-rust`.

The `npm` workflow runs automatically after a successful `release` workflow on
a `v*` tag. It can also be run manually with `version`, `dist_tag`, and
`publish=false` to stage without publishing.

Authentication uses npm trusted publishing (OIDC) when the package is configured
on npmjs.com. If the repository instead uses a token, add the `NPM_TOKEN`
repository secret; the workflow writes it into the runner's npm config.

Manual publish from a local staging directory:

```sh
npm login
node scripts/publish-npm.mjs --dest dist/npm --tag latest
node scripts/publish-npm.mjs --dest dist/npm --tag latest --dry-run
```

`--skip-published` makes a retried workflow skip versions already on the
registry. `--provenance` requires a public repository and an OIDC-capable CI
runner.

## Verification

```sh
npm run test:npm
```

The check stages all platform packages with fake binaries and artifacts, runs
the CLI shim against a fake native executable, installs and uninstalls a fake
Linux AppImage, and validates the staged manifests and workflow.
