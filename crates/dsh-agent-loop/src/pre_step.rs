//! The additive step-boundary seam.
//!
//! The oracle installs services on the agent loop's `agent/pre-step` event:
//! context compaction is the one this port needs, and it must run after a
//! completed step's usage is known and before the next model request. The loop
//! itself stays unchanged in shape; a [`LoopConfig::pre_step`] hook is the only
//! addition, and an absent hook is a true no-op.
//!
//! [`LoopConfig::pre_step`]: crate::LoopConfig::pre_step

use dsh_session::SessionHandle;
use tokio_util::sync::CancellationToken;

/// One step-boundary observation handed to a [`PreStepHook`].
#[derive(Clone, Copy, Debug)]
pub struct PreStepContext<'a> {
    /// The agent's own shared log.
    ///
    /// A hook that rewrites the log takes [`SessionHandle::snapshot`], edits the
    /// detached artifact, and commits it with [`SessionHandle::replace`]. The
    /// loop is the only writer at this boundary, so the rewrite cannot lose an
    /// append.
    pub session: &'a SessionHandle,
    /// Provider route of the request about to be issued.
    pub provider: &'a str,
    /// Model id of the request about to be issued.
    pub model: &'a str,
    /// Turn the loop is executing.
    pub turn: u64,
    /// Step the loop is about to take (1 for the turn's first request).
    pub step: u32,
    /// Cancellation for the turn.
    pub signal: &'a CancellationToken,
}

/// A service that observes one step boundary before the next model request.
///
/// The oracle logs a failing boundary listener and keeps the turn alive, so the
/// loop ignores a returned error: a boundary service degrades the turn, it does
/// not abort it.
#[async_trait::async_trait]
pub trait PreStepHook: Send + Sync {
    /// Run before the step's request.
    async fn pre_step(&self, context: PreStepContext<'_>) -> Result<(), String>;
}
