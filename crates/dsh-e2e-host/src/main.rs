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
mod registry;
mod sessions;

use std::process::ExitCode;
use std::sync::Arc;

use dsh_web::WebServerConfig;
use serde_json::json;

/// The product version the sidecar preflight compares against.
const PRODUCT_VERSION: &str = "0.2.3-alpha.3";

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
    if args.registry_only {
        let registry = registry::start().await?;
        println!(
            "{}",
            json!({
                "marketIndex": registry.scoped_index_url,
                "unscopedIndex": registry.index_url,
                "registry": registry.registry_url,
            })
        );
        let _registry = registry;
        std::future::pending::<()>().await;
        return Ok(());
    }
    let dist = args.static_dir.clone();
    if !dist.join("index.html").is_file() {
        return Err(format!(
            "no client to serve: {} has no index.html",
            dist.display()
        ));
    }
    args.prepare()?;
    let fixture_registry = if args.fixture_registry {
        Some(registry::start().await?)
    } else {
        None
    };
    let sessions = sessions::open(&args)?;
    let bridge = dsh_plugin_bridge::start_from_env(PRODUCT_VERSION).await?;
    let settings = match &bridge {
        Some(bridge) => {
            let descriptors = bridge
                .describe_settings()
                .await
                .map_err(|error| format!("plugins: {error}"))?;
            fixture::settings_with_bridge(args.home_dir(), &descriptors, Some(bridge))?
        }
        None => fixture::settings(&args)?,
    };
    let market = if args.market_fixture {
        dsh_host::market_fixture(settings.clone())?
    } else {
        match &bridge {
            Some(bridge) => fixture::market_with_profile(
                settings.clone(),
                Arc::new(dsh_host::LiveBridgeProfile::new(Arc::clone(bridge))),
            )?,
            None => fixture::market(settings.clone())?,
        }
    };
    let plugin_manager = fixture::plugin_manager(bridge.as_ref());
    let attachments = dsh_host::attachment_store(&args.home)?;
    let mut config = WebServerConfig::loopback(dist, args.auth())
        .with_sessions(sessions.clone())
        .with_workspace_files(dsh_web::WorkspaceFilesApi::new(Arc::new(
            dsh_host::LiveWorkspaceFiles::new(sessions.clone()),
        )))
        .with_file_references(dsh_web::FileReferencesApi::new(Arc::new(
            dsh_host::LiveFileReferences::new(sessions.clone()),
        )))
        .with_skills(dsh_web::SkillsApi::new(dsh_host::live_skills(
            sessions.clone(),
            &args.home,
        )))
        .with_schedule(dsh_web::ScheduleApi::new(dsh_host::schedule_service(
            &args.home,
            sessions.clone(),
        )?))
        .with_terminal(dsh_web::TerminalApi::new().with_sessions(sessions.clone()))
        .with_agent_preset_dir(
            args.home
                .join("profiles/web/node_modules/@deepseek-ai/dsh-web-app/presets"),
        )
        .with_file_uploads(dsh_web::FileUploadsApi::new(Arc::new(
            dsh_host::LiveFileUploads::new(Arc::clone(&attachments)),
        )))
        .with_uploads(Arc::new(dsh_host::LiveUploadRoute::new(attachments)))
        .with_settings(settings)
        .with_market(market)
        .with_plugin_manager(plugin_manager)
        .with_plugin_inventory(dsh_web::PluginInventoryApi::new(Arc::new(
            dsh_host::BridgePluginInventory::new(bridge.as_ref()),
        )))
        .with_plugin_registry_probe(
            if std::env::var("DSH_REGISTRY_PROBE").is_ok_and(|value| value == "1") {
                dsh_web::PluginRegistryProbeApi::live()
            } else {
                dsh_web::PluginRegistryProbeApi::disabled()
            },
        )
        .with_commands(dsh_web::CommandsApi::new(Arc::new(
            dsh_host::BridgeCommands::new(bridge.as_ref()),
        )))
        .with_credentials(fixture::credentials(&args)?)
        .with_default_model_path(args.home_dir().join("storages/model-default.json"))
        .with_account_probe(Arc::new({
            let home = args.home.clone();
            move || dsh_host::resolve_account_token(&home).is_some()
        }))
        .with_directory_picker(
            dsh_web::DirectoryPickerApi::unavailable().with_browse(Arc::new(
                dsh_directory_picker::Browser::new(dsh_directory_picker::process_platform())
                    .with_home(args.home.clone(), dsh_directory_picker::DEFAULT_MAX_ENTRIES),
            )),
        )
        .with_workspace(dsh_web::WorkspaceApi::new(
            dsh_host::workspace_store_with_documents(&args.home, &args.home.join("Documents"))?
                as Arc<dyn dsh_web::WorkspaceSource>,
        ));
    if args.client_modules {
        let vendor_manifest = dsh_web::ManifestClientModules::new(
            args.static_dir.join(dsh_web::CLIENT_MODULE_MANIFEST),
        );
        if let Some(modules) =
            dsh_host::merged_client_modules(bridge.as_ref(), Arc::new(vendor_manifest))
        {
            config = config.with_client_modules(modules);
        }
    } else {
        config = config.with_client_modules(Arc::new(dsh_web::EmptyClientModules));
    }
    if let Some(port) = bridge.as_ref().and_then(|bridge| bridge.web_port()) {
        config = config.with_plugin_http_port(port);
    }
    let server = dsh_web::start_server(config).await?;
    sessions.attach(server.events());
    interactions::spawn(args.home_dir().to_path_buf(), server.remote_events());
    let line = json!({
        "url": server.url(),
        "entryUrl": server.entry_url(),
        "sessionsDir": args.sessions_dir.display().to_string(),
        "home": args.home.display().to_string(),
        "turns": args.turns_enabled(),
        "marketIndex": fixture_registry.as_ref().map(|registry| registry.index_url.clone()),
    });
    println!("{line}");
    let _fixture_registry = fixture_registry;
    // The suite reads that line and then navigates; stdout stays clean for it,
    // so diagnostics stay on stderr.
    tokio::signal::ctrl_c()
        .await
        .map_err(|error| format!("cannot listen for shutdown: {error}"))?;
    server.shutdown().await;
    Ok(())
}
