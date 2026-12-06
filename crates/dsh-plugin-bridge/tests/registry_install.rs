//! Install and update a bundle from a local fixture npm registry.
//!
//! The test serves a minimal registry over loopback: a packument for one
//! package and its two version tarballs. It then installs 1.0.0 through the
//! real sidecar's pnpm path, updates to 1.1.0, and verifies the bundle's tool
//! and client module after a restart. No network or published package is used.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use axum::Router;
use axum::extract::Path as AxumPath;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use base64::Engine as _;
use dsh_plugin_bridge::protocol::UpdateParams;
use dsh_plugin_bridge::{
    InstallParams, PackageManager, PluginBridge, ProfileRef, SidecarConfig, UninstallParams,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives at <repo>/crates/dsh-plugin-bridge")
        .to_path_buf()
}

fn sidecar_entry() -> PathBuf {
    repo_root().join("sidecar/plugin-host/dist/index.js")
}

fn fixture_profile() -> PathBuf {
    repo_root().join("sidecar/plugin-host/tests/fixtures/profile")
}

fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("target dir");
    for entry in std::fs::read_dir(source).expect("source dir").flatten() {
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to);
        } else {
            std::fs::copy(&from, &to).expect("copy file");
        }
    }
}

fn node_major() -> Option<u32> {
    let output = Command::new("node").arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

fn pnpm_available() -> bool {
    Command::new("pnpm")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn package_manifest(version: &str) -> String {
    format!(
        r#"{{
  "name": "dsh-fixture-bundle",
  "version": "{version}",
  "private": true,
  "type": "module",
  "exports": {{ "./client": "./client.js" }},
  "dsh": {{
    "bundle": {{ "patch": "./cordis.patch.yml" }},
    "client": {{ "platform": "web", "immediately": true }}
  }}
}}"#
    )
}

fn bundle_tarball(version: &str, greeting: &str) -> Vec<u8> {
    let plugin = format!(
        r#"export const name = "fixture-bundle-tool"
export const inject = ["tools"]
export function apply(ctx) {{
  ctx.tools.register({{
    name: "fixture_bundle_hello",
    description: "Greet the caller from the installed bundle.",
    parameters: {{
      type: "object",
      properties: {{ who: {{ type: "string" }} }},
      required: ["who"],
      additionalProperties: false
    }},
    execute: (args) => ({{ greeting: `{greeting} ${{args.who}}` }})
  }})
}}
"#
    );
    let files = [
        ("package.json", package_manifest(version)),
        (
            "cordis.patch.yml",
            "- insert:\n    - id: fixture-bundle-tool\n      name: ./plugin.js\n".to_owned(),
        ),
        ("plugin.js", plugin),
        (
            "client.js",
            "export const fixtureBundleClient = true\n".to_owned(),
        ),
    ];
    let mut tar = tar::Builder::new(Vec::new());
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        header.set_cksum();
        tar.append_data(&mut header, format!("package/{name}"), content.as_bytes())
            .expect("append tar entry");
    }
    let bytes = tar.into_inner().expect("tar bytes");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&bytes).expect("gzip");
    encoder.finish().expect("gzip finish")
}

fn integrity(bytes: &[u8]) -> String {
    let sha512 = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes));
    format!("sha512-{sha512}")
}

async fn serve_registry(
    tarballs: BTreeMap<String, Vec<u8>>,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("registry listener");
    let address = listener.local_addr().expect("registry address");
    let base = format!("http://{address}");
    let mut versions = serde_json::Map::new();
    for (version, bytes) in &tarballs {
        let integrity = integrity(bytes);
        versions.insert(
            version.clone(),
            json!({
                "name": "dsh-fixture-bundle",
                "version": version,
                "type": "module",
                "exports": { "./client": "./client.js" },
                "dsh": {
                    "bundle": { "patch": "./cordis.patch.yml" },
                    "client": { "platform": "web", "immediately": true }
                },
                "dist": {
                    "tarball": format!("{base}/dsh-fixture-bundle/-/dsh-fixture-bundle-{version}.tgz"),
                    "integrity": integrity
                }
            }),
        );
    }
    let packument = serde_json::to_vec(&json!({
        "name": "dsh-fixture-bundle",
        "dist-tags": { "latest": "1.1.0" },
        "versions": versions
    }))
    .expect("packument");
    let tarballs = std::sync::Arc::new(tarballs);
    let app =
        Router::new()
            .route(
                "/dsh-fixture-bundle",
                get(move || {
                    let packument = packument.clone();
                    async move {
                        ([(header::CONTENT_TYPE, "application/json")], packument).into_response()
                    }
                }),
            )
            .route(
                "/dsh-fixture-bundle/-/{file}",
                get(move |AxumPath(file): AxumPath<String>| {
                    let tarballs = tarballs.clone();
                    async move {
                        let version = file
                            .strip_prefix("dsh-fixture-bundle-")
                            .and_then(|name| name.strip_suffix(".tgz"))
                            .unwrap_or_default()
                            .to_owned();
                        match tarballs.get(&version) {
                            Some(bytes) => (
                                [(header::CONTENT_TYPE, "application/octet-stream")],
                                bytes.clone(),
                            )
                                .into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                }),
            )
            .fallback(|| async { StatusCode::NOT_FOUND });
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (address, handle)
}

async fn boot(home: &Path, profile: &Path) -> PluginBridge {
    PluginBridge::start(
        &SidecarConfig::new(sidecar_entry())
            .with_home(home)
            .with_request_timeout(Duration::from_secs(120)),
        ProfileRef::directory(profile),
    )
    .await
    .expect("the fixture profile boots")
}

#[tokio::test]
async fn installs_and_updates_a_bundle_from_a_local_registry() {
    if node_major().is_none_or(|major| major < 24) || !pnpm_available() {
        eprintln!("skipping: the registry install test needs Node 24 and pnpm on PATH");
        return;
    }
    let mut tarballs = BTreeMap::new();
    tarballs.insert("1.0.0".to_owned(), bundle_tarball("1.0.0", "hello"));
    tarballs.insert("1.1.0".to_owned(), bundle_tarball("1.1.0", "hola"));
    let (address, registry) = serve_registry(tarballs).await;
    let registry_url = format!("http://{address}/");

    let root = tempfile::tempdir().expect("root");
    let profile = root.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let bridge = boot(&home, &profile).await;

    let mut install = InstallParams::new("dsh-fixture-bundle@1.0.0");
    install.package_manager = Some(PackageManager::pnpm());
    install.registry = Some(registry_url.clone());
    let installed = bridge
        .install_with(&install)
        .await
        .expect("registry install");
    assert_eq!(installed.report.package_name, "dsh-fixture-bundle");
    assert_eq!(installed.report.version.as_deref(), Some("1.0.0"));
    assert_eq!(
        installed.report.bundle.as_deref(),
        Some("dsh-fixture-bundle")
    );
    let called = bridge
        .call_tool(
            "fixture_bundle_hello",
            serde_json::json!({ "who": "registry" }),
        )
        .await
        .expect("installed tool call");
    assert_eq!(called["greeting"], "hello registry");

    let mut update = UpdateParams::new("dsh-fixture-bundle", "dsh-fixture-bundle@1.1.0");
    update.package_manager = Some(PackageManager::pnpm());
    update.registry = Some(registry_url);
    let updated = bridge.update_with(&update).await.expect("registry update");
    assert_eq!(updated.report.install.version.as_deref(), Some("1.1.0"));
    let _ = bridge.shutdown().await;

    // A changed entry point applies after a sidecar restart (module hot
    // replacement is unavailable), so the updated bundle is checked fresh.
    let bridge = boot(&home, &profile).await;
    let called = bridge
        .call_tool(
            "fixture_bundle_hello",
            serde_json::json!({ "who": "registry" }),
        )
        .await
        .expect("updated tool call");
    assert_eq!(called["greeting"], "hola registry");
    let client = bridge
        .client_modules()
        .iter()
        .find(|row| row.id == "dsh-fixture-bundle")
        .expect("bundle client module row");
    assert_eq!(client.platform, "web");

    let mut uninstall = UninstallParams::new("dsh-fixture-bundle");
    uninstall.package_manager = Some(PackageManager::pnpm());
    uninstall.registry = Some(format!("http://{address}/"));
    bridge
        .uninstall_with(&uninstall)
        .await
        .expect("registry uninstall");
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(profile.join("package.json")).expect("manifest"),
    )
    .expect("json");
    assert!(
        manifest["dependencies"].get("dsh-fixture-bundle").is_none(),
        "{manifest}"
    );
    let _ = bridge.shutdown().await;
    registry.abort();
}
