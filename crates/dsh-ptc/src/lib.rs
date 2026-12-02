//! PTC runtime and workflow execution: programmatic tool calling from a script
//! runtime, and model-authored orchestration scripts that fan out subagents.
//!
//! The family mirrors the oracle's `ptc-runtime/` and `workflow/` package groups
//! in one crate:
//!
//! # Ported contract
//!
//! - The PTC execution seam ([`PtcRuntime`]): one program, named async bindings,
//!   a resolved working directory and deadline, captured output, a structured
//!   failure kind, and contract errors with the oracle's codes.
//! - The Node script host ([`NodePtcRuntime`]): one managed `node` process per
//!   program in `function-body` form, spawned by the Rust host. The control
//!   channel is the oracle's `birpc` newline JSON framing (`{"t":"q",…}` /
//!   `{"t":"s",…}`) on stdin/stdout; program output is captured as `log`
//!   notifications, `invoke` crosses to Rust and back, and TypeScript is erased
//!   inside the child. No JavaScript engine is embedded.
//! - The tool-dispatch bridge ([`ToolBindings`]): every
//!   [`dsh_tools::ToolRegistry`] tool the entry does not own becomes a
//!   `tools.<name>` binding; calls run through the same registry pipeline as a
//!   native call, are recorded as `tool/ptc-dispatch-start` +
//!   `tool/ptc-dispatch` session events, and the next attempt past the
//!   program's total allowance terminates the program.
//! - The model-facing `run_code` tool ([`RunCodeTool`]) with the oracle's
//!   description, parameter schema, output schema, rendering, and error texts.
//! - The workflow step model ([`WorkflowEngine`]): meta validation, the
//!   `agent`/`parallel`/`pipeline`/`phase`/`log`/`args` hooks, cooperative caps,
//!   child publication through a child port, `workflow/*` lifecycle events over
//!   an observer seam, and the model-facing `workflow` tool.
//!
//! # Not ported here
//!
//! - **The generated TypeScript SDK prompt section.** `renderToolsSdk` renders
//!   `declare const tools` declarations from the visible tool schemas; the
//!   system prompt is assembled by the CLI composition, so the SDK section and
//!   the `tools:ptc-only` rule belong there. This crate exposes the exact
//!   descriptions the sections reference.
//! - **Sandbox escalation.** `run_code` omits `sandbox_permissions` and
//!   `justification` because this provider reports no `sandboxMode`; mounting a
//!   sandbox policy seam (W5 wiring in `dsh-cli`) adds them.
//! - **Images.** `Image` values, image inspection, and the `read_image`/`cua`
//!   program adaptations are not wired: no attachment path mapping exists yet.
//! - **Retained (REPL/script) state.** Only `function-body` execution is
//!   provided, so `retainsState` is false and `release` is a no-op.
//! - **The subagent adapter.** [`WorkflowEngine`] publishes children through
//!   [`WorkflowChildPort`]; the `dsh-subagent` adapter and `run_in_background`
//!   job wiring are composition work owned by the lead. The `workflow` tool
//!   therefore omits `run_in_background` from its schema and rejects a call that
//!   still sends it, and its `result` output member is an unconstrained schema
//!   (`{}`) because the port's enforced subset has no `json` type keyword.
//! - **Host-side script pre-parse.** A body that does not parse surfaces as a
//!   `SCRIPT_PARSE` error result from the guest instead of a synchronous throw.
//! - **Exclusive/parallel call classification.** `dsh-tools` has no
//!   `executionMode` contract, so concurrent sub-calls are dispatched without
//!   the oracle's exclusive barriers.

#![forbid(unsafe_code)]

mod dispatch;
mod node;
mod output;
mod run_code;
mod runtime;
mod types;
mod wire;
mod workflow;
mod workflow_tool;

pub use dispatch::{PtcCallLimits, ToolBindings, binding_fn, tool_call_limit_message};
pub use node::{NodePtcConfig, NodePtcRuntime, PER_CALL_EXECUTION_INSTRUCTIONS};
pub use output::{OutputLedger, json_string_bytes_within, truncate_json_string_bytes};
pub use run_code::{
    RUN_CODE_DESCRIPTION_PARAM_DESCRIPTION, RUN_CODE_NAME, RunCodeFlavor, RunCodeTool,
    escalation_guidance, failure_message, render_run_output, run_code_flavor,
};
pub use runtime::{
    PtcRuntime, PtcRuntimeError, PtcTimeout, SharedPtcRuntime, clamp_timeout, is_identifier,
    resolve_cwd, validate_bindings,
};
pub use types::{
    PTC_RUNTIME_ERROR_CODES, PtcAbortSignal, PtcBindingErrorClass, PtcBindingFunction,
    PtcBindingFuture, PtcBindingNamespace, PtcBindingResolution, PtcFailureKind, PtcJsonValue,
    PtcOutput, PtcProgramFormat, PtcRunFailure, PtcRunRequest, PtcRunResult, PtcRunSandbox,
    PtcRunSpec, PtcTimeoutChoice, RESERVED_BINDING_GLOBALS, RESERVED_BINDING_WORDS,
    RESERVED_ERROR_MEMBERS, binding_namespace,
};
pub use wire::{
    PROGRAM_PROTOCOL_VERSION, ProgramResult, WireError, WireFrame, decode, encode_call,
    encode_error, encode_notify, encode_result, read_program_result,
};
pub use workflow::{
    ChildResult, ChildStartRequest, NoopObserver, WorkflowAgentEndInfo, WorkflowAgentInfo,
    WorkflowAgentOutcome, WorkflowChild, WorkflowChildPort, WorkflowConfig, WorkflowEngine,
    WorkflowError, WorkflowErrorCode, WorkflowLimits, WorkflowMeta, WorkflowObserver,
    WorkflowPhase, WorkflowResult, WorkflowResultInfo, WorkflowRun, WorkflowRunInfo,
    WorkflowStartRequest, WorkflowStopReason, validate_meta, workflow_program,
};
pub use workflow_tool::{
    WORKFLOW_DESCRIPTION, WORKFLOW_NAME, WorkflowTool, WorkflowToolConfig, render_result,
    stop_reason_error,
};
