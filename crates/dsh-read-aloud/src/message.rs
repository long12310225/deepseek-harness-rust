//! Windowed reads of one assistant message from a stored Session log.
//!
//! Ports `message.ts`. The port's in-memory session can be read whole, but a
//! read-aloud listener usually targets the newest reply, so the same windows
//! keep storage calls small on a growing log. [`StoredEvent`] is the small view
//! of a session event the lookup needs; the host adapts the port's events.

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

/// Events read per storage call while searching for a message.
pub const WINDOW: usize = 256;

/// The part of one stored event the lookup needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredEvent {
    /// An assistant message: its identity and text blocks in content order.
    Assistant {
        /// Message identity.
        message_id: String,
        /// Text blocks, in order.
        text: Vec<String>,
    },
    /// Any event that is not an assistant message.
    Other,
}

/// An assistant message's visible text and the sequence of the event holding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredReply {
    /// Event sequence.
    pub seq: u64,
    /// Text blocks joined in order, as the copy action copies them.
    pub markdown: String,
}

/// A storage read failure, including cancellation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ReplyError(pub String);

/// Read access to a Session's stored log.
#[async_trait]
pub trait ReplyLog: Send + Sync {
    /// Read up to `length` events starting at `offset`.
    async fn read(
        &self,
        offset: usize,
        length: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<StoredEvent>, ReplyError>;
}

fn reply_in(events: &[StoredEvent], from: usize, message_id: &str) -> Option<StoredReply> {
    for (index, event) in events.iter().enumerate() {
        let StoredEvent::Assistant {
            message_id: id,
            text,
        } = event
        else {
            continue;
        };
        if id != message_id {
            continue;
        }
        return Some(StoredReply {
            seq: (from + index) as u64,
            markdown: text.join(""),
        });
    }
    None
}

/// Find an assistant message by identity.
///
/// With a known log length the search runs from the newest window backward;
/// otherwise it runs forward until a short window ends the log.
///
/// # Errors
///
/// The storage read or cancellation failure.
pub async fn find_reply(
    log: &dyn ReplyLog,
    message_id: &str,
    length: Option<usize>,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<StoredReply>, ReplyError> {
    if let Some(length) = length {
        let mut stop = length;
        while stop > 0 {
            let from = stop.saturating_sub(WINDOW);
            let events = log.read(from, stop - from, cancellation).await?;
            if let Some(found) = reply_in(&events, from, message_id) {
                return Ok(Some(found));
            }
            stop = from;
        }
        return Ok(None);
    }
    let mut from = 0;
    loop {
        let events = log.read(from, WINDOW, cancellation).await?;
        if let Some(found) = reply_in(&events, from, message_id) {
            return Ok(Some(found));
        }
        if events.len() < WINDOW {
            return Ok(None);
        }
        from = from.saturating_add(WINDOW);
    }
}

/// Read the assistant message stored at one sequence number.
///
/// # Errors
///
/// The storage read or cancellation failure.
pub async fn reply_at(
    log: &dyn ReplyLog,
    message_id: &str,
    seq: u64,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<StoredReply>, ReplyError> {
    let Ok(offset) = usize::try_from(seq) else {
        return Ok(None);
    };
    let events = log.read(offset, 1, cancellation).await?;
    Ok(reply_in(&events, offset, message_id))
}
