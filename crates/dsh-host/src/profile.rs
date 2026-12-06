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
pub const PRODUCT_VERSION: &str = "0.2.3-alpha.3";

/// The shipped web profile name.
pub const WEB_PROFILE_NAME: &str = "web";

/// The bundles the shipped web profile selects (`PROFILE_TEMPLATES.web`).
pub const WEB_PROFILE_BUNDLES: &[&str] = &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"];

/// The packages the profile must carry for those bundles to load.
///
/// The oracle installation depends on `@deepseek-ai/dsh`, whose dependency
/// closure provides `dsh-base`, `dsh-web-app`, cordis, the loader, and the
/// tools; `@deepseek-ai/dsh-shell-env` is a `dsh-web-app` peer.
pub const WEB_PROFILE_INSTALL: &[&str] = &["@deepseek-ai/dsh", "@deepseek-ai/dsh-shell-env"];

/// The profile root config the sidecar rewrites (`PROFILE_ROOT_FILENAME`).
pub const PROFILE_ROOT_CONFIG: &str = "# dsh profile root - an empty entry list. The tree is composed as patches:\n# each bundle in package.json's dsh.profile.bundles, then cordis.patch.yml, then any\n# --patch overlays. Edit cordis.patch.yml, not this file.\n[]\n";

/// The user patch layer the oracle writes beside the root config.
pub const PROFILE_PATCH_CONFIG: &str = "# Your patch layer for this dsh profile, applied after every bundle layer:\n# a top-level YAML array of loader patch entries (id-targeted config\n# overrides, disables, and insert lists; `!!js` expressions allowed).\n#\n# The Rust host owns tools and slash commands; the sidecar installs their\n# shim services, so the profile must not mount the real service providers or\n# the two registrations collide.\n- id: tools\n  disabled: true\n- id: commands\n  disabled: true\n";

/// The web profile patch that makes the sidecar read raw JSONL sessions.
///
/// The Rust host mirrors every session into the official project/session
/// directory under `$DSH_HOME/sessions`; the sidecar's persistence provider must
/// use the same raw `.jsonl` encoding (its default is zstd) to see them.
pub const SESSION_PERSISTENCE_PATCH: &str = "- id: session-persistence-jsonl\n  config:\n    root: !!js dshHomePath('sessions')\n    compression: none\n";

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
        return Ok(());
    }
    let mut next = text;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(SESSION_PERSISTENCE_PATCH);
    std::fs::write(path, next).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// The pnpm workspace file the oracle writes into every profile.
// The oracle template sets `autoInstallPeers: false` because its profile
// resolves bundles from the installation's node_modules; this profile hosts the
// installation itself, so pnpm must auto-install the peer closure (D-107).
pub const PROFILE_WORKSPACE_CONFIG: &str = "packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: true\n\nallowBuilds:\n  '@deepseek-ai/dsh-subprocess-local': true\n  koffi: true\n  node-pty: true\n  protobufjs: true\n";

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
        upgrade_manifest(&manifest_path, bundles)?;
    }
    write_if_absent(&dir.join("pnpm-workspace.yaml"), PROFILE_WORKSPACE_CONFIG)?;
    write_if_absent(&dir.join("cordis.yml"), PROFILE_ROOT_CONFIG)?;
    write_if_absent(&dir.join("cordis.patch.yml"), PROFILE_PATCH_CONFIG)?;
    upgrade_default_patch(&dir.join("cordis.patch.yml"))?;
    Ok(dir)
}

fn upgrade_manifest(manifest_path: &Path, bundles: &[&str]) -> Result<(), String> {
    let text = std::fs::read_to_string(manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let mut manifest: Value = serde_json::from_str(&text)
        .map_err(|error| format!("cannot parse {}: {error}", manifest_path.display()))?;
    let object = manifest
        .as_object_mut()
        .ok_or_else(|| format!("{} must hold a JSON object", manifest_path.display()))?;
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
    if changed {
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

/// Run pnpm's `add --save-exact` for `bundles@version` in `dir`.
///
/// The caller supplies the pnpm program and, when pnpm is a Node script, the
/// Node bin directory placed first on the child's `PATH`.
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
    let mut command = Command::new(pnpm);
    command
        .current_dir(dir)
        .arg("add")
        .arg("--save-exact")
        .args(bundles.iter().map(|bundle| format!("{bundle}@{version}")));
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
        "pnpm add {} exited with {}:\n{tail}",
        bundles.join(" "),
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

        let custom = "- id: custom\n  disabled: true\n";
        std::fs::write(profile.join("cordis.patch.yml"), custom).expect("custom patch");
        ensure_profile(home.path(), WEB_PROFILE_NAME, WEB_PROFILE_BUNDLES).expect("ensure again");
        assert_eq!(read(&profile.join("cordis.patch.yml")), custom);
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
        ensure_session_persistence_patch(&patch).expect("second");
        assert_eq!(read(&patch), once);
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
}
