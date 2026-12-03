//! Serve the vendored frontend for manual and Playwright checks.
//!
//! `cargo run -p dsh-web --example serve_vendored -- vendor/dsh-frontend/dist`

use dsh_web::{WebAuth, WebServerConfig, start_server};
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let directory = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("vendor/dsh-frontend/dist"), PathBuf::from);
    let server = start_server(WebServerConfig::loopback(directory, WebAuth::Anonymous))
        .await
        .expect("web server");
    println!("{}", server.url());
    let _ = tokio::signal::ctrl_c().await;
    server.shutdown().await;
}
