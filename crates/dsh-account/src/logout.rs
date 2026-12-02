//! Bounded, memory-only revocation of a token already removed from local
//! credentials.
//!
//! Port of `packages/account/deepseek-account/src/logout.ts` and
//! `protocol.ts::logoutAccount`. Sign-out removes the local grant first, then
//! asks Platform to end the session with the captured token; remote failures
//! never restore local login, and the retry policy is bounded by configuration:
//! at most `max_retries` additional attempts with delays of `delay * 2^(n-1)`.
//! Pending revocations are not persisted, so a shutdown drops them.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::protocol::PlatformCaller;
use crate::signal::RevocationSignal;

/// Resolved logout retry settings owned by the account service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogoutRetryPolicy {
    /// Additional attempts after the first request fails.
    pub max_retries: usize,
    /// Delay before the first retry; each later delay doubles.
    pub delay: Duration,
    /// Deadline of each request.
    pub request_timeout: Duration,
}

/// Revoke one captured grant without changing local account state.
///
/// Returns after success, exhaustion, or cancellation; the caller never waits on
/// a remote failure to finish signing out beyond this bounded run.
pub async fn revoke_account(
    caller: &PlatformCaller,
    token: &str,
    policy: LogoutRetryPolicy,
    lifetime: &RevocationSignal,
    headers: &BTreeMap<String, String>,
) {
    for attempt in 0..=policy.max_retries {
        if lifetime.is_revoked() {
            return;
        }
        if attempt > 0 {
            let delay = policy.delay.saturating_mul(1_u32 << (attempt - 1).min(16));
            tokio::time::sleep(delay).await;
            if lifetime.is_revoked() {
                return;
            }
        }
        let result = tokio::select! {
            biased;
            () = lifetime.revoked() => return,
            result = tokio::time::timeout(policy.request_timeout, caller.logout(token, headers)) => {
                result.unwrap_or_else(|_elapsed| Err(crate::error::AccountError::new(
                    crate::error::AccountErrorCode::NoResponse,
                )))
            }
        };
        if result.is_ok() {
            return;
        }
        // HTTP, business, and transport failures consume one attempt without
        // restoring credentials.
    }
}
