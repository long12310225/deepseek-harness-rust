# Compatibility recordings

Inputs for rust-anything live in `compat/inputs/`. Fixtures live in
`compat/fixtures/`. The web recording/replay proxy lives in `compat/web-proxy/`.

Every recording must state the oracle version, commit, mock script, and
environment variables. No real credentials.

## Recording and replaying app cases on this host

The oracle runs from `tools/oracle` (plain `npm install` of the published pin,
started through the real `node.exe`; see D-014). The recorded LLM cases expect
the oracle mock server from `tools/mock-llm` on `127.0.0.1:8000` with the
success text `Hello from mock.`.

Both sides run through `compat/oracle/case-run.mjs`, which runs the command in
`DSH_CASE_BIN` with the case's argv and removes Node's uncaught-exception
framing (source headers, stack frames, the `Node.js vX` trailer) and `\r` line
endings from stderr, so a case compares the product diagnostic instead of the
carrier's crash format (D-013).

```sh
# terminal 1
node tools/mock-llm/serve.mjs

# terminal 2 — record (replaces what the last recording wrote)
export DSH_CASE_BIN='["D:\nvm\v24.22.1\node.exe","D:\github\deepseek-harness-rust\tools\oracle\node_modules\@deepseek-ai\dsh\lib\bin.js"]'
rust-anything app record . --name dsh --inputs compat/inputs/all.jsonl \
  --normalize timestamps --normalize uuids \
  --normalize 'app-cwd=\x22cwd\x22:\x22[^\x22]*rust-anything-app-run[^\x22]*\x22' \
  -- node compat/oracle/case-run.mjs

# the oracle must reproduce its own recording 211/211
rust-anything app replay . --build "node compat/oracle/case-run.mjs"

# the Rust build under test
cargo build -p dsh-cli --bin dsh
rust-anything app replay . --build "target/debug/dsh.exe"
```

`rust/app-cases/replay-report.md` shows one diff per failing case. Replay a
single case with `--case <name>` while iterating.

## Rust-port-only deployment seams

The oracle mounts services from the Cordis profile. This port has no profile
source yet (Wave 7), so a deployment configures the services the `dsh` binary
mounts through environment variables instead. Every seam is a true no-op when
unset: no case recording sets one, so the recorded corpus is unaffected.

- `DSH_MCP_CONFIG` names a JSON file of `mcp-client` server entries. The file is
  parsed by `dsh_mcp::parse_server_configs_json` with the oracle's key names
  (`serverName`, `command`/`url`, `args`, `env`, `cwd`, `headers`,
  `toolCallTimeoutMs`, `startupTimeoutMs`, `closeTimeoutMs`,
  `failOnStartupError`, `maxInstructionBytes`, `toolLoading`,
  `catalogDescriptionMaxLength`, `reconnect`). Either `{"servers": [...]}` or a
  bare array is accepted; each entry names exactly one transport. Connected
  servers contribute their `mcp__<server>__<tool>` tools, the shared resource
  tools, and their attributed instructions to the system prompt. A document
  that cannot be read or parsed aborts the run; a server whose connection fails
  is contained unless its `failOnStartupError` is set. When the variable is
  unset, no MCP tool is registered and nothing else changes.
- `DSH_TEAM` selects Team mode for the root agent (`0`/`1`, `off`/`on`,
  `false`/`true`). Unset leaves Team disabled: the four `team_task_*` tools stay
  registered and fail closed with `TEAM_DISABLED`.
- `DSH_COMPACTION_CONTEXT_WINDOW` declares the routed model's context window in
  tokens and installs the compaction engine at the agent loop's step boundary;
  `DSH_COMPACTION_CONFIG` optionally names a JSON `BasicCompactionConfig`
  document. Both unset install no boundary hook. Wave 8.4 (model catalog) will
  replace the explicit window; see `HANDOFF.md` for the measurement anchor the
  pressure policy still needs.
