//! The `directoryPicker` Remote namespace.
//!
//! Ports `packages/api/workspace-controller/src/directory-picker.ts`: capability
//! gating, the closed `directory-picker/*` wire failures, and the stable
//! create-directory payload validation. The platform implementations live in
//! [`dsh_directory_picker`], so the host serves the same chooser the desktop
//! shell uses without depending on the shell crate.

use std::sync::Arc;

use dsh_directory_picker::{
    DirectoryBrowser, DirectoryPickerError, DirectoryPickerErrorCode, NativeChooser,
};
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure, required_arg};

/// The `directoryPicker` namespace methods this host implements.
pub const DIRECTORY_PICKER_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "directoryPicker/pick",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "directoryPicker/list",
        parameters: &["path"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "directoryPicker/createDirectory",
        parameters: &["path", "name"],
        required: &["path", "name"],
        stream: false,
    },
];

/// The composed directory-picker backends this host can serve.
#[derive(Clone, Default)]
pub struct DirectoryPickerApi {
    native: Option<Arc<dyn NativeChooser>>,
    browse: Option<Arc<dyn DirectoryBrowser>>,
}

impl std::fmt::Debug for DirectoryPickerApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectoryPickerApi")
            .field("native", &self.native.is_some())
            .field("browse", &self.browse.is_some())
            .finish()
    }
}

impl DirectoryPickerApi {
    /// The namespace with no backend composed.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Compose the native chooser capability.
    #[must_use]
    pub fn with_native(mut self, chooser: Arc<dyn NativeChooser>) -> Self {
        self.native = Some(chooser);
        self
    }

    /// Compose the browse capability.
    #[must_use]
    pub fn with_browse(mut self, browser: Arc<dyn DirectoryBrowser>) -> Self {
        self.browse = Some(browser);
        self
    }

    /// The kind of capability one verb needs, or the kind the composition
    /// serves when that verb cannot run.
    fn composed(&self) -> &'static str {
        if self.native.is_some() {
            "native"
        } else if self.browse.is_some() {
            "browse"
        } else {
            "none"
        }
    }

    fn unavailable_failure(&self, method: &str, needed: &'static str) -> RpcFailure {
        let capability = self.composed();
        RpcFailure::new(
            "directory-picker/unavailable",
            format!(
                "directoryPicker.{method} needs the {needed} capability; the composed picker serves \"{capability}\""
            ),
            json!({ "capability": capability }),
        )
    }

    /// Dispatch one `directoryPicker` endpoint.
    ///
    /// # Errors
    ///
    /// The capability, payload, or browse failure.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "directoryPicker/pick" => self.pick(),
            "directoryPicker/list" => {
                let spec = crate::rpc::find_method(endpoint).expect("declared");
                let path = optional_string(spec, args, "path")?;
                self.list(path.as_deref())
            }
            "directoryPicker/createDirectory" => {
                let spec = crate::rpc::find_method(endpoint).expect("declared");
                let path = required_arg(spec, args, "path")?;
                let name = required_arg(spec, args, "name")?;
                self.create_directory(&path, &name)
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    fn pick(&self) -> Result<Value, RpcFailure> {
        let Some(chooser) = &self.native else {
            return Err(self.unavailable_failure("pick", "native"));
        };
        match chooser.pick() {
            Ok(Some(path)) => Ok(Value::String(path)),
            Ok(None) => Ok(Value::Null),
            Err(message) => Err(RpcFailure::new(
                "gateway/internal",
                format!("directory picker failed: {message}"),
                json!({}),
            )),
        }
    }

    fn list(&self, path: Option<&str>) -> Result<Value, RpcFailure> {
        let Some(browser) = &self.browse else {
            return Err(self.unavailable_failure("list", "browse"));
        };
        let listing = browser.list(path).map_err(browse_failure)?;
        serde_json::to_value(listing).map_err(|error| {
            RpcFailure::new(
                "gateway/internal",
                error.to_string(),
                json!({ "endpoint": "directoryPicker/list" }),
            )
        })
    }

    fn create_directory(&self, path: &str, name: &str) -> Result<Value, RpcFailure> {
        if name.trim().is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
            return Err(RpcFailure::new(
                "gateway/bad-request",
                "invalid payload for host.createDirectory",
                json!({
                    "issues": [{
                        "code": "custom",
                        "message": "host.createDirectory requires a single non-blank path segment name",
                    }],
                }),
            ));
        }
        let Some(browser) = &self.browse else {
            return Err(self.unavailable_failure("createDirectory", "browse"));
        };
        browser
            .create_directory(path, name)
            .map(Value::String)
            .map_err(browse_failure)
    }
}

fn optional_string(
    spec: &MethodSpec,
    args: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, RpcFailure> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            spec.endpoint,
            &format!("args field \"{field}\" must be a string"),
        )),
    }
}

fn browse_failure(error: DirectoryPickerError) -> RpcFailure {
    let code = match error.code {
        DirectoryPickerErrorCode::Unreadable => "directory-picker/unreadable",
        DirectoryPickerErrorCode::Exists => "directory-picker/exists",
        DirectoryPickerErrorCode::CreateFailed => "directory-picker/create-failed",
    };
    RpcFailure::new(code, error.message, json!({ "path": error.path }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_directory_picker::{DirectoryEntry, DirectoryListing};

    struct Native(Option<&'static str>);

    impl NativeChooser for Native {
        fn pick(&self) -> Result<Option<String>, String> {
            self.0
                .map(str::to_owned)
                .map_or(Ok(None), |path| Ok(Some(path)))
        }
    }

    struct BrokenNative;

    impl NativeChooser for BrokenNative {
        fn pick(&self) -> Result<Option<String>, String> {
            Err("no chooser installed".to_owned())
        }
    }

    struct Browse;

    impl DirectoryBrowser for Browse {
        fn list(&self, path: Option<&str>) -> Result<DirectoryListing, DirectoryPickerError> {
            if path == Some("/denied") {
                return Err(DirectoryPickerError::new(
                    DirectoryPickerErrorCode::Unreadable,
                    "/denied",
                    "cannot list /denied",
                ));
            }
            let target = path.unwrap_or("/home/user").to_owned();
            Ok(DirectoryListing {
                path: target.clone(),
                home: "/home/user".to_owned(),
                crumbs: vec![DirectoryEntry {
                    name: "/".to_owned(),
                    path: "/".to_owned(),
                    hidden: false,
                }],
                entries: vec![DirectoryEntry {
                    name: "projects".to_owned(),
                    path: format!("{target}/projects"),
                    hidden: false,
                }],
                truncated: false,
            })
        }

        fn create_directory(&self, path: &str, name: &str) -> Result<String, DirectoryPickerError> {
            match name {
                "taken" => Err(DirectoryPickerError::new(
                    DirectoryPickerErrorCode::Exists,
                    format!("{path}/{name}"),
                    "already exists",
                )),
                "unwritable" => Err(DirectoryPickerError::new(
                    DirectoryPickerErrorCode::CreateFailed,
                    format!("{path}/{name}"),
                    "disk detached",
                )),
                _ => Ok(format!("{path}/{name}")),
            }
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn failure(outcome: Result<Value, RpcFailure>) -> RpcFailure {
        outcome.expect_err("expected a failure")
    }

    #[test]
    fn picks_a_path_or_reports_cancellation() {
        let selected =
            DirectoryPickerApi::unavailable().with_native(Arc::new(Native(Some("/tmp/project"))));
        assert_eq!(
            selected
                .call("directoryPicker/pick", &args(json!({})))
                .expect("pick"),
            Value::String("/tmp/project".to_owned())
        );
        let cancelled = DirectoryPickerApi::unavailable().with_native(Arc::new(Native(None)));
        assert_eq!(
            cancelled
                .call("directoryPicker/pick", &args(json!({})))
                .expect("cancel"),
            Value::Null
        );
    }

    #[test]
    fn pick_failures_are_internal_errors() {
        let broken = DirectoryPickerApi::unavailable().with_native(Arc::new(BrokenNative));
        let error = failure(broken.call("directoryPicker/pick", &args(json!({}))));
        assert_eq!(error.code, "gateway/internal");
        assert!(error.message.contains("no chooser installed"));
    }

    #[test]
    fn native_composition_refuses_browse_verbs() {
        let api = DirectoryPickerApi::unavailable().with_native(Arc::new(Native(None)));
        let list = failure(api.call("directoryPicker/list", &args(json!({}))));
        assert_eq!(list.code, "directory-picker/unavailable");
        assert_eq!(list.details, json!({ "capability": "native" }));
        let create = failure(api.call(
            "directoryPicker/createDirectory",
            &args(json!({ "path": "/x", "name": "y" })),
        ));
        assert_eq!(create.code, "directory-picker/unavailable");
        assert_eq!(create.details, json!({ "capability": "native" }));
    }

    #[test]
    fn browse_composition_refuses_the_native_verb() {
        let api = DirectoryPickerApi::unavailable().with_browse(Arc::new(Browse));
        let pick = failure(api.call("directoryPicker/pick", &args(json!({}))));
        assert_eq!(pick.code, "directory-picker/unavailable");
        assert_eq!(pick.details, json!({ "capability": "browse" }));
        assert!(pick.message.contains("needs the native capability"));
    }

    #[test]
    fn serves_listings_and_creation() {
        let api = DirectoryPickerApi::unavailable().with_browse(Arc::new(Browse));
        let home = api
            .call("directoryPicker/list", &args(json!({})))
            .expect("home");
        assert_eq!(home["path"], "/home/user");
        assert_eq!(home["home"], "/home/user");
        let nested = api
            .call(
                "directoryPicker/list",
                &args(json!({ "path": "/home/user/projects" })),
            )
            .expect("nested");
        assert_eq!(nested["path"], "/home/user/projects");
        let created = api
            .call(
                "directoryPicker/createDirectory",
                &args(json!({ "path": "/home/user", "name": "fresh" })),
            )
            .expect("create");
        assert_eq!(created, Value::String("/home/user/fresh".to_owned()));
    }

    #[test]
    fn maps_typed_browse_failures() {
        let api = DirectoryPickerApi::unavailable().with_browse(Arc::new(Browse));
        let unreadable =
            failure(api.call("directoryPicker/list", &args(json!({ "path": "/denied" }))));
        assert_eq!(unreadable.code, "directory-picker/unreadable");
        assert_eq!(unreadable.details, json!({ "path": "/denied" }));
        let exists = failure(api.call(
            "directoryPicker/createDirectory",
            &args(json!({ "path": "/home/user", "name": "taken" })),
        ));
        assert_eq!(exists.code, "directory-picker/exists");
        let failed = failure(api.call(
            "directoryPicker/createDirectory",
            &args(json!({ "path": "/home/user", "name": "unwritable" })),
        ));
        assert_eq!(failed.code, "directory-picker/create-failed");
        assert_eq!(failed.details, json!({ "path": "/home/user/unwritable" }));
    }

    #[test]
    fn rejects_invalid_child_names_before_dispatch() {
        let api = DirectoryPickerApi::unavailable().with_browse(Arc::new(Browse));
        for name in ["", " ", ".", "..", "a/b", "a\\b"] {
            let error = failure(api.call(
                "directoryPicker/createDirectory",
                &args(json!({ "path": "/home/user", "name": name })),
            ));
            assert_eq!(error.code, "gateway/bad-request");
            assert_eq!(error.message, "invalid payload for host.createDirectory");
            assert!(error.details["issues"].is_array());
        }
    }
}
