//! Shipped profile templates and the web-profile bootstrap.
//!
//! The oracle's `PROFILE_TEMPLATES.web` is exactly
//! `['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app']`
//! (`packages/util/official-bundles/src/bundles.ts`). The desktop must own
//! profile selection and create/upgrade this profile on first launch instead of
//! relying on `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` being exported.
//!
//! This module writes the same four files the oracle's `initProfile` writes
//! (`package.json`, `pnpm-workspace.yaml`, `cordis.yml`, `cordis.patch.yml`),
//! preserves an existing manifest's other fields, reports bundles whose package
//! is not installed, and can install them through pnpm for the bootstrap path.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// The Harness product version the bundles and preflight use.
pub const PRODUCT_VERSION: &str = "0.3.0-rc.2";

/// The shipped web profile name.
pub const WEB_PROFILE_NAME: &str = "web";

/// The bundles the shipped web profile selects (`PROFILE_TEMPLATES.web`).
pub const WEB_PROFILE_BUNDLES: &[&str] = &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"];

/// Bundles an earlier release shipped that the installation no longer carries.
pub const RETIRED_BUNDLES: &[&str] = &[
    "@deepseek-ai/dsh-experimental-schedule-bundle",
    "@deepseek-ai/dsh-experimental-agent-team-profile",
    "@deepseek-ai/dsh-personalized-recommendations",
    "@deepseek-ai/dsh-deepseek-chat-import",
];

/// The retired Computer Use bundle migrated to the built-in `ui-cua` setting.
pub const CUA_BUNDLE: &str = "@deepseek-ai/dsh-cua-bundle";

/// The Linux port's Computer Use patch rows. The upstream web bundle disables
/// `ui-cua` on Linux and only mounts macOS/Windows native providers; this port
/// enables the shared UI and mounts the local Linux provider instead.
pub const CUA_PATCH_ROWS: &str = "- insert:
    - id: ui-cua
      name: '@deepseek-ai/dsh-cua'
      disabled: false
      config:
        enabled: true
        blockSystemInput: false
    - id: cua-runtime
      name: '@deepseek-ai/dsh-cua/runtime-group'
      group: true
      config:
        - id: cua-provider-registry
          name: '@deepseek-ai/dsh-computer-use'
          inject: [cuaEnabled]
        - id: cua-linux
          name: '@deepseek-ai/dsh-cua-linux'
          inject: [cuaEnabled]
          config:
            agentPreset: ptc
        - id: frame-forwarding
          name: '@deepseek-ai/dsh-frame-forwarding'
          inject: [cuaEnabled]
        - id: app-cast
          name: '@deepseek-ai/dsh-app-cast'
          inject: [cuaEnabled]
        - id: cua-animations
          name: '@deepseek-ai/dsh-cua-animations'
          inject: [cuaEnabled]
";

/// The bundles a shipped profile selects, matching the oracle's `PROFILE_TEMPLATES`.
#[must_use]
pub fn profile_bundles(profile: &str) -> &'static [&'static str] {
    match profile {
        "acp" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-acp-app"],
        "web" => WEB_PROFILE_BUNDLES,
        "headless" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"],
        "sdk" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-sdk-app"],
        "sdk-preset" => &[
            "@deepseek-ai/dsh-base",
            "@deepseek-ai/dsh-sdk-app",
            "@deepseek-ai/dsh-sdk-preset",
        ],
        "sdk-minimal" => &["@deepseek-ai/dsh-sdk-minimal"],
        "cua-mcp" => &["@deepseek-ai/dsh-cua-mcp"],
        _ => &["@deepseek-ai/dsh-base"],
    }
}

/// The packages the profile must carry for those bundles to load.
///
/// The oracle installation depends on `@deepseek-ai/dsh`, whose dependency
/// closure provides `dsh-base`, `dsh-web-app`, cordis, the loader, and the
/// tools; `@deepseek-ai/dsh-shell-env` is a `dsh-web-app` peer.
pub const WEB_PROFILE_INSTALL: &[&str] = &["@deepseek-ai/dsh", "@deepseek-ai/dsh-shell-env"];

/// The profile root config the sidecar rewrites (`PROFILE_ROOT_FILENAME`).
pub const PROFILE_ROOT_CONFIG: &str = "# dsh profile root - an empty entry list. The tree is composed as patches:\n# each bundle in package.json's dsh.profile.bundles, then cordis.patch.yml, then any\n# --patch overlays. Edit cordis.patch.yml, not this file.\n[]\n";

/// The user patch layer the oracle writes beside the root config.
pub const PROFILE_PATCH_CONFIG: &str = "# Your patch layer for this dsh profile, applied after every bundle layer:\n# a top-level YAML array of loader patch entries (id-targeted config\n# overrides, disables, and insert lists; `!!js` expressions allowed).\n#\n# The Rust host owns tools, slash commands, and authentication; the sidecar\n# installs their shim services, so the profile must not mount the real service\n# providers or the registrations collide (authentication-token also calls a\n# Node-only `connection.createPeer`).\n- id: tools\n  disabled: true\n- id: commands\n  disabled: true\n- id: authentication-token\n  disabled: true\n";

/// The web profile patch that makes the sidecar read raw JSONL sessions.
///
/// The Rust host mirrors every session under `$DSH_HOME/sessions/rust` in raw
/// `.jsonl`; the sidecar's persistence provider must read that separate root
/// because the official app's own `$DSH_HOME/sessions` tree contains
/// `.jsonl.zstd` artifacts this backend cannot decode.
pub const SESSION_PERSISTENCE_PATCH: &str = "- id: session-persistence-jsonl\n  config:\n    root: !!js dshHomePath('sessions/rust')\n    compression: none\n";

/// Ensure the sidecar reads the same raw session files as the Rust host.
fn ensure_session_persistence_patch(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let has_row = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .any(|line| line.trim_start_matches('-').trim() == "id: session-persistence-jsonl");
    if has_row {
        // Upgrade the port's earlier `sessions` root, which collided with the
        // official app's zstd artifacts. A user-customized row is left alone.
        let old = "root: !!js dshHomePath('sessions')\n    compression: none";
        let new = "root: !!js dshHomePath('sessions/rust')\n    compression: none";
        let upgraded = text.replace(old, new);
        if upgraded != text {
            std::fs::write(path, upgraded)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }
        return Ok(());
    }
    let mut next = text;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(SESSION_PERSISTENCE_PATCH);
    std::fs::write(path, next).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Append one host-owned disable row when the patch does not already name it.
fn ensure_patch_row(path: &Path, id: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let wanted = format!("id: {id}");
    let present = text
        .lines()
        .map(str::trim)
        .map(|line| line.trim_start_matches('-').trim())
        .any(|line| line == wanted);
    if present {
        return Ok(());
    }
    let mut next = text;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&format!("- id: {id}\n  disabled: true\n"));
    std::fs::write(path, next).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// The pnpm workspace file the oracle writes into every profile.
// The oracle template sets `autoInstallPeers: false` because its profile
// resolves bundles from the installation's node_modules; this profile hosts the
// installation itself, so pnpm must auto-install the peer closure (D-107).
pub const PROFILE_WORKSPACE_CONFIG: &str = "packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: true\n\nallowBuilds:\n  '@deepseek-ai/dsh-subprocess-local': true\n  koffi: true\n  node-pty: true\n  protobufjs: true\n\noverrides:\n  '@deepseek-ai/cordis': 4.2.0\n\npeerDependencyRules:\n  allowedVersions:\n    '@deepseek-ai/cordis': 4.2.0\n";

/// One profile bootstrap result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebProfile {
    /// Absolute profile directory.
    pub dir: PathBuf,
    /// Bundles that were missing before the bootstrap installed them.
    pub installed: Vec<String>,
}

/// Replace a profile patch that is still the shipped empty array with the
/// current default, so an upgrade gains the host-owned row disables. A patch
/// with any user entry is left untouched.
fn upgrade_default_patch(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let meaningful: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    if meaningful == "[]" {
        std::fs::write(path, PROFILE_PATCH_CONFIG)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

fn write_if_absent(path: &Path, contents: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    std::fs::write(path, contents)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn profile_manifest(name: &str, bundles: &[String]) -> Value {
    json!({
        "name": format!("dsh-profile-{name}"),
        "private": true,
        "dependencies": {},
        "dsh": { "profile": { "bundles": bundles } },
    })
}

fn is_meaningful_empty_patch(text: &str) -> bool {
    let meaningful: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    meaningful.is_empty() || meaningful == "[]"
}

fn append_cua_override(patch: &mut String) {
    if !patch.is_empty() && !patch.ends_with('\n') {
        patch.push('\n');
    }
    patch.push_str("- id: ui-cua\n  name: '@deepseek-ai/dsh-cua'\n  config:\n    enabled: true\n    blockSystemInput: false\n");
}

fn ensure_cua_enabled(mut patch: String) -> String {
    let lines: Vec<String> = patch.lines().map(str::to_owned).collect();
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(' ') || line.trim_end() != "- id: ui-cua" {
            continue;
        }
        let mut end = index + 1;
        while end < lines.len() && !(lines[end].starts_with("- ") || lines[end].starts_with("-\t"))
        {
            end += 1;
        }
        let block = &lines[index + 1..end];
        if block
            .iter()
            .any(|line| line.trim_start().starts_with("enabled:"))
        {
            return patch;
        }
        if let Some(config_offset) = block
            .iter()
            .position(|line| line.trim_start().starts_with("config:"))
        {
            let config_index = index + 1 + config_offset;
            let config_line = &lines[config_index];
            if config_line.trim_end() == "config:" {
                let indent = " ".repeat(config_line.len() - config_line.trim_start().len() + 2);
                let mut updated = Vec::with_capacity(lines.len() + 1);
                updated.extend(lines[..=config_index].iter().cloned());
                updated.push(format!("{indent}enabled: true"));
                updated.push(format!("{indent}blockSystemInput: false"));
                updated.extend(lines[config_index + 1..].iter().cloned());
                patch = updated.join("\n");
                patch.push('\n');
                return patch;
            }
        }
        append_cua_override(&mut patch);
        return patch;
    }
    append_cua_override(&mut patch);
    patch
}

fn migrate_profile(dir: &Path, name: &str, bundles: &[&str]) -> Result<(), String> {
    let manifest_path = dir.join("package.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let mut manifest: Value = serde_json::from_str(&text)
        .map_err(|error| format!("cannot parse {}: {error}", manifest_path.display()))?;
    let mut changed = false;

    if name == "headless" {
        let tuple = [
            "@deepseek-ai/dsh-base",
            "@deepseek-ai/dsh-web-app",
            "@deepseek-ai/dsh-headless",
        ];
        if let Some(selected) = manifest
            .pointer_mut("/dsh/profile/bundles")
            .and_then(Value::as_array_mut)
        {
            let exact = selected.len() == tuple.len()
                && selected
                    .iter()
                    .zip(tuple.iter())
                    .all(|(value, expected)| value.as_str() == Some(*expected));
            if exact {
                *selected = bundles.iter().map(|bundle| json!(bundle)).collect();
                changed = true;
            }
        }
    }

    let mut selected_cua = false;
    if let Some(selected) = manifest
        .pointer_mut("/dsh/profile/bundles")
        .and_then(Value::as_array_mut)
    {
        selected_cua = selected
            .iter()
            .any(|value| value.as_str() == Some(CUA_BUNDLE));
        let before = selected.len();
        selected.retain(|value| {
            let name = value.as_str().unwrap_or_default();
            name != CUA_BUNDLE && !RETIRED_BUNDLES.contains(&name)
        });
        changed |= selected.len() != before;
    }
    let has_cua_dependency = manifest
        .get("dependencies")
        .and_then(Value::as_object)
        .is_some_and(|dependencies| dependencies.contains_key(CUA_BUNDLE));

    if selected_cua {
        let patch_path = dir.join("cordis.patch.yml");
        let mut patch = if patch_path.is_file() {
            std::fs::read_to_string(&patch_path)
                .map_err(|error| format!("cannot read {}: {error}", patch_path.display()))?
        } else {
            "[]\n".to_owned()
        };
        let includes_web = manifest
            .pointer("/dsh/profile/bundles")
            .and_then(Value::as_array)
            .is_some_and(|bundles| {
                bundles
                    .iter()
                    .any(|value| value.as_str() == Some("@deepseek-ai/dsh-web-app"))
            });
        if !includes_web && !patch.contains("id: cua-runtime") {
            if is_meaningful_empty_patch(&patch) {
                patch = CUA_PATCH_ROWS.to_owned();
            } else {
                if !patch.ends_with('\n') {
                    patch.push('\n');
                }
                patch.push_str(CUA_PATCH_ROWS);
            }
        }
        let next_patch = ensure_cua_enabled(patch);
        if next_patch != std::fs::read_to_string(&patch_path).unwrap_or_default()
            || !patch_path.is_file()
        {
            std::fs::write(&patch_path, next_patch)
                .map_err(|error| format!("cannot write {}: {error}", patch_path.display()))?;
        }
    }

    if has_cua_dependency
        && let Some(dependencies) = manifest
            .get_mut("dependencies")
            .and_then(Value::as_object_mut)
    {
        dependencies.remove(CUA_BUNDLE);
        changed = true;
    }

    if changed {
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|error| format!("cannot encode profile manifest: {error}"))?;
        std::fs::write(&manifest_path, format!("{text}\n"))
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
    }
    Ok(())
}

/// Create or upgrade one profile directory, preserving existing fields.
///
/// # Errors
///
/// A directory or manifest that cannot be read or written, or a manifest whose
/// `dsh.profile.bundles` is not a string list.
pub fn ensure_profile(home: &Path, name: &str, bundles: &[&str]) -> Result<PathBuf, String> {
    let dir = home.join("profiles").join(name);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let manifest_path = dir.join("package.json");
    if !manifest_path.exists() {
        let owned: Vec<String> = bundles.iter().map(|bundle| (*bundle).to_owned()).collect();
        let text = serde_json::to_string_pretty(&profile_manifest(name, &owned))
            .map_err(|error| format!("cannot encode profile manifest: {error}"))?;
        std::fs::write(&manifest_path, format!("{text}\n"))
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
    } else {
        migrate_profile(&dir, name, bundles)?;
        upgrade_manifest(&manifest_path, bundles)?;
    }
    write_if_absent(&dir.join("pnpm-workspace.yaml"), PROFILE_WORKSPACE_CONFIG)?;
    upgrade_workspace_config(&dir.join("pnpm-workspace.yaml"))?;
    write_if_absent(&dir.join("cordis.yml"), PROFILE_ROOT_CONFIG)?;
    write_if_absent(&dir.join("cordis.patch.yml"), PROFILE_PATCH_CONFIG)?;
    upgrade_default_patch(&dir.join("cordis.patch.yml"))?;
    ensure_patch_row(&dir.join("cordis.patch.yml"), "authentication-token")?;
    Ok(dir)
}

/// Upgrade a workspace written by an older profile to the self-hosted settings.
///
/// The official app writes `autoInstallPeers: false` and resolves the peer
/// closure from its own installation. This port hosts the profile itself, so it
/// enables peer installation, adds the native build allowlist, and pins the
/// published Cordis 4.2 runtime shared by the installation and plugins.
fn upgrade_workspace_config(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut next = text.clone();
    if next.contains("autoInstallPeers: false") {
        next = next.replace("autoInstallPeers: false", "autoInstallPeers: true");
    } else if !next.contains("autoInstallPeers:") {
        append_workspace_block(&mut next, "autoInstallPeers: true");
    }
    if !next.contains("allowBuilds:") {
        append_workspace_block(
            &mut next,
            "allowBuilds:\n  '@deepseek-ai/dsh-subprocess-local': true\n  koffi: true\n  node-pty: true\n  protobufjs: true",
        );
    }
    for (old, new) in [
        ("'@larksuite/cli@1.0.97': true", "'@larksuite/cli': true"),
        (
            "'@tencentcloud/tmeet@1.0.18': true",
            "'@tencentcloud/tmeet': true",
        ),
    ] {
        next = next.replace(old, new);
    }
    next = next.replace(
        "'@deepseek-ai/cordis': 4.2.0-alpha.3",
        "'@deepseek-ai/cordis': 4.2.0",
    );
    next = next.replace(
        "'@deepseek-ai/cordis': 4.2.0-alpha.2",
        "'@deepseek-ai/cordis': 4.2.0",
    );
    if !next.contains("overrides:") {
        append_workspace_block(&mut next, "overrides:\n  '@deepseek-ai/cordis': 4.2.0");
    }
    if !next.contains("peerDependencyRules:") {
        append_workspace_block(
            &mut next,
            "peerDependencyRules:\n  allowedVersions:\n    '@deepseek-ai/cordis': 4.2.0",
        );
    }
    if next != text {
        std::fs::write(path, next)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

fn append_workspace_block(text: &mut String, block: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(block);
    text.push('\n');
}

fn is_pinned_semver(value: &str) -> bool {
    value
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+')
        })
}

fn migrate_official_dependencies(manifest: &mut Value) -> bool {
    let Some(dependencies) = manifest
        .get_mut("dependencies")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    for (name, value) in dependencies.iter_mut() {
        if !name.starts_with("@deepseek-ai/") || name == CUA_BUNDLE {
            continue;
        }
        let Some(version) = value.as_str() else {
            continue;
        };
        if is_pinned_semver(version) && version != PRODUCT_VERSION {
            *value = json!(PRODUCT_VERSION);
            changed = true;
        }
    }
    changed
}

/// Version of an installed package under a profile's hoisted `node_modules`.
#[must_use]
pub fn installed_package_version(dir: &Path, package: &str) -> Option<String> {
    let manifest = dir.join("node_modules").join(package).join("package.json");
    let text = std::fs::read_to_string(manifest).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.get("version")?.as_str().map(str::to_owned)
}

fn upgrade_manifest(manifest_path: &Path, bundles: &[&str]) -> Result<(), String> {
    let text = std::fs::read_to_string(manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let mut manifest: Value = serde_json::from_str(&text)
        .map_err(|error| format!("cannot parse {}: {error}", manifest_path.display()))?;
    let object = manifest
        .as_object_mut()
        .ok_or_else(|| format!("{} must hold a JSON object", manifest_path.display()))?;
    let bundles_changed = {
        let dsh = object
            .entry("dsh")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| format!("{}: dsh must be a JSON object", manifest_path.display()))?;
        let profile = dsh
            .entry("profile")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| {
                format!(
                    "{}: dsh.profile must be a JSON object",
                    manifest_path.display()
                )
            })?;
        let selected = profile
            .entry("bundles")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| {
                format!(
                    "{}: dsh.profile.bundles must be a list of package names",
                    manifest_path.display()
                )
            })?;
        let mut changed = false;
        for bundle in bundles {
            if !selected.iter().any(|value| value.as_str() == Some(*bundle)) {
                selected.push(json!(bundle));
                changed = true;
            }
        }
        changed
    };
    let dependencies_changed = migrate_official_dependencies(&mut manifest);
    if bundles_changed || dependencies_changed {
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|error| format!("cannot encode profile manifest: {error}"))?;
        std::fs::write(manifest_path, format!("{text}\n"))
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
    }
    Ok(())
}

/// Packages not present under the profile's hoisted `node_modules`.
#[must_use]
pub fn missing_packages(dir: &Path, packages: &[&str]) -> Vec<String> {
    packages
        .iter()
        .filter(|bundle| {
            let package = dir.join("node_modules").join(bundle).join("package.json");
            !package.is_file()
        })
        .map(|bundle| (*bundle).to_owned())
        .collect()
}

/// Bundles whose package is not present under the profile's hoisted
/// `node_modules`.
#[must_use]
pub fn missing_bundles(dir: &Path, bundles: &[&str]) -> Vec<String> {
    missing_packages(dir, bundles)
}

/// Every package the web profile needs: its bundles and the installation set.
#[must_use]
pub fn web_profile_prerequisites() -> Vec<&'static str> {
    let mut packages: Vec<&'static str> = WEB_PROFILE_BUNDLES.to_vec();
    packages.extend_from_slice(WEB_PROFILE_INSTALL);
    packages
}

/// Peer packages the self-hosted profile needs although pnpm lists them only
/// as peers. The official app resolves these from its installation.
pub const WEB_PROFILE_PEERS: &[&str] = &[
    "@deepseek-ai/dsh-error",
    "@deepseek-ai/dsh-scope",
    "@deepseek-ai/cordis-plugin-group",
];

/// Peer packages missing from the profile's hoisted `node_modules`.
#[must_use]
pub fn missing_peers(dir: &Path) -> Vec<&'static str> {
    WEB_PROFILE_PEERS
        .iter()
        .copied()
        .filter(|package| {
            !dir.join("node_modules")
                .join(package)
                .join("package.json")
                .is_file()
        })
        .collect()
}

/// Run pnpm's `add --save-exact` for `bundles@version` in `dir`.
///
/// `pnpm` may be a native executable or a `pnpm.cjs`/`pnpm.mjs` Node entry
/// script (the Harness runtime ships the latter); a script is run through the
/// Node executable in `node_bin`. `node_bin` is also placed first on the
/// child's `PATH` for a shebang-based package manager.
///
/// # Errors
///
/// A spawn failure or a non-zero pnpm exit, carrying the tail of its output.
pub fn install_bundles(
    dir: &Path,
    bundles: &[String],
    version: &str,
    pnpm: &Path,
    node_bin: Option<&Path>,
) -> Result<(), String> {
    if bundles.is_empty() {
        return Ok(());
    }
    let mut args = vec!["add".to_owned(), "--save-exact".to_owned()];
    args.extend(bundles.iter().map(|bundle| format!("{bundle}@{version}")));
    run_pnpm(dir, pnpm, node_bin, &args, "pnpm add")
}

/// Reconcile an existing profile's dependency graph (including its peer
/// closure) with its manifest.
///
/// The caller removes a stale `pnpm-lock.yaml` first when the profile was
/// written with a different `autoInstallPeers` setting.
///
/// # Errors
///
/// A spawn failure or a non-zero pnpm exit, carrying the tail of its output.
pub fn install_profile(dir: &Path, pnpm: &Path, node_bin: Option<&Path>) -> Result<(), String> {
    run_pnpm(
        dir,
        pnpm,
        node_bin,
        &["install".to_owned(), "--no-frozen-lockfile".to_owned()],
        "pnpm install",
    )
}

fn pnpm_command(pnpm: &Path, node_bin: Option<&Path>) -> Result<Command, String> {
    // A Harness runtime ships pnpm as a Node script (`pnpm.cjs`); invoke it
    // through the runtime's own Node instead of relying on a `.cjs` shell
    // association.
    let node = node_bin.map(|bin| bin.join(if cfg!(windows) { "node.exe" } else { "node" }));
    let script = pnpm
        .extension()
        .is_some_and(|extension| extension == "cjs" || extension == "mjs");
    let mut command = if script {
        let Some(node) = node.as_deref() else {
            return Err(format!(
                "cannot run {} without a Node executable",
                pnpm.display()
            ));
        };
        let mut command = Command::new(node);
        command.arg(pnpm);
        command
    } else {
        Command::new(pnpm)
    };
    // The desktop sidecar has no attached terminal; let pnpm reconcile a
    // changed profile instead of aborting at its interactive prompt.
    command.env("CI", "true");
    if let Some(node_bin) = node_bin {
        let path = match std::env::var_os("PATH") {
            Some(existing) => {
                let mut paths = vec![node_bin.to_path_buf()];
                paths.extend(std::env::split_paths(&existing));
                std::env::join_paths(paths)
                    .map_err(|error| format!("cannot compose PATH: {error}"))?
            }
            None => node_bin.to_path_buf().into_os_string(),
        };
        command.env("PATH", path);
    }
    Ok(command)
}

fn run_pnpm(
    dir: &Path,
    pnpm: &Path,
    node_bin: Option<&Path>,
    args: &[String],
    label: &str,
) -> Result<(), String> {
    let mut command = pnpm_command(pnpm, node_bin)?;
    command.current_dir(dir).args(args);
    let output = command
        .output()
        .map_err(|error| format!("cannot run {}: {error}", pnpm.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    let tail: String = text
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "{label} {} exited with {}:\n{tail}",
        args.join(" "),
        output.status
    ))
}

/// Ensure the shipped web profile and install its missing bundles.
///
/// With `install` false only the profile files are written; the returned
/// `missing` is then non-empty and the caller surfaces the bootstrap state.
///
/// # Errors
///
/// Profile writes, pnpm installation, or bundles still missing after install.
pub fn bootstrap_web_profile(
    home: &Path,
    version: &str,
    pnpm: Option<&Path>,
    node_bin: Option<&Path>,
    install: bool,
) -> Result<WebProfile, String> {
    let dir = ensure_profile(home, WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES)?;
    ensure_session_persistence_patch(&dir.join("cordis.patch.yml"))?;
    let prerequisites = web_profile_prerequisites();
    let missing = missing_packages(&dir, &prerequisites);
    if missing.is_empty() || !install {
        if !missing.is_empty() {
            return Err(format!(
                "web profile {} is missing packages {}; run `pnpm add --save-exact {}` in that directory",
                dir.display(),
                missing.join(", "),
                WEB_PROFILE_INSTALL
                    .iter()
                    .map(|package| format!("{package}@{version}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        return Ok(WebProfile {
            dir,
            installed: Vec::new(),
        });
    }
    let Some(pnpm) = pnpm else {
        return Err(format!(
            "web profile {} is missing packages {}; a package manager is required",
            dir.display(),
            missing.join(", ")
        ));
    };
    let install_specs: Vec<String> = WEB_PROFILE_INSTALL
        .iter()
        .map(|package| (*package).to_owned())
        .collect();
    install_bundles(&dir, &install_specs, version, pnpm, node_bin)?;
    let still_missing = missing_packages(&dir, &prerequisites);
    if !still_missing.is_empty() {
        return Err(format!(
            "web profile {} is still missing packages {} after install",
            dir.display(),
            still_missing.join(", ")
        ));
    }
    Ok(WebProfile {
        dir,
        installed: missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("read")
    }

    #[test]
    fn writes_the_shipped_web_template() {
        let home = tempfile::tempdir().expect("home");
        let profile =
            ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure");
        assert_eq!(profile, home.path().join("profiles/web"));
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"])
        );
        assert_eq!(manifest["name"], "dsh-profile-web");
        assert_eq!(read(&profile.join("cordis.yml")), PROFILE_ROOT_CONFIG);
        assert_eq!(
            read(&profile.join("cordis.patch.yml")),
            PROFILE_PATCH_CONFIG
        );
        let workspace = read(&profile.join("pnpm-workspace.yaml"));
        assert!(workspace.contains("nodeLinker: hoisted"));
        assert!(workspace.contains("allowBuilds:"));
        assert!(workspace.contains("node-pty: true"));
    }

    #[test]
    fn upgrades_an_old_workspace_with_the_build_allowlist() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("pnpm-workspace.yaml"),
            "packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: false\n",
        )
        .expect("workspace");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure");
        let workspace = read(&profile.join("pnpm-workspace.yaml"));
        assert!(workspace.contains("autoInstallPeers: true"));
        assert!(workspace.contains("allowBuilds:"));
        assert!(workspace.contains("node-pty: true"));
        assert!(workspace.contains("overrides:"));
        assert!(workspace.contains("peerDependencyRules:"));
        assert!(workspace.contains("'@deepseek-ai/cordis': 4.2.0"));
        assert!(!workspace.contains("4.2.0-alpha"));
        // Running again must not append a second block.
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure again");
        let upgraded = read(&profile.join("pnpm-workspace.yaml"));
        assert_eq!(upgraded.matches("allowBuilds:").count(), 1);
        assert_eq!(upgraded.matches("overrides:").count(), 1);
        assert_eq!(upgraded.matches("peerDependencyRules:").count(), 1);
    }

    #[test]
    fn upgrades_an_old_manifest_without_dropping_user_fields() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"name":"custom","dependencies":{"zod":"1"},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base"],"note":"keep"}}}"#,
        )
        .expect("manifest");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("upgrade");
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(manifest["name"], "custom");
        assert_eq!(manifest["dependencies"]["zod"], "1");
        assert_eq!(manifest["dsh"]["profile"]["note"], "keep");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"])
        );
    }

    #[test]
    fn migrates_official_dependency_pins_and_detects_installed_version() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(profile.join("node_modules/@deepseek-ai/dsh")).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"name":"custom","dependencies":{"@deepseek-ai/dsh":"0.2.3-alpha.3","@deepseek-ai/dsh-shell-env":"0.2.3-alpha.3","@furongjun1999/dsh-memory":"0.11.4","dsh-skill-center":"github:mwk719/dsh-skill-center#abc","local":"link:../local"},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base"]}}}"#,
        )
        .expect("manifest");
        std::fs::write(
            profile.join("node_modules/@deepseek-ai/dsh/package.json"),
            r#"{"name":"@deepseek-ai/dsh","version":"0.2.3-alpha.3"}"#,
        )
        .expect("installed");
        std::fs::write(
            profile.join("pnpm-workspace.yaml"),
            "packages:\n  - .\n\nautoInstallPeers: true\n\nallowBuilds:\n  '@deepseek-ai/dsh-subprocess-local': true\n  '@larksuite/cli@1.0.97': true\n  '@tencentcloud/tmeet@1.0.18': true\n",
        )
        .expect("workspace");
        assert_eq!(
            installed_package_version(&profile, "@deepseek-ai/dsh").as_deref(),
            Some("0.2.3-alpha.3")
        );
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("upgrade");
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dependencies"]["@deepseek-ai/dsh"],
            PRODUCT_VERSION
        );
        assert_eq!(
            manifest["dependencies"]["@deepseek-ai/dsh-shell-env"],
            PRODUCT_VERSION
        );
        assert_eq!(
            manifest["dependencies"]["@furongjun1999/dsh-memory"],
            "0.11.4"
        );
        assert_eq!(
            manifest["dependencies"]["dsh-skill-center"],
            "github:mwk719/dsh-skill-center#abc"
        );
        assert_eq!(manifest["dependencies"]["local"], "link:../local");
        let workspace = read(&profile.join("pnpm-workspace.yaml"));
        assert!(workspace.contains("'@larksuite/cli': true"));
        assert!(workspace.contains("'@tencentcloud/tmeet': true"));
    }

    #[test]
    fn upgrades_the_empty_patch_but_keeps_a_custom_one() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"dsh":{"profile":{"bundles":[]}}}"#,
        )
        .expect("manifest");
        std::fs::write(
            profile.join("cordis.patch.yml"),
            "# keep this comment\n[]\n",
        )
        .expect("patch");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure");
        let upgraded = read(&profile.join("cordis.patch.yml"));
        assert!(upgraded.contains("- id: tools"));
        assert!(upgraded.contains("- id: commands"));
        assert!(upgraded.contains("- id: authentication-token"));

        let custom = "- id: custom\n  disabled: true\n";
        std::fs::write(profile.join("cordis.patch.yml"), custom).expect("custom patch");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure again");
        let kept = read(&profile.join("cordis.patch.yml"));
        assert!(kept.starts_with(custom));
        assert!(kept.contains("id: authentication-token"));
    }

    #[test]
    fn adds_the_session_store_patch_once() {
        let dir = tempfile::tempdir().expect("profile");
        let patch = dir.path().join("cordis.patch.yml");
        std::fs::write(&patch, PROFILE_PATCH_CONFIG).expect("patch");
        ensure_session_persistence_patch(&patch).expect("first");
        let once = read(&patch);
        assert!(once.contains("id: session-persistence-jsonl"));
        assert!(once.contains("compression: none"));
        assert!(once.contains("sessions/rust"));
        ensure_session_persistence_patch(&patch).expect("second");
        assert_eq!(read(&patch), once);
    }

    #[test]
    fn upgrades_the_old_session_store_root() {
        let dir = tempfile::tempdir().expect("profile");
        let patch = dir.path().join("cordis.patch.yml");
        std::fs::write(
            &patch,
            "- id: session-persistence-jsonl\n  config:\n    root: !!js dshHomePath('sessions')\n    compression: none\n",
        )
        .expect("patch");
        ensure_session_persistence_patch(&patch).expect("ensure");
        let upgraded = read(&patch);
        assert!(upgraded.contains("sessions/rust"));
        assert!(!upgraded.contains("dshHomePath('sessions')\n"));
    }

    #[test]
    fn adds_the_authentication_disable_once() {
        let dir = tempfile::tempdir().expect("profile");
        let patch = dir.path().join("cordis.patch.yml");
        std::fs::write(&patch, "- id: tools\n  disabled: true\n").expect("patch");
        ensure_patch_row(&patch, "authentication-token").expect("first");
        ensure_patch_row(&patch, "authentication-token").expect("second");
        let text = read(&patch);
        assert!(text.contains("id: authentication-token"));
        assert_eq!(text.matches("id: authentication-token").count(), 1);
    }

    #[test]
    fn keeps_a_user_session_store_row() {
        let dir = tempfile::tempdir().expect("profile");
        let patch = dir.path().join("cordis.patch.yml");
        let custom = "- id: session-persistence-jsonl\n  config:\n    compression: zstd\n";
        std::fs::write(&patch, custom).expect("patch");
        ensure_session_persistence_patch(&patch).expect("ensure");
        assert_eq!(read(&patch), custom);
    }

    #[test]
    fn does_not_duplicate_bundles_or_rewrite_an_absent_manifest_field() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base"]}}}"#,
        )
        .expect("manifest");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("upgrade");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("again");
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"])
        );
    }

    #[test]
    fn reports_bundles_without_an_installed_package() {
        let dir = tempfile::tempdir().expect("profile");
        assert_eq!(
            missing_bundles(dir.path(), WEB_PROFILE_BUNDLES),
            vec![
                "@deepseek-ai/dsh-base".to_owned(),
                "@deepseek-ai/dsh-web-app".to_owned()
            ]
        );
        let package = dir
            .path()
            .join("node_modules/@deepseek-ai/dsh-base/package.json");
        std::fs::create_dir_all(package.parent().expect("parent")).expect("dir");
        std::fs::write(&package, "{}").expect("package");
        assert_eq!(
            missing_bundles(dir.path(), WEB_PROFILE_BUNDLES),
            vec!["@deepseek-ai/dsh-web-app".to_owned()]
        );
    }

    #[test]
    fn bootstrap_without_install_fails_with_an_actionable_message() {
        let home = tempfile::tempdir().expect("home");
        let error = bootstrap_web_profile(home.path(), "1.0.0", None, None, false)
            .expect_err("missing packages");
        assert!(error.contains("missing packages"), "{error}");
        assert!(error.contains("pnpm add --save-exact"), "{error}");
        assert!(error.contains("@deepseek-ai/dsh@1.0.0"), "{error}");
    }

    #[test]
    fn a_manifest_that_is_not_an_object_is_refused() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(profile.join("package.json"), "[]").expect("manifest");
        let error = ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES)
            .expect_err("object required");
        assert!(error.contains("must hold a JSON object"), "{error}");
    }

    #[test]
    fn migrates_selected_cua_bundle_to_the_built_in_setting() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"name":"custom","dependencies":{"@deepseek-ai/dsh-cua-bundle":"0.3.0-rc.2","zod":"1"},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base","@deepseek-ai/dsh-web-app","@deepseek-ai/dsh-cua-bundle"]}}}"#,
        )
        .expect("manifest");
        std::fs::write(
            profile.join("cordis.patch.yml"),
            "- id: keep\n  disabled: true\n",
        )
        .expect("patch");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("upgrade");
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"])
        );
        assert!(manifest["dependencies"].get(CUA_BUNDLE).is_none());
        assert_eq!(manifest["dependencies"]["zod"], "1");
        let patch = read(&profile.join("cordis.patch.yml"));
        assert!(patch.contains("- id: keep"));
        assert!(patch.contains("- id: ui-cua"));
        assert!(patch.contains("enabled: true"));
        assert!(!patch.contains("cua-runtime"));
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("again");
        let again = read(&profile.join("cordis.patch.yml"));
        assert_eq!(again.matches("config:\n    enabled: true").count(), 1);
    }

    #[test]
    fn migrates_cua_bundle_for_a_custom_profile_without_web() {
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/custom");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("package.json"),
            r#"{"dependencies":{"@deepseek-ai/dsh-cua-bundle":"0.3.0-rc.2"},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-cua-bundle"]}}}"#,
        )
        .expect("manifest");
        ensure_profile(home.path(), "custom", profile_bundles("custom")).expect("upgrade");
        let manifest: Value =
            serde_json::from_str(&read(&profile.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base"])
        );
        let patch = read(&profile.join("cordis.patch.yml"));
        assert!(patch.contains("id: cua-runtime"));
        assert!(patch.contains("- id: ui-cua"));
        assert!(patch.contains("enabled: true"));
    }

    #[test]
    fn drops_retired_bundles_and_normalizes_the_old_headless_tuple() {
        let home = tempfile::tempdir().expect("home");
        let headless = home.path().join("profiles/headless");
        std::fs::create_dir_all(&headless).expect("dir");
        std::fs::write(
            headless.join("package.json"),
            r#"{"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base","@deepseek-ai/dsh-web-app","@deepseek-ai/dsh-headless"]}}}"#,
        )
        .expect("manifest");
        ensure_profile(home.path(), "headless", profile_bundles("headless")).expect("upgrade");
        let manifest: Value =
            serde_json::from_str(&read(&headless.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"])
        );

        let web = home.path().join("profiles/web");
        std::fs::create_dir_all(&web).expect("dir");
        std::fs::write(
            web.join("package.json"),
            r#"{"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base","@deepseek-ai/dsh-web-app","@deepseek-ai/dsh-deepseek-chat-import"]}}}"#,
        )
        .expect("manifest");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("upgrade web");
        let manifest: Value = serde_json::from_str(&read(&web.join("package.json"))).expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"])
        );
    }

    #[test]
    fn profile_templates_match_the_oracle_catalog() {
        assert_eq!(
            profile_bundles("sdk-preset"),
            &[
                "@deepseek-ai/dsh-base",
                "@deepseek-ai/dsh-sdk-app",
                "@deepseek-ai/dsh-sdk-preset"
            ]
        );
        assert_eq!(profile_bundles("cua-mcp"), &["@deepseek-ai/dsh-cua-mcp"]);
        assert_eq!(profile_bundles("unknown"), &["@deepseek-ai/dsh-base"]);
    }
}
