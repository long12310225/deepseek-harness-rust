//! `SandboxedFileSystem` policy fence: the sandbox-enforcing write path.
//!
//! Ports `packages/fs/fs-sandbox/src/index.ts`. The fence adds only the per-call
//! POLICY check on all six mutations (write, edit, patch, delete, move); reads
//! pass through untouched, because every mode permits reading.
//!
//! # What the fence is and is not
//!
//! It is a policy check in trusted code over a model-controlled path, NOT a
//! kernel boundary — the operations are the filesystem's own (`open`, `rename`)
//! and only the target path is untrusted, so canonicalize-then-contain is the
//! complete answer to this surface. Kernel-grade isolation of untrusted code
//! stays the shell's job (`dsh-shell` + `dsh-sandbox`).
//!
//! The residual TOCTOU (an ancestor symlink swapped between the containment
//! re-check and the syscall) is narrowed by re-resolving the target immediately
//! before delegating and is accepted for this threat model.
//!
//! # Policy
//!
//! - `read-only` denies every mutation.
//! - `workspace-write` allows a mutation only when the target resolves under the
//!   policy's workspace root, an explicit additional writable root, or a platform
//!   temp area from the shared [`dsh_sandbox::writable_roots`] derivation — the
//!   same set the Seatbelt profile grants, so the fence and the bash runner
//!   cannot drift apart.
//! - `danger-full-access` delegates unfenced.
//!
//! A denial is the structured `FS_SANDBOX_DENIED` code. The oracle's filesystem
//! tools rewrite that provider error into the shared
//! `[sandbox: file access denied under <mode> mode]` marker plus the same-turn
//! escalation hint; this fence produces that model-facing text directly (the
//! hint only when [`SandboxWriteFence::with_escalation_advertised`] says the tool
//! surface accepts the escalation fields) and keeps the provider-level
//! `cannot write "…": …` spelling on the failure's reason, so a bash denial and a
//! filesystem denial teach the model one marker rather than two.

#![forbid(unsafe_code)]

mod containment;

pub use containment::{is_path_under, resolve_now};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsh_fs::WriteFence;
use dsh_sandbox::{SandboxExecutionPolicy, SandboxInvalidRootError, SandboxMode, writable_roots};
use dsh_tools::ToolError;

/// Code for a mutation the sandbox policy refused.
pub const FS_SANDBOX_DENIED: &str = "FS_SANDBOX_DENIED";

/// Resolves the sandbox policy a fence enforces.
///
/// The policy owner resolves each calling session's mode and working directory
/// at every operation boundary, so the fence asks per mutation rather than
/// capturing one mode at mount time. Implement [`FixedPolicy`] for a
/// deployment-wide policy.
pub trait FencePolicySource: Send + Sync + std::fmt::Debug {
    /// The file-effect policy for the operation about to run.
    fn resolve(&self) -> SandboxExecutionPolicy;
}

/// A source that always returns the same policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedPolicy(pub SandboxExecutionPolicy);

impl FencePolicySource for FixedPolicy {
    fn resolve(&self) -> SandboxExecutionPolicy {
        self.0.clone()
    }
}

impl FencePolicySource for SandboxExecutionPolicy {
    fn resolve(&self) -> SandboxExecutionPolicy {
        self.clone()
    }
}

/// The sandbox write fence, mounted on a [`dsh_fs::Fs`] with
/// [`dsh_fs::Fs::with_write_fence`].
#[derive(Clone, Debug)]
pub struct SandboxWriteFence {
    source: Arc<dyn FencePolicySource>,
    escalation_advertised: bool,
}

impl SandboxWriteFence {
    /// Build a fence over one policy source.
    ///
    /// The escalation hint rides a denial only when the tool surface actually
    /// advertises `sandbox_permissions`/`justification`: until it does, a
    /// refusal must not instruct the model to retry with a field the schema does
    /// not accept.
    #[must_use]
    pub fn new(source: Arc<dyn FencePolicySource>) -> Self {
        Self {
            source,
            escalation_advertised: false,
        }
    }

    /// Build a fence over one fixed policy.
    #[must_use]
    pub fn fixed(policy: SandboxExecutionPolicy) -> Self {
        Self::new(Arc::new(FixedPolicy(policy)))
    }

    /// Advertise the one-shot escalation fields, so denials carry the hint.
    #[must_use]
    pub fn with_escalation_advertised(mut self, advertised: bool) -> Self {
        self.escalation_advertised = advertised;
        self
    }
}

impl WriteFence for SandboxWriteFence {
    fn check(&self, display: &str, canonical: &Path) -> Result<PathBuf, ToolError> {
        let policy = self.source.resolve();
        match policy.mode {
            // No confinement: the caller's already-resolved target is mutated.
            SandboxMode::DangerFullAccess => Ok(canonical.to_path_buf()),
            SandboxMode::ReadOnly => Err(denial(display, policy.mode, self.escalation_advertised)),
            SandboxMode::WorkspaceWrite => {
                // Containment on the FRESH canonical path (catches a symlink
                // ancestor swapped since the tool resolved this target), and the
                // mutation delegates with THIS fresh path — never the stale one.
                let fresh = resolve_now(canonical);
                let roots = writable_roots(&policy).map_err(root_error)?;
                let case_sensitive = !cfg!(windows);
                for root in roots {
                    if is_path_under(&fresh, &root, case_sensitive)
                        .map_err(|error| unreadable_root(&fresh, &root, &error))?
                    {
                        return Ok(fresh);
                    }
                }
                Err(denial(display, policy.mode, self.escalation_advertised))
            }
        }
    }
}

/// The provider-level refusal spelling for one mutation.
///
/// The oracle's `fs-sandbox` throws this text and its tool layer rewrites it to
/// the marker; this crate keeps it on the failure's reason (the model-facing
/// message is [`model_facing_denial`]). The path is interpolated verbatim (a
/// template literal in the oracle), so it keeps its raw spelling rather than
/// gaining JSON escapes.
#[must_use]
pub fn denial_message(display: &str, mode: SandboxMode) -> String {
    format!(
        "cannot write \"{display}\": file access denied under {} mode",
        mode.as_str()
    )
}

fn denial(display: &str, mode: SandboxMode, escalation_advertised: bool) -> ToolError {
    // The model-visible text is the shared marker (plus the hint when the
    // composition advertises escalation), exactly as the oracle's tool layer
    // rewrites a `FS_SANDBOX_DENIED`. The provider-level spelling is retained as
    // the user-facing reason so the refused path and mode stay auditable.
    let mut error = ToolError::new(
        FS_SANDBOX_DENIED,
        model_facing_denial(mode.as_str(), escalation_advertised),
    );
    error.reason = Some(denial_message(display, mode));
    error
}

/// The model-facing text for a `FS_SANDBOX_DENIED` refusal: the shared marker
/// line, plus the same-turn escalation hint when the composition advertises the
/// escalation fields.
///
/// The vocabulary lives in `dsh-permissions` (the oracle keeps it in
/// `dsh-sandbox`); this projection reuses it so a bash denial and a filesystem
/// denial teach the model one marker rather than two.
#[must_use]
pub fn model_facing_denial(mode: &str, escalation_advertised: bool) -> String {
    let marker = dsh_permissions::sandbox_denial_marker(mode);
    if escalation_advertised {
        format!(
            "{marker}\n{}",
            dsh_permissions::escalation_hint_marker("operation")
        )
    } else {
        marker
    }
}

fn root_error(error: SandboxInvalidRootError) -> ToolError {
    ToolError::new(error.code, error.message)
}

fn unreadable_root(path: &Path, root: &Path, error: &std::io::Error) -> ToolError {
    ToolError::new(
        "FS_PERMISSION_DENIED",
        format!(
            "cannot inspect {} while checking the writable root {}: {error}",
            dsh_sandbox::json_string(&path.to_string_lossy()),
            dsh_sandbox::json_string(&root.to_string_lossy())
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_fs::Fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().expect("workspace")
    }

    fn fs_with(policy: SandboxExecutionPolicy) -> (Fs, tempfile::TempDir) {
        let workspace = workspace();
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_write_fence(Arc::new(SandboxWriteFence::fixed(policy)));
        (fs, workspace)
    }

    #[test]
    fn the_denial_text_is_the_oracle_text() {
        assert_eq!(
            denial_message("notes.txt", SandboxMode::ReadOnly),
            "cannot write \"notes.txt\": file access denied under read-only mode"
        );
        assert_eq!(
            denial_message("/tmp/x", SandboxMode::WorkspaceWrite),
            "cannot write \"/tmp/x\": file access denied under workspace-write mode"
        );
        assert_eq!(FS_SANDBOX_DENIED, "FS_SANDBOX_DENIED");
    }

    #[test]
    fn the_model_facing_marker_and_hint_are_the_shared_vocabulary() {
        assert_eq!(
            model_facing_denial("read-only", false),
            "[sandbox: file access denied under read-only mode]"
        );
        assert_eq!(
            model_facing_denial("workspace-write", false),
            "[sandbox: file access denied under workspace-write mode]"
        );
        assert_eq!(
            model_facing_denial("workspace-write", true),
            "[sandbox: file access denied under workspace-write mode]\n\
             [sandbox: escalation available — retry this exact operation once with \
             sandbox_permissions (the narrowest wider mode that suffices) + justification; the \
             approval prompt asks the user]"
        );
    }

    #[test]
    fn read_only_denies_every_mutation_with_the_structured_code() {
        let (fs, _workspace) = fs_with(SandboxExecutionPolicy::new(
            SandboxMode::ReadOnly,
            std::env::temp_dir(),
        ));
        let target = fs
            .resolve_write("denied.txt")
            .expect_err("read-only denies writes");
        assert_eq!(target.code, FS_SANDBOX_DENIED);
        // The model sees the shared marker, exactly like a bash denial.
        assert_eq!(
            target.message,
            "[sandbox: file access denied under read-only mode]"
        );
        // The provider-level spelling stays auditable on the reason.
        let reason = target.reason.expect("reason");
        assert!(reason.starts_with("cannot write \""), "{reason}");
        assert!(
            reason.ends_with("denied.txt\": file access denied under read-only mode"),
            "{reason}"
        );
    }

    #[test]
    fn an_advertised_escalation_adds_the_hint_to_a_real_denial() {
        let workspace = workspace();
        let fence = SandboxWriteFence::fixed(SandboxExecutionPolicy::new(
            SandboxMode::ReadOnly,
            workspace.path(),
        ))
        .with_escalation_advertised(true);
        let target = workspace.path().join("denied.txt");
        let error = fence
            .check(&target.display().to_string(), &target)
            .expect_err("read-only denies writes");
        assert_eq!(error.code, FS_SANDBOX_DENIED);
        assert_eq!(
            error.message,
            "[sandbox: file access denied under read-only mode]\n\
             [sandbox: escalation available — retry this exact operation once with \
             sandbox_permissions (the narrowest wider mode that suffices) + justification; the \
             approval prompt asks the user]"
        );
    }

    #[test]
    fn workspace_write_permits_the_workspace_and_refuses_outside_the_policy() {
        let workspace = workspace();
        // A real directory the policy does not grant. Not a temp sibling: the
        // platform temp area is itself writable under `workspace-write`.
        let outside = std::env::current_dir().expect("cwd");
        // The filesystem's own writable roots are wider than the sandbox policy:
        // the policy may only NARROW what `dsh-fs` already allows.
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_writable_root(&outside)
            .expect("outside root")
            .with_write_fence(Arc::new(SandboxWriteFence::fixed(
                SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, workspace.path()),
            )));
        let inside = fs.resolve_write("inside.txt").expect("workspace write");
        assert_eq!(
            inside,
            std::fs::canonicalize(workspace.path())
                .expect("canonical")
                .join("inside.txt")
        );
        let error = fs
            .resolve_write(&outside.join("dsh-outside.txt").display().to_string())
            .expect_err("outside the policy");
        assert_eq!(error.code, FS_SANDBOX_DENIED);
        assert!(
            error
                .message
                .contains("file access denied under workspace-write mode")
        );
    }

    #[test]
    fn workspace_write_permits_an_explicit_extra_root_and_a_temp_area() {
        let workspace = workspace();
        let extra = tempfile::tempdir().expect("extra");
        let temp = std::env::temp_dir();
        let mut policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, workspace.path());
        policy
            .additional_writable_roots
            .push(std::fs::canonicalize(extra.path()).expect("canonical"));
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_writable_root(extra.path())
            .expect("extra root")
            .with_writable_root(&temp)
            .expect("temp root")
            .with_write_fence(Arc::new(SandboxWriteFence::fixed(policy)));
        fs.resolve_write(&extra.path().join("granted.txt").display().to_string())
            .expect("extra root");
        fs.resolve_write(&temp.join("dsh-fs-sandbox-temp.txt").display().to_string())
            .expect("temp area");
    }

    #[test]
    fn danger_full_access_mutates_the_caller_target_unfenced() {
        let workspace = workspace();
        let outside = tempfile::tempdir().expect("outside");
        let fence = SandboxWriteFence::fixed(SandboxExecutionPolicy::new(
            SandboxMode::DangerFullAccess,
            workspace.path(),
        ));
        let target = outside.path().join("x.txt");
        assert_eq!(
            fence
                .check(&target.display().to_string(), &target)
                .expect("unfenced"),
            target
        );
        // Mounted on a filesystem, `dsh-fs`'s own root check still applies; the
        // fence adds nothing.
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_write_fence(Arc::new(fence));
        let error = fs
            .resolve_write(&target.display().to_string())
            .expect_err("outside the writable roots");
        assert_eq!(error.code, "FS_PERMISSION_DENIED");
    }

    #[test]
    fn a_policy_source_is_consulted_at_every_mutation() {
        #[derive(Debug)]
        struct Switching {
            calls: AtomicUsize,
            workspace: PathBuf,
        }

        impl FencePolicySource for Switching {
            fn resolve(&self) -> SandboxExecutionPolicy {
                let call = self.calls.fetch_add(1, Ordering::SeqCst);
                SandboxExecutionPolicy::new(
                    if call == 0 {
                        SandboxMode::ReadOnly
                    } else {
                        SandboxMode::WorkspaceWrite
                    },
                    self.workspace.clone(),
                )
            }
        }

        let workspace = workspace();
        let source = Arc::new(Switching {
            calls: AtomicUsize::new(0),
            workspace: workspace.path().to_path_buf(),
        });
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_write_fence(Arc::new(SandboxWriteFence::new(source.clone())));
        assert_eq!(
            fs.resolve_write("first.txt").expect_err("read-only").code,
            FS_SANDBOX_DENIED
        );
        fs.resolve_write("second.txt").expect("workspace write");
        assert_eq!(source.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_invalid_extra_root_is_reported_before_the_mutation() {
        let workspace = workspace();
        let mut policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, workspace.path());
        policy
            .additional_writable_roots
            .push(PathBuf::from("/dsh-missing-grant"));
        let fs = Fs::new(workspace.path())
            .expect("fs")
            .with_write_fence(Arc::new(SandboxWriteFence::fixed(policy)));
        let error = fs.resolve_write("inside.txt").expect_err("invalid root");
        assert_eq!(error.code, dsh_sandbox::SANDBOX_INVALID_ROOT);
        assert!(
            error
                .message
                .starts_with("Invalid additional writable directory \"/dsh-missing-grant\":")
        );
    }
}
