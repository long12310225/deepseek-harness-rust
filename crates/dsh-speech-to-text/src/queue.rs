//! One serial, bounded transcription queue with idle cleanup.
//!
//! Ports the admission, ordering, cancellation, and idle-reclamation rules of
//! `SenseVoiceWorker`'s `enqueue`: a job waits behind every earlier job, never
//! starts after the caller or provider lifetime is withdrawn, is refused when
//! the pending bound is reached, and the last settled job schedules one
//! cleanup after the idle interval.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Queue bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    /// Most jobs admitted at once, queued or running.
    pub max_pending: usize,
    /// Idle interval before cleanup, or `None` to keep the worker warm.
    pub idle_timeout: Option<Duration>,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            max_pending: 4,
            idle_timeout: Some(Duration::from_secs(300)),
        }
    }
}

/// Why a job was not started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    /// The pending bound is reached.
    #[error("Speech transcription queue is full")]
    Full,
    /// The caller or provider lifetime was withdrawn.
    #[error("Speech transcription was cancelled")]
    Cancelled,
}

/// Idle cleanup run after the last settled job.
pub type IdleCleanup = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

struct Inner {
    config: QueueConfig,
    gate: tokio::sync::Mutex<()>,
    pending: AtomicUsize,
    lifetime: CancellationToken,
    idle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    cleanup: IdleCleanup,
    settled: Notify,
}

/// A serial transcription queue.
#[derive(Clone)]
pub struct SerialQueue {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SerialQueue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SerialQueue")
            .field("config", &self.inner.config)
            .field("pending", &self.inner.pending.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl SerialQueue {
    /// Build a queue over one cleanup action.
    #[must_use]
    pub fn new(config: QueueConfig, cleanup: IdleCleanup) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                gate: tokio::sync::Mutex::new(()),
                pending: AtomicUsize::new(0),
                lifetime: CancellationToken::new(),
                idle: Mutex::new(None),
                cleanup,
                settled: Notify::new(),
            }),
        }
    }

    /// Whether work was refused or the queue was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.inner.lifetime.is_cancelled()
    }

    fn cancel_idle(&self) {
        if let Some(handle) = self
            .inner
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    /// Admit one job and run it after every earlier job.
    ///
    /// # Errors
    ///
    /// [`QueueError::Full`] when the pending bound is reached, or
    /// [`QueueError::Cancelled`] when the caller or lifetime is withdrawn
    /// before the job starts.
    pub async fn enqueue<T, F, Fut>(
        &self,
        caller: &CancellationToken,
        run: F,
    ) -> Result<T, QueueError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<T, QueueError>>,
    {
        if caller.is_cancelled() || self.inner.lifetime.is_cancelled() {
            return Err(QueueError::Cancelled);
        }
        if self.inner.pending.fetch_add(1, Ordering::AcqRel) >= self.inner.config.max_pending {
            self.inner.pending.fetch_sub(1, Ordering::AcqRel);
            return Err(QueueError::Full);
        }
        self.cancel_idle();
        let combined = self.inner.lifetime.child_token();
        let watcher = {
            let combined = combined.clone();
            let caller = caller.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = caller.cancelled() => combined.cancel(),
                    () = combined.cancelled() => {}
                }
            })
        };
        let guard = tokio::select! {
            biased;
            () = combined.cancelled() => {
                watcher.abort();
                self.settle();
                return Err(QueueError::Cancelled);
            }
            guard = self.inner.gate.lock() => guard,
        };
        let result = if combined.is_cancelled() {
            Err(QueueError::Cancelled)
        } else {
            run(combined.clone()).await
        };
        drop(guard);
        combined.cancel();
        watcher.abort();
        self.settle();
        result
    }

    fn settle(&self) {
        let pending = self.inner.pending.fetch_sub(1, Ordering::AcqRel) - 1;
        self.inner.settled.notify_waiters();
        let Some(idle_timeout) = self.inner.config.idle_timeout else {
            return;
        };
        if pending != 0 || self.inner.lifetime.is_cancelled() {
            return;
        }
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(idle_timeout).await;
            if inner.lifetime.is_cancelled() || inner.pending.load(Ordering::Acquire) != 0 {
                return;
            }
            (inner.cleanup)().await;
        });
        *self
            .inner
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    /// Stop admission, remove the idle timer, wait for every admitted job, and
    /// run cleanup once.
    pub async fn dispose(&self) {
        self.inner.lifetime.cancel();
        self.cancel_idle();
        loop {
            let notified = self.inner.settled.notified();
            if self.inner.pending.load(Ordering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
        (self.inner.cleanup)().await;
    }
}
