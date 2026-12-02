# Toolchain versions

Recorded after Wave 0 installation.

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
