//! Tauri commands, windows, menus, tray, deep links, updates, and sidecar management.
//!
//! This crate is the GUI-free half of the desktop shell: every contract the
//! Tauri application in `desktop/src-tauri` executes is decided here, so the
//! decisions run under `cargo test -p dsh-desktop` without a display, a
//! window, or a running host.
//!
//! Ported from the pinned oracle `apps/desktop` (Electron main process) and
//! `apps/desktop-host`:
//!
//! * [`deeplink`] - `apps/desktop/src/main.ts` (`setAsDefaultProtocolClient`,
//!   the `open-url` handler) and the NSIS `--updated` launch argument.
//! * [`single_instance`] - `apps/desktop/src/single-instance.ts`.
//! * [`host`] - `apps/desktop/src/host-process.ts` (owned-URL validation, ready
//!   events, the exit diagnostic, the graceful/SIGTERM/SIGKILL teardown).
//! * [`backend`] - `apps/desktop/src/backend-controller.ts` (startup, ready,
//!   fatal containment, retry, quiescent stop).
//! * [`recovery`] - `apps/desktop/src/fatal-recovery.ts` (the native recovery
//!   dialog and its one-shot dedupe).
//! * [`native`] - the shell-owned native capabilities the Web client consumes:
//!   directory picking, open-external, clipboard, notifications, theme, and
//!   window state (`apps/desktop/src/{directory-picker,file-actions,ipc,
//!   preload-app,preload-theme,preload-platform,main}.ts`).
//! * [`locale`] - the shell copy those dialogs and menus render
//!   (`apps/desktop/src/locale.ts`).
//! * [`supervisor`] - the in-process host supervisor: the Rust port runs the
//!   web host in-process, so this drives [`dsh_web::start_server`] and its
//!   handle with the same lifecycle the oracle drives over child IPC.
//! * [`update`] - `apps/desktop/src/update-*.ts`, `update-schedule.ts`, and
//!   `updates/electron-updater/*`: the update check, download, and installation
//!   state machine behind a [`update::UpdateSource`] seam that opens no network
//!   by default.

#![forbid(unsafe_code)]

pub mod backend;
pub mod deeplink;
pub mod host;
pub mod locale;
pub mod native;
pub mod recovery;
pub mod single_instance;
pub mod supervisor;
pub mod update;
