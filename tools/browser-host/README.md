# Browser host for `dsh-browser`

The Node helper behind `crates/dsh-browser`. It speaks newline JSON-RPC over
stdio and drives Chromium through the Playwright install in
`tools/playwright/node_modules` (the same install the W6.6 parity suite uses).

The helper never composes model-facing text. A call answers with page state, the
accessibility tree, generated Playwright code, console and network records, and
image bytes; the Rust crate frames them exactly like the pinned
`@playwright/mcp@0.0.80` server (`### Result`, `### Ran Playwright code`,
`### Page`, `### Snapshot`, `### Events`, `### Error`).

## Protocol

```text
{"id":1,"method":"call","tool":"browser_navigate","arguments":{"url":"http://127.0.0.1:8080/"},"cwd":"D:\\work"}
{"id":1,"ok":true,"result":{"page":{...},"snapshot":{"mode":"file","root":{...}},"code":["await page.goto('...');"],"console":{...}}}
{"id":1,"ok":true,"result":{"error":"Error: Ref e999 not found in the current page snapshot. Try capturing new snapshot."}}
{"id":0,"method":"shutdown"}
```

A tool failure is a successful RPC whose result carries `error`; only an
unparsable request answers `ok:false`.

`root` is the accessibility tree: `{"kind":"element","role","name?","reference?",
"props":[],"url?","placeholder?","box?","children":[]}` and
`{"kind":"text","text"}`. The page-side walker also stamps `data-dsh-ref`,
`data-dsh-role`, and `data-dsh-name` on the elements it reports, so a later
`browser_click`/`browser_type` resolves the reference without a second snapshot.

## Arguments

| Argument | Meaning |
|---|---|
| `--playwright-root <dir>` | Directory whose `node_modules` holds `playwright` (required) |
| `--viewport <WxH>` | Launched browser window size |
| `--action-timeout <ms>` | Action timeout (`--timeout-action` parity) |
| `--navigation-timeout <ms>` | Navigation timeout (`--timeout-navigation` parity) |
| `--isolated` | Launch with an in-memory profile (the oracle's launch mode) |
| `--headless` | Launch without a visible window |
| `--executable-path <path>` | Chromium executable for launch |
| `--cdp-endpoint <url>` | Attach to an existing browser instead of launching |

## Run

`D:\nvm\v24.22.1\node.exe tools\browser-host\host.mjs --playwright-root
tools\playwright\node_modules --headless --executable-path
%LOCALAPPDATA%\ms-playwright\chromium-1255\chrome-win64\chrome.exe`

The crate's integration test (`tests/host_roundtrip.rs`) starts an axum fixture
on an ephemeral loopback port and exercises the helper end to end: navigate,
snapshot, click-through, type, screenshot size/limit, console messages, tabs, and
error propagation. It discovers Node, Playwright, and Chromium from
`DSH_BROWSER_NODE`, `DSH_BROWSER_PLAYWRIGHT_ROOT`, and `DSH_BROWSER_EXECUTABLE`,
else from this repository and the host browser cache, and reports a skip when
none is found. No external network is used.
