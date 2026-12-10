//! Recorded command-line help texts.

#![forbid(unsafe_code)]

/// Help text for `dsh --help`, byte for byte.
pub const LAUNCHER_HELP: &str = r#"Usage: dsh [--profile] <name> [options] [app-args...]
       dsh plugin --profile <name> <pnpm-args...>

dsh: boot a DeepSeek Harness profile — an ordered stack of plugin-bundle patch
layers under your own overrides.

Arguments:
  args                           arguments for the booted profile's app (see:
                                 dsh --profile <name> --help)

Options:
  -V, --version                  output the version number
  --profile <name>               the profile under $DSH_HOME/profiles to boot
  --from-default-profile <name>  replace a custom profile with a fresh copy of a
                                 shipped profile template
  --patch <path>                 extra patch-list overlay applied after the
                                 profile layer (repeatable)
  --dump-config                  print the composed profile tree and exit
  --dump-config-schema           print JSON Schema for profile entries and
                                 patches without mounting
  --dump-default-config          print the profile tree without its user layer
                                 or --patch overlays and exit

Examples:
  dsh                                       start the interactive terminal UI
  dsh web                                   boot the web profile (same as: dsh --profile web)
  dsh rescue --from-default-profile web
                                            recreate rescue from the shipped web template, then boot it
  dsh headless "run the tests"              answer one task, print the result, and exit
  dsh tui --patch ./extra.yml               boot a custom profile with one extra overlay
  dsh tui --resume <session>                arguments after the launcher flags reach the app
  dsh web --help                            the web app's own flags and help
  dsh plugin --profile tui add <package>    install a plugin into the tui profile

"#;

/// Help text for `dsh plugin --help`, byte for byte.
pub const PLUGIN_HELP: &str = r#"Usage: dsh plugin [options] [args...]

manage a profile's plugins by forwarding the remaining arguments to pnpm in the
profile directory

Arguments:
  args              pnpm arguments, forwarded verbatim (add <pkg>, remove <pkg>,
                    why <pkg>, ...)

Options:
  --profile <name>  the profile whose plugins to manage (initialized on first
                    use)
  -h, --help        show this help
"#;

/// Help text for `dsh --profile headless --help`, byte for byte.
pub const HEADLESS_HELP: &str = r#"Usage: dsh --profile headless [options] [task...]

Answer one task and exit; the answer goes to stdout and diagnostics to stderr.

Arguments:
  task                        the task text; multiple words are joined by
                              spaces, and `-` reads stdin

Options:
  --json                      write newline-delimited run events to stdout
                              instead of the final message
  --session-id <id>           adopt the persisted Session with this id; an
                              unknown id is an error
  --permission-mode <preset>  select a configured permission preset for this
                              task, including on resume
  --approval-policy <policy>  set approval behavior after selecting the
                              permission preset (choices: "ask", "never")
  --add-dir <path>            allow an additional physical absolute directory
                              under workspace-write (repeatable)
  -h, --help                  show this help

Examples:
  dsh --profile headless "run the tests"          answer one task and exit
  echo "run the tests" | dsh --profile headless   read the task from stdin
  dsh --profile headless --json "run the tests"   emit machine-readable run events
  dsh --profile headless --session-id session-… "continue"   resume an existing Session
  dsh --profile headless --permission-mode workspace-write --add-dir /repo/.git "commit the fix"
                                                        grant shared Git metadata for this task

"#;

/// Help text for `dsh --profile sdk --help`, byte for byte.
pub const SDK_HELP: &str = r#"Usage: dsh --profile sdk [options]

Serve DeepSeek Harness SDK clients over stdio JSON-RPC.

Options:
  -h, --help  show this help

Example:
  dsh --profile sdk     serve one SDK runtime until its client disconnects

"#;

/// Help text for `dsh --profile sdk-minimal --help`, byte for byte.
pub const SDK_MINIMAL_HELP: &str = r#"Usage: dsh --profile sdk-minimal [options]

Serve DeepSeek Harness SDK clients over stdio JSON-RPC.

Options:
  -h, --help  show this help

Example:
  dsh --profile sdk-minimal     serve one SDK runtime until its client disconnects

"#;

/// Help text for the interactive terminal app (`dsh tui`).
pub const TUI_HELP: &str = r#"Usage: dsh --profile tui [options] [prompt...]

Start the interactive terminal UI: a streaming chat with tools, themed colours,
command completion, and a recallable session.

Arguments:
  prompt                      an optional first message sent after startup

Options:
  -r, --resume <id>           resume the persisted Session with this id
  --model <id>                override the configured model for this run
  --provider <route>          override the configured provider route
  --permission-mode <preset>  select a permission preset for this session
  --approval-policy <policy>  set approval behavior (choices: "ask", "never")
  --add-dir <path>            allow an additional writable directory (repeatable)
  -h, --help                  show this help

Keys:
  Enter 发送 · Alt+Enter 换行 · Tab 补全 · ↑/↓ 历史
  PgUp/PgDn 滚动 · Ctrl+L 清屏 · Ctrl+Y 模式 · Shift+Tab 主题 · Ctrl+C 退出（/stop 中断）

Examples:
  dsh                                  start a fresh interactive session (same as: dsh tui)
  dsh tui                              start a fresh interactive session
  dsh tui --resume session-…           resume a saved session
  dsh tui --model deepseek-v4-pro      start with another model

"#;

/// Help text for `dsh --setup`.
pub const SETUP_HELP: &str = r#"Usage: dsh --setup [--local] [path]

Run the interactive configuration wizard: choose a model service, choose a
model, enter the API key, and confirm the endpoint. The non-secret selection is
written to the CLI config; the key is stored in the Harness credential
document, never in the config file.

Options:
  --local, -l  write ./dsh-cli.json instead of <DSH_HOME>/cli.json
  path         write the config to this path instead
  -h, --help   show this help

Examples:
  dsh --setup                 configure the user-global CLI model
  dsh setup --local           configure this project only
  dsh --setup ./cfg.json      write to an explicit path

"#;
