# `@dsh-rust/plugin-host`

The Node + Cordis sidecar of the Rust Harness host. It boots one profile's
plugin tree from `$DSH_HOME/profiles/<profile>` on the **published** Cordis
packages and speaks newline-delimited JSON-RPC 2.0 on stdio. Rust types never
cross the boundary (D-004): tools, commands, settings contributions,
client-module rows, and events cross as JSON.

## Toolchain

The host's `pnpm` and `npx` shims are corepack proxies that fail on this
machine (`Node.js v27.0.0-alpha.0.2.0 is not installed`, see D-014). Both
invocations below therefore run the workspace's own `pnpm` under the real Node
install:

```sh
# pnpm (v11.28.5) fetched once with npm, then driven by the real node
npm install --prefix D:/tmp/pnpm pnpm@11.28.5
D:/nvm/v24.22.1/node.exe D:/tmp/pnpm/node_modules/pnpm/bin/pnpm.cjs install

D:/nvm/v24.22.1/node.exe D:/tmp/pnpm/node_modules/pnpm/bin/pnpm.cjs -C sidecar/plugin-host build
D:/nvm/v24.22.1/node.exe --test sidecar/plugin-host/dist/host.test.js
```

`npm --prefix sidecar/plugin-host install` plus `npm run build` works the same
way when pnpm is unavailable. `node` on `PATH` must be a real Node 24; the Rust
tests use `DSH_NODE` when it is set.

Dependencies are the published packages, not `vendor/`:

| Package | Version |
|---|---|
| `@deepseek-ai/cordis` | `4.2.0-alpha.2` |
| `@deepseek-ai/cordis-plugin-loader` | `1.2.0-alpha.2` |
| `@deepseek-ai/cordis-plugin-include` | `1.2.0-alpha.2` |

## What it reproduces from the oracle

- **Profile composition.** A profile directory holds `package.json` with
  `dsh.profile.bundles`, plus `cordis.patch.yml`. The tree is composed as patch
  layers applied over an empty root `cordis.yml`: bundle layers in
  `dsh.profile.bundles` order, then the profile's own patch file, then
  `$DSH_HOME/cordis.patch.yml`, then `--overlay` files (mirrors
  `readProfilePatches` in `@deepseek-ai/dsh-app-boot`).
- **Mounting.** `new Context()` → `ctx.plugin(Loader)` → the Loader's
  `cordis:include` builtin with `{path, patches}` → `loader.await()`. Entry ids,
  `name` resolution, `config` validation, `inject` waiting, and disposal are the
  framework's.
- **Root config rewrite.** `cordis.yml` is rewritten to `[]` on every boot: the
  Loader's write-back can bake composed rows into that anchor file, which would
  duplicate every bundle insert on the next boot (same reason as `prepareProfile`).
- **Registration ownership.** `ctx.tools.register`, `ctx.commands.register`, and
  event subscriptions are Cordis effects on the calling plugin's fiber, so an
  entry that unloads (or a whole-tree disposal) removes exactly what it
  registered and tells Rust with `tool/disposed` / `command/disposed`.
- **Plugin failure containment.** A plugin that throws while activating leaves a
  `failed` row and a `plugin/failed` notification; the host keeps serving. A
  plugin that kills the process is a host crash — the Rust side reports it.
- **Settings contributions.** Each active entry's exported `Config` schema (a
  standard schema with `toJSON`) becomes a settings namespace; the value is the
  fiber's effective config.
- **Client modules.** Active entries whose package manifest declares
  `dsh.client` report `{id, platform, inject, external, immediately}`. Serving
  the bundles is the web host's job (W6.2); the sidecar reports the manifest.
- **Services.** `initialize.services` names Rust-hosted services; the sidecar
  registers one proxy per name (`ctx.get(name).method(...)`) and `ctx.bridge`
  for explicit `callService` / `emit`. Each call is a `service/invoke` request
  answered by the Rust `ServiceHost`.
- **Install/uninstall/repair.** The host supplies the package-manager
  invocation (command, prefix args, env).
  - `plugins/install` runs the oracle's `add <spec>` (plus `--save-exact` and
    `--registry=<url>` when requested) in the profile directory, saves
    `package.json` and `pnpm-lock.yaml` before the run and restores them when it
    fails, records the dependency with pnpm's caret prefix, selects an installed
    bundle package in `dsh.profile.bundles`, and appends an `insert` row to the
    profile patch file for a package that declares no bundle layer (with the
    oracle's "declares no dsh.bundle" warning).
  - `plugins/uninstall` runs `remove <name>` (plus `--config.registry=<url>`),
    drops the rows that mounted it, removes the dependency, and deselects it as
    a bundle.
  - `plugins/repair` runs the oracle's post-rejection repair form: `install`
    with `--frozen-lockfile` when a lockfile exists, otherwise
    `--config.lockfile=false`, then reconciles `dsh.profile.bundles`.
  - Spec forms are parsed before the package manager runs (`install-spec.ts`),
    with the oracle's refusal texts: registry name/range, git address, tarball,
    or absolute path.
  - A failed install or uninstall answers `-32040`; a failed repair answers
    `-32041`. `error.data` carries the management `code` (`invalid-spec`,
    `ambiguous-install`, `operation-error`), the classified run `kind`
    (`not-found`, `network`, `timeout`, ...), the exit code, the captured
    output, and `truncated`.
- **Hot reload.** `src/hot-reload.ts` reproduces the oracle's
  `packages/boot/hmr` profile watches:
  - **What it watches.** Exact paths only (`watch-config.ts`, the oracle's
    `watchConfig`): the profile root `cordis.yml`, the profile's own
    `cordis.patch.yml`, the home-level patch file, every `--overlay` file, and
    the profile manifest. A watched path that does not exist yet is observed
    through its nearest existing ancestor, and sibling files are never
    subscribed. Duplicate spellings of one file (a linked directory, the home
    patch also named as an overlay) are watched once.
  - **Debounce and coalescing.** A change settles for `stabilityMs`
    (the oracle's `awaitWriteFinish: true`, 2 s by default) and only then is the
    file read; refreshes are serialized across every watch and a change that
    lands during one re-runs the refresh afterwards (the dirty loop). Before
    composing, the refresh compares a fingerprint of the bundle list plus every
    composition file's text, so a write that changes nothing — a
    metadata-only manifest rewrite, a comment-only edit — is a no-op. A
    manifest-only refresh first compares the bundle list, as the oracle does.
  - **The reload path.** A changed fingerprint re-reads the profile and updates
    the root Include exactly like `plugins/reload`, so entries that changed are
    disposed and mounted again with the new configuration while the others keep
    their fibers. After every reload (watched or requested) the host emits
    `settings/changed` for the namespaces whose entry generation changed,
    `plugins/changed` with the current loader rows, and finally the oracle's
    `app-boot/config-reload` event, which is the boundary Rust uses to compute
    its inventory delta.
  - **Failure containment.** A patch layer the composition cannot read or parse
    is reported as `config reload at <file> failed` on stderr (the oracle's
    wording) and as a `plugin/failed` frame with `phase: "reload"`; the running
    tree keeps serving and the watch keeps running, so correcting the file
    applies it.
  - **Plugin entry points.** A changed file under the profile directory that is
    not a configuration path is reported as the oracle's `hmr/change` event,
    coalesced over `debounceMs` (100 ms) and excluding the oracle's defaults
    (`**/node_modules`, `**/.*`, `cache`, `data`). Replacing the module itself
    needs Node's internal ESM loader (`--expose-internals`, see
    `@deepseek-ai/cordis-plugin-loader`'s `ModuleLoader.fromInternal`), which
    this host does not have: the handshake therefore reports
    `capabilities.hotModules: false`, its diagnostics say a changed entry point
    applies after a restart (`restart required: module-comparison`), and each
    batch logs the oracle's `changed modules keep running their previous code
    until a restart: <urls>`.

## Protocol (revision 2)

Stdout is protocol-only; every diagnostic is a stderr line.

Host → sidecar requests: `initialize`, `ping`, `status`, `tools/list`,
`tools/call`, `commands/list`, `commands/execute`, `events/subscribe`,
`events/unsubscribe`, `events/emit`, `settings/describe`, `client/modules`,
`plugins/list`, `plugins/reload`, `plugins/install`, `plugins/uninstall`,
`plugins/repair`, `shutdown`.

Host → sidecar notifications: `initialized`, `exit`, `cancel`.

Sidecar → host requests: `service/invoke` (`{service, method, args}`).

Sidecar → host notifications: `event` (`{name, payload, at}`),
`tool/registered`, `tool/disposed`, `command/registered`, `command/disposed`,
`settings/changed`, `plugin/failed` (`phase` is `load` for an entry that failed
to activate and `reload` for a configuration the watcher contained),
`plugins/changed` (`{plugins}`).

`initialize` params accept an optional `watch` section
(`{enabled?, stabilityMs?, debounceMs?, modules?, ignored?}`). Omitted fields
take the oracle's defaults: watching on, 2 000 ms of write stabilization,
100 ms of module coalescing, modules watched, and the
`["**/node_modules", "**/.*", "cache", "data"]` exclusions. `ignored` accepts
those three forms only; anything else is refused as invalid params rather than
silently ignored. `watch: {enabled: false}` leaves only on-demand
`plugins/reload`.

The two events the watcher emits are the oracle's:
`app-boot/config-reload` (payload `null`, after a reload applied — the boundary
Rust uses for its inventory delta) and `hmr/change` (payload: a `file:` URL for a
changed file with no module handler).

Error codes (shared by both sides, see `src/protocol.ts`):

| Code | Meaning |
|---|---|
| `-32700 / -32600 / -32601 / -32602 / -32603` | JSON-RPC reserved |
| `-32001` | not initialized |
| `-32002` | already initialized |
| `-32003` | profile unavailable |
| `-32010` | tool not found |
| `-32011` | tool failed (data: `{code, message, reason}`) |
| `-32020` | unsupported capability (data: `{capability, owner}`) |
| `-32030` | plugin tree failed |
| `-32040` | install/uninstall failed (data: `{code, kind, exitCode, output, truncated}`) |
| `-32041` | repair failed (same data as `-32040`) |
| `-32050` | host service failed |
| `-32060 / -32061` | command not found / failed |

`initialize` answer: `{protocolVersion, server, profile⟨name, dir, rootConfig,
bundles, skippedBundles, layers⟩, capabilities⟨…, watch, hotModules⟩, tools,
commands, settings, clientModules, plugins, diagnostics}`. `shutdown` disposes
the tree first and then answers `{ok, disposed, plugins}`; the plugin's own
dispose hooks run before that answer, so their events reach Rust first, and the
watches close (draining a reload that is still applying) before the tree does.

## Deliberately not implemented

| Gap | Reason / owner |
|---|---|
| Replacing a changed plugin module | needs Node's internal ESM loader (`--expose-internals`), absent here; a changed entry point is reported as `hmr/change` and applies after a restart |
| Watching installed bundle patch files | the oracle's HMR watches the profile patch, the home patch, the overlays, and the manifest — bundle-layer files are read on every recomposition but are not watched |
| `settings/update` | profile patch writes are the Rust settings service's (W8.1) over the config editor; refused with `-32020`, `owner: "W8.1"` |
| Comment-preserving patch edits | the `insert` row edits are written with `stringifyEntryYaml`, so comments in `cordis.patch.yml` are not retained; the row format itself (`- insert: [{id, name}]`) is the oracle's |
| Compatibility preflight and market UI | the Rust bridge owns the preflight (`dsh-plugin-bridge::preflight`); the sidecar has no harness version of its own and does not refuse a package by its `engines.dsh` |
| Package-asset serving for client modules | W6.2 serves `dist/`; the sidecar only reports the manifest |
| `settings` forms service (`ctx.settings` in the oracle) | that service is a UI producer; contributions surface through `Config` schemas here |

## Layout

| Path | Contents |
|---|---|
| `src/protocol.ts` | frames, error codes, and descriptor types |
| `src/profile.ts` | profile resolution and patch-layer composition |
| `src/host.ts` | Cordis boot, inventory, subscription, reload, disposal |
| `src/hot-reload.ts` | profile watches, coalescing, `hmr/change`, reload boundary |
| `src/watch-config.ts` | exact-path watch with write stabilization |
| `src/services.ts` | `tools` / `commands` / `bridge` shims and service proxies |
| `src/install-spec.ts` | install-spec forms and the oracle's refusal texts |
| `src/manifest.ts` | profile `package.json` reads, dependency merge, bundle selection |
| `src/plugins.ts` | package-manager invocation, install/uninstall/repair, mounting-row edits |
| `src/index.ts` | stdio transport, dispatch, shutdown |
| `tests/fixtures/` | fixture profile (bundle + profile + home layers), fixture plugins, fake package manager |
| `src/host.test.ts` | end-to-end protocol tests |
