# Windows acceptance

The automated `windows` job in `.github/workflows/ci.yml` covers formatting,
clippy, the full nextest suite, and the sidecar build/tests. The `checks` job
covers nextest, `cargo-deny`, and `cargo-audit` on Linux. Installing and running
the signed desktop artifacts still needs a real Windows host; record the result
on the release ticket or PR with the build SHA and artifact names.

## Build and install

1. On Windows 11 x64 with WebView2 installed:
   ```powershell
   cargo build -p dsh-cli --release
   cargo tauri build --debug
   ```
2. Confirm `windows-acl-run.exe` ships beside `dsh.exe` (the sandbox runner is
   an external binary).
3. Install the per-user NSIS package and the MSI. Upgrade from the previous
   version and confirm the fixed WiX upgrade code keeps one installed product.
4. Confirm the installer registers `dsh://` under HKCU and uninstall removes
   only the command and keys it owns.

## Desktop and CLI

- `dsh --version`, `dsh --profile headless "task"`, and the `web` profile open
  and reach the loopback RPC endpoint.
- The desktop window completes the boot handshake, applies the theme, restores
  window state, and shows notifications.
- Settings and credentials round-trip; masking keeps secret values hidden.
- Plugin install, uninstall, and repair work through the sidecar, and a failing
  plugin is contained.

## ConPTY and cancellation

- The shell tool opens a ConPTY, accepts input, resizes the window, and streams
  output.
- Ctrl-C cancels the foreground command, and stopping a turn kills the whole
  child tree (job kill-on-close).

## Sandbox

- A confined shell command can write inside the workspace and temporary roots.
- A write outside them is denied and classified as a sandbox denial.
- `danger-full-access` runs unconfined.
- The restricted-token/ACL runner applies the low-integrity label and
  write-root DACLs, and a killed turn leaves no surviving child.

## Workspace features

- A retained worktree can be created, entered, exited, restored, and cleaned
  up without touching the source checkout.
- Point-in-time workspace changes summarize tracked, ignored, and captured
  files correctly.
- A configured LSP server answers hover/definition through the `lsp` tool.
- Read-aloud and speech-to-text work when their providers and models are
  present; absent providers report the documented refusal.

## Updates

- A signed build produces the updater feed; an unsigned build is reported and
  skipped rather than published.
- The installed app checks the feed and installs an update on the next launch.
