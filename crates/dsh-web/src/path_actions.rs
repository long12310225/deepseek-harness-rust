//! Host-desktop path actions: `session/canOpenWorkspacePath`,
//! `session/openWorkspacePath`, and `session/workspacePathApplications`.
//!
//! Ports the host half of `packages/api/session-controller` path opening: a
//! non-empty absolute path is verified on the Host, then handed to the native
//! file manager (`xdg-open`/`open`/`explorer`). Application discovery is not
//! composed yet, so `workspacePathApplications` answers an empty list like the
//! oracle does when desktop opening is unavailable.

use std::path::{Path, PathBuf};
use std::process::Command;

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
    matches!(platform, "linux" | "darwin" | "macos" | "win32" | "windows")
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
            "linux" => OpenPlan {
                program: "gtk-launch".to_owned(),
                arguments: vec![
                    application.to_owned(),
                    verified.to_string_lossy().into_owned(),
                ],
            },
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
            .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?
    };
    spawn_open(&plan).map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))?;
    Ok(json!({ "opened": true }))
}

/// Dispatch `desktopFiles/applications`.
///
/// # Errors
///
/// Malformed request or an unverified path.
pub fn desktop_files_applications(args: &Map<String, Value>) -> Result<Value, RpcFailure> {
    let endpoint = "desktopFiles/applications";
    let request = desktop_request(endpoint, args)?;
    let path = desktop_request_path(endpoint, &request)?;
    let _ = verify_path(&path)?;
    if !can_open(std::env::consts::OS) {
        return Ok(Value::Array(Vec::new()));
    }
    Ok(Value::Array(Vec::new()))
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
        assert!(can_open("linux"));
        assert!(can_open("darwin"));
        assert!(can_open("macos"));
        assert!(can_open("win32"));
        assert!(can_open("windows"));
        assert!(!can_open("freebsd"));
    }
}
