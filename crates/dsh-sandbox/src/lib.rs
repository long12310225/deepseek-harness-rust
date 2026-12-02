//! Process-confinement seam: the file-effect policy, the platform runner
//! chain, and the exact argv that confines a command.
//!
//! Ports `packages/sandbox/sandbox` (the seam: `SandboxMode`,
//! `SandboxExecutionPolicy`, `SandboxPolicy`, `ConfinedArgv`, the runner-failure
//! rules, and the fail-closed `SANDBOX_UNAVAILABLE` text),
//! `packages/sandbox/sandbox/src/roots.ts` (`canonicalPath`,
//! `workspaceWritableRoots`, `writableRoots`), `sandbox/src/diagnostics.ts`
//! (`classifyRunnerFailure`, `matchesSignature`, `isRunnerSpawnFailure`),
//! `packages/sandbox/sandbox-local` (`profiles.ts` plus the platform chain and
//! its functional probes), and `packages/sandbox/sandbox-windows-acl` (the
//! Windows ACL restricted-token rung).
//!
//! # What this port owns
//!
//! The `ctx.sandbox` equivalent: [`LocalSandboxProvider`] wraps an exact argv
//! under a per-call [`SandboxPolicy`] and reports the selected backend's
//! enforcement, denial dialect, and runner-failure rules. Consumers (`bash`, the
//! filesystem fence) classify a failed run against those facts and never against
//! a cross-backend union.
//!
//! # Fail-closed
//!
//! A requested confined mode with no usable backend returns
//! [`SandboxUnavailableError`] (`SANDBOX_UNAVAILABLE`); the caller's argv is
//! never returned unconfined. Runner detection is a functional probe, not a
//! presence or version check. A selected backend that cannot prepare its host
//! state (the Windows rung's capability-SID grants) returns
//! [`SandboxPreparationError`] (`SANDBOX_PREPARATION_FAILED` /
//! `SANDBOX_INVALID_TEMP_ROOT`) and the command does not run either.
//!
//! # Platform coverage
//!
//! The Linux chain (`bwrap` then the Landlock launcher), the macOS chain
//! (`sandbox-exec`), and the Windows chain (`windows-acl-run`, the ACL
//! restricted-token runner) are ported.
//!
//! The Landlock launcher binary (`landlock-run`) and the Windows ACL runner
//! binary (`windows-acl-run`, built from this crate) are separate native units.
//! Their paths must be explicit or resolved inside this installation: the oracle
//! resolves them inside its own package, so the ambient environment can never
//! decide which binary confines a process, and this port keeps that property
//! rather than falling back to a `PATH` lookup.
//!
//! # Known differences
//!
//! [`canonical_path`] uses `std::fs::canonicalize`, which on Windows returns the
//! `\\?\`-prefixed verbatim spelling where Node's `realpathSync.native` strips
//! it. The Windows rung derives its capability SIDs through the same spelling it
//! grants, so the identity is self-consistent; a workspace reached through two
//! different spellings still derives two identities, which the oracle's
//! canonical form avoids.

#![deny(unsafe_code)]

mod diagnostics;
mod mode;
mod plan;
mod profiles;
mod provider;
mod roots;
#[cfg_attr(windows, allow(unsafe_code))]
#[cfg(windows)]
mod windows;

pub use diagnostics::{classify_runner_failure, is_runner_spawn_failure, matches_signature};
pub use mode::{
    ConfinedSandboxMode, SANDBOX_MODES, SandboxEnforcement, SandboxExecutionPolicy, SandboxMode,
    SandboxPolicy,
};
pub use plan::{
    ConfinedWrap, ConfinementPlan, LANDLOCK_FAILURE_EXIT, LANDLOCK_LAUNCHER_BIN, Runner,
    RunnerFailureRule, RunnerProbe, RunnerPrograms, SANDBOX_INVALID_TEMP_ROOT,
    SANDBOX_PREPARATION_FAILED, SANDBOX_UNAVAILABLE, SandboxCapabilities, SandboxError,
    SandboxPlatform, SandboxPreparationError, SandboxUnavailableError, SelectedRunner,
    WINDOWS_ACL_DENIAL_SIGNATURES, WINDOWS_ACL_RUNNER_FAILURE_EXIT, WINDOWS_ACL_RUNNER_SIGNATURE,
    build_confined_wrap, default_windows_acl_runner, resolve_plan, select_runner,
    static_enforcement, windows_acl_prefix,
};
pub use profiles::{bwrap_profile_args, landlock_profile_args, seatbelt_profile_args};
pub use provider::{
    ConfinedArgv, HostRunnerProbe, LocalSandboxProvider, SandboxLocalConfig, SandboxProvider,
};
pub use roots::{
    SANDBOX_INVALID_ROOT, SandboxInvalidRootError, canonical_path, json_string, path_json,
    workspace_writable_roots, writable_roots,
};
#[cfg(windows)]
pub use windows::{
    WINDOWS_ACL_ENFORCEMENT, default_runner_path, temp_write_sid, windows_acl_run,
    workspace_write_sid,
};
