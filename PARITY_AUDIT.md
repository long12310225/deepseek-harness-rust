# DeepSeek Harness Rust - Feature Parity Audit

Date: 2026-12-06
Oracle profile: `@deepseek-ai/* 0.2.3-alpha.3` from the pinned oracle
(`841f76d3c51966375ebed9b25512ebce4ac02079`, read-only)
Live client roster on this host: **95 boot entries**, **65 / 70 client-UI
packages booted** (the other 5 are optional bundles that are not enabled in the
profile).

## 0. Correcting the premise

The earlier "agent 调度核心已迁移" statement was about the **agent loop, tool
pipeline, subagents, compaction, session log, permissions, scheduler and model
catalog**. It was not a claim that the entire product - the web UI, every
plugin host half, the desktop native layer and every optional bundle - is fully
ported.

More importantly: **the UI is not a Rust rewrite**. The desktop serves the
official `@deepseek-ai/dsh-web-frontend` / `dsh-client-ui-*` React client from
the installed profile. Therefore every official UI component is present by
construction. A UI feature breaks when the **Rust host does not implement the
Remote/RPC namespace or host service that component calls**, or when an optional
bundle is not enabled, not when a React component was "not ported".

This audit maps the product at the package / client-module / host-service /
desktop-surface level. A literal one-to-one class/function map is not a
meaningful gate because the Rust side is an idiomatic port, not a TypeScript
transliteration; the meaningful gate is the RPC and behaviour surface.

## 1. Evidence collected

- Official packages: **370** (`@deepseek-ai/*` in the installed web profile).
  Breakdown: 70 client-ui, 11 client, 9 api, 10 host, 29 tool, 5 llm,
  25 session, 28 experimental, 2 bundle, 181 core/other.
- Rust workspace crates: **67** (listed in the appendix).
- Live desktop boot: **95** client modules, including the installed plugin UI packages.
- `cargo test --workspace`: all crates pass; the only recurring issue is the
  known `cargo test` thread/port flake in
  `dsh-plugin-bridge --test sidecar::contains_a_crashing_plugin_process`, which
  passes with `--test-threads=1` (21/21).
- Oracle self-replay and Rust `target/debug/dsh` app replay: **211/211**
  (after the inbox, system-message, request/context and runtime-context work).
- Desktop e2e: `smoke.mjs`, `bridge.mjs` (90 boot entries at that time) and
  `terminal.mjs` pass. `workspace.mjs` is blocked by a profile overlay
  intercepting the picker click, not by a host failure.

## 2. Where the defects actually come from

| Layer | Status | What it means for the UI |
|---|---|---|
| Official React client (`dsh-client-ui-*`, `dsh-client-*`, `dsh-api-*` clients) | Served from the profile | The layout, panels, tabs, menus and dialogs are the official code. They are not reimplemented in Rust. |
| Rust RPC gateway (`dsh-web/src/rpc.rs`) | Partial by namespace | This is what makes a component work. Missing methods show as empty panels, stale status, disabled or failing buttons. |
| Node sidecar host services | Partial | Plugins whose host half injects a service the sidecar does not provide stay pending; their client menus can load but their actions fail. |
| Optional bundles | Not all enabled/ported | Forge CR/worktree, connectors, deliverables, sidebar-browser, office-frame-forwarding, stats, cot-translation, voice input, liveshare, auto-review, inspector. |
| Desktop native shell | Mostly present, packaging untested | Window, menu, tray, deep link, update and window-state code exists; Linux tray is intentionally absent; `cargo-tauri` is not installed in this environment; Windows is untested. |

## 3. Domain matrix

| Domain | Official packages | Rust side | Status / concrete gap |
|---|---|---|---|
| Agent loop & scheduling | `dsh-agent-loop`, `dsh-agent`, `dsh-agent-team`, `dsh-subagent*`, `dsh-subagent-fork/spawn`, `dsh-repeat-tool-reminder`, `dsh-timeout` | `dsh-agent-loop`, `dsh-agent`, `dsh-subagent`, `dsh-team` | wired Core done; 211-case replay, 58 subagent/team tests. Inbox, tool-change developer messages, surface series, runtime context, true `session/wait` now present. Exact live session journal diff remains. |
| Session log & persistence | 25 `dsh-session-*` packages (format v0-v4, JSONL/SQLite persistence, projection, query, title, turn-outline, stats, telemetry, export) | `dsh-session`, `dsh-session-query`, `dsh-session-title` | partial Format/migration/query/export done. Desktop persistence now flat Rust JSONL and the sidecar cannot read it as its own catalog; `sessionController`/`sessionProjections` are unavailable in the sidecar, which blocks plugin host halves that need live Sessions. |
| Tools | 29 `dsh-tool-*` packages | `dsh-tools`, `dsh-shell`, `dsh-fs`, `dsh-fs-sandbox`, `dsh-jobs`, `dsh-schedule`, `dsh-goal`, `dsh-plan`, `dsh-skill`, `dsh-subagent`, `dsh-team`, `dsh-office-kit`, `dsh-tool-document`, `dsh-tool-lsp`, `dsh-ptc`, `dsh-browser`, `dsh-mcp` | partial Core tools done. Still need a per-tool audit for ask_user/present/ralph/workflow, persistent pwsh, call-timeout policy, full session-control/query and workspace-dependencies semantics. |
| LLM providers | `dsh-llm-deepseek`, `-deepseek-account`, `-deepseek-api-key`, `-pi-ai`, `-retry`, `dsh-deepseek-auth/account`, `dsh-model-catalog` | `dsh-llm-deepseek`, `dsh-llm-openai`, `dsh-llm-replay`, `dsh-llm`, `dsh-account`, `dsh-model-catalog` | partial DeepSeek account/API-key/OpenAI-compatible routes and catalog default work. No separate "Auto" model in the pinned catalog; `pi-ai` exact behavior and some account flows need audit. |
| MCP | `dsh-mcp-account`, `-client`, `-manager`, `-resources` | `dsh-mcp` | stdio + Streamable HTTP transport, client dispatch, registry, sessions, reconnect, and on-demand `load_tools` loading done (D-204/205/206/219). Dynamic OAuth remains. |
| Compaction / pruning / spill | `dsh-compaction*`, `dsh-compaction-basic/image-offload/tool-result-pruner`, `dsh-spill*`, `dsh-output-retention`, `dsh-token-meter` | `dsh-compaction`, `dsh-spill` | wired Core done, including PTC nested-call skip and dispatch-log retention (D-220); canonical values remain intact. |
| Permissions / sandbox / approval | `dsh-sandbox*`, `-policy*`, `-windows-acl`, `dsh-permission-presets`, `dsh-user-approval`, `dsh-authorization` | `dsh-sandbox`, `dsh-fs-sandbox`, `dsh-permissions`, `dsh-interaction` | wired Linux bubblewrap/landlock, macOS sandbox-exec and Windows ACL are ported; platform-specific runtime testing remains. |
| Workspace / files | `dsh-workspace`, `-changes`, `-dependencies`, `dsh-working-directory`, `dsh-fs*`, `dsh-file-reference*`, `dsh-deliverable-file-references` | `dsh-workspace-changes`, `dsh-working-directory`, `dsh-fs`, `dsh-fs-sandbox` | wired/partial Workspace files, terminal, changes and file actions are wired; deliverables/file-reference parity and some file actions need a pass. |
| Forge / change requests / worktrees | `dsh-forge-github`, `-gitlab`, `dsh-experimental-forge*`, `-forge-session`, `-forge-bundle`, `dsh-experimental-worktree`, `-tool-worktree` | `dsh-forge`, `dsh-forge-github`, `dsh-forge-gitlab`, `dsh-worktree` | partial Local panel follow/diff/text/write/commits/bases done in Rust and the stale status is fixed. Change-request reads/actions, checks, reviews and worktree panel methods are not Rust-hosted; the sidecar session controller cannot resolve a Rust Session, so those buttons fail. |
| Jobs / schedule / goal / plan | `dsh-jobs*`, `dsh-schedule`, `dsh-goal*`, `dsh-plan-mode` | `dsh-jobs`, `dsh-schedule`, `dsh-goal`, `dsh-plan` | wired Core services/tools done; UI host joins need spot checks. |
| Skills / office / documents | `dsh-skill*`, `dsh-office-kit`, `libreoffice-kit*`, `dsh-tool-document`, `dsh-tool-present` | `dsh-skill`, `dsh-upstream-skills`, `dsh-office-kit`, `dsh-tool-document` | wired/partial Document/office tools exist; office-frame forwarding and production LibreOffice conversion paths are partial/platform-specific. |
| Browser / computer use | `dsh-browser-use-*`, `dsh-computer-use`, `dsh-cua*`, `dsh-cua-mcp`, `dsh-cua-windows` | `dsh-browser` | partial Playwright/browser-use path is ported; CUA platform matrix and production drivers remain partial. |
| Speech / voice / read-aloud | `dsh-speech-to-text*`, `dsh-text-to-speech*`, `dsh-read-aloud*`, `dsh-experimental-voice-input`, `-cot-translation` | `dsh-speech-to-text`, `dsh-text-to-speech*`, `dsh-read-aloud` | partial Rust services exist; production inference, voice-input UI, cot-translation and read-aloud host joins need wiring/verification. |
| Connectors / IM | `dsh-dingtalk`, `dsh-wecom`, Feishu connector surface | `dsh-connector-feishu`, `dsh-connector-wecom`, `dsh-cli-account` | partial CLI account runtimes/parsing exist; the client connectors tab bundle is not enabled and end-to-end login flows need a pass. |
| Plugin system | `cordis*`, `dsh-plugin-manager`, `-market*`, `-detail`, `-recommendations`, `dsh-typert-*`, `dsh-cordis-host-runner` | `dsh-plugin-bridge`, `dsh-host`, `dsh-plugin-manager`, `dsh-plugin-market*`, `dsh-plugin-detail`, `dsh-web` | partial Install/reload/index-inject/boot-graph reload and unary+streaming Typert Remote proxy work. Host-service plugins still depend on upstream Cordis services the sidecar lacks (`sessionController`, `sessionProjections`, `typertGateway` streaming edge cases); on-demand/OAuth remain. |
| Settings / credentials / account | `dsh-settings`, `config-editor`, `dsh-credentials*`, `dsh-deepseek-auth/account`, `anonymous-user-id` | `dsh-settings`, `dsh-credentials`, `dsh-account`, `dsh-web` | partial Settings store/schema, account and credentials exist. The observed `include:ui-theme` vs `ui-theme` namespace mismatch means some theme/settings reads do not see sidecar values; a full namespace audit is required. |
| SDK / ACP / CLI | `dsh-sdk-*`, `dsh-acp*`, `dsh-headless`, `dsh-cmdline` | `dsh-cli` | wired 211/211 app replay, true `session/wait`, runtime-context and request/context events. partial Live session journal vs `sessions-expected-v4` final diff. |
| Telemetry / analytics | `dsh-telemetry*`, `dsh-session-telemetry*`, `dsh-host-product-telemetry-otel`, `dsh-client-product-analytics` | `dsh-telemetry` | partial Consent, redaction and exporter seam exist; OTLP/provider wiring needs audit. |
| Desktop native | Tauri configs, updater, deep link, install scripts | `dsh-desktop`, `desktop/src-tauri` | partial Window/menu/tray/deep-link/update/window-state/titlebar code exists. Linux tray is intentionally absent; `cargo-tauri` is not installed here; Windows packaging/behaviour is untested. |

## 4. Client-UI package matrix

Legend:
- `wired`: client module booted and the Rust host/sidecar path for its main
  feature is present and exercised in this audit.
- `partial`: client module booted (or installable) but at least one host
  RPC/service is missing, partial, or not independently re-verified.
- `gap`: no usable host path / experimental package not ported or enabled.

| UI package | Booted | Host/client inject (truncated) | Status | What it provides |
|---|---|---|---|---|
| `account-notifications` | yes | api-remotes, client-locale, client-ui-settings-account | wired | Display account notifications and refresh localized content |
| `action-cards` | yes | api-remotes, client-locale, client-ui-conversation, client-ui-chat, client-ui-session, cli | wired | Action cards below completed answers: the shared card frame, kind bodies and the layer that hides the answer blocks offering them |
| `agent-preset` | yes | api-session-controller, client-connection, client-locale, client-ui-conversation, client-u | wired | Agent-preset surfaces: the default for later sessions, this session's seat, and the composition editor |
| `agent-team` | yes | api-session-controller, client-locale, client-ui-conversation, client-ui-chat, client-ui-l | wired | Web shared task board for a subagent tree |
| `approval` | yes | api-remotes, api-session-controller, client-locale, client-ui-conversation, client-ui-rend | wired | Approval composer takeover over the scoped Remote Event waterfall |
| `attachment` | yes | client-locale, client-ui-chat, client-ui-conversation, client-ui-renderer, client-ui-traje | wired | Dynamic attachment presentation plugin for conversation input, message-image, and trajectory image slots |
| `brand-official` | yes | client-ui-renderer, client-ui-sidebar, client-ui-conversation, client-ui-theme | wired | Official DeepSeek Harness brand artwork and click-triggered home background |
| `chat` | yes | api-session-controller, api-workspace-controller, client-connection, client-locale, client | wired | Chat Conversation target, node definitions, renderers, and details surface |
| `commands` | yes | api-remotes, client-locale, client-ui-input-trigger, client-ui-conversation | wired | Client command surface: global directory cache, '/' source, three command UI kinds, popupSelect registry |
| `connector-account` | yes | api-remotes, client-locale, client-ui-layout, client-ui-plugin-manager | partial audit | Connector account surfaces: the Host registry CLI app plugins and MCP connectors register their accounts with, and the Plugins page section, title tag, activati |
| `connectors` | no | api-remotes, client-locale, client-ui-connector-account, client-ui-plugin-manager | partial | Plugins page tab that lists, installs, and opens the official connectors and manages custom MCP servers |
| `context-menu` | yes | client-locale, client-ui-layout, client-shortcuts | wired | Typed, plugin-extensible context menus with captured targets and shared Web presentation |
| `conversation` | yes | api-session-controller, client-file-upload, client-locale, client-ui-layout, client-ui-ren | wired | Target-neutral Conversation assembly, shell, composer, queue, and view navigation |
| `cordis` | yes | client-connection, cordis-client-runner, api-remotes, client-locale, client-ui-renderer, c | partial | Cordis dynamic-plugin definition card: the keyed cordis_define tool row with its run/stop switch |
| `creation-recommendations` | yes | client-locale, client-ui-action-cards | wired | Body of the personalized page card: location choice, creation progress, Undo and Restore |
| `deliverables` | no | api-remotes, client-connection, client-locale, client-ui-chat, client-ui-conversation, cli | partial | Changed-files card with per-file comparison tabs, delivery cards, and clickable final-response file references for Web |
| `directory-picker-browse` | no | api-remotes, client-ui-renderer, client-ui-workspace, client-locale | partial | In-app directory browsing surface: the workspace directory-flow owner rendering the host's listing and creation primitives |
| `directory-picker-native` | yes | client-ui-renderer, client-ui-workspace | wired | Native directory-picker surface: the renderless workspace directory-flow occupant driving the local Desktop or Host OS chooser |
| `dockkit` | yes |  | wired | Docking layout kit: split-tree engine with invertible operations, and the React components that render and drive it (zero cordis) |
| `entry-customization` | yes | client-locale, client-ui-plugin-manager, client-ui-workspace | wired | Customize plugin entries in the left sidebar, conversation views, and right sidebar, and quickly create new plugins. |
| `file-actions` | yes | client-locale, client-ui-context-menu, api-workspace-files, api-session-controller | wired | Original-file saving and image clipboard actions for Web and Desktop |
| `file-drag` | yes | client-ui-layout | wired | Application-owned file drag transfers and localized failure feedback |
| `goal` | yes | api-remotes, api-session-controller, client-locale, client-ui-chat, client-ui-conversation | wired | Session goal surface: GoalBar docked above the composer, read from the goal session projection |
| `input-trigger` | yes | api-session-controller, client-locale, client-ui-conversation, client-ui-renderer | wired | Input trigger pipeline: '/' and '@' detection, candidate menu, pick routing to registered sources |
| `jobs` | yes | api-job-controller, client-locale, client-ui-primitives, client-ui-session-panel | wired | Session panel background-job list with on-demand streaming record panels |
| `layout` | yes | client-locale, client-ui-renderer, client-ui-session, client-ui-theme, client-shortcuts | wired | Shell plugin: three-column AppFrame with drag handles, ctx.layout viewing-state service (navigation + panels) |
| `message-feedback` | yes | api-remotes, client-locale, client-ui-conversation, client-ui-renderer, client-ui-commands | wired | The Web feedback surface: per-message Like/Dislike in the assistant-message action strip and the feedback dialog behind both ratings and /feedback, backed by th |
| `model-selection` | yes | api-session-controller, client-locale, client-ui-commands, api-remotes, client-ui-responsi | wired | Model selection over the shared model catalog, Session projection, and session.selectModel |
| `office-frame-forwarding` | no | api-remotes, client-ui-sidebar-right, client-locale | partial | Experimental Desktop Office native read-only preview |
| `open-in-app` | yes | api-gateway, api-remotes, api-session-controller, client-locale, client-shortcuts, client- | wired | Session application submenus and native opening controls for directories and previewed files |
| `permission-presets` | yes | api-session-controller, client-connection, client-locale, client-ui-commands, client-ui-co | wired | Permission surfaces: a new-session default in General settings and a current-session /permission popup over the permissions projection |
| `plan` | yes | api-remotes, client-locale, client-ui-conversation, client-ui-sidebar-right, client-ui-cha | wired | Plan mode controls, persistent transcript plan cards, and sidebar Markdown previews |
| `plugin-manager` | yes | api-remotes, client-locale, client-modules, client-ui-conversation, client-ui-input-trigge | wired | Plugin management for the dsh web client: the sidebar Plugins panel installs, enables, disables, retries, and composes installed plugin packages |
| `plugin-market` | yes | api-remotes, client-locale, client-ui-plugin-manager | wired | Discover tab of the dsh web Plugins page: browse configured plugin market indexes and install their bundles |
| `plugin-recommendations` | yes | api-remotes, client-locale, client-ui-plugin-manager, client-ui-action-cards | wired | Official plugin card body with catalog text and enabling |
| `primitives` | yes |  | wired | Pure React atoms for the dsh web UI: controls, icons, markdown, and JSON inspectors (zero cordis) |
| `read-aloud` | yes | api-remotes, client-locale, client-ui-conversation, client-ui-chat, client-ui-primitives,  | partial | Read assistant replies aloud from the message action row |
| `reference` | yes | api-remotes, api-session-controller, client-connection, client-locale, client-ui-conversat | wired | Unified Web @file and @session reference source |
| `renderer` | yes | client-modules | wired | Browser UI renderer: React slot bindings, ctx.uiRenderer, and the assembled application root |
| `responsive` | yes | client-ui-renderer | wired | Window media-query answers and mobile-device detection for every Web Client Slot component |
| `schedule` | yes | api-remotes, api-session-controller, api-workspace-controller, client-connection, client-l | wired | Host task management page and Session reminder catalog |
| `secret-mask` | yes | client-locale, client-ui-conversation, client-ui-renderer | wired | Web display masking for recognized credentials in sent user text |
| `session` | yes | api-remote-access, api-session-controller, client-ui-renderer | wired | Session Controller adapter for React and session-scoped slots |
| `session-panel` | yes | api-remotes, client-connection, client-locale, client-ui-chat, client-ui-context-menu, cli | wired | Floating Session panel opened from the Session header, composed of sections that plugins register |
| `session-status` | yes | api-gateway, api-remote-access, api-remotes, api-session-controller, client-ui-renderer, c | wired | Client Session status table over Host reading records: running state, the effective pending interaction, and read or unread reminders shared by clients of one H |
| `settings` | yes | api-remotes | wired | Settings domain base plugin: shared configuration forms and the canonical settings slot-type contract |
| `settings-account` | yes | api-remotes, client-locale, client-ui-chat, client-ui-layout, client-ui-settings, client-u | wired | Manage DeepSeek login and open Platform billing pages |
| `settings-agent-loop` | yes | client-locale, client-ui-settings, client-ui-plugin-manager | wired | Settings page of the agent loop on the dsh web client's Plugins page: the parallel tool-call cap of the agent-loop namespace |
| `settings-general` | yes | client-ui-settings, client-locale, client-connection, api-remotes, client-ui-sidebar, clie | wired | Settings ownerless-copy and product onboarding plugin: the General section, shell trigger/header chrome content, settings dictionaries, and the versioned welcom |
| `settings-models` | yes | client-ui-settings, client-locale, api-remotes | wired | Models settings and shared product-onboarding dialogs over existing settings and credential joins |
| `settings-session-log` | yes | client-locale, client-ui-settings, client-ui-layout | wired | General settings control for Session-log upload with DeepSeek API requests |
| `settings-shell` | yes | client-locale, client-ui-settings, client-ui-plugin-manager | wired | Settings page of the shell executor on the dsh web client's Plugins page: the command timeout and the per-stream output cap of the shell namespace |
| `settings-subagent` | yes | client-locale, client-ui-settings, client-ui-plugin-manager, api-remotes | wired | Settings page of Subagent delegation on the dsh web client's Plugins page: recursion depth, parallel capacity, the default Subagent model, and the models agents |
| `settings-web-search` | yes | client-locale, client-ui-settings, client-ui-plugin-manager, api-remotes | wired | Settings page for web search and fetch on the dsh web client's Plugins page: the Search and Fetch provider menus, the DeepSeek Search API result count, DeepSeek |
| `shortcuts` | yes | client-shortcuts, client-locale, client-ui-layout, client-ui-settings | wired | Keyboard shortcut reference, recording, and local preference editing |
| `sidebar` | yes | api-workspace-controller, client-ui-renderer, client-ui-layout, client-ui-session, client- | wired | Sidebar plugin: session multi-level tree, search, grouping, state dots |
| `sidebar-browser` | no | api-workspace-controller, client-ui-sidebar-right, client-ui-session | partial | Sandboxed Web browser tabs for the right Sidebar |
| `sidebar-documentpreview` | yes | api-gateway, api-workspace-files, client-resources, client-ui-sidebar-right, client-ui-ses | wired | Extensible Sidebar previews for Office documents, spreadsheets, Markdown, code, images, PDF, HTML, and plain text |
| `sidebar-files` | yes | api-workspace-files, client-ui-sidebar-right, client-ui-session, api-remotes, client-short | wired | The workspace files page and one workspace directory tree per pane beside docked and floating file previews, listed lazily over the workspaceFiles Remote namesp |
| `sidebar-right` | yes | api-session-controller, client-resources, client-ui-conversation, client-ui-layout, client | wired | Right Sidebar: the docking surface's session-bound state, its panel and header expand control, and the navigation service over it |
| `sidebar-terminal` | yes | api-terminal-controller, client-ui-sidebar-right, api-remotes, client-ui-theme, client-sho | wired | Terminal e2e mounts through the official client-modules graph/assets; font/cursor assertions pass. |
| `skill` | yes | api-session-controller, client-locale, client-ui-conversation, client-ui-renderer, client- | wired | Web skill references and the dedicated skill tool row |
| `slots` | yes |  | wired | Slot registry pure core: typed ordinary Slots and reusable Component Factories, derived props, Store seats, and renderer installation |
| `subagent` | yes | api-session-controller, client-locale, client-resources, client-ui-chat, client-ui-convers | wired | Subagent conversation catalog, continuation routing UI, and '@' reference source |
| `theme` | yes | client-connection, client-locale, client-shortcuts, client-ui-renderer, client-ui-settings | wired | Theme plugin: Host bootstrap for the pre-plugin palette; ThemeRuntime for light/dark/system state and icon replacements; --dsw-* token styles and Appearance set |
| `tool` | yes | api-workspace-controller, client-connection, client-locale, client-ui-conversation, api-se | wired | Client Tool call-tree renderer and keyed per-tool presentation slot |
| `trajectory` | yes | api-session-controller, client-locale, client-ui-conversation, client-ui-renderer, client- | wired | Trajectory event ledger and timing overview with live tool-result inspection |
| `user-questions` | yes | api-remotes, api-session-controller, client-locale, client-ui-conversation, client-ui-rend | wired | Web ask_user_question composer takeover and plan-review presentation UI |
| `workflow-run` | yes | api-session-controller, client-locale, client-ui-chat, client-ui-conversation, client-ui-r | partial | Durable workflow-run Conversation Node and nested member disclosure for dsh web |
| `workspace` | yes | api-remote-access, api-remotes, api-session-controller, api-workspace-controller, client-c | wired | Workspace picker plugin: one WorkspacePicker registered into the sidebar and empty-state workspace slots |

The five `no` rows (`connectors`, `deliverables`,
`directory-picker-browse`, `office-frame-forwarding`, `sidebar-browser`) are
present in the official profile but their bundles are not enabled; this is not
the same as a missing React component. Enabling them requires the corresponding
host bundle/service to exist in the Rust/sidecar composition.

## 5. Desktop layout and native surface

- **Layout source**: `ui-layout` (three-column AppFrame), `ui-dockkit`,
  `ui-sidebar`, `ui-sidebar-right`, `ui-session-panel`, `ui-responsive` and
  `ui-conversation` are the official client modules and are booted. The port
  does not have a separate layout; a missing tab/panel is a host-data or
  bundle-loading problem, not a CSS rewrite.
- **Verified fixes**: plugin client modules load and auto-reload after install;
  billion-context gets `__BILI__` and the proxy is bound; history persists;
  conversation tabs appear once a session has a conversation; Forge local
  changes/diff/stage/restore work and the stale status is gone; Linux terminal
  font/cursor and plugin-install PATH are fixed.
- **Native shell inventory**: application menu (about/settings/updates/quit),
  File/Edit/Window menus per platform, Windows tray (Linux has no tray by
  design), deep links, updater, window state, fullscreen, native directory
  picker, single instance. Code is present in `desktop/src-tauri`.
- **Desktop gaps**: Linux `cargo tauri build --debug` now produces AppImage and
  deb bundles; Windows packaging/native menu/tray behaviour is still untested;
  the workspace picker e2e now passes.

## 6. Prioritized gap list

### P0 - visible product defects

Resolved this round: terminal and lazy client chunks now use the official
client-modules boot graph and bundle artifacts (D-214); the terminal e2e
mounts and plugin menus load.

1. **Forge change-request / checks / reviews / worktree panel methods** are not
   Rust-hosted. Local `forgePanel/follow`, `localDiff`, `localText`,
   `localWrite`, `diffBases`, `localCommits`, `refresh` work; CR/worktree/review
   actions still fall through to a sidecar session controller that cannot
   resolve a Rust Session.
2. **Session/plugin host services**: plugin HTTP routes mount through
   `connection.fetch.register`; the file-upload plugin now activates through the
   `commands` shim, which activates the session controller. The Rust host
   mirrors sessions into the official JSONL project layout and the web-profile
   patch sets `session-persistence-jsonl` to raw encoding, so the Context panel
   lists the Rust sessions. Per-session token/context projections still read
   zero in the test turn and need a projection/query refresh pass.
3. **Settings namespace mismatch**: the bridge exposed `include:ui-theme`
   while the client theme reads `ui-theme`. Fixed by public-namespace aliases
   (D-212); panel-by-panel verification remains.
4. **Experimental/optional bundles**: connectors, deliverables, sidebar-browser,
   office-frame-forwarding, stats, cot-translation, voice-input, auto-review,
   liveshare, inspector. Some Rust services exist; their host/client bundles are
   not fully wired or enabled.
5. **Desktop packaging/Windows**: Linux `cargo tauri build --debug` now produces
   AppImage and deb bundles; Windows packaging and native/menu behaviour remain
   untested; Linux tray is intentionally absent.


### P1 - parity details

1. MCP dynamic OAuth flow (static bearer headers are already accepted).
2. Forge provider (GitHub/GitLab) host RPC wiring and credentials.
3. Speech/read-aloud/voice-input production inference and host joins.
4. Browser/CUA platform matrix and office/LibreOffice conversion paths.
5. Exact live session journal diff against `sessions-expected-v4` (the
   prompt/inbox/system/request-context/runtime-context order is now aligned;
   titles and provider-specific header details still need comparison).
6. Per-tool audit of the 29 official tool packages (ask_user, present, ralph,
   workflow, pwsh persistent, call-timeout, session-control/query,
   workspace-dependencies).

### P2 - housekeeping

1. Remove/replace the `cargo test` parallel sidecar flake (or install nextest in
   CI).
2. Frontend `vite build` is not runnable from the vendored `dist` copy (no
   `index.html`); document the intended vendoring build command.
3. Audit telemetry/OTLP provider wiring and optional analytics.

## 7. Method and caveats

- Package data was generated from the installed profile's `package.json` `dsh`
  metadata and the live `__DSH_BOOT__` roster. The appendix is the full official
  package list; the Rust crate list is the full workspace surface.
- A class/function-level 1:1 map is not used because the Rust port intentionally
  changes types and modules. The actionable map is **Remote namespace/method +
  client slot + host service**. Missing RPCs are the cause of UI defects.
- "UI code is official" does not mean "feature works": a client module can load
  and still show an empty/error panel because its host RPC is missing. That is
  exactly what the Forge and session-projection cases previously demonstrated.
- This document is the baseline for the continuing parity work; it will be
  updated as each P0/P1 item closes.

## Machine-readable inventories

The audit ships three generated inventories under `parity/`:

- `parity/official-packages.json` - all 370 official packages with version,
  description, `dsh` metadata and live boot status.
- `parity/official-remotes.json` - the static Remote methods grouped by
  `dsh-api-*` package (65 methods).
- `parity/port-endpoints.json` - endpoint literals implemented in
  `crates/dsh-web/src/rpc.rs` (164 literals; dynamic plugin namespaces are
  resolved at runtime).

The next granular step is a per-method diff for the static APIs and the dynamic
Typert namespaces (Forge, dsh-context, plugin-provided services), using these
files as the baseline.

## Appendix A - Official packages (370)


### client-ui (70)

`dsh-client-ui-account-notifications`, `dsh-client-ui-action-cards`, `dsh-client-ui-agent-preset`, `dsh-client-ui-agent-team`, `dsh-client-ui-approval`, `dsh-client-ui-attachment`, `dsh-client-ui-brand-official`, `dsh-client-ui-chat`, `dsh-client-ui-commands`, `dsh-client-ui-connector-account`, `dsh-client-ui-connectors`, `dsh-client-ui-context-menu`, `dsh-client-ui-conversation`, `dsh-client-ui-cordis`, `dsh-client-ui-creation-recommendations`, `dsh-client-ui-deliverables`, `dsh-client-ui-directory-picker-browse`, `dsh-client-ui-directory-picker-native`, `dsh-client-ui-dockkit`, `dsh-client-ui-entry-customization`, `dsh-client-ui-file-actions`, `dsh-client-ui-file-drag`, `dsh-client-ui-goal`, `dsh-client-ui-input-trigger`, `dsh-client-ui-jobs`, `dsh-client-ui-layout`, `dsh-client-ui-message-feedback`, `dsh-client-ui-model-selection`, `dsh-client-ui-office-frame-forwarding`, `dsh-client-ui-open-in-app`, `dsh-client-ui-permission-presets`, `dsh-client-ui-plan`, `dsh-client-ui-plugin-manager`, `dsh-client-ui-plugin-market`, `dsh-client-ui-plugin-recommendations`, `dsh-client-ui-primitives`, `dsh-client-ui-read-aloud`, `dsh-client-ui-reference`, `dsh-client-ui-renderer`, `dsh-client-ui-responsive`, `dsh-client-ui-schedule`, `dsh-client-ui-secret-mask`, `dsh-client-ui-session`, `dsh-client-ui-session-panel`, `dsh-client-ui-session-status`, `dsh-client-ui-settings`, `dsh-client-ui-settings-account`, `dsh-client-ui-settings-agent-loop`, `dsh-client-ui-settings-general`, `dsh-client-ui-settings-models`, `dsh-client-ui-settings-session-log`, `dsh-client-ui-settings-shell`, `dsh-client-ui-settings-subagent`, `dsh-client-ui-settings-web-search`, `dsh-client-ui-shortcuts`, `dsh-client-ui-sidebar`, `dsh-client-ui-sidebar-browser`, `dsh-client-ui-sidebar-documentpreview`, `dsh-client-ui-sidebar-files`, `dsh-client-ui-sidebar-right`, `dsh-client-ui-sidebar-terminal`, `dsh-client-ui-skill`, `dsh-client-ui-slots`, `dsh-client-ui-subagent`, `dsh-client-ui-theme`, `dsh-client-ui-tool`, `dsh-client-ui-trajectory`, `dsh-client-ui-user-questions`, `dsh-client-ui-workflow-run`, `dsh-client-ui-workspace`

### client (11)

`dsh-client-connection`, `dsh-client-file-upload`, `dsh-client-hmr`, `dsh-client-locale`, `dsh-client-modules`, `dsh-client-product-analytics`, `dsh-client-remote-connection`, `dsh-client-resources`, `dsh-client-script-realm`, `dsh-client-script-realm-iframe`, `dsh-client-shortcuts`

### api (9)

`dsh-api-gateway`, `dsh-api-job-controller`, `dsh-api-remote-access`, `dsh-api-remotes`, `dsh-api-session-controller`, `dsh-api-settings-controller`, `dsh-api-terminal-controller`, `dsh-api-workspace-controller`, `dsh-api-workspace-files`

### host (10)

`dsh-host-authentication-token`, `dsh-host-directory-picker`, `dsh-host-directory-picker-auto`, `dsh-host-directory-picker-browse`, `dsh-host-directory-picker-native`, `dsh-host-frontend-static`, `dsh-host-open-in-app`, `dsh-host-plugin-inventory`, `dsh-host-product-telemetry-otel`, `dsh-host-webserver`

### tool (29)

`dsh-tool-agent-team`, `dsh-tool-ask-user`, `dsh-tool-bash`, `dsh-tool-bash-persistent`, `dsh-tool-call-timeout-policy`, `dsh-tool-cordis`, `dsh-tool-document`, `dsh-tool-fs`, `dsh-tool-fs-search`, `dsh-tool-goal`, `dsh-tool-jobs`, `dsh-tool-present`, `dsh-tool-pwsh`, `dsh-tool-pwsh-persistent`, `dsh-tool-ralph`, `dsh-tool-registry-native`, `dsh-tool-registry-ptc`, `dsh-tool-schedule`, `dsh-tool-session-control`, `dsh-tool-session-query`, `dsh-tool-skill`, `dsh-tool-str-replace-editor`, `dsh-tool-subagent`, `dsh-tool-subagent-control`, `dsh-tool-terminal`, `dsh-tool-todo`, `dsh-tool-web`, `dsh-tool-workflow`, `dsh-tool-workspace-dependencies`

### llm (5)

`dsh-llm-deepseek`, `dsh-llm-deepseek-account`, `dsh-llm-deepseek-api-key`, `dsh-llm-pi-ai`, `dsh-llm-retry`

### session (25)

`dsh-session-checkpoint-policy`, `dsh-session-format`, `dsh-session-format-catalog`, `dsh-session-format-v0-to-v1`, `dsh-session-format-v1-to-v2`, `dsh-session-format-v2-to-v3`, `dsh-session-format-v3-to-v4`, `dsh-session-log-deepseek`, `dsh-session-log-export`, `dsh-session-persistence`, `dsh-session-persistence-jsonl`, `dsh-session-persistence-sqlite`, `dsh-session-projection`, `dsh-session-projection-cache`, `dsh-session-query`, `dsh-session-query-sqlite`, `dsh-session-reference`, `dsh-session-stats`, `dsh-session-telemetry`, `dsh-session-telemetry-otel`, `dsh-session-title`, `dsh-session-title-all-prompts-llm`, `dsh-session-title-first-prompt-llm`, `dsh-session-title-llm`, `dsh-session-turn-outline`

### experimental (28)

`dsh-experimental-api-speech-to-text`, `dsh-experimental-auto-review`, `dsh-experimental-badge-skill-bundle`, `dsh-experimental-client-ui-cot-translation`, `dsh-experimental-client-ui-forge`, `dsh-experimental-client-ui-stats`, `dsh-experimental-client-ui-voice-input`, `dsh-experimental-cot-translation-bundle`, `dsh-experimental-forge`, `dsh-experimental-forge-bundle`, `dsh-experimental-forge-github`, `dsh-experimental-forge-session`, `dsh-experimental-inspector`, `dsh-experimental-inspector-profile`, `dsh-experimental-liveshare`, `dsh-experimental-liveshare-protocol`, `dsh-experimental-plugin-market-bundle`, `dsh-experimental-ralph-bundle`, `dsh-experimental-session-inspector`, `dsh-experimental-session-search`, `dsh-experimental-session-titles-bundle`, `dsh-experimental-speech-to-text`, `dsh-experimental-speech-to-text-sensevoice`, `dsh-experimental-terminal-bundle`, `dsh-experimental-tool-worktree`, `dsh-experimental-translator`, `dsh-experimental-voice-input-bundle`, `dsh-experimental-worktree`

### bundle (2)

`dsh-base`, `dsh-web-app`

### core/other (181)

`cordis`, `cordis-plugin-group`, `cordis-plugin-include`, `cordis-plugin-loader`, `cordis-plugin-timer`, `cosmokit`, `dsh`, `dsh-acp`, `dsh-acp-app`, `dsh-action-cards`, `dsh-agent`, `dsh-agent-default-model`, `dsh-agent-instructions`, `dsh-agent-loop`, `dsh-agent-preset`, `dsh-agent-preset-registry`, `dsh-agent-team`, `dsh-agent-tool-presentation`, `dsh-anonymous-user-id`, `dsh-app-boot`, `dsh-atomic-write`, `dsh-attachment`, `dsh-attachment-local`, `dsh-authorization`, `dsh-bash-local`, `dsh-bash-sandbox`, `dsh-brand`, `dsh-chunked-list`, `dsh-cli-account`, `dsh-cmdline`, `dsh-command-compact`, `dsh-command-feedback`, `dsh-command-goal`, `dsh-commands`, `dsh-compaction`, `dsh-compaction-basic`, `dsh-compaction-image-offload`, `dsh-compaction-tool-result-pruner`, `dsh-computer-use`, `dsh-config-editor`, `dsh-cordis-client-runner`, `dsh-cordis-host-runner`, `dsh-creation-recommendations`, `dsh-credentials`, `dsh-credentials-local`, `dsh-cua`, `dsh-cua-bundle`, `dsh-cua-mcp`, `dsh-cua-windows`, `dsh-deepseek-account`, `dsh-deepseek-auth`, `dsh-deepseek-chat-import`, `dsh-deepseek-llm-api-extensions`, `dsh-deliverable-file-references`, `dsh-deque`, `dsh-dingtalk`, `dsh-error`, `dsh-file-reference`, `dsh-file-reference-local`, `dsh-forge-gitlab`, `dsh-frame-forwarding`, `dsh-fs`, `dsh-fs-local`, `dsh-fs-observation-policy`, `dsh-fs-patch`, `dsh-fs-sandbox`, `dsh-goal`, `dsh-goal-round-driver`, `dsh-harness-dev-context`, `dsh-headless`, `dsh-hmr`, `dsh-home-paths`, `dsh-http-proxy`, `dsh-jobs`, `dsh-jobs-local`, `dsh-launch-environment`, `dsh-lazy-require`, `dsh-llm`, `dsh-mcp-account`, `dsh-mcp-client`, `dsh-mcp-manager`, `dsh-mcp-resources`, `dsh-message-feedback`, `dsh-message-quotes`, `dsh-native-command`, `dsh-office-frame-forwarding-bundle`, `dsh-office-kit`, `dsh-official-bundles`, `dsh-otel`, `dsh-output-retention`, `dsh-package-manifest`, `dsh-permission-presets`, `dsh-persona`, `dsh-plan-mode`, `dsh-plugin-detail`, `dsh-plugin-manager`, `dsh-plugin-market`, `dsh-plugin-market-index`, `dsh-plugin-package-inventory-deepseek`, `dsh-plugin-recommendations`, `dsh-ptc-runtime`, `dsh-ptc-runtime-node`, `dsh-pwsh-local`, `dsh-pwsh-sandbox`, `dsh-read-aloud`, `dsh-read-aloud-bundle`, `dsh-repeat-tool-reminder`, `dsh-sandbox`, `dsh-sandbox-local`, `dsh-sandbox-policy`, `dsh-sandbox-policy-git`, `dsh-sandbox-windows-acl`, `dsh-schedule`, `dsh-scope`, `dsh-sdk-app`, `dsh-sdk-jsonrpc-server`, `dsh-sdk-minimal`, `dsh-sdk-protocol`, `dsh-session`, `dsh-settings`, `dsh-shared-texture`, `dsh-shell`, `dsh-shell-env`, `dsh-skill`, `dsh-skill-badge`, `dsh-skill-filesystem`, `dsh-skill-office`, `dsh-speech-to-text-deepseek`, `dsh-spill`, `dsh-spill-local`, `dsh-spill-policy`, `dsh-storage`, `dsh-storage-domain`, `dsh-storage-json`, `dsh-subagent`, `dsh-subagent-fork-in-process`, `dsh-subagent-spawn-in-process`, `dsh-subprocess`, `dsh-subprocess-local`, `dsh-system-prompt`, `dsh-terminal`, `dsh-terminal-bash`, `dsh-terminal-panel`, `dsh-text-to-speech`, `dsh-text-to-speech-deepseek`, `dsh-time-context`, `dsh-timeline`, `dsh-timeout`, `dsh-tmux-context`, `dsh-token-meter`, `dsh-tools`, `dsh-typert-loader`, `dsh-typert-protocol`, `dsh-typert-registry`, `dsh-upstream-skills`, `dsh-user-approval`, `dsh-user-questions`, `dsh-util-code-language`, `dsh-util-crypto`, `dsh-util-ripgrep`, `dsh-util-text-search`, `dsh-util-time`, `dsh-util-values`, `dsh-util-workspace-path`, `dsh-web`, `dsh-web-deepseek-api`, `dsh-web-fetch-http`, `dsh-web-frontend`, `dsh-web-search-deepseek`, `dsh-wecom`, `dsh-win32-process`, `dsh-workflow`, `dsh-workflow-ptc`, `dsh-working-directory`, `dsh-workspace`, `dsh-workspace-changes`, `libreoffice-kit`, `libreoffice-kit-linux-x64-glibc`, `node-addon-system`, `node-addon-system-linux-x64`, `schemastery`


## Appendix B - Rust crates (67)

`dsh-account`, `dsh-agent-loop`, `dsh-agent`, `dsh-browser`, `dsh-cli-account`,
`dsh-cli`, `dsh-compaction`, `dsh-connector-feishu`, `dsh-connector-wecom`,
`dsh-credentials`, `dsh-desktop`, `dsh-directory-picker`, `dsh-e2e-host`,
`dsh-forge-github`, `dsh-forge-gitlab`, `dsh-forge`, `dsh-fs-sandbox`, `dsh-fs`,
`dsh-goal`, `dsh-host`, `dsh-interaction`, `dsh-jobs`, `dsh-llm-deepseek`,
`dsh-llm-openai`, `dsh-llm-replay`, `dsh-llm`, `dsh-lsp`, `dsh-mcp`,
`dsh-model-catalog`, `dsh-office-kit`, `dsh-permissions`, `dsh-plan`,
`dsh-platform`, `dsh-plugin-bridge`, `dsh-plugin-detail`, `dsh-plugin-manager`,
`dsh-plugin-market-index`, `dsh-plugin-market`, `dsh-ptc`, `dsh-read-aloud`,
`dsh-sandbox`, `dsh-schedule`, `dsh-session-query`, `dsh-session-title`,
`dsh-session`, `dsh-settings`, `dsh-shell`, `dsh-skill`, `dsh-speech-to-text`,
`dsh-spill`, `dsh-subagent`, `dsh-subprocess`, `dsh-system-prompt`, `dsh-team`,
`dsh-telemetry`, `dsh-terminal`, `dsh-text-to-speech-deepseek`,
`dsh-text-to-speech`, `dsh-tool-document`, `dsh-tool-lsp`, `dsh-tools`,
`dsh-types`, `dsh-upstream-skills`, `dsh-web`, `dsh-working-directory`,
`dsh-workspace-changes`, `dsh-worktree`.

(Exact workspace crate package names, 67 total.)

## Appendix C - Official static Remote API (65 methods)

| API package | Methods |
|---|---|
| `dsh-api-gateway` |  |
| `dsh-api-job-controller` | `follow`, `kill`, `list` |
| `dsh-api-remote-access` | `follow` |
| `dsh-api-remotes` |  |
| `dsh-api-session-controller` | `attachment`, `canOpenWorkspacePath`, `cancel`, `control`, `create`, `events`, `follow`, `fork`, `initializeDefaultModel`, `list`, `modelCatalog`, `observeEvent`, `observeProjections`, `observeState`, `openWorkspacePath`, `page`, `projections`, `prompt`, `rename`, `search`, `selectModel`, `state`, `updateQueue`, `wait`, `workspacePathApplications` |
| `dsh-api-settings-controller` | `describe`, `mutate`, `openSettingsDocument`, `replace`, `set`, `unset`, `update` |
| `dsh-api-terminal-controller` | `attach`, `close`, `create`, `environment`, `list`, `rename`, `retain`, `shells`, `watch` |
| `dsh-api-workspace-controller` | `archiveSession`, `create`, `createDirectory`, `delete`, `follow`, `initializeDefault`, `insertBefore`, `insertSessionBefore`, `list`, `pick`, `pinSession`, `rename`, `unarchiveSession`, `unpinSession` |
| `dsh-api-workspace-files` | `changes`, `list`, `read`, `readBytes`, `search`, `stat` |
