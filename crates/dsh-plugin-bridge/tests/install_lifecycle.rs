//! Install → reload → uninstall through the real Cordis sidecar.
//!
//! The test copies the checked-in fixture profile, installs a local `link:`
//! package (no registry or network), asserts the profile manifest gains the
//! dependency and the bridge reloads, then uninstalls it and asserts the
//! manifest is restored. Prerequisite: the built sidecar `dist/` and Node 24 +
//! pnpm on `PATH` (the workspace gate provides both).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use dsh_plugin_bridge::{
    InstallParams, PackageManager, PluginBridge, ProfileRef, SidecarConfig, UninstallParams,
};
use serde_json::Value;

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
    fs::create_dir_all(target).expect("target dir");
    for entry in fs::read_dir(source).expect("source dir").flatten() {
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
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

#[tokio::test]
async fn installs_reloads_and_uninstalls_a_local_package() {
    if node_major().is_none_or(|major| major < 24) || !pnpm_available() {
        eprintln!("skipping: the install lifecycle test needs Node 24 and pnpm on PATH");
        return;
    }
    let root = tempfile::tempdir().expect("root");
    let profile = root.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    let fixture = root.path().join("fixture-package");
    fs::create_dir_all(&fixture).expect("fixture dir");
    fs::write(
        fixture.join("package.json"),
        r#"{"name":"dsh-fixture-install","version":"1.0.0","type":"module","main":"index.js"}"#,
    )
    .expect("fixture manifest");
    fs::write(fixture.join("index.js"), "export function apply() {}\n").expect("fixture entry");

    let bridge = PluginBridge::start(
        &SidecarConfig::new(sidecar_entry())
            .with_home(&home)
            .with_request_timeout(Duration::from_secs(120)),
        ProfileRef::directory(&profile),
    )
    .await
    .expect("the fixture profile boots");

    let mut install = InstallParams::new(format!("link:{}", fixture.display()));
    install.package_manager = Some(PackageManager::pnpm());
    install.save_exact = Some(true);
    let installed = bridge.install_with(&install).await.expect("install");
    assert_eq!(installed.report.package_name, "dsh-fixture-install");
    assert_eq!(installed.report.version.as_deref(), Some("1.0.0"));
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("package.json")).expect("manifest"))
            .expect("json");
    let spec = manifest["dependencies"]["dsh-fixture-install"]
        .as_str()
        .expect("installed dependency");
    assert!(spec.starts_with("link:"), "{spec}");

    let mut uninstall = UninstallParams::new("dsh-fixture-install");
    uninstall.package_manager = Some(PackageManager::pnpm());
    bridge.uninstall_with(&uninstall).await.expect("uninstall");
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("package.json")).expect("manifest"))
            .expect("json");
    assert!(
        manifest["dependencies"]
            .get("dsh-fixture-install")
            .is_none(),
        "{manifest}"
    );
    let _ = bridge.shutdown().await;
}

fn write_fixture_bundle(dir: &Path, version: &str, greeting: &str) {
    fs::create_dir_all(dir).expect("bundle dir");
    let manifest = r#"{
  "name": "dsh-fixture-bundle",
  "version": "@@VERSION@@",
  "private": true,
  "type": "module",
  "exports": { "./client": "./client.js" },
  "dsh": {
    "bundle": { "patch": "./cordis.patch.yml" },
    "client": { "platform": "web", "immediately": true }
  }
}"#
    .replace("@@VERSION@@", version);
    fs::write(dir.join("package.json"), manifest).expect("bundle manifest");
    fs::write(
        dir.join("cordis.patch.yml"),
        "- insert:\n    - id: fixture-bundle-tool\n      name: ./plugin.js\n",
    )
    .expect("bundle patch");
    let plugin = r#"export const name = "fixture-bundle-tool"
export const inject = ["tools"]
export function apply(ctx) {
  ctx.tools.register({
    name: "fixture_bundle_hello",
    description: "Greet the caller from the installed bundle.",
    parameters: {
      type: "object",
      properties: { who: { type: "string" } },
      required: ["who"],
      additionalProperties: false
    },
    execute: (args) => ({ greeting: `@@GREETING@@ ${args.who}` })
  })
}
"#
    .replace("@@GREETING@@", greeting);
    fs::write(dir.join("plugin.js"), plugin).expect("bundle plugin");
    fs::write(
        dir.join("client.js"),
        "export const fixtureBundleClient = true\n",
    )
    .expect("bundle client");
}

#[tokio::test]
async fn bundle_install_reloads_tool_and_client_module_then_toggles() {
    if node_major().is_none_or(|major| major < 24) || !pnpm_available() {
        eprintln!("skipping: the bundle lifecycle test needs Node 24 and pnpm on PATH");
        return;
    }
    let root = tempfile::tempdir().expect("root");
    let profile = root.path().join("profile");
    copy_tree(&fixture_profile(), &profile);
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    let bundle = root.path().join("fixture-bundle-package");
    write_fixture_bundle(&bundle, "1.0.0", "hello");

    let bridge = PluginBridge::start(
        &SidecarConfig::new(sidecar_entry())
            .with_home(&home)
            .with_request_timeout(Duration::from_secs(120)),
        ProfileRef::directory(&profile),
    )
    .await
    .expect("the fixture profile boots");

    let mut install = InstallParams::new(format!("link:{}", bundle.display()));
    install.package_manager = Some(PackageManager::pnpm());
    let installed = bridge.install_with(&install).await.expect("bundle install");
    assert_eq!(installed.report.package_name, "dsh-fixture-bundle");
    assert_eq!(
        installed.report.bundle.as_deref(),
        Some("dsh-fixture-bundle")
    );
    assert!(
        installed
            .snapshot
            .tools
            .iter()
            .any(|tool| tool.name == "fixture_bundle_hello"),
        "{:?}",
        installed.snapshot.tools
    );
    let client = installed
        .snapshot
        .client_modules
        .iter()
        .find(|row| row.id == "dsh-fixture-bundle")
        .expect("bundle client module row");
    assert_eq!(client.platform, "web");
    assert!(
        client
            .bundle
            .as_deref()
            .is_some_and(|path| path.ends_with("client.js")),
        "{:?}",
        client.bundle
    );
    let called = bridge
        .call_tool(
            "fixture_bundle_hello",
            serde_json::json!({ "who": "bundle" }),
        )
        .await
        .expect("bundle tool call");
    assert_eq!(called["greeting"], "hello bundle");

    let disabled = bridge
        .set_bundle_enabled("dsh-fixture-bundle", false)
        .await
        .expect("disable bundle");
    assert!(disabled.report.changed);
    assert!(
        !disabled
            .snapshot
            .tools
            .iter()
            .any(|tool| tool.name == "fixture_bundle_hello")
    );
    assert!(
        !disabled
            .snapshot
            .client_modules
            .iter()
            .any(|row| row.id == "dsh-fixture-bundle")
    );
    let enabled = bridge
        .set_bundle_enabled("dsh-fixture-bundle", true)
        .await
        .expect("enable bundle");
    assert!(enabled.report.changed);
    assert!(
        enabled
            .snapshot
            .tools
            .iter()
            .any(|tool| tool.name == "fixture_bundle_hello")
    );
    assert!(
        enabled
            .snapshot
            .client_modules
            .iter()
            .any(|row| row.id == "dsh-fixture-bundle")
    );

    let bundle_v2 = root.path().join("fixture-bundle-v2");
    write_fixture_bundle(&bundle_v2, "1.1.0", "hola");
    let updated = bridge
        .update(
            "dsh-fixture-bundle",
            &format!("link:{}", bundle_v2.display()),
            &PackageManager::pnpm(),
        )
        .await
        .expect("bundle update");
    assert_eq!(updated.report.install.version.as_deref(), Some("1.1.0"));
    // The sidecar documents that a changed entry point applies after a restart
    // (module hot replacement needs Node's internal ESM loader), so the update
    // is verified on a fresh bridge over the same profile.
    let _ = bridge.shutdown().await;
    let bridge = PluginBridge::start(
        &SidecarConfig::new(sidecar_entry())
            .with_home(&home)
            .with_request_timeout(Duration::from_secs(120)),
        ProfileRef::directory(&profile),
    )
    .await
    .expect("the updated profile boots");
    assert!(
        bridge
            .tools()
            .iter()
            .any(|tool| tool.name == "fixture_bundle_hello")
    );
    let called = bridge
        .call_tool(
            "fixture_bundle_hello",
            serde_json::json!({ "who": "bundle" }),
        )
        .await
        .expect("updated tool call");
    assert_eq!(called["greeting"], "hola bundle");

    let mut uninstall = UninstallParams::new("dsh-fixture-bundle");
    uninstall.package_manager = Some(PackageManager::pnpm());
    bridge
        .uninstall_with(&uninstall)
        .await
        .expect("bundle uninstall");
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("package.json")).expect("manifest"))
            .expect("json");
    assert!(
        manifest["dsh"]["profile"]["bundles"]
            .as_array()
            .is_some_and(|list| !list.iter().any(|value| value == "dsh-fixture-bundle")),
        "{manifest}"
    );
    assert!(
        manifest["dependencies"].get("dsh-fixture-bundle").is_none(),
        "{manifest}"
    );
    let _ = bridge.shutdown().await;
}
