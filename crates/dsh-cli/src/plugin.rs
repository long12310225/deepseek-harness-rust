//! `dsh plugin`: initialize a profile and forward arguments to pnpm.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::launcher::{PluginInvocation, dsh_home};

/// Bundle layers for a shipped profile, matching the oracle's `PROFILE_TEMPLATES`.
#[must_use]
pub fn profile_bundles(profile: &str) -> &'static [&'static str] {
    match profile {
        "acp" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-acp-app"],
        "web" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"],
        "headless" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"],
        "sdk" => &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-sdk-app"],
        "sdk-minimal" => &["@deepseek-ai/dsh-sdk-minimal"],
        _ => &["@deepseek-ai/dsh-base"],
    }
}

/// Run `dsh plugin --profile <name> <pnpm args...>`.
#[must_use]
pub fn run(invocation: &PluginInvocation) -> i32 {
    let Some(home) = dsh_home() else {
        eprintln!("dsh: cannot resolve $DSH_HOME; set DSH_HOME to the Harness home");
        return 1;
    };
    let pnpm = std::env::var_os("DSH_PNPM").unwrap_or_else(|| "pnpm".into());
    let node = std::env::var_os("DSH_NODE").unwrap_or_else(|| "node".into());
    match run_with(
        &invocation.profile,
        &invocation.args,
        &home,
        Path::new(&pnpm),
        Path::new(&node),
    ) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("dsh: {message}");
            1
        }
    }
}

/// Shared implementation used by the binary and tests.
///
/// # Errors
///
/// The profile cannot be initialized, the package manager cannot be started, or
/// its process cannot be waited on.
pub fn run_with(
    profile: &str,
    args: &[String],
    home: &Path,
    pnpm: &Path,
    node: &Path,
) -> Result<i32, String> {
    let cwd = std::env::current_dir()
        .map_err(|error| format!("cannot resolve the current directory: {error}"))?;
    run_with_cwd(profile, args, home, pnpm, node, &cwd)
}

/// Shared implementation with an explicit invoking directory for path-spec anchoring.
///
/// # Errors
///
/// The profile cannot be initialized, the arguments are empty, the package
/// manager cannot be started, or its process cannot be waited on.
pub fn run_with_cwd(
    profile: &str,
    args: &[String],
    home: &Path,
    pnpm: &Path,
    node: &Path,
    cwd: &Path,
) -> Result<i32, String> {
    if args.is_empty() {
        return Err("plugin needs pnpm arguments to forward (e.g. add <package>)".to_owned());
    }
    let dir = profile_dir(home, profile);
    let initialized = !dir.join("package.json").is_file();
    if initialized {
        dsh_host::profile::ensure_profile(home, profile, profile_bundles(profile))?;
        eprintln!("dsh: initialized profile {profile} at {}", dir.display());
    } else {
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    }
    let before = read_manifest(&dir).ok();
    let mut command = package_manager_command(pnpm, node);
    command
        .args(args.iter().map(|argument| anchor_path_spec(argument, cwd)))
        .current_dir(&dir);
    let status = command.status().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "pnpm was not found; install pnpm and make it available on PATH".to_owned()
        } else {
            format!(
                "cannot run {} in {}: {error}",
                pnpm.display(),
                dir.display()
            )
        }
    })?;
    if status.success() {
        reconcile_bundles(&dir, before.as_ref());
    }
    Ok(status.code().unwrap_or(1))
}

fn read_manifest(dir: &Path) -> Result<serde_json::Value, String> {
    let path = dir.join("package.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("cannot parse package.json: {error}"))
}

fn dependency_names(manifest: &serde_json::Value) -> Vec<String> {
    manifest
        .get("dependencies")
        .and_then(serde_json::Value::as_object)
        .map(|dependencies| dependencies.keys().cloned().collect())
        .unwrap_or_default()
}

fn bundle_is_installed(dir: &Path, name: &str) -> bool {
    let path = dir.join("node_modules").join(name).join("package.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    value
        .get("dsh")
        .and_then(|dsh| dsh.get("bundle"))
        .and_then(|bundle| bundle.get("patch"))
        .is_some()
}

fn reconcile_bundles(dir: &Path, before: Option<&serde_json::Value>) {
    let Ok(after) = read_manifest(dir) else {
        return;
    };
    let before_dependencies = before.map(dependency_names).unwrap_or_default();
    let dependencies = dependency_names(&after);
    let previous = after
        .get("dsh")
        .and_then(|dsh| dsh.get("profile"))
        .and_then(|profile| profile.get("bundles"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut bundles: Vec<String> = previous
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|name| {
            let was_dependency = before_dependencies.iter().any(|value| value == name);
            let is_dependency = dependencies.iter().any(|value| value == name);
            (!was_dependency && !is_dependency) || (is_dependency && bundle_is_installed(dir, name))
        })
        .map(str::to_owned)
        .collect();
    for name in &dependencies {
        if before_dependencies.iter().any(|value| value == name)
            || !bundle_is_installed(dir, name)
            || bundles.iter().any(|value| value == name)
        {
            continue;
        }
        bundles.push(name.clone());
    }
    let mut updated = after;
    let Some(object) = updated.as_object_mut() else {
        return;
    };
    let Some(dsh) = object
        .entry("dsh")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    else {
        return;
    };
    let Some(profile) = dsh
        .entry("profile")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    else {
        return;
    };
    profile.insert("bundles".to_owned(), serde_json::json!(bundles));
    let path = dir.join("package.json");
    let temporary = dir.join("package.json.tmp");
    let Ok(text) = serde_json::to_string_pretty(&updated) else {
        return;
    };
    if std::fs::write(&temporary, format!("{text}\n")).is_ok() {
        let _ = std::fs::rename(&temporary, &path);
    }
}

/// Anchor `./x`, `../x`, `file:./x`, and `link:../x` specs to the caller's directory.
#[must_use]
pub fn anchor_path_spec(argument: &str, cwd: &Path) -> String {
    let (prefix, rest) = if let Some(rest) = argument.strip_prefix("file:") {
        ("file:", rest)
    } else if let Some(rest) = argument.strip_prefix("link:") {
        ("link:", rest)
    } else {
        ("", argument)
    };
    if rest == "."
        || rest == ".."
        || rest.starts_with("./")
        || rest.starts_with("../")
        || rest.starts_with(".\\")
        || rest.starts_with("..\\")
    {
        format!("{prefix}{}", normalize(&cwd.join(rest)).display())
    } else {
        argument.to_owned()
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Build the package-manager command, running a JavaScript shim through Node.
fn package_manager_command(pnpm: &Path, node: &Path) -> Command {
    let is_script = pnpm.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("js")
            || extension.eq_ignore_ascii_case("cjs")
            || extension.eq_ignore_ascii_case("mjs")
    });
    if is_script {
        let mut command = Command::new(node);
        command.arg(pnpm);
        command
    } else {
        Command::new(pnpm)
    }
}

/// The profile directory `dsh plugin` manages under a Harness home.
#[must_use]
pub fn profile_dir(home: &Path, profile: &str) -> PathBuf {
    home.join("profiles").join(profile)
}

#[cfg(test)]
mod tests {
    use super::{
        anchor_path_spec, package_manager_command, profile_bundles, profile_dir, run_with,
    };
    use std::fs;
    use std::path::Path;

    #[test]
    fn shipped_profiles_match_the_oracle_templates() {
        assert_eq!(
            profile_bundles("web"),
            &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]
        );
        assert_eq!(
            profile_bundles("headless"),
            &["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"]
        );
        assert_eq!(profile_bundles("custom"), &["@deepseek-ai/dsh-base"]);
    }

    #[cfg(unix)]
    fn shell_script(directory: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = directory.join(name);
        fs::write(&path, body).expect("write script");
        path
    }

    #[cfg(unix)]
    fn with_script(script: &Path, args: &[&str]) -> Vec<String> {
        let mut all = vec![script.to_string_lossy().into_owned()];
        all.extend(args.iter().map(|arg| (*arg).to_owned()));
        all
    }

    #[test]
    fn path_specs_anchor_to_the_invoking_directory() {
        let cwd = Path::new("/work/project");
        assert_eq!(anchor_path_spec("./plugin", cwd), "/work/project/plugin");
        assert_eq!(anchor_path_spec("../plugin", cwd), "/work/plugin");
        assert_eq!(
            anchor_path_spec("file:./plugin", cwd),
            "file:/work/project/plugin"
        );
        assert_eq!(anchor_path_spec("link:../plugin", cwd), "link:/work/plugin");
        assert_eq!(anchor_path_spec("left-pad", cwd), "left-pad");
        assert_eq!(anchor_path_spec("@scope/pkg", cwd), "@scope/pkg");
    }

    #[test]
    fn empty_plugin_arguments_are_refused() {
        let temp = tempfile::tempdir().expect("tempdir");
        let error = run_with(
            "web",
            &[],
            &temp.path().join("home"),
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect_err("empty");
        assert!(error.contains("needs pnpm arguments"), "{error}");
    }

    #[test]
    fn javascript_package_manager_runs_through_node() {
        let command = package_manager_command(Path::new("pnpm.js"), Path::new("node"));
        assert_eq!(command.get_program(), "node");
        assert_eq!(
            command
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["pnpm.js"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn plugin_initializes_a_profile_and_forwards_arguments() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let log = temp.path().join("pnpm.log");
        let script = shell_script(
            temp.path(),
            "fake-pnpm.sh",
            &format!("printf '%s\\n' \"$@\" > '{}'\n", log.display()),
        );

        let code = run_with(
            "headless",
            &with_script(&script, &["add", "dsh-example"]),
            &home,
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect("run");
        assert_eq!(code, 0);
        assert!(
            profile_dir(&home, "headless")
                .join("package.json")
                .is_file()
        );
        assert!(
            profile_dir(&home, "headless")
                .join("cordis.patch.yml")
                .is_file()
        );
        assert_eq!(fs::read_to_string(&log).expect("log"), "add\ndsh-example\n");
    }

    #[cfg(unix)]
    #[test]
    fn every_shipped_profile_initializes_with_its_template_bundles() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let script = shell_script(temp.path(), "fake-pnpm.sh", "exit 0\n");
        for profile in ["acp", "web", "headless", "sdk", "sdk-minimal", "custom"] {
            run_with(
                profile,
                &with_script(&script, &["add", "x"]),
                &home,
                Path::new("/bin/sh"),
                Path::new("node"),
            )
            .expect("run");
            let manifest: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(profile_dir(&home, profile).join("package.json"))
                    .expect("manifest"),
            )
            .expect("json");
            let bundles: Vec<&str> = manifest["dsh"]["profile"]["bundles"]
                .as_array()
                .expect("bundles")
                .iter()
                .map(|value| value.as_str().expect("bundle name"))
                .collect();
            assert_eq!(bundles, profile_bundles(profile), "{profile}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_profile_keeps_its_bundle_selection() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let dir = profile_dir(&home, "fixture");
        std::fs::create_dir_all(&dir).expect("profile");
        std::fs::write(
            dir.join("package.json"),
            r#"{"name":"fixture","private":true,"dsh":{"profile":{"bundles":["fixture-bundle"]}}}"#,
        )
        .expect("manifest");
        let script = shell_script(temp.path(), "fake-pnpm.sh", "exit 0\n");

        run_with(
            "fixture",
            &with_script(&script, &["add", "x"]),
            &home,
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect("run");
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("package.json")).expect("manifest"),
        )
        .expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            serde_json::json!(["fixture-bundle"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn plugin_arguments_with_spaces_and_unicode_are_forwarded_verbatim() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let log = temp.path().join("args.log");
        let script = shell_script(
            temp.path(),
            "fake-pnpm.sh",
            &format!("printf '[%s]\\n' \"$@\" > '{}'\n", log.display()),
        );

        run_with(
            "sdk",
            &with_script(&script, &["add", "a b", "日本語", "--filter=*"]),
            &home,
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect("run");
        assert_eq!(
            std::fs::read_to_string(&log).expect("log"),
            "[add]\n[a b]\n[日本語]\n[--filter=*]\n"
        );
    }

    #[test]
    fn a_missing_package_manager_reports_the_command() {
        let temp = tempfile::tempdir().expect("tempdir");
        let error = run_with(
            "headless",
            &["add".to_owned(), "x".to_owned()],
            &temp.path().join("home"),
            Path::new("/definitely/missing/pnpm"),
            Path::new("node"),
        )
        .expect_err("missing");
        assert!(error.contains("pnpm was not found"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_bundle_is_selected_after_a_successful_install() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let dir = profile_dir(&home, "fixture");
        std::fs::create_dir_all(dir.join("node_modules/fixture-bundle")).expect("node_modules");
        std::fs::write(
            dir.join("package.json"),
            r#"{"name":"fixture","private":true,"dsh":{"profile":{"bundles":["base"]}}}"#,
        )
        .expect("manifest");
        std::fs::write(
            dir.join("node_modules/fixture-bundle/package.json"),
            r#"{"name":"fixture-bundle","version":"1.0.0","dsh":{"bundle":{"patch":"cordis.patch.yml"}}}"#,
        )
        .expect("bundle manifest");
        let script = shell_script(
            temp.path(),
            "fake-pnpm.sh",
            "cat > package.json <<'EOF'\n{\"name\":\"fixture\",\"private\":true,\"dependencies\":{\"fixture-bundle\":\"1.0.0\"},\"dsh\":{\"profile\":{\"bundles\":[\"base\"]}}}\nEOF\n",
        );

        run_with(
            "fixture",
            &with_script(&script, &["add", "fixture-bundle"]),
            &home,
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect("run");
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("package.json")).expect("manifest"),
        )
        .expect("json");
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            serde_json::json!(["base", "fixture-bundle"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn plugin_propagates_the_package_manager_exit_code() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let script = shell_script(temp.path(), "fake-pnpm.sh", "exit 7\n");

        let code = run_with(
            "sdk",
            &with_script(&script, &["install"]),
            &home,
            Path::new("/bin/sh"),
            Path::new("node"),
        )
        .expect("run");
        assert_eq!(code, 7);
    }
}
