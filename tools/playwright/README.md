# Playwright parity suite toolchain

Browser-level parity coverage for the Rust web host (W6.6). The suite itself
lives in [`tests/e2e`](../../tests/e2e); this directory only holds the
Playwright install, kept out of the workspace dependency graph and git-ignored
by `**/node_modules/`.

## Install

The host's `npx`/`pnpm` shims are corepack proxies that cannot launch packages
(`.kilo/TOOLS.md`, D-014), so install with the real Node:

```sh
D:\nvm\v24.22.1\node.exe D:\nvm\v24.22.1\node_modules\npm\bin\npm-cli.js install --no-audit --no-fund
D:\nvm\v24.22.1\node.exe node_modules\@playwright\test\cli.js install chromium
```

`@playwright/test` is pinned by `package.json`; the Chromium build goes to the
environment's Playwright cache (`%LOCALAPPDATA%\ms-playwright`), not this
directory.

## Run

The launcher (`crates/dsh-e2e-host`) is built by the suite's global setup when
`target/debug/dsh-e2e-host{,.exe}` is missing; `DSH_E2E_BIN` overrides it. The
mock LLM server (`tools/mock-llm/serve.mjs`, port 8000) is started as the
Playwright `webServer` unless one is already listening.

```sh
D:\nvm\v24.22.1\node.exe node_modules\@playwright\test\cli.js test --config ..\..\tests\e2e\playwright.config.ts
```

Specs drive the real host over loopback: the boot document and its injected
`__DSH_BOOT__` graph, the launch-token entry URL, the chat turn through the mock
Messages server, the Session list/page RPCs, the settings and credential
namespaces the onboarding gate reads, and the forwarded-event approval channel.
Failure artifacts land under `target/e2e/playwright-artifacts`.
