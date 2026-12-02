//! The `revoked` signal a released request credential carries.
//!
//! Port of the oracle's `AbortSignal` half of `AccountRequestCredential`: the
//! account service aborts the signal of the sign-in it signs out of, after
//! `deepseek-account/signed-out` listeners have run, so every request that
//! carries the token can end. A sign-out swaps in a fresh signal, so a later
//! credential is never withdrawn by an earlier sign-out.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

#[derive(Debug, Default)]
struct RevocationInner {
    revoked: AtomicBool,
    notify: Notify,
}

/// One sign-in generation's withdrawal signal, cheap to clone and share.
///
/// Two signals are equal only when they are the same generation, so a caller can
/// tell a replaced credential's signal from the current one.
#[derive(Clone, Debug, Default)]
pub struct RevocationSignal {
    inner: Arc<RevocationInner>,
}

impl PartialEq for RevocationSignal {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for RevocationSignal {}

impl RevocationSignal {
    /// A signal that is not revoked.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the credential this signal guards was withdrawn.
    #[must_use]
    pub fn is_revoked(&self) -> bool {
        self.inner.revoked.load(Ordering::Acquire)
    }

    /// Withdraw every credential carrying this signal. Idempotent.
    pub fn revoke(&self) {
        self.inner.revoked.store(true, Ordering::Release);
        self.inner.notify.notify_waiters();
    }

    /// Wait until this signal is revoked; returns immediately when it already is.
    pub async fn revoked(&self) {
        loop {
            if self.is_revoked() {
                return;
            }
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            // Register before the second read, so a revoke between the read and
            // the await cannot be missed.
            notified.as_mut().enable();
            if self.is_revoked() {
                return;
            }
            notified.await;
        }
    }
}
