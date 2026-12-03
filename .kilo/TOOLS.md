# Toolchain versions

## Current host (Windows x64, 2026-12)

Recorded after the Windows gate work. The Linux table below is the earlier
host record, kept for the macOS/Linux CI picture.

| Tool | Version | Notes |
|---|---|---|
| cargo | 1.100.1 (3acc79c0c 2026-11-05) | stable via rustup; `rust-toolchain.toml` |
| rustc | 1.100.1 (20ddd0171 2026-11-25) | stable |
| rustfmt / clippy | 1.11.0 / 0.1.100 | installed components |
| node | v24.22.1 | `D:\nvm\v24.22.1\node.exe` (real binary) |
| npm | 11.19.1 | run through the real `node`; see the shim note below |
| pnpm | unavailable | the `D:\.nodejs` shims are corepack proxies; `pnpm`/`npx` fail there |
| rust-anything | built from `D:\github\rust-anything` @ `a7cc4501` | installed in `%USERPROFILE%\.cargo\bin` |
| cargo-nextest | missing | Linux-host gate only |
| cargo-deny | missing | Linux-host gate only |
| cargo-audit | missing | Linux-host gate only |
| tauri-cli | missing | Linux-host gate only |

Shim note: `D:\.nodejs\{node,npm,npx,pnpm}.exe` are a launcher plus corepack
copies. `npx @deepseek-ai/dsh` and `pnpm` fail with
`Node.js v27.0.0-alpha.0.2.0 is not installed or cannot be found.`; invoke the
real `D:\nvm\v24.22.1\node.exe` (or `node_modules\...\bin.js`) instead. D-014.

Oracle tooling (not vendored, plain `npm install`, git-ignored by
`**/node_modules/`):

| Path | Package | Purpose |
|---|---|---|
| `tools/oracle` | `@deepseek-ai/dsh@0.2.3-alpha.3` | the oracle CLI: `node tools/oracle/node_modules/@deepseek-ai/dsh/lib/bin.js` |
| `tools/mock-llm` | `@deepseek-ai/dsh-llm-mock-server@0.2.3-alpha.3` | record/replay LLM server on `127.0.0.1:8000`, success text `Hello from mock.` |
| `compat/oracle/case-run.mjs` | — | runs `DSH_CASE_BIN` with the case's argv and drops Node crash framing from stderr |

App-case gate:

```sh
node tools/mock-llm/serve.mjs                                   # terminal 1
rust-anything app replay . --build "target/debug/dsh.exe"        # terminal 2
```

Sidecar (`sidecar/plugin-host`, W7.1) runs on the published Cordis 4.2 stack.
The host's `pnpm` shim is a broken corepack proxy, so the repo's pnpm is fetched
once with npm and driven by the real Node:

```sh
D:\nvm\v24.22.1\node.exe D:\tmp\pnpm\node_modules\pnpm\bin\pnpm.cjs install
D:\nvm\v24.22.1\node.exe D:\tmp\pnpm\node_modules\pnpm\bin\pnpm.cjs build
D:\nvm\v24.22.1\node.exe --test dist/host.test.js
```

The bridge tests spawn the host with `DSH_NODE` (default `node`).

## Earlier Linux host (Wave 0)

| Tool | Version | Notes |
|---|---|---|
| cargo | 1.100.1 (3acc79c0c 2026-11-05) | system |
| rustc | 1.100.1 (20ddd0171 2026-11-25) | stable; `rust-toolchain.toml` |
| node (system) | v22.22.1 | below upstream requirement; not used for oracle |
| node (local 24) | v24.23.0 | `/e/opt/node24/bin/node` |
| npm | 11.21.3 | bundled with local Node 24 |
| pnpm | 11.28.5 | matches upstream `packageManager` |
| rust-anything | 5.1.0 (pinned commit) | `rust-anything doctor` clean for required tools |
| cargo-nextest | 0.9.152 | |
| cargo-deny | 0.22.2 | |
| cargo-audit | 0.23.0 | warnings allowed; no vulnerabilities |
| tauri-cli | 2.13.0 | |
| bwrap | present | Linux sandbox backend |
| webkit2gtk-4.1 | 2.52.6 | installed via apt |
| gtk+-3.0 | 3.24.52 | installed via apt |

Frontend pin: `@deepseek-ai/dsh-web-frontend@0.2.3-alpha.3` (matches the
pinned source tree), extracted to `vendor/dsh-frontend/`.

### Host antivirus and the test gate

The resident 360 antivirus quarantines some freshly linked test binaries under
`target\debug\build` (cargo reports `could not execute process … (never
executed)` with Windows `os error 5` and the `.exe` is gone a minute later).
It is content-based: an out-of-tree `CARGO_TARGET_DIR` does not help, and the
same crate built alone for its own test target usually survives. On this host
the gate therefore runs `cargo test --workspace` first, then re-runs the
reported crates alone (`cargo test -p <crate>`); `cargo fmt --check`,
`cargo clippy --workspace --all-targets --all-features -- -D warnings` and
`rust-anything app replay` are unaffected.

## rust-anything on the WSL host (2026-12)

- Built from `/home/long/work/github/rust-anything` @ `f1596dd` with
  `cargo install --path … --locked`; reports `rust-anything 5.1.1` and installs
  to `/e/opt/rust/cargo/bin/rust-anything` (on `PATH`).
- The read-only oracle checkout on this host is
  `/home/long/work/github/deepseek-harness` at the pinned
  `841f76d3c51966375ebed9b25512ebce4ac02079`.

## Node 24 for the sidecar (2026-12)

- Installed with `PATH="$HOME/.local/share/pnpm/bin:$PATH" pnpm env use --global 24.22.3`;
  the binary lives at `$HOME/.local/share/pnpm/bin/node`.
- Run sidecar build/tests with that directory first on `PATH`:
  `PATH="$HOME/.local/share/pnpm/bin:$PATH" pnpm -C sidecar/plugin-host test`.

## Vendored frontend browser roster (2026-12)

- The shell needs `vendor/dsh-frontend/dist/client-modules.json` plus
  `dist/client-modules/`; regenerate after upgrading the frontend:
  `pnpm -C vendor/dsh-frontend install --ignore-scripts`
  then `pnpm -C vendor/dsh-frontend run vendor:client-modules`.
- The generated dist files are tracked; `node_modules` and the pnpm lockfile
  are not. `scripts/vendor-client-modules.mjs` copies only the core roster's
  `lib/client.js` bundles (no source maps).
