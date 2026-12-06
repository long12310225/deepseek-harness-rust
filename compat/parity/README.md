# Remote parity audit

`audit.mjs` compares the client's generated Remote descriptor table with the
Rust web host's dispatched endpoints.

- **Client source:** `vendor/dsh-frontend/dist/client-modules/*/client.js`
  carries the oracle-generated table
  `"namespace/method":{service:…,invocation:…}`. That is the exact set of
  methods the shipped client can call.
- **Rust source:** `crates/dsh-web/src/*.rs` `MethodSpec { endpoint: "…" }`
  entries.

## Commands

```sh
node compat/parity/audit.mjs             # summary
node compat/parity/audit.mjs --json      # full machine report
node compat/parity/audit.mjs --write     # refresh matrix.json
node compat/parity/audit.mjs --check     # exit 1 while any endpoint is missing
node compat/parity/audit.mjs --check-namespaces directoryPicker,session
node compat/parity/audit.mjs --oracle /home/long/work/github/deepseek-harness
```

`matrix.json` is the checked-in snapshot of the last run; regenerate it in the
same change that adds or removes a Remote endpoint.

The missing list is the Phase 6 work queue: it includes namespaces the desktop
product does not mount yet (account, schedule, terminal, workspace, …) as well
as partially ported namespaces (`session/create`, `session/rename`). The
`directoryPicker` namespace is complete (D-106).
