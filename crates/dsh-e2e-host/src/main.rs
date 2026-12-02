//! Web-host launcher for the Playwright parity suite (W6.6).
//!
//! The suite drives the real Rust web host in a browser, so it needs a process
//! that composes what `dsh-web`'s server API exposes and prints the URLs the
//! browser must open. This binary is that process and nothing else:
//!
//! * `dsh_web::start_server` over the vendored client with the oracle's
//!   launch-token entry URL.
//! * The onboarding providers (`settings` + `credentials`) so the Models page
//!   renders instead of the documented provider-absent refusal.
//! * A live Session source: each accepted `session/prompt` appends the user
//!   message and runs one real agent turn against the configured Messages
//!   endpoint, publishing every appended event on the host's event hub so
//!   `session/follow` streams the assistant reply to the browser.
//!
//! It is test infrastructure: no product code path links it, it is
//! `publish = false`, and every knob is a command-line flag so a test owns its
//! whole fixture.

#![forbid(unsafe_code)]

mod args;
mod fixture;
mod interactions;
mod live;
mod sessions;

use std::process::ExitCode;

use dsh_web::WebServerConfig;
use serde_json::json;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match args::Args::parse(&argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("dsh-e2e-host: {message}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("dsh-e2e-host: cannot start the runtime: {error}");
            return ExitCode::from(2);
        }
    };
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("dsh-e2e-host: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: args::Args) -> Result<(), String> {
    let dist = args.static_dir.clone();
    if !dist.join("index.html").is_file() {
        return Err(format!(
            "no client to serve: {} has no index.html",
            dist.display()
        ));
    }
    args.prepare()?;
    let sessions = sessions::open(&args)?;
    let config = WebServerConfig::loopback(dist, args.auth())
        .with_sessions(sessions.clone())
        .with_settings(fixture::settings(&args)?)
        .with_credentials(fixture::credentials(&args)?);
    let server = dsh_web::start_server(config).await?;
    sessions.attach(server.events());
    interactions::spawn(args.home_dir().to_path_buf(), server.remote_events());
    let line = json!({
        "url": server.url(),
        "entryUrl": server.entry_url(),
        "sessionsDir": args.sessions_dir.display().to_string(),
        "home": args.home.display().to_string(),
        "turns": args.turns_enabled(),
    });
    println!("{line}");
    // The suite reads that line and then navigates; stdout stays clean for it,
    // so diagnostics stay on stderr.
    tokio::signal::ctrl_c()
        .await
        .map_err(|error| format!("cannot listen for shutdown: {error}"))?;
    server.shutdown().await;
    Ok(())
}
