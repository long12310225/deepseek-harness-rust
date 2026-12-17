//! End-to-end protocol tests against the real Cordis sidecar.
//!
//! Every test spawns `sidecar/plugin-host/dist/index.js` under Node, boots the
//! checked-in fixture profile (`tests/fixtures/profile` plus the home-level
//! layer in `tests/fixtures/home`), and asserts protocol frames: handshake
//! inventory, tool registration into `dsh_tools::ToolRegistry`, tool-call
//! round-trips including error results, event emit/subscribe, settings and
//! client-module contributions, service proxying, package install/uninstall,
//! dispose on shutdown, and crash containment.
//!
//! Prerequisite: `pnpm -C sidecar/plugin-host build` (or `npm run build` there)
//! produced `dist/`. Node comes from `DSH_NODE` or `node` on `PATH`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dsh_plugin_bridge::{
    BridgeError, CompatibilityVerdict, InstallParams, PackageManager, PluginBridge,
    PluginNotification, ProfileRef, ServiceError, ServiceHost, SidecarConfig, ToolDescriptor,
    WatchOptions,
};
use dsh_tools::{ToolCall, ToolContext, ToolPipeline, ToolRegistry};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives at <repo>/crates/dsh-plugin-bridge")
        .to_path_buf()
}

fn sidecar_entry() -> PathBuf {
    let entry = repo_root().join("sidecar/plugin-host/dist/index.js");
    assert!(
        entry.exists(),
        "missing {}: run `pnpm -C sidecar/plugin-host build` first",
        entry.display()
    );
    entry
}

fn fixture_profile() -> PathBuf {
    repo_root().join("sidecar/plugin-host/tests/fixtures/profile")
}

fn fixture_home() -> PathBuf {
    repo_root().join("sidecar/plugin-host/tests/fixtures/home")
}

fn config() -> SidecarConfig {
    SidecarConfig::new(sidecar_entry())
        .with_home(fixture_home())
        .with_request_timeout(Duration::from_secs(20))
}

async fn start() -> PluginBridge {
    PluginBridge::start(&config(), ProfileRef::directory(fixture_profile()))
        .await
        .expect("the fixture profile boots")
}

const TOOL_NAMES: [&str; 8] = [
    "fixture_after_dispose",
    "fixture_bundle",
    "fixture_crash",
    "fixture_echo",
    "fixture_exec",
    "fixture_fail",
    "fixture_home",
    "fixture_host",
];

#[tokio::test]
async fn handshake_boots_the_fixture_profile_tree() {
    let bridge = start().await;
    let result = bridge.initialize_result();
    assert_eq!(result.protocol_version, 2);
    assert_eq!(result.server.name, "@dsh-rust/plugin-host");
    assert_eq!(result.server.version, "0.1.0");
    assert!(result.capabilities.tools);
    assert!(result.capabilities.events);
    assert!(result.capabilities.services);
    assert!(result.capabilities.client_modules);

    // Composition: the bundle layer, then the profile patch, then the home patch.
    assert_eq!(result.profile.bundles, vec!["fixture-bundle".to_owned()]);
    let labels: Vec<&str> = result
        .profile
        .layers
        .iter()
        .map(|layer| layer.label.as_str())
        .collect();
    assert_eq!(labels, vec!["fixture-bundle", "profile", "home"]);
    assert!(
        result.profile.dir.ends_with("tests\\fixtures\\profile")
            || result.profile.dir.ends_with("tests/fixtures/profile")
    );
    assert!(result.profile.root_config.ends_with("cordis.yml"));

    // Every fixture tool is registered, and the bundle layer's row names its entry.
    let mut names: Vec<String> = bridge.tools().into_iter().map(|tool| tool.name).collect();
    names.sort();
    assert_eq!(names, TOOL_NAMES);
    let bundle_tool = bridge
        .tools()
        .into_iter()
        .find(|tool| tool.name == "fixture_bundle")
        .expect("bundle tool");
    assert_eq!(bundle_tool.plugin, "include:fixture-bundle-marker");

    // The exact `tool/registered` params frame for one tool.
    let echo: ToolDescriptor = bridge
        .tools()
        .into_iter()
        .find(|tool| tool.name == "fixture_echo")
        .expect("echo tool");
    assert_eq!(
        serde_json::to_value(&echo).expect("serialize"),
        json!({
            "name": "fixture_echo",
            "description": "Echo the arguments and the plugin config back.",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"],
                "additionalProperties": false,
            },
            "outputSchema": {
                "type": "object",
                "properties": {"text": {"type": "string"}, "greeting": {"type": "string"}},
                "required": ["text", "greeting"],
                "additionalProperties": false,
            },
            "plugin": "include:fixture-basic",
        })
    );

    // A failing plugin is contained: the row is reported, the host still serves.
    let failing = bridge
        .plugins()
        .into_iter()
        .find(|row| row.id == "include:fixture-failing")
        .expect("failing row");
    assert_eq!(failing.state, "failed");
    assert!(!bridge.diagnostics().is_empty());
    assert!(
        bridge
            .diagnostics()
            .iter()
            .any(|line| line.contains("include:fixture-failing"))
    );

    // Diagnostics are on stderr only; stdout carried the protocol.
    let stderr = bridge.stderr_tail().await;
    assert!(
        stderr
            .iter()
            .any(|line| line.contains("listening on stdio")),
        "expected the sidecar's stderr banner, got {stderr:?}"
    );

    // The failing entry also surfaces as a `plugin/failed` notification, which
    // the bridge records the way the oracle logs a failed activation.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut failures = bridge.failures();
    while failures.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
        failures = bridge.failures();
    }
    let failure = failures
        .iter()
        .find(|failure| failure.id == "include:fixture-failing")
        .expect("failing entry reported as plugin/failed");
    assert_eq!(failure.phase, "load");
    assert_eq!(failure.state, "failed");
    assert!(failure.message.contains("failed to load"));

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn registers_sidecar_tools_and_round_trips_calls() {
    let bridge = start().await;
    let registry = ToolRegistry::new();
    let installation = bridge.register_tools(&registry);
    assert!(
        installation.failures().is_empty(),
        "{:?}",
        installation.failures()
    );
    let mut installed: Vec<String> = installation.names().to_vec();
    installed.sort();
    assert_eq!(installed, TOOL_NAMES);
    let mut registered = registry.names();
    registered.sort();
    assert_eq!(registered, TOOL_NAMES);

    // A successful call through the whole pipeline.
    let pipeline = ToolPipeline::default();
    let context = ToolContext::new("call-1", ".");
    let success = registry
        .execute(
            ToolCall::new("call-1", "fixture_echo", json!({"text": "hi"})),
            &context,
            &pipeline,
        )
        .await;
    let dsh_tools::ToolExecutionResult::Success(output) = success else {
        panic!("expected success, got failure");
    };
    assert_eq!(output.value, json!({"text": "hi", "greeting": "hello"}));
    assert_eq!(output.content[0]["text"], output.value.to_string());

    // The owning session and agent reach the plugin's tool body.
    let mut owned = ToolContext::new("call-exec", ".");
    owned.session_id = Some("session-1".to_owned());
    owned.agent_id = Some("agent-1".to_owned());
    let info = registry
        .execute(
            ToolCall::new("call-exec", "fixture_exec", json!({})),
            &owned,
            &pipeline,
        )
        .await;
    let dsh_tools::ToolExecutionResult::Success(output) = info else {
        panic!("expected success, got failure");
    };
    assert_eq!(
        output.value,
        json!({
            "callId": "call-exec",
            "sessionId": "session-1",
            "agentSessionId": "session-1",
            "agentId": "agent-1",
        })
    );

    // A tool called without an owning session sees no agent context.
    let bare = registry
        .execute(
            ToolCall::new("call-bare", "fixture_exec", json!({})),
            &context,
            &pipeline,
        )
        .await;
    let dsh_tools::ToolExecutionResult::Success(output) = bare else {
        panic!("expected success, got failure");
    };
    assert_eq!(
        output.value,
        json!({
            "callId": "call-1",
            "sessionId": null,
            "agentSessionId": null,
            "agentId": null,
        })
    );

    // A plugin failure keeps its code and reason.
    let failure = registry
        .execute(
            ToolCall::new("call-2", "fixture_fail", json!({})),
            &context,
            &pipeline,
        )
        .await;
    let dsh_tools::ToolExecutionResult::Failure(failure) = failure else {
        panic!("expected a structured failure");
    };
    assert_eq!(failure.error.code, "FIXTURE_FAILED");
    assert_eq!(
        failure.error.reason.as_deref(),
        Some("the fixture always fails")
    );

    // The sidecar's own TOOL_NOT_FOUND shape, when the registry is bypassed.
    let missing = bridge
        .call_tool("fixture_absent", json!({}))
        .await
        .expect_err("unknown tool");
    assert_eq!(missing.rpc_code(), Some(-32010));
    assert!(
        missing
            .to_string()
            .contains("unknown tool \"fixture_absent\"")
    );

    // Disposal removes exactly what was installed.
    assert_eq!(installation.dispose(&registry), TOOL_NAMES.len());
    assert!(registry.names().is_empty());

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn round_trips_events_in_both_directions() {
    let bridge = start().await;
    let mut events = bridge.events();
    let names = vec!["fixture/pong".to_owned(), "fixture/disposed".to_owned()];
    assert_eq!(bridge.subscribe(&names).await.expect("subscribe"), names);

    let pending = tokio::spawn(async move { events.recv().await });
    bridge
        .emit("fixture/ping", json!({"n": 1}))
        .await
        .expect("emit");
    let event = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .expect("event arrives")
        .expect("task joined")
        .expect("event frame");
    assert_eq!(event.name, "fixture/pong");
    assert_eq!(
        event.payload,
        json!({"echoed": {"n": 1}, "plugin": "fixture-basic"})
    );
    assert!(event.at.is_some(), "the sidecar stamps every event");
    // The exact wire params of that frame.
    assert_eq!(
        serde_json::to_value(&event).expect("serialize")["name"],
        json!("fixture/pong")
    );

    // Unsubscribing leaves only the other name.
    assert_eq!(
        bridge
            .unsubscribe(&["fixture/pong".to_owned()])
            .await
            .expect("unsubscribe"),
        vec!["fixture/disposed".to_owned()]
    );

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn reports_settings_and_client_module_manifest() {
    let bridge = start().await;
    let namespaces = bridge.describe_settings().await.expect("settings");
    assert_eq!(namespaces.len(), 1);
    let namespace = &namespaces[0];
    assert_eq!(namespace.ns, "include:fixture-basic");
    assert_eq!(namespace.value, json!({"greeting": "hello"}));
    assert_eq!(namespace.applies, "live");
    assert_eq!(
        namespace.schema["properties"]["greeting"]["default"],
        json!("hello")
    );

    let rows = bridge.client_modules();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.id, "fixture-client");
    assert_eq!(row.entry, "include:fixture-client");
    assert_eq!(row.platform, "web");
    assert_eq!(row.inject, Vec::<String>::new());
    assert_eq!(row.external, vec!["react".to_owned()]);
    assert!(row.immediately);
    assert!(
        row.bundle
            .as_deref()
            .is_some_and(|bundle| bundle.ends_with("client.js")),
        "{:?}",
        row.bundle
    );
    assert!(
        row.assets
            .as_deref()
            .is_some_and(|assets| assets.ends_with("assets")),
        "{:?}",
        row.assets
    );

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn dispatches_plugin_commands() {
    let bridge = start().await;
    let commands = bridge.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "fixture-cmd");
    let result = bridge
        .execute_command("fixture-cmd", " abc")
        .await
        .expect("command");
    assert_eq!(result, json!({"echoed": " abc", "config": "hello"}));
    let missing = bridge
        .execute_command("fixture-absent", "")
        .await
        .expect_err("unknown command");
    assert_eq!(missing.rpc_code(), Some(-32060));
    bridge.shutdown().await.expect("shutdown");
}

/// Records every `service/invoke` and answers a sum for `hostMath.add`.
#[derive(Debug, Default)]
struct HostMath {
    calls: Mutex<Vec<(String, String, Vec<Value>)>>,
}

#[async_trait]
impl ServiceHost for HostMath {
    async fn invoke(
        &self,
        service: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, ServiceError> {
        self.calls.lock().expect("calls lock").push((
            service.to_owned(),
            method.to_owned(),
            args.to_vec(),
        ));
        if service != "hostMath" {
            return Err(ServiceError::not_found(service));
        }
        if method != "add" {
            return Err(ServiceError::new(
                "SERVICE_METHOD_NOT_FOUND",
                format!("hostMath has no {method}"),
            ));
        }
        let left = args.first().and_then(Value::as_i64).unwrap_or(0);
        let right = args.get(1).and_then(Value::as_i64).unwrap_or(0);
        Ok(json!(left + right))
    }
}

#[tokio::test]
async fn proxies_host_services_into_the_plugin_tree() {
    let host = Arc::new(HostMath::default());
    let bridge = PluginBridge::start_with_services(
        &config(),
        ProfileRef::directory(fixture_profile()),
        Arc::clone(&host) as Arc<dyn ServiceHost>,
        vec!["hostMath".to_owned()],
    )
    .await
    .expect("boots with a service proxy");

    let value = bridge
        .call_tool("fixture_host", json!({}))
        .await
        .expect("service round-trip");
    assert_eq!(value, json!({"sum": 5}));
    let calls = host.calls.lock().expect("calls lock").clone();
    assert_eq!(
        calls,
        vec![(
            "hostMath".to_owned(),
            "add".to_owned(),
            vec![json!(2), json!(3)]
        )]
    );

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn disposes_every_registration_on_shutdown() {
    let bridge = start().await;
    let mut notifications = bridge.notifications();
    let shutdown = bridge.shutdown().await.expect("shutdown");
    assert_eq!(shutdown["ok"], json!(true));
    let disposed = shutdown["disposed"].as_u64().expect("disposed count");
    assert!(
        disposed >= 6,
        "expected every entry with a fiber, got {disposed}"
    );

    // Every notification up to and including the exit frame.
    let mut frames = Vec::new();
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(10), notifications.recv())
            .await
            .expect("notification arrives")
            .expect("notification");
        let exited = matches!(notification, PluginNotification::Exited { .. });
        frames.push(notification);
        if exited {
            break;
        }
    }
    let mut tools_disposed: Vec<String> = frames
        .iter()
        .filter_map(|notification| match notification {
            PluginNotification::ToolDisposed(disposed) => Some(disposed.name.clone()),
            _ => None,
        })
        .collect();
    tools_disposed.sort();
    assert_eq!(tools_disposed, TOOL_NAMES);
    assert!(frames.iter().any(|notification| matches!(
        notification,
        PluginNotification::CommandDisposed(disposed) if disposed.name == "fixture-cmd"
    )));
    assert!(frames.iter().any(|notification| matches!(
        notification,
        PluginNotification::Event(event) if event.name == "fixture/disposed"
    )));
    assert!(frames.iter().any(|notification| matches!(
        notification,
        PluginNotification::Exited { code } if *code == Some(0)
    )));
    assert_eq!(bridge.exit_code(), Some(0));
    assert!(!bridge.is_alive());
    let after = bridge
        .call_tool("fixture_echo", json!({"text": "x"}))
        .await
        .expect_err("closed");
    assert_eq!(after.code(), "PLUGIN_HOST_CLOSED");
}

#[tokio::test]
async fn contains_a_crashing_plugin_process() {
    let bridge = start().await;
    let mut notifications = bridge.notifications();
    let crash = bridge
        .call_tool("fixture_crash", json!({}))
        .await
        .expect_err("crash");
    assert!(
        matches!(crash, BridgeError::Crashed { .. } | BridgeError::Closed),
        "unexpected crash error: {crash:?}"
    );
    assert_eq!(
        bridge.wait_for_exit(Duration::from_secs(120)).await,
        Some(7)
    );
    assert!(!bridge.is_alive());
    let mut exit_frame = None;
    while let Ok(Ok(notification)) =
        tokio::time::timeout(Duration::from_secs(60), notifications.recv()).await
    {
        if let PluginNotification::Exited { code } = notification {
            exit_frame = Some(code);
            break;
        }
    }
    assert_eq!(exit_frame, Some(Some(7)));
    let after = bridge
        .call_tool("fixture_echo", json!({"text": "x"}))
        .await
        .expect_err("closed");
    assert_eq!(after.code(), "PLUGIN_HOST_CLOSED");
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

#[tokio::test]
async fn installs_and_uninstalls_a_plugin_package() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");

    let fake_pm = repo_root().join("sidecar/plugin-host/tests/fixtures/fake-pm.mjs");
    let manager = PackageManager {
        command: Some(node_executable()),
        args: vec![fake_pm.to_string_lossy().into_owned()],
        env: std::collections::BTreeMap::new(),
    };
    let installed = bridge
        .install("fixture-installed-plugin", &manager)
        .await
        .expect("install");
    assert_eq!(installed.report.package_name, "fixture-installed-plugin");
    assert!(installed.report.row_added);
    assert_eq!(installed.report.exit_code, Some(0));
    assert_eq!(
        installed.report.args,
        vec![
            fake_pm.to_string_lossy().into_owned(),
            "add".to_owned(),
            "fixture-installed-plugin".to_owned(),
        ]
    );
    // The reloaded tree mounts the installed package's tool.
    assert!(
        installed
            .snapshot
            .tools
            .iter()
            .any(|tool| tool.name == "installed_tool"),
        "installed tool missing: {:?}",
        installed
            .snapshot
            .tools
            .iter()
            .map(|tool| &tool.name)
            .collect::<Vec<_>>()
    );
    assert!(bridge.tool_names().contains(&"installed_tool".to_owned()));
    assert!(
        bridge
            .profile_snapshot()
            .installed
            .iter()
            .any(|entry| entry.name == "fixture-installed-plugin"),
        "the refreshed profile lists the installed dependency"
    );
    assert_eq!(
        bridge
            .call_tool("installed_tool", json!({}))
            .await
            .expect("installed tool"),
        json!({"plugin": "fixture-installed-plugin"})
    );
    // The package manager ran in the profile directory; `argv[2..]` is the tail.
    let log = std::fs::read_to_string(profile.join("pm-log.jsonl")).expect("pm log");
    let record: Value =
        serde_json::from_str(log.lines().next().expect("one line")).expect("log json");
    assert_eq!(record["args"], json!(["add", "fixture-installed-plugin"]));
    assert_eq!(record["cwd"], json!(profile.to_string_lossy()));

    let uninstalled = bridge
        .uninstall("fixture-installed-plugin", &manager)
        .await
        .expect("uninstall");
    assert_eq!(uninstalled.report.rows_removed, 1);
    assert!(!uninstalled.report.bundle_deselected);
    assert!(uninstalled.report.dependencies.is_empty());
    assert!(!bridge.tool_names().contains(&"installed_tool".to_owned()));
    assert!(
        bridge
            .profile_snapshot()
            .installed
            .iter()
            .all(|entry| entry.name != "fixture-installed-plugin"),
        "the refreshed profile drops the removed dependency"
    );
    assert_eq!(
        bridge
            .call_tool("installed_tool", json!({}))
            .await
            .expect_err("removed tool")
            .rpc_code(),
        Some(-32010)
    );

    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn updates_a_settings_namespace_through_the_loader() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    bridge
        .update_settings(
            "include:fixture-basic",
            serde_json::json!({"greeting": "hi"}),
        )
        .await
        .expect("update");
    let mut greeting = String::new();
    for _ in 0..100 {
        let settings = bridge.settings();
        if let Some(namespace) = settings
            .iter()
            .find(|namespace| namespace.ns == "include:fixture-basic")
        {
            greeting = namespace.value["greeting"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        if greeting == "hi" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(greeting, "hi");
    bridge
        .replace_settings(
            "include:fixture-basic",
            serde_json::json!({"greeting": "replaced"}),
        )
        .await
        .expect("replace");
    let mut replaced = String::new();
    for _ in 0..100 {
        let settings = bridge.settings();
        if let Some(namespace) = settings
            .iter()
            .find(|namespace| namespace.ns == "include:fixture-basic")
        {
            replaced = namespace.value["greeting"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        if replaced == "replaced" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(replaced, "replaced");
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn enables_and_disables_a_plugin_row() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let row = bridge
        .plugins()
        .into_iter()
        .find(|plugin| plugin.id != "include")
        .expect("a plugin row");
    let disabled = bridge
        .set_plugin_enabled(&row.id, false)
        .await
        .expect("disable");
    assert_eq!(disabled.report.entry_id, row.id);
    assert!(!disabled.report.enabled);
    assert!(disabled.report.changed);
    let enabled = bridge
        .set_plugin_enabled(&row.id, true)
        .await
        .expect("enable");
    assert!(enabled.report.enabled);
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn enables_and_disables_a_bundle_layer() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let disabled = bridge
        .set_bundle_enabled("fixture-bundle", false)
        .await
        .expect("disable");
    assert_eq!(
        disabled.report,
        dsh_plugin_bridge::BundleChange {
            name: "fixture-bundle".to_owned(),
            enabled: false,
            changed: true,
            bundles: Vec::new(),
        }
    );
    assert!(bridge.profile_snapshot().bundles.is_empty());
    let enabled = bridge
        .set_bundle_enabled("fixture-bundle", true)
        .await
        .expect("enable");
    assert_eq!(enabled.report.bundles, vec!["fixture-bundle".to_owned()]);
    assert_eq!(bridge.profile_snapshot().bundles, vec!["fixture-bundle"]);
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn lists_a_packages_published_versions() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let fake_pm = repo_root().join("sidecar/plugin-host/tests/fixtures/fake-pm.mjs");
    let manager = PackageManager {
        command: Some(node_executable()),
        args: vec![fake_pm.to_string_lossy().into_owned()],
        env: std::collections::BTreeMap::new(),
    };
    let listed = bridge
        .versions("fixture-installed-plugin", &manager)
        .await
        .expect("versions");
    assert_eq!(listed.package_name, "fixture-installed-plugin");
    assert_eq!(listed.versions, vec!["1.0.0", "1.1.0", "2.0.0"]);
    assert_eq!(
        listed.published_at.get("2.0.0").map(String::as_str),
        Some("2024-03-01T00:00:00.000Z")
    );
    let tags: Vec<(&str, &str)> = listed
        .dist_tags
        .iter()
        .map(|tag| (tag.tag.as_str(), tag.version.as_str()))
        .collect();
    assert_eq!(tags, vec![("latest", "2.0.0"), ("beta", "1.1.0")]);
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn reads_one_versions_manifest_facts() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let fake_pm = repo_root().join("sidecar/plugin-host/tests/fixtures/fake-pm.mjs");
    let manager = PackageManager {
        command: Some(node_executable()),
        args: vec![fake_pm.to_string_lossy().into_owned()],
        env: std::collections::BTreeMap::new(),
    };
    let facts = bridge
        .version_facts("fixture-installed-plugin", "1.1.0", &manager)
        .await
        .expect("facts");
    assert_eq!(facts.name, "fixture-installed-plugin");
    assert_eq!(facts.version, "1.1.0");
    assert!(facts.bundle);
    assert_eq!(facts.deprecated.as_deref(), Some("use 2.0.0"));
    assert_eq!(
        facts
            .engines
            .as_ref()
            .and_then(|engines| engines.get("dsh"))
            .and_then(serde_json::Value::as_str),
        Some("^0.3.0-rc.2")
    );
    assert_eq!(
        facts
            .peer_dependencies
            .as_ref()
            .and_then(|peers| peers.get("@deepseek-ai/dsh"))
            .and_then(serde_json::Value::as_str),
        Some("^0.3.0-rc.2")
    );
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn updates_a_plugin_package_and_restores_the_saved_spec_on_failure() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let fake_pm = repo_root().join("sidecar/plugin-host/tests/fixtures/fake-pm.mjs");
    let manager = PackageManager {
        command: Some(node_executable()),
        args: vec![fake_pm.to_string_lossy().into_owned()],
        env: std::collections::BTreeMap::new(),
    };
    bridge
        .install("fixture-installed-plugin", &manager)
        .await
        .expect("install");

    let updated = bridge
        .update(
            "fixture-installed-plugin",
            "fixture-installed-plugin@2.0.0",
            &manager,
        )
        .await
        .expect("update");
    assert_eq!(updated.report.package_name, "fixture-installed-plugin");
    assert_eq!(updated.report.from, "^1.0.0");
    assert_eq!(updated.report.to, "fixture-installed-plugin@2.0.0");
    assert_eq!(
        updated.report.uninstall.args,
        vec![
            fake_pm.to_string_lossy().into_owned(),
            "remove".to_owned(),
            "fixture-installed-plugin".to_owned(),
        ]
    );
    assert_eq!(
        updated.report.install.args,
        vec![
            fake_pm.to_string_lossy().into_owned(),
            "add".to_owned(),
            "fixture-installed-plugin@2.0.0".to_owned(),
        ]
    );
    assert!(bridge.tool_names().contains(&"installed_tool".to_owned()));

    let error = bridge
        .update(
            "fixture-installed-plugin",
            "fixture-installed-plugin@9.9.9",
            &manager,
        )
        .await
        .expect_err("failed update");
    assert_eq!(error.code(), "PLUGIN_INSTALL_FAILED");
    assert_eq!(error.rpc_code(), Some(-32040));
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(profile.join("package.json")).expect("manifest"),
    )
    .expect("json");
    assert_eq!(
        manifest["dependencies"]["fixture-installed-plugin"],
        "^1.0.0"
    );
    let log = std::fs::read_to_string(profile.join("pm-log.jsonl")).expect("log");
    let record: serde_json::Value =
        serde_json::from_str(log.lines().last().expect("one line")).expect("log json");
    assert_eq!(
        record["args"],
        json!(["add", "fixture-installed-plugin@^1.0.0"])
    );

    bridge.shutdown().await.expect("shutdown");
}

fn node_executable() -> String {
    std::env::var("DSH_NODE").unwrap_or_else(|_| "node".to_owned())
}

#[tokio::test]
async fn rejects_an_unknown_profile_with_a_coded_failure() {
    let config = config();
    let error = PluginBridge::start(
        &config,
        ProfileRef::directory(repo_root().join("does-not-exist")),
    )
    .await
    .expect_err("missing profile");
    assert_eq!(error.code(), "PLUGIN_TREE_FAILED");
    assert!(error.to_string().contains("not found at"), "{error}");
}

fn fake_manager() -> PackageManager {
    let fake_pm = repo_root().join("sidecar/plugin-host/tests/fixtures/fake-pm.mjs");
    PackageManager {
        command: Some(node_executable()),
        args: vec![fake_pm.to_string_lossy().into_owned()],
        env: std::collections::BTreeMap::new(),
    }
}

fn copied_profile() -> (tempfile::TempDir, PathBuf) {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    (work, profile)
}

fn manifest_at(profile: &Path) -> Value {
    let text = std::fs::read_to_string(profile.join("package.json")).expect("profile manifest");
    serde_json::from_str(&text).expect("manifest json")
}

#[tokio::test]
async fn installs_a_bundle_package_by_selecting_its_profile_layer() {
    let (_work, profile) = copied_profile();
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let manager = fake_manager();
    let fake_pm = manager.args[0].clone();
    let mut request = InstallParams::new("fixture-installed-bundle");
    request.save_exact = Some(true);
    request.registry = Some("https://registry.example.test/".to_owned());
    request.package_manager = Some(manager);
    let outcome = bridge.install_with(&request).await.expect("install");
    assert_eq!(
        outcome.report.package_name,
        "fixture-installed-bundle".to_owned()
    );
    assert_eq!(
        outcome.report.bundle.as_deref(),
        Some("fixture-installed-bundle")
    );
    assert!(!outcome.report.row_added);
    assert_eq!(outcome.report.version.as_deref(), Some("1.0.0"));
    assert_eq!(
        outcome.report.args,
        vec![
            fake_pm,
            "add".to_owned(),
            "fixture-installed-bundle".to_owned(),
            "--save-exact".to_owned(),
            "--registry=https://registry.example.test/".to_owned(),
        ]
    );
    // The reloaded composition gained the bundle's patch layer and its tool.
    let snapshot_profile = outcome.snapshot.profile.as_ref().expect("profile facts");
    assert_eq!(
        snapshot_profile.bundles,
        vec![
            "fixture-bundle".to_owned(),
            "fixture-installed-bundle".to_owned()
        ]
    );
    assert!(
        snapshot_profile
            .layers
            .iter()
            .any(|layer| layer.label == "fixture-installed-bundle")
    );
    assert!(bridge.tool_names().contains(&"bundled_tool".to_owned()));
    // `package.json` records the exact dependency and the selected layer.
    let manifest = manifest_at(&profile);
    assert_eq!(
        manifest["dependencies"]["fixture-installed-bundle"],
        json!("1.0.0")
    );
    assert_eq!(
        manifest["dsh"]["profile"]["bundles"],
        json!(["fixture-bundle", "fixture-installed-bundle"])
    );
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn repairs_the_profile_with_the_oracle_install_arguments() {
    let (_work, profile) = copied_profile();
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let manager = fake_manager();
    let fake_pm = manager.args[0].clone();
    let repaired = bridge.repair(&manager).await.expect("repair");
    assert_eq!(
        repaired.report.args,
        vec![
            fake_pm.clone(),
            "install".to_owned(),
            "--config.lockfile=false".to_owned(),
        ]
    );
    assert!(!repaired.report.had_lockfile);
    assert_eq!(repaired.report.exit_code, Some(0));
    assert_eq!(repaired.report.package_name, "profile");
    assert!(repaired.report.dependencies.is_empty());

    std::fs::write(profile.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").expect("lockfile");
    let repaired = bridge.repair(&manager).await.expect("repair with lockfile");
    assert_eq!(
        repaired.report.args,
        vec![
            fake_pm,
            "install".to_owned(),
            "--frozen-lockfile".to_owned(),
        ]
    );
    assert!(repaired.report.had_lockfile);
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn reports_coded_install_and_repair_failures_and_restores_files() {
    let (_work, profile) = copied_profile();
    let bridge = PluginBridge::start(&config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    let manifest_before = manifest_at(&profile);
    let patch_before = std::fs::read_to_string(profile.join("cordis.patch.yml")).expect("patch");
    let manager = fake_manager();

    let error = bridge
        .install("broken-plugin", &manager)
        .await
        .expect_err("the registry refusal fails the install");
    match &error {
        BridgeError::Install {
            message,
            code,
            kind,
            output,
            rpc_code,
            ..
        } => {
            assert_eq!(*rpc_code, -32040);
            assert_eq!(
                message,
                "package manager exited with 1 while installing broken-plugin"
            );
            assert_eq!(code.as_deref(), Some("operation-error"));
            assert_eq!(kind.as_deref(), Some("not-found"));
            assert!(
                output
                    .as_deref()
                    .expect("captured output")
                    .contains("ERR_PNPM_FETCH_404")
            );
        }
        other => panic!("unexpected failure: {other:?}"),
    }
    assert_eq!(error.code(), "PLUGIN_INSTALL_FAILED");
    assert_eq!(manifest_at(&profile), manifest_before);
    assert_eq!(
        std::fs::read_to_string(profile.join("cordis.patch.yml")).expect("patch"),
        patch_before
    );

    // A spec refused before any run keeps the sidecar's management code.
    let error = bridge
        .install("-broken", &manager)
        .await
        .expect_err("a flag is not a spec");
    match &error {
        BridgeError::Install { code, rpc_code, .. } => {
            assert_eq!(*rpc_code, -32040);
            assert_eq!(code.as_deref(), Some("invalid-spec"));
        }
        other => panic!("unexpected failure: {other:?}"),
    }
    assert!(error.to_string().contains("not a package spec"));

    // A repair failure keeps its own RPC code and classified kind.
    std::fs::write(profile.join(".fail-install"), "").expect("failure marker");
    let error = bridge.repair(&manager).await.expect_err("repair fails");
    match &error {
        BridgeError::Repair {
            message,
            code,
            kind,
            rpc_code,
            ..
        } => {
            assert_eq!(*rpc_code, -32041);
            assert_eq!(
                message,
                "package manager exited with 3 while repairing profile"
            );
            assert_eq!(code.as_deref(), Some("operation-error"));
            assert_eq!(kind.as_deref(), Some("network"));
        }
        other => panic!("unexpected failure: {other:?}"),
    }
    assert_eq!(error.code(), "PLUGIN_REPAIR_FAILED");
    assert_eq!(error.rpc_code(), Some(-32041));
    bridge.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn preflight_verdicts_cover_compatible_too_new_too_old_and_exempted() {
    let (_work, profile) = copied_profile();
    let config = config().with_harness_version("0.3.0-rc.2");
    let bridge = PluginBridge::start(&config, ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    assert_eq!(bridge.harness_version(), "0.3.0-rc.2");

    let compatible = json!({
        "name": "sample-plugin",
        "version": "1.0.0",
        "engines": {"dsh": "^0.3.0-rc.2"},
    });
    assert_eq!(
        bridge.preflight(&compatible).expect("preflight"),
        CompatibilityVerdict::Compatible
    );

    let too_new = json!({
        "name": "sample-plugin",
        "version": "1.0.0",
        "engines": {"dsh": "^0.3.0"},
    });
    let verdict = bridge.preflight(&too_new).expect("preflight");
    assert!(!verdict.is_compatible());
    let issue = verdict.issue().expect("unmet requirements");
    assert_eq!(issue.requirements["engines.dsh"], "^0.3.0");
    assert_eq!(
        issue.warning(),
        "Plugin sample-plugin@1.0.0 is incompatible with dsh 0.3.0-rc.2: \
requirements {\"engines.dsh\":\"^0.3.0\"}. Running it may cause crashes or data loss. \
Update the plugin or install a plugin version compatible with this dsh runtime. \
To accept this risk explicitly, grant the exact-version exemption for sample-plugin@1.0.0 on \
dsh 0.3.0-rc.2 with `dsh plugin allow-version` or the plugin manager, then retry the \
installation or restart dsh. Exact-version exemption: not active."
    );

    let too_old = json!({
        "name": "sample-plugin",
        "version": "1.0.0",
        "engines": {"dsh": "<0.2.0"},
    });
    let verdict = bridge.preflight(&too_old).expect("preflight");
    assert_eq!(
        verdict.issue().expect("unmet requirements").requirements["engines.dsh"],
        "<0.2.0"
    );

    // A grant for this exact package and harness version suppresses the refusal.
    bridge
        .set_version_exemption("sample-plugin@1.0.0", true, true)
        .expect("grant exemption");
    let verdict = bridge.preflight(&too_new).expect("preflight");
    assert!(verdict.issue().expect("unmet requirements").exempted);
    assert!(
        verdict
            .warning()
            .expect("refusal text")
            .ends_with("Exact-version exemption: active.")
    );
    // A grant for another runtime version does not apply: revoke this one and
    // grant a historical runtime instead.
    bridge
        .set_version_exemption("sample-plugin@1.0.0", false, false)
        .expect("revoke exemption");
    let exemptions = dsh_plugin_bridge::Exemptions::from([(
        "sample-plugin@1.0.0".to_owned(),
        vec!["0.3.0".to_owned()],
    )]);
    let verdict = bridge
        .preflight_with(&too_new, &exemptions)
        .expect("preflight");
    assert!(!verdict.issue().expect("unmet requirements").exempted);
    bridge.shutdown().await.expect("shutdown");
}

/// A watch configuration whose settle windows keep a test fast.
fn watching_config() -> SidecarConfig {
    config().with_watch(Some(WatchOptions {
        enabled: None,
        stability_ms: Some(60),
        debounce_ms: Some(20),
        modules: None,
    }))
}

/// The plugin a hot-reload test mounts by appending one row.
const EXTRA_PLUGIN: &str = "export const inject = ['tools']\n\nexport function apply(ctx) {\n  ctx.tools.register({\n    name: 'fixture_extra',\n    description: 'Reload-provided marker tool.',\n    parameters: { type: 'object', properties: {}, additionalProperties: false },\n    execute: () => ({ reloaded: true }),\n  })\n}\n";

#[tokio::test]
async fn reloads_the_profile_when_its_patch_layer_changes() {
    let work = tempfile::tempdir().expect("temp dir");
    let profile = work.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let bridge = PluginBridge::start(&watching_config(), ProfileRef::directory(&profile))
        .await
        .expect("boots the copied profile");
    // The handshake says configuration watching is on and module replacement is not.
    assert!(bridge.initialize_result().capabilities.watch);
    assert!(!bridge.initialize_result().capabilities.hot_modules);
    let mut reloads = bridge.reloads();

    // A new plugin mounted by one appended row.
    std::fs::create_dir_all(profile.join("plugins/extra")).expect("mkdir");
    std::fs::write(profile.join("plugins/extra/index.js"), EXTRA_PLUGIN).expect("plugin");
    let patch = std::fs::read_to_string(profile.join("cordis.patch.yml")).expect("patch");
    std::fs::write(
        profile.join("cordis.patch.yml"),
        format!("{patch}    - id: fixture-extra\n      name: ./plugins/extra/index.js\n"),
    )
    .expect("write patch");

    let event = tokio::time::timeout(Duration::from_secs(30), reloads.recv())
        .await
        .expect("a reload within the deadline")
        .expect("reload stream");
    assert!(event.failures.is_empty(), "{:?}", event.failures);
    assert_eq!(
        event
            .delta
            .tools_added
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["fixture_extra"]
    );
    assert!(event.delta.tools_changed.is_empty());
    assert!(event.delta.tools_removed.is_empty());
    assert_eq!(
        event.delta.plugins_added,
        vec!["include:fixture-extra".to_owned()]
    );
    assert!(!event.delta.is_empty());
    // The live inventory the bridge keeps is the reloaded one.
    assert!(bridge.tool_names().contains(&"fixture_extra".to_owned()));
    assert_eq!(
        bridge
            .call_tool("fixture_extra", json!({}))
            .await
            .expect("reloaded tool"),
        json!({"reloaded": true})
    );

    // An unparsable layer is contained: the failure is reported and the tree keeps serving.
    let patch_path = profile.join("cordis.patch.yml");
    std::fs::write(&patch_path, "- insert: [\n").expect("break patch");
    let failure = tokio::time::timeout(Duration::from_secs(30), reloads.recv())
        .await
        .expect("a contained failure within the deadline")
        .expect("reload stream");
    assert!(failure.is_failure());
    let failure = &failure.failures[0];
    assert_eq!(failure.phase, "reload");
    assert_eq!(failure.state, "failed");
    assert_eq!(failure.id, "profile");
    assert_eq!(failure.name, patch_path.to_string_lossy());
    assert!(
        failure.message.starts_with(&format!(
            "config reload at {} failed: ",
            patch_path.display()
        )),
        "{}",
        failure.message
    );
    assert_eq!(
        bridge
            .call_tool("fixture_echo", json!({"text": "still"}))
            .await
            .expect("still serving")["text"],
        "still"
    );

    bridge.shutdown().await.expect("shutdown");
}
