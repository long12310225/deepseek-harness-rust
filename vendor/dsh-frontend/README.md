# Vendored web frontend

Pinned to the DeepSeek Harness source commit
`841f76d3c51966375ebed9b25512ebce4ac02079`, version `0.2.3-alpha.3`.

The published `@deepseek-ai/dsh-web-frontend@0.2.3-alpha.3` tarball is the
authoritative build of `apps/web` at that commit. It is extracted here so the
Tauri shell can load the exact production `dist/` without rebuilding the
80-package client closure on every checkout.

- `dist/` is the production web client served by the Rust host and bundled into
  Tauri.
- `src/` is the pinned `apps/web` application source from the same tarball.
- The broader `packages/client/*` source closure is vendored in wave 6, when the
  Rust web host needs to reproduce or patch the build. Until then, treat
  `dist/` as read-only.

Any change here is a vendored patch, never a rewrite.
