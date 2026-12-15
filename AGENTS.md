# DeepSeek Harness Rust

Port of the DeepSeek Harness product behavior to Rust + Tauri 2. The pinned
read-only oracle is `/home/long/work/github/deepseek-harness` at
`5cbf6b8d614020bb10f4c1343b0f26c61a40767f`.

## Read first

1. `HANDOFF.md`
2. `PORT_MAP.md`
3. `DECISIONS.md`
4. `RULES.md`
5. `GLOSSARY.md`

Then the task-specific upstream docs listed in the plan.

## Layout

- `crates/` - Rust workspace
- `desktop/` - Tauri 2 app
- `sidecar/plugin-host/` - Node + Cordis plugin host
- `vendor/dsh-frontend/` - pinned React web client
- `compat/` - recordings, fixtures, oracle scripts, web proxy
- `rust/app-cases/` - rust-anything default output
- `.kilo/skills/` - vendored skills

## Commands

```sh
cargo check --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test
pnpm -C vendor/dsh-frontend build
cargo tauri build --debug
cargo run --bin dsh-desktop-app
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

## Working rules

- Read `PORT_MAP.md` and claim a unit before starting.
- Record fixtures before implementing.
- Never modify the oracle repository.
- Never commit or push unless explicitly asked.
- Keep stdout clean for protocol modes; diagnostics go to stderr.
- Exactly one trailing newline per file.
