# dsh-v0.3.0-rc.2 incremental upgrade ledger

The Rust port was last pinned to `0.2.3-alpha.3` (`841f76d3...`); this upgrade
tracks the oracle branch head `5cbf6b8d614020bb10f4c1343b0f26c61a40767f`
(`0.3.0-rc.2`). It is incremental: unchanged behavior stays untouched, and each
changed upstream package is triaged from the generated delta inventory.

## Files

- `delta.json` - generated inventory from `collect-delta.mjs`: 5425 changed
  product files across 456 packages, split into host source, client source,
  tests, metadata, and out-of-scope native CUA. Commit the regenerated file
  whenever the oracle range changes.
- `ledger.json` - persistent status/evidence queue. Start with the first open
  `P0` unit, then `P1`, then triage `P2` units. `verified-only` frontend rows
  use the vendored/sidecar upstream package; `skipped` rows are recorded in
  `delta.json` with the reason.

## Resume procedure

1. Read `VERSION.md`, this README, `ledger.json`, `PORT_MAP.md` Wave 12, and the
   top of `HANDOFF.md`.
2. Verify the oracle pin read-only (`git -C
   /home/long/work/github/deepseek-harness rev-parse HEAD`) and
   `node compat/parity/check-pin.mjs`. Do not modify the oracle checkout.
3. Pick the first open unit in `ledger.json`. If it is a package delta, inspect
   its `hostFiles` in `delta.json` and the upstream source diff against
   `841f76d3...`; record the rc.2 oracle output as a fixture before changing
   Rust code.
4. Implement one unit, run focused tests plus its gate, and update the unit's
   `status`, `evidence`, and `next` fields. Move `in-progress` only when work
   actually starts.
5. Leave the checkpoint in `HANDOFF.md` and `PORT_MAP.md`; do not commit or
   push unless explicitly requested.

## Current checkpoint

- W12.2a and W12.2b are done. Evidence: pin check, refreshed parity matrix
  (0 missing endpoints), 0.3.0-rc.2 oracle/mock installs, `dsh-web`/`dsh-host`
  tests, the 261-case rc.2 app corpus replaying 261/261 on both the oracle and
  Rust `dsh`, and the re-recorded SDK fixture.
- W12.2c SDK events is in progress: the initial permission/preset, sandbox/mode,
  and approval/policy events stream in order (`replay-sdk.mjs` sees 15/18 event
  types). The missing events are the skill-catalog and time-context user
  messages plus the fallback `session/title`; the skill catalog requires the
  bundled skills shipped by the installed profile.
- Completed P0 units: CLI version/help parity, agent-preset registry delta
  (`chat`, selectable projection, commitment lock), model catalog reasoning +
  `models/initializeDefaultModel` credential/account semantics, Linux desktop
  file application discovery/open, and the vendored React module replacement
  that lets the full rc.2 shell boot.
- Linux desktop evidence: `dsh-web`/`dsh-host` tests, 52 Playwright specs,
  packaging/npm validation, and xvfb smoke/recovery/bridge/workspace/session/
  history/files/upload/settings/updates/permission/plugins/terminal/persistence
  suites all pass against the rc.2 profile.
- The next P0 work is the workspace archive active-session refusal, then the
  remaining P1/P2 package deltas in `ledger.json`.
- Release `v1.0.3` is published: GitHub release deb + sha256, GHCR OCI artifact,
  npm CLI/desktop 1.0.3 packages (win32 platform names remain blocked by npm
  spam detection), and full gate 35/35. See `docs/releases/v1.0.3.md`.

## Validation commands

```sh
node compat/upgrades/dsh-v0.3.0-rc.2/collect-delta.mjs
node compat/parity/check-pin.mjs
node compat/parity/audit.mjs --write
cargo test -p dsh-web -p dsh-host --offline
DSH_CASE_BIN='["/home/long/.local/share/pnpm/bin/node","/e/work/deepseek-harness-rust/tools/oracle/node_modules/@deepseek-ai/dsh/lib/bin.js"]' \
  rust-anything app replay . --build "node compat/oracle/case-run.mjs"
DSH_CASE_BIN='["/e/work/deepseek-harness-rust/target/debug/dsh"]' \
  rust-anything app replay . --build "node compat/oracle/case-run.mjs"
/home/long/.local/share/pnpm/bin/node compat/oracle/replay-sdk.mjs
```
