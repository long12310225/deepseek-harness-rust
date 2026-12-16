//! Host-desktop path actions: `session/canOpenWorkspacePath`,
//! `session/openWorkspacePath`, and `session/workspacePathApplications`.
//!
//! Ports the host half of `packages/api/session-controller` path opening: a
//! non-empty absolute path is verified on the Host, then handed to the native
//! file manager (`xdg-open`/`open`/`explorer`). Application discovery is not
//! composed yet, so `workspacePathApplications` answers an empty list like the
//! oracle does when desktop opening is unavailable.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// One native open/reveal plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPlan {
    /// Program to spawn.
    pub program: String,
    /// Arguments, in order.
    pub arguments: Vec<String>,
}

/// What the caller asked the Host desktop to do with a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathAction {
    /// Open the path with its default handler.
    Open,
    /// Reveal the path in the file manager.
    Reveal,
}

/// Whether this host can hand a path to a native desktop.
#[must_use]
pub fn can_open(platform: &str) -> bool {
    can_open_for(platform, |name| std::env::var(name).ok())
}

fn can_open_for(platform: &str, env: impl Fn(&str) -> Option<String>) -> bool {
    let present = |name: &str| env(name).is_some_and(|value| !value.is_empty());
    match platform {
        "darwin" | "macos" | "win32" | "windows" => true,
        "linux" => {
            present("WSL_DISTRO_NAME")
                || present("WSL_INTEROP")
                || present("DISPLAY")
                || present("WAYLAND_DISPLAY")
        }
        _ => false,
    }
}

/// Plan one native open/reveal command.
///
/// # Errors
///
/// The platform has no desktop opener.
pub fn plan_open(path: &Path, platform: &str, action: PathAction) -> Result<OpenPlan, String> {
    let display = path.to_string_lossy().into_owned();
    match platform {
        "linux" => {
            let target = match action {
                PathAction::Reveal => reveal_target(path),
                PathAction::Open => path.to_path_buf(),
            };
            Ok(OpenPlan {
                program: "xdg-open".to_owned(),
                arguments: vec![target.to_string_lossy().into_owned()],
            })
        }
        "darwin" | "macos" => {
            let mut arguments = Vec::new();
            if action == PathAction::Reveal {
                arguments.push("-R".to_owned());
            }
            arguments.push(display);
            Ok(OpenPlan {
                program: "open".to_owned(),
                arguments,
            })
        }
        "win32" | "windows" => match action {
            PathAction::Reveal => Ok(OpenPlan {
                program: "explorer".to_owned(),
                arguments: vec![format!("/select,{display}")],
            }),
            PathAction::Open => Ok(OpenPlan {
                program: "cmd".to_owned(),
                arguments: vec!["/C".to_owned(), "start".to_owned(), String::new(), display],
            }),
        },
        other => Err(format!("path opening is unsupported on {other}")),
    }
}

fn reveal_target(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map_or_else(|| path.to_path_buf(), Path::to_path_buf)
    }
}

/// Verify one absolute, existing Host path.
///
/// # Errors
///
/// Empty, non-absolute, or missing paths answer `gateway/bad-request`.
pub fn verify_path(path: &str) -> Result<PathBuf, RpcFailure> {
    if path.is_empty() {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            "A non-empty file path is required",
            json!({}),
        ));
    }
    let candidate = Path::new(path);
    if !candidate.is_absolute() || !candidate.exists() {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            "Path has no verified Host path",
            json!({}),
        ));
    }
    Ok(candidate.to_path_buf())
}

/// Spawn one planned opener without waiting for the desktop application.
///
/// # Errors
///
/// The opener could not be spawned.
pub fn spawn_open(plan: &OpenPlan) -> Result<(), String> {
    Command::new(&plan.program)
        .args(&plan.arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot run {}: {error}", plan.program))
}

fn desktop_data_directories() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .map_or_else(|| Path::new(&home).join(".local/share"), PathBuf::from);
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let mut directories = vec![data_home];
    directories.extend(
        data_dirs
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from),
    );
    directories
}

fn find_desktop_file(root: &Path, id: &str, directory: &Path) -> Option<PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in &entries {
        let path = entry.path();
        if !entry.file_type().ok().is_some_and(|kind| kind.is_dir()) {
            let relative = path.strip_prefix(root).ok()?;
            let derived = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("-");
            if derived == id {
                return Some(path);
            }
        }
    }
    for entry in &entries {
        if entry.file_type().ok().is_some_and(|kind| kind.is_dir())
            && let Some(found) = find_desktop_file(root, id, &entry.path())
        {
            return Some(found);
        }
    }
    None
}

fn desktop_entry_fields(text: &str) -> std::collections::HashMap<String, String> {
    let mut main = false;
    let mut fields = std::collections::HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            main = trimmed == "[Desktop Entry]";
            continue;
        }
        if !main || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=')
            && !key.trim().is_empty()
        {
            fields.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    fields
}

fn desktop_locale() -> String {
    let raw = std::env::var("LC_ALL")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("LC_MESSAGES")
                .ok()
                .filter(|value| !value.is_empty())
        })
        .or_else(|| std::env::var("LANG").ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    raw.split('.').next().unwrap_or_default().to_owned()
}

fn desktop_application_name(
    fields: &std::collections::HashMap<String, String>,
    locale: &str,
) -> Option<String> {
    let short = locale.split('_').next().unwrap_or(locale);
    fields
        .get(&format!("Name[{locale}]"))
        .or_else(|| fields.get(&format!("Name[{short}]")))
        .or_else(|| fields.get("Name"))
        .filter(|name| !name.is_empty())
        .cloned()
}

fn icon_data_url(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let content_type = if text.ends_with(".png") {
        "image/png"
    } else if text.ends_with(".svg") {
        "image/svg+xml"
    } else {
        return None;
    };
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(format!(
        "data:{content_type};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn desktop_application_icon(name: &str, directories: &[PathBuf]) -> Option<String> {
    let icon = Path::new(name);
    if icon.is_absolute() {
        return icon_data_url(icon);
    }
    for directory in directories {
        for size in ["512x512", "256x256", "128x128", "64x64", "48x48", "32x32"] {
            for extension in ["png", "svg"] {
                let candidate = directory
                    .join("icons")
                    .join("hicolor")
                    .join(size)
                    .join("apps")
                    .join(format!("{name}.{extension}"));
                if let Some(url) = icon_data_url(&candidate) {
                    return Some(url);
                }
            }
        }
        let scalable = directory
            .join("icons")
            .join("hicolor")
            .join("scalable")
            .join("apps")
            .join(format!("{name}.svg"));
        if let Some(url) = icon_data_url(&scalable) {
            return Some(url);
        }
        for extension in ["png", "svg"] {
            let pixmap = directory
                .join("pixmaps")
                .join(format!("{name}.{extension}"));
            if let Some(url) = icon_data_url(&pixmap) {
                return Some(url);
            }
        }
    }
    None
}

fn parse_gio_content_type(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("standard::content-type:")
            .and_then(|value| value.split_whitespace().next())
            .map(str::to_owned)
    })
}

fn parse_gio_mime_preferred(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        if !line.starts_with("Default application") {
            return None;
        }
        let (_, application) = line.rsplit_once(':')?;
        let application = application.trim();
        application
            .ends_with(".desktop")
            .then(|| application.to_owned())
    })
}

fn parse_gio_mime(output: &str) -> Vec<String> {
    let preferred = parse_gio_mime_preferred(output);
    let mut registered = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if line.starts_with(char::is_whitespace) && trimmed.ends_with(".desktop") {
            registered.push(trimmed.to_owned());
        }
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    if let Some(preferred) = preferred
        && seen.insert(preferred.clone())
    {
        ids.push(preferred);
    }
    for id in registered {
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    ids
}

fn linux_command_output(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} exited with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn linux_file_applications(path: &Path) -> Result<Vec<Value>, String> {
    let path_text = path.to_string_lossy();
    let info = linux_command_output("gio", &["info", "-a", "standard::content-type", &path_text])?;
    let mime = parse_gio_content_type(&info)
        .ok_or_else(|| "GIO did not identify the file content type".to_owned())?;
    let listed = linux_command_output("env", &["LC_ALL=C", "gio", "mime", &mime])?;
    let preferred = parse_gio_mime_preferred(&listed);
    let ids = parse_gio_mime(&listed);
    let directories = desktop_data_directories();
    let locale = desktop_locale();
    let mut applications = Vec::new();
    for id in ids {
        let mut entry_path = None;
        for directory in &directories {
            let root = directory.join("applications");
            entry_path = find_desktop_file(&root, &id, &root);
            if entry_path.is_some() {
                break;
            }
        }
        let Some(entry_path) = entry_path else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&entry_path) else {
            continue;
        };
        let fields = desktop_entry_fields(&text);
        if fields.get("Hidden").is_some_and(|hidden| hidden == "true") {
            continue;
        }
        let Some(name) = desktop_application_name(&fields, &locale) else {
            continue;
        };
        let icon = fields
            .get("Icon")
            .and_then(|icon| desktop_application_icon(icon, &directories));
        applications.push(json!({
            "id": entry_path.to_string_lossy(),
            "name": name,
            "default": preferred.as_deref() == Some(id.as_str()),
            "icon": icon,
        }));
    }
    Ok(applications)
}

/// Dispatch `session/canOpenWorkspacePath`.
#[must_use]
pub fn can_open_value() -> Value {
    Value::Bool(can_open(std::env::consts::OS))
}

/// Dispatch `session/openWorkspacePath`.
///
/// # Errors
///
/// Argument, path, platform, or spawn failure.
pub fn open_workspace_path(args: &Map<String, Value>, platform: &str) -> Result<Value, RpcFailure> {
    let Some(request) = args.get("request").and_then(Value::as_object) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            "session/openWorkspacePath",
            "args field \"request\" must be a plain object",
        ));
    };
    if request.get("application").and_then(Value::as_str).is_some() {
        return Err(RpcFailure::new(
            "gateway/bad-request",
            "opening with a chosen application is unavailable on this Host",
            json!({}),
        ));
    }
    let path = request.get("path").and_then(Value::as_str).ok_or_else(|| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            "session/openWorkspacePath",
            "request field \"path\" must be a string",
        )
    })?;
    let verified = verify_path(path)?;
    let action = match request.get("action").and_then(Value::as_str) {
        Some("reveal") => PathAction::Reveal,
        Some("open") | None => PathAction::Open,
        Some(other) => {
            return Err(RpcFailure::new(
                "gateway/bad-request",
                format!("unknown path action {other:?}"),
                json!({}),
            ));
        }
    };
    let plan = plan_open(&verified, platform, action)
        .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
    spawn_open(&plan).map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
    Ok(json!({ "opened": true }))
}

/// Dispatch `session/workspacePathApplications`.
#[must_use]
pub fn workspace_path_applications() -> Value {
    Value::Array(Vec::new())
}

fn desktop_request(
    endpoint: &str,
    args: &Map<String, Value>,
) -> Result<Map<String, Value>, RpcFailure> {
    let Some(request) = args.get("request").and_then(Value::as_object) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            endpoint,
            "args field \"request\" must be a plain object",
        ));
    };
    Ok(request.clone())
}

fn desktop_request_path(
    endpoint: &str,
    request: &Map<String, Value>,
) -> Result<String, RpcFailure> {
    request
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                endpoint,
                "request field \"path\" must be a string",
            )
        })
}

/// Dispatch `desktopFiles/canOpen`.
#[must_use]
pub fn desktop_files_can_open() -> Value {
    Value::Bool(can_open(std::env::consts::OS))
}

/// Dispatch `desktopFiles/open`.
///
/// # Errors
///
/// Malformed request, unverified path, unsupported action, or opener failure.
pub fn desktop_files_open(args: &Map<String, Value>) -> Result<Value, RpcFailure> {
    let endpoint = "desktopFiles/open";
    let request = desktop_request(endpoint, args)?;
    let path = desktop_request_path(endpoint, &request)?;
    let verified = verify_path(&path)?;
    let action = match request.get("action").and_then(Value::as_str) {
        None | Some("open") => PathAction::Open,
        Some("reveal") => PathAction::Reveal,
        Some(_) => {
            return Err(RpcFailure::new(
                "gateway/bad-request",
                "Unknown desktop file action",
                json!({}),
            ));
        }
    };
    let application = request
        .get("application")
        .and_then(Value::as_str)
        .filter(|application| !application.is_empty());
    let plan = if action == PathAction::Open
        && let Some(application) = application
    {
        match std::env::consts::OS {
            "linux" => {
                let applications = linux_file_applications(&verified).map_err(|_| {
                    RpcFailure::new("gateway/internal", "path open failed", json!({}))
                })?;
                if !applications
                    .iter()
                    .any(|entry| entry.get("id").and_then(Value::as_str) == Some(application))
                {
                    return Err(RpcFailure::new(
                        "gateway/internal",
                        "path open failed",
                        json!({}),
                    ));
                }
                OpenPlan {
                    program: "gio".to_owned(),
                    arguments: vec![
                        "launch".to_owned(),
                        application.to_owned(),
                        verified.to_string_lossy().into_owned(),
                    ],
                }
            }
            "darwin" | "macos" => OpenPlan {
                program: "open".to_owned(),
                arguments: vec![
                    "-a".to_owned(),
                    application.to_owned(),
                    verified.to_string_lossy().into_owned(),
                ],
            },
            other => {
                return Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("opening with a chosen application is unsupported on {other}"),
                    json!({}),
                ));
            }
        }
    } else {
        plan_open(&verified, std::env::consts::OS, action)
            .map_err(|_| RpcFailure::new("gateway/internal", "path open failed", json!({})))?
    };
    spawn_open(&plan)
        .map_err(|_| RpcFailure::new("gateway/internal", "path open failed", json!({})))?;
    Ok(json!({ "opened": true }))
}

/// Dispatch `desktopFiles/applications`.
///
/// # Errors
///
/// Malformed request, an unverified path, or a native discovery failure.
pub fn desktop_files_applications(args: &Map<String, Value>) -> Result<Value, RpcFailure> {
    let endpoint = "desktopFiles/applications";
    let request = desktop_request(endpoint, args)?;
    let path = desktop_request_path(endpoint, &request)?;
    let verified = verify_path(&path)?;
    if !can_open(std::env::consts::OS) {
        return Ok(Value::Array(Vec::new()));
    }
    if std::env::consts::OS != "linux" {
        return Ok(Value::Array(Vec::new()));
    }
    linux_file_applications(&verified)
        .map(Value::Array)
        .map_err(|_| {
            RpcFailure::new(
                "gateway/internal",
                "file application query failed",
                json!({}),
            )
        })
}

/// The `desktopFiles` namespace method specs.
pub const DESKTOP_FILES_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "desktopFiles/canOpen",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "desktopFiles/open",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "desktopFiles/applications",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

/// The three path-action method specs the session namespace adds.
pub const PATH_ACTION_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "session/canOpenWorkspacePath",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/openWorkspacePath",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "session/workspacePathApplications",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_open_and_reveal_per_platform() {
        let directory = tempfile::tempdir().expect("dir");
        let file = directory.path().join("note.txt");
        std::fs::write(&file, "x").expect("file");

        let linux_open = plan_open(&file, "linux", PathAction::Open).expect("open");
        assert_eq!(linux_open.program, "xdg-open");
        assert_eq!(linux_open.arguments, vec![file.to_string_lossy()]);
        let linux_reveal = plan_open(&file, "linux", PathAction::Reveal).expect("reveal");
        assert_eq!(
            linux_reveal.arguments,
            vec![directory.path().to_string_lossy()]
        );

        let darwin = plan_open(&file, "darwin", PathAction::Reveal).expect("darwin");
        assert_eq!(darwin.program, "open");
        assert_eq!(darwin.arguments[0], "-R");

        let windows = plan_open(&file, "win32", PathAction::Reveal).expect("windows");
        assert_eq!(windows.program, "explorer");
        assert!(windows.arguments[0].starts_with("/select,"));

        assert!(plan_open(&file, "freebsd", PathAction::Open).is_err());
    }

    #[test]
    fn verifies_absolute_existing_paths() {
        let directory = tempfile::tempdir().expect("dir");
        let path = directory.path().join("note.txt");
        std::fs::write(&path, "x").expect("file");
        assert_eq!(
            verify_path(&path.to_string_lossy()).expect("verified"),
            path
        );
        let missing = directory.path().join("missing");
        assert_eq!(
            verify_path(&missing.to_string_lossy()).unwrap_err().code,
            "gateway/bad-request"
        );
        assert_eq!(
            verify_path("relative").unwrap_err().code,
            "gateway/bad-request"
        );
        assert_eq!(verify_path("").unwrap_err().code, "gateway/bad-request");
    }

    #[test]
    fn open_workspace_path_validates_the_request() {
        let directory = tempfile::tempdir().expect("dir");
        let path = directory.path().join("note.txt");
        std::fs::write(&path, "x").expect("file");
        let mut request = Map::new();
        request.insert("path".to_owned(), json!(path.to_string_lossy()));
        let mut args = Map::new();
        args.insert("request".to_owned(), Value::Object(request.clone()));
        // Planning is exercised; spawning is not asserted in unit tests.
        let plan = plan_open(&path, "linux", PathAction::Open).expect("plan");
        assert_eq!(plan.arguments, vec![path.to_string_lossy()]);

        let application = json!({ "path": path.to_string_lossy(), "application": "gedit" });
        let mut with_application = Map::new();
        with_application.insert("request".to_owned(), application);
        let error = open_workspace_path(&with_application, "linux").unwrap_err();
        assert_eq!(error.code, "gateway/bad-request");

        let mut missing = Map::new();
        missing.insert(
            "request".to_owned(),
            json!({ "path": "/definitely/missing" }),
        );
        let error = open_workspace_path(&missing, "linux").unwrap_err();
        assert_eq!(error.code, "gateway/bad-request");

        let mut bad_request = Map::new();
        bad_request.insert("request".to_owned(), json!({}));
        let error = open_workspace_path(&bad_request, "linux").unwrap_err();
        assert_eq!(error.code, "gateway/arguments-invalid");
    }

    #[test]
    fn applications_are_empty_and_open_support_is_platform_known() {
        assert_eq!(workspace_path_applications(), json!([]));
        assert!(can_open_for("linux", |name| {
            (name == "DISPLAY").then(|| ":0".to_owned())
        }));
        assert!(can_open_for("linux", |name| {
            (name == "WAYLAND_DISPLAY").then(|| "wayland-0".to_owned())
        }));
        assert!(!can_open_for("linux", |_| None));
        assert!(can_open("darwin"));
        assert!(can_open("macos"));
        assert!(can_open("win32"));
        assert!(can_open("windows"));
        assert!(!can_open("freebsd"));
    }

    #[test]
    fn parses_gio_mime_and_desktop_entry_fields() {
        let mime = "Default application for “text/plain”: org.gnome.TextEditor.desktop\n\nRecommended applications:\n  org.gnome.TextEditor.desktop\n  code.desktop\n  org.gnome.TextEditor.desktop\n";
        assert_eq!(
            parse_gio_mime(mime),
            vec![
                "org.gnome.TextEditor.desktop".to_owned(),
                "code.desktop".to_owned()
            ]
        );
        assert_eq!(
            parse_gio_content_type("attributes:\n  standard::content-type: text/plain\n")
                .as_deref(),
            Some("text/plain")
        );
        let fields = desktop_entry_fields(
            "# comment\n[Desktop Entry]\nName=Editor\nName[zh_CN]=编辑器\nHidden=false\n\
             [Desktop Action new]\nName=Ignored\n",
        );
        assert_eq!(
            desktop_application_name(&fields, "zh_CN").as_deref(),
            Some("编辑器")
        );
        assert_eq!(
            desktop_application_name(&fields, "en_US").as_deref(),
            Some("Editor")
        );
    }
}
