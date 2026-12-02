//! PTC execution vocabulary: what a caller hands a [`PtcRuntime`] and what it
//! gets back.
//!
//! Mirrors the oracle's `@deepseek-ai/dsh-ptc-runtime` service definition and
//! its `src/types.ts` vocabulary. Pure types plus the reserved-name sets the
//! binding validators use; no execution lives here.

use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// A lossless JSON value transferable through the dependency-light seam.
pub type PtcJsonValue = Value;

/// An output global the runtime owns: console, inspection, and the image constructor.
pub const RESERVED_BINDING_GLOBALS: [&str; 3] = ["console", "inspect", "Image"];

/// Error fields unavailable as [`PtcBindingErrorClass::member_name_property`].
pub const RESERVED_ERROR_MEMBERS: [&str; 3] = ["name", "message", "stack"];

/// ECMAScript keywords and strict-mode names unavailable as binding globals or
/// error class names.
pub const RESERVED_BINDING_WORDS: [&str; 48] = [
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "arguments",
    "eval",
];

/// Every [`PtcRuntimeError`] code.
///
/// - `PTC_RUNTIME_UNAVAILABLE`: the runtime was disposed.
/// - `PTC_RUNTIME_CONFLICT`: a program already runs for the same state owner.
/// - `PTC_RUNTIME_INVALID_ARGUMENT`: the caller passed a request or spec that
///   violates the contract, such as a relative `cwd` or an unresolved spec.
pub const PTC_RUNTIME_ERROR_CODES: [&str; 3] = [
    "PTC_RUNTIME_UNAVAILABLE",
    "PTC_RUNTIME_CONFLICT",
    "PTC_RUNTIME_INVALID_ARGUMENT",
];

/// Source evaluation form, independent of retained program state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PtcProgramFormat {
    /// An async function body with top-level `await` and `return`.
    #[default]
    FunctionBody,
    /// REPL statements with top-level declarations, `await`, and a final expression.
    Repl,
    /// Script statements with top-level declarations, `await`, and a final expression.
    Script,
    /// REPL statements whose later programs receive copies of earlier top-level bindings.
    ScopedRepl,
}

impl PtcProgramFormat {
    /// The wire identifier.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FunctionBody => "function-body",
            Self::Repl => "repl",
            Self::Script => "script",
            Self::ScopedRepl => "scoped-repl",
        }
    }
}

/// Raw text fragments and inspected images in emission order; concatenate
/// adjacent text without separators.
#[derive(Clone, Debug, PartialEq)]
pub enum PtcOutput {
    /// Captured text, retaining its emitted line breaks.
    Text(String),
    /// An inspected image descriptor (host-only; the ported runtime never
    /// produces one because image-producing bindings are not wired).
    Image(PtcJsonValue),
}

/// The configured numeric elapsed-time defaults and cap of one runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtcTimeout {
    /// Deadline used when a request omits one.
    pub default_ms: u64,
    /// Maximum numeric deadline `resolve` accepts.
    pub max_ms: u64,
}

/// The caller's deadline choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PtcTimeoutChoice {
    /// Use the provider default.
    #[default]
    Default,
    /// Explicitly request no elapsed deadline.
    None,
    /// A numeric budget, validated and capped by the provider.
    Ms(u64),
}

/// Why a run failed.
///
/// The kinds are orthogonal outcomes reported independently: a budget expiry is
/// not an exception, an abort is not a timeout, and a substrate death is
/// neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtcFailureKind {
    /// The program threw or failed to parse/transform.
    Exception,
    /// An implementation-owned budget expired.
    Timeout,
    /// The caller's abort signal fired.
    Abort,
    /// The execution substrate died without settling.
    WorkerExit,
    /// The completion value was not lossless JSON.
    InvalidOutput,
    /// The required completion value exceeded the configured cap.
    OutputLimit,
    /// The program sent invalid or over-budget control traffic.
    Protocol,
    /// Required confinement could not be established.
    SandboxUnavailable,
}

impl PtcFailureKind {
    /// The wire identifier used in diagnostics.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exception => "exception",
            Self::Timeout => "timeout",
            Self::Abort => "abort",
            Self::WorkerExit => "worker-exit",
            Self::InvalidOutput => "invalid-output",
            Self::OutputLimit => "output-limit",
            Self::Protocol => "protocol",
            Self::SandboxUnavailable => "sandbox-unavailable",
        }
    }
}

/// Human-readable failure detail, suitable for feeding back to a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtcRunFailure {
    /// The failure class.
    pub kind: PtcFailureKind,
    /// The diagnostic text.
    pub message: String,
}

impl PtcRunFailure {
    /// Build a failure.
    #[must_use]
    pub fn new(kind: PtcFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// File confinement applied to a program, independently of its terminal outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtcRunSandbox {
    /// File-effect mode used for this execution.
    pub mode: String,
    /// Program failure text matched backend diagnostics.
    pub denied: bool,
    /// Completeness reported by the selected confining backend.
    pub enforcement: Option<String>,
}

/// The outcome of one run.
///
/// An error is a field on a resolved result, never a rejection of `run()`:
/// reporting a failed program is the caller's job, not an exception path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PtcRunResult {
    /// Applied file policy, when the provider enforces one.
    pub sandbox: Option<PtcRunSandbox>,
    /// The program's completion value, when it ran to completion and the value
    /// crossed the lossless-JSON boundary.
    pub value: Option<PtcJsonValue>,
    /// Captured output in emission order.
    pub output: Vec<PtcOutput>,
    /// Captured output or diagnostic text was truncated.
    pub output_truncated: bool,
    /// Present iff the run failed.
    pub error: Option<PtcRunFailure>,
}

impl PtcRunResult {
    /// Captured text fragments only.
    #[must_use]
    pub fn text_output(&self) -> Vec<String> {
        self.output
            .iter()
            .filter_map(|entry| match entry {
                PtcOutput::Text(text) => Some(text.clone()),
                PtcOutput::Image(_) => None,
            })
            .collect()
    }
}

/// A caller-owned abort channel: the port's equivalent of the oracle's
/// `AbortSignal` plus its abort reason.
///
/// A consumer cancels it with a diagnostic; the runtime stops the program and
/// reports a [`PtcFailureKind::Abort`] failure carrying that reason.
#[derive(Clone, Debug, Default)]
pub struct PtcAbortSignal {
    token: CancellationToken,
    reason: Arc<Mutex<Option<String>>>,
}

impl PtcAbortSignal {
    /// Create an unaborted signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel the run with a diagnostic reason.
    pub fn cancel(&self, reason: impl Into<String>) {
        let mut slot = self
            .reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(reason.into());
        }
        drop(slot);
        self.token.cancel();
    }

    /// Whether the run has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// The recorded cancellation reason.
    #[must_use]
    pub fn reason(&self) -> Option<String> {
        self.reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The abort diagnostic: the recorded reason, or the provider's default.
    #[must_use]
    pub fn message(&self) -> String {
        self.reason()
            .unwrap_or_else(|| "execution canceled".to_owned())
    }

    /// A token that fires when the run is cancelled.
    #[must_use]
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

/// The result of one host binding call: the lossless JSON value the program
/// receives, plus optional host-authored inspection text.
///
/// The inspection text is used only when that unchanged object or array is
/// passed directly to `inspect`; copies, selected fields, and nested values use
/// ordinary formatting. This is the port's explicit form of the oracle's
/// `PtcInspectableValue` sentinel.
#[derive(Clone, Debug, PartialEq)]
pub struct PtcBindingResolution {
    /// Flat lossless JSON data returned to the program.
    pub value: PtcJsonValue,
    /// Direct inspection text for an unchanged object or array.
    pub inspection: Option<String>,
}

impl PtcBindingResolution {
    /// A resolution with no inspection text.
    #[must_use]
    pub fn value(value: PtcJsonValue) -> Self {
        Self {
            value,
            inspection: None,
        }
    }

    /// Attach host-authored inspection text.
    #[must_use]
    pub fn with_inspection(value: PtcJsonValue, inspection: impl Into<String>) -> Self {
        Self {
            value,
            inspection: Some(inspection.into()),
        }
    }
}

impl From<PtcJsonValue> for PtcBindingResolution {
    fn from(value: PtcJsonValue) -> Self {
        Self::value(value)
    }
}

/// The future returned by one host binding call.
pub type PtcBindingFuture =
    Pin<Box<dyn Future<Output = Result<PtcBindingResolution, String>> + Send + 'static>>;

/// One host-side function exposed to the program as an async callable.
///
/// Rejections surface inside the program as a rejection of the corresponding
/// call, carrying the rejection text as its message.
pub type PtcBindingFunction = Arc<dyn Fn(PtcJsonValue) -> PtcBindingFuture + Send + Sync>;
/// Program-visible typed rejection for one binding namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtcBindingErrorClass {
    /// Constructor global and resulting `Error.name`.
    pub name: String,
    /// Non-empty own property for the member name, excluding
    /// [`RESERVED_ERROR_MEMBERS`].
    pub member_name_property: String,
}

/// A named group of binding functions the runtime exposes as one global object.
#[derive(Clone, Default)]
pub struct PtcBindingNamespace {
    /// The global identifier the program sees.
    pub global: String,
    /// The callable members, keyed by the exact name the program calls.
    pub functions: BTreeMap<String, PtcBindingFunction>,
    /// Optional program-visible typed rejection contract for this namespace.
    pub error_class: Option<PtcBindingErrorClass>,
}

impl std::fmt::Debug for PtcBindingNamespace {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PtcBindingNamespace")
            .field("global", &self.global)
            .field("functions", &self.functions.keys().collect::<Vec<_>>())
            .field("error_class", &self.error_class)
            .finish()
    }
}

/// Caller inputs for one program.
#[derive(Clone, Default)]
pub struct PtcRunRequest {
    /// The program source in the runtime's language.
    pub program: String,
    /// Discard the completion without JSON validation when true.
    pub discard_completion: bool,
    /// Host functions exposed to the program, one global object per namespace.
    pub bindings: Vec<PtcBindingNamespace>,
    /// Working directory in the mounted filesystem and subprocess world.
    pub cwd: Option<PathBuf>,
    /// The caller's deadline choice.
    pub timeout_ms: PtcTimeoutChoice,
    /// Cancels the run with a diagnostic reason.
    pub signal: Option<PtcAbortSignal>,
}

impl std::fmt::Debug for PtcRunRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PtcRunRequest")
            .field("program", &self.program)
            .field("discard_completion", &self.discard_completion)
            .field("bindings", &self.bindings)
            .field("cwd", &self.cwd)
            .field("timeout_ms", &self.timeout_ms)
            .field("signal", &self.signal.is_some())
            .finish()
    }
}

/// Fully resolved execution inputs; `run` never supplies a missing directory or
/// deadline choice.
#[derive(Clone)]
pub struct PtcRunSpec {
    /// The program source in the runtime's language.
    pub program: String,
    /// Discard the completion without JSON validation when true.
    pub discard_completion: bool,
    /// Host functions exposed to the program.
    pub bindings: Vec<PtcBindingNamespace>,
    /// Absolute directory in the provider's execution world.
    pub cwd: PathBuf,
    /// Positive elapsed budget in milliseconds after provider capping, or
    /// `None` for no deadline.
    pub timeout_ms: Option<u64>,
    /// Cancels the run with a diagnostic reason.
    pub signal: Option<PtcAbortSignal>,
}

impl std::fmt::Debug for PtcRunSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PtcRunSpec")
            .field("program", &self.program)
            .field("discard_completion", &self.discard_completion)
            .field("bindings", &self.bindings)
            .field("cwd", &self.cwd)
            .field("timeout_ms", &self.timeout_ms)
            .field("signal", &self.signal.is_some())
            .finish()
    }
}

/// Build a namespace from a global name and an iterator of callables.
#[must_use]
pub fn binding_namespace(
    global: impl Into<String>,
    functions: impl IntoIterator<Item = (String, PtcBindingFunction)>,
) -> PtcBindingNamespace {
    PtcBindingNamespace {
        global: global.into(),
        functions: functions.into_iter().collect(),
        error_class: None,
    }
}
