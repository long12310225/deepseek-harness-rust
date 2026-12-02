//! Tauri shell for DeepSeek Harness Rust.
//!
//! The shell is deliberately thin: every decision lives in `dsh-desktop`, and
//! this crate performs it with Tauri. See `shell.rs` for the lifecycle and
//! `commands.rs` for the native capabilities the Web client can call.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod commands;
mod shell;

fn main() {
    shell::run();
}
