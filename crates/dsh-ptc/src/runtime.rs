//! The PTC execution seam: one abstract [`PtcRuntime`], its contract errors, and
//! the binding validation every provider performs before a process starts.
//!
//! Runtimes know nothing about tools or sessions. They receive a program, named
//! async bindings, and resolved execution options, then report captured output,
//! the outcome, and applicable sandbox facts.

use crate::types::{
    PTC_RUNTIME_ERROR_CODES, PtcProgramFormat, PtcRunRequest, PtcRunResult, PtcRunSpec,
    RESERVED_BINDING_GLOBALS, RESERVED_BINDING_WORDS, RESERVED_ERROR_MEMBERS,
};
use async_trait::async_trait;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

pub use crate::types::PtcTimeout;

/// Contract misuse a [`PtcRuntime`] rejects with a coded error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct PtcRuntimeError {
    /// One of [`PTC_RUNTIME_ERROR_CODES`].
    pub code: String,
    /// Human-readable diagnostic.
    pub message: String,
}

impl PtcRuntimeError {
    /// Build a coded contract error.
    #[must_use]
    pub fn new(message: impl Into<String>, code: impl Into<String>) -> Self {
        let code = code.into();
        debug_assert!(PTC_RUNTIME_ERROR_CODES.contains(&code.as_str()));
        Self {
            code,
            message: message.into(),
        }
    }

    /// `PTC_RUNTIME_INVALID_ARGUMENT`.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(message, "PTC_RUNTIME_INVALID_ARGUMENT")
    }

    /// `PTC_RUNTIME_UNAVAILABLE`.
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(message, "PTC_RUNTIME_UNAVAILABLE")
    }

    /// `PTC_RUNTIME_CONFLICT`.
    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(message, "PTC_RUNTIME_CONFLICT")
    }
}

/// A PTC execution provider.
///
/// Providers subclass this seam, implement [`PtcRuntime::resolve`] and
/// [`PtcRuntime::run`], and are mounted as the deployment's `ptcRuntime`
/// service. Detached rather than session-aware: it never sees a tool registry or
/// a session log.
#[async_trait]
pub trait PtcRuntime: Send + Sync + fmt::Debug {
    /// The source language `run` expects, as a lowercase identifier.
    fn language(&self) -> &str {
        "typescript"
    }

    /// The execution substrate, as a lowercase identifier (`process`,
    /// `worker-thread`, `container`). Informational, never a security claim.
    fn isolation(&self) -> &str;

    /// Source evaluation form, independent of whether state is retained.
    fn program_format(&self) -> PtcProgramFormat {
        PtcProgramFormat::FunctionBody
    }

    /// Whether this provider retains program memory across runs for one owner.
    fn retains_state(&self) -> bool {
        false
    }

    /// Provider-owned program usage guidance for consumers to present.
    fn execution_instructions(&self) -> &str {
        ""
    }

    /// Deployment file-policy mode, or `None` for a provider without confinement support.
    fn sandbox_mode(&self) -> Option<&str> {
        None
    }

    /// Configured numeric elapsed-time defaults and cap, or `None` when per-call
    /// overrides are unsupported.
    fn timeout(&self) -> Option<PtcTimeout> {
        None
    }

    /// Resolve supported options and provider defaults before execution.
    ///
    /// # Errors
    ///
    /// Returns a coded [`PtcRuntimeError`] when an explicit choice is invalid or
    /// unsupported by this provider.
    fn resolve(&self, request: PtcRunRequest) -> Result<PtcRunSpec, PtcRuntimeError>;

    /// Execute resolved inputs; program outcomes resolve as result fields.
    async fn run(&self, spec: PtcRunSpec) -> PtcRunResult;
}

/// Validate the binding namespaces of one request before a process starts.
///
/// # Errors
///
/// Returns [`PtcRuntimeError::invalid`] for an unusable identifier, a reserved
/// global, a duplicate namespace, an unusable error-class name, or an unusable
/// member-name property. The diagnostics are the oracle's, prefixed with the
/// provider name.
pub fn validate_bindings(
    request: &PtcRunRequest,
    program_format: PtcProgramFormat,
    provider: &str,
) -> Result<(), PtcRuntimeError> {
    let _ = program_format;
    let mut globals: Vec<&str> = Vec::with_capacity(request.bindings.len());
    for namespace in &request.bindings {
        if !is_identifier(&namespace.global)
            || RESERVED_BINDING_WORDS.contains(&namespace.global.as_str())
        {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: binding global {:?} is not a usable identifier",
                namespace.global
            )));
        }
        if RESERVED_BINDING_GLOBALS.contains(&namespace.global.as_str()) {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: reserved binding global {:?}",
                namespace.global
            )));
        }
        if globals.contains(&namespace.global.as_str()) {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: duplicate binding global {:?}",
                namespace.global
            )));
        }
        globals.push(&namespace.global);
    }
    let mut error_classes: Vec<&str> = Vec::new();
    for namespace in &request.bindings {
        let Some(descriptor) = namespace.error_class.as_ref() else {
            continue;
        };
        if !is_identifier(&descriptor.name)
            || RESERVED_BINDING_WORDS.contains(&descriptor.name.as_str())
        {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: binding error class {:?} is not a usable identifier",
                descriptor.name
            )));
        }
        if RESERVED_BINDING_GLOBALS.contains(&descriptor.name.as_str()) {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: reserved binding global {:?}",
                descriptor.name
            )));
        }
        if globals.contains(&descriptor.name.as_str())
            || error_classes.contains(&descriptor.name.as_str())
        {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: duplicate injected global {:?}",
                descriptor.name
            )));
        }
        if descriptor.member_name_property.is_empty()
            || RESERVED_ERROR_MEMBERS.contains(&descriptor.member_name_property.as_str())
        {
            return Err(PtcRuntimeError::invalid(format!(
                "{provider}: binding error member property {:?} is not usable",
                descriptor.member_name_property
            )));
        }
        error_classes.push(&descriptor.name);
    }
    Ok(())
}

/// Whether `name` matches `[A-Za-z_$][A-Za-z0-9_$]*`.
#[must_use]
pub fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    characters
        .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '$')
}

/// Resolve the request's working directory against the sandbox workspace root.
///
/// # Errors
///
/// Returns an invalid-argument error when the resolved directory is not
/// absolute, matching the oracle's `cwd must be absolute`.
pub fn resolve_cwd(
    request: &PtcRunRequest,
    workspace_root: Option<&Path>,
    provider: &str,
) -> Result<std::path::PathBuf, PtcRuntimeError> {
    let cwd = request
        .cwd
        .clone()
        .or_else(|| workspace_root.map(Path::to_path_buf))
        .unwrap_or_default();
    if !cwd.is_absolute() {
        return Err(PtcRuntimeError::invalid(format!(
            "{provider}: cwd must be absolute"
        )));
    }
    Ok(cwd)
}

/// Clamp one request's numeric deadline against the provider's default and cap.
///
/// # Errors
///
/// Returns an invalid-argument error when the requested budget is non-positive
/// or above the cap.
pub fn clamp_timeout(
    choice: crate::types::PtcTimeoutChoice,
    defaults: PtcTimeout,
    label: &str,
) -> Result<Option<u64>, PtcRuntimeError> {
    match choice {
        crate::types::PtcTimeoutChoice::None => Ok(None),
        crate::types::PtcTimeoutChoice::Default => {
            Ok(Some(defaults.default_ms.min(defaults.max_ms)))
        }
        crate::types::PtcTimeoutChoice::Ms(ms) => {
            if ms == 0 || ms > defaults.max_ms {
                return Err(PtcRuntimeError::invalid(format!(
                    "{label}: expected a positive budget of at most {}",
                    defaults.max_ms
                )));
            }
            Ok(Some(ms))
        }
    }
}

/// The shared handle type consumers hold.
pub type SharedPtcRuntime = Arc<dyn PtcRuntime>;
