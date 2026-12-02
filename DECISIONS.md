# Decisions

Append-only record of choices that constrain later work.

## D-001 - Delivery shape

Tauri 2 desktop app plus `dsh --profile headless`, `dsh --profile sdk`, and
`dsh --profile sdk-minimal`. No standalone `dsh web`, no ACP, no Electron.

## D-002 - Pinned upstream sources

- `deepseek-harness` @ `841f76d3c51966375ebed9b25512ebce4ac02079` (read-only oracle)
- `rust-anything` @ `cca76873d2c3bd7a5becbb8f7e522588ff59aa07`

## D-003 - UI reuse

Keep the original React 19 + Vite web client. Vendor `apps/web` plus its
workspace dependency closure and serve its `dist/` from the Rust web host over
loopback. Do not scaffold Leptos.

## D-004 - Plugin compatibility boundary

Plugins run in the Node sidecar on original Cordis. Rust exposes services,
events, tools, and commands over newline-delimited JSON-RPC. Rust types never
cross into the JS host.

## D-005 - Session source of truth

Session format is the only model-visible context. The current writer is V4;
read V0-V4, write V4, never overwrite committed generations. `deriveMessages()`
is the single source of model history.

## D-006 - Host bootstrap seed

Bootstrap the Rust host service inventory from
`packages/bundle/sdk-minimal/cordis.patch.yml`, then add desktop/web rows.
Do not start from the 570-line base bundle.

## D-007 - Platform order

macOS (arm64/x64) and Linux x86_64 first; Windows x64 is wave 11. Unsupported
platform paths are explicit disabled rows with a reason, never silent drops.

## D-008 - Linux build environment

Installed Tauri 2 Linux build dependencies on this host: `libwebkit2gtk-4.1-dev`,
`libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`,
`libxdo-dev`. `bwrap` is present. Landlock availability is still unverified.

## D-009 - Node toolchain

The upstream oracle requires Node `^24.22.3 || >=26.13.1`; the system Node is
22.22.1. Use a local Node 24 toolchain for oracle builds and sidecar work
rather than changing the system Node. Record the exact version in
`.kilo/TOOLS.md`.

## D-010 - Frontend vendoring mode

Vendor source at the pinned commit, then build once and commit `dist/` for
Tauri. Treat any source change as a vendored patch, never a rewrite.

## D-011 - MSRV raised to 1.88 for Tauri security updates

The plan started at MSRV 1.85. `cargo deny` reports RUSTSEC-2026-0009 (`time`
0.3.45) and RUSTSEC-2026-0194/0195 (`quick-xml` 0.38.4 via `plist` 1.8.0).
The patched releases (`time` 0.3.47, `plist` 1.10.5) require Rust 1.88, so the
workspace MSRV is 1.88. Do not silence these advisories; keep the fixed
versions.

## D-012 - Session migration oracle from published packages

The source monorepo does not build its host libraries out of the box and the
bundled `dsh` CLI does not expose the session format APIs. The published
`@deepseek-ai/dsh-session-format-*@0.2.3-alpha.3` packages do. Use them to
generate `compat/fixtures/sessions-expected-v4/` for every V0-V3 fixture, then
compare the Rust migration against that corpus. Snapshots tokenize `{{cwd}}`
and `{{tools}}`; the oracle substitutes an absolute cwd and either the
`tool-schemas.expected.json` initial set or a one-tool fixture, then
re-tokenizes before writing the expectation. Never relax a mismatch.
