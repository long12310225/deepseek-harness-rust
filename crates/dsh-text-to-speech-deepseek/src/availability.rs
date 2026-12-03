//! Synthesis availability derived from the configured DeepSeek credentials.
//!
//! Port of `packages/experimental/text-to-speech-deepseek/src/availability.ts`.
//! No service is contacted: an inspection only reads the credential state.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use dsh_text_to_speech::{
    SynthesisAvailability, SynthesisAvailabilitySource, SynthesisUnavailableReason, Unsubscribe,
};

type Listener = Arc<dyn Fn() + Send + Sync>;
type Listeners = Arc<Mutex<HashMap<u64, Listener>>>;

/// A credential check, rerun whenever a credential may have changed.
pub type Inspect = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<SynthesisAvailability, String>> + Send>>
        + Send
        + Sync,
>;

/// Published credential state. The newest inspection wins, and a stopped source
/// publishes nothing.
pub struct CredentialAvailability {
    current: Mutex<SynthesisAvailability>,
    listeners: Listeners,
    next_listener: AtomicU64,
    round: AtomicU64,
    stopped: AtomicBool,
    inspect: Inspect,
}

impl std::fmt::Debug for CredentialAvailability {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialAvailability")
            .field("stopped", &self.stopped.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl CredentialAvailability {
    /// Start unavailable until the first inspection settles.
    #[must_use]
    pub fn new(inspect: Inspect) -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(SynthesisAvailability::Unavailable {
                reason: SynthesisUnavailableReason::SignInRequired,
            }),
            listeners: Arc::new(Mutex::new(HashMap::new())),
            next_listener: AtomicU64::new(0),
            round: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            inspect,
        })
    }

    /// Inspect the credentials and publish the result; a rejected inspection
    /// publishes `failed`. An inspection a newer one replaced is discarded.
    pub async fn refresh(&self) {
        let round = self.round.fetch_add(1, Ordering::AcqRel) + 1;
        let next = match (self.inspect)().await {
            Ok(state) => state,
            Err(message) => SynthesisAvailability::Failed { message },
        };
        if round != self.round.load(Ordering::Acquire) || self.stopped.load(Ordering::Acquire) {
            return;
        }
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = next;
        let listeners: Vec<Listener> = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for listener in listeners {
            listener();
        }
    }

    /// Stop publishing; inspections still running settle without notifying.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl SynthesisAvailabilitySource for CredentialAvailability {
    fn snapshot(&self) -> SynthesisAvailability {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn subscribe(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = self.next_listener.fetch_add(1, Ordering::AcqRel);
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, listener);
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
        })
    }
}
