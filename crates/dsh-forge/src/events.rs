//! Announcements of provider and review changes.
//!
//! Ports the `forge/providers-changed` and `forge/review-changed` announcements
//! of `ForgeService`. Listeners are synchronous and a panicking listener is
//! contained, as the oracle logs and continues.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use crate::types::{ChangeRequestRef, Forge, ForgeReviewWriteKind};

/// A review change the host accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ForgeReviewChange {
    /// A write to threads or the pending review.
    Write {
        /// The write kind token (`reply`, `resolve`, ...).
        write: String,
        /// Head commit the change was made against.
        head_sha: String,
    },
    /// A submitted review.
    Submit {
        /// Head commit.
        head_sha: String,
    },
    /// A viewed mark.
    Viewed {
        /// Repository-relative path.
        path: String,
        /// Whether the file is viewed.
        viewed: bool,
        /// Head commit.
        head_sha: String,
    },
}

/// One forge announcement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ForgeEvent {
    /// A provider was registered, replaced, or withdrawn.
    ProvidersChanged {
        /// Family whose provider changed.
        forge: Forge,
    },
    /// A review write, submission, or viewed mark was accepted.
    ReviewChanged {
        /// Change request.
        #[serde(rename = "ref")]
        reference: ChangeRequestRef,
        /// The accepted change.
        change: ForgeReviewChange,
    },
}

impl ForgeReviewWriteKind {
    /// The wire token of this write kind.
    #[must_use]
    pub fn token(&self) -> &'static str {
        match self {
            Self::Reply { .. } => "reply",
            Self::Resolve { .. } => "resolve",
            Self::EditComment { .. } => "edit-comment",
            Self::DeleteComment { .. } => "delete-comment",
            Self::AddPending { .. } => "add-pending",
            Self::SubmitPending { .. } => "submit-pending",
            Self::DiscardPending { .. } => "discard-pending",
        }
    }
}

/// One event listener.
pub type ForgeListener = Arc<dyn Fn(&ForgeEvent) + Send + Sync>;
/// The withdrawal handle of one listener.
pub type ForgeUnsubscribe = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Inner {
    listeners: HashMap<u64, ForgeListener>,
    next: AtomicU64,
}

/// The forge announcement channel.
#[derive(Clone, Default)]
pub struct ForgeEvents {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for ForgeEvents {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgeEvents")
            .field(
                "listeners",
                &self
                    .inner
                    .lock()
                    .map(|inner| inner.listeners.len())
                    .unwrap_or(0),
            )
            .finish()
    }
}

impl ForgeEvents {
    /// Subscribe to every announcement.
    pub fn subscribe(&self, listener: ForgeListener) -> ForgeUnsubscribe {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let id = inner.next.fetch_add(1, Ordering::AcqRel);
        inner.listeners.insert(id, listener);
        let events = Arc::clone(&self.inner);
        Box::new(move || {
            events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .listeners
                .remove(&id);
        })
    }

    /// Announce one event to every listener; a panic is contained.
    pub fn announce(&self, event: &ForgeEvent) {
        let listeners: Vec<ForgeListener> = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .listeners
            .values()
            .cloned()
            .collect();
        for listener in listeners {
            let _ = catch_unwind(AssertUnwindSafe(|| listener(event)));
        }
    }
}
