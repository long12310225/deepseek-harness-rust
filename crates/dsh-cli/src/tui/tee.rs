//! Live model deltas for the terminal.
//!
//! The agent loop only appends the assembled `assistant/message` event after a
//! model call finishes. To show tokens as they arrive, the terminal wraps the
//! real adapter in a tee that forwards the root session's text and reasoning
//! deltas to the UI while returning every chunk unchanged to the loop.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use async_trait::async_trait;
use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, StreamChunk};
use dsh_types::LlmFailure;
use futures::StreamExt;

/// One update from a background turn.
#[derive(Debug)]
pub enum UiEvent {
    /// Visible assistant text arrived.
    TextDelta(String),
    /// Reasoning text arrived.
    ReasoningDelta(String),
    /// The turn settled.
    Finished { error: Option<String> },
}

/// An adapter that mirrors the root session's stream to the UI.
pub struct TeeAdapter {
    inner: Arc<dyn LlmAdapter>,
    sender: Sender<UiEvent>,
    root_session: String,
}

impl TeeAdapter {
    /// Wrap an adapter.
    #[must_use]
    pub fn new(inner: Arc<dyn LlmAdapter>, sender: Sender<UiEvent>, root_session: String) -> Self {
        Self {
            inner,
            sender,
            root_session,
        }
    }

    /// Whether a request belongs to the interactive root session.
    fn is_root(&self, options: &GenerateOptions) -> bool {
        options.purpose.as_deref() != Some("compaction")
            && options
                .session_id
                .as_ref()
                .is_some_and(|session| session.as_str() == self.root_session)
    }
}

#[async_trait]
impl LlmAdapter for TeeAdapter {
    fn provider(&self) -> &str {
        self.inner.provider()
    }

    async fn stream(
        &self,
        options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        let mirror = self.is_root(&options);
        let sender = self.sender.clone();
        let stream = self.inner.stream(options).await?;
        Ok(Box::pin(stream.map(move |item| {
            if mirror && let Ok(chunk) = &item {
                match chunk {
                    StreamChunk::TextDelta { text, .. } if !text.is_empty() => {
                        let _ = sender.send(UiEvent::TextDelta(text.clone()));
                    }
                    StreamChunk::ReasoningDelta { text, .. } if !text.is_empty() => {
                        let _ = sender.send(UiEvent::ReasoningDelta(text.clone()));
                    }
                    _ => {}
                }
            }
            item
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::{FinishReason, SessionId, TokenUsage};
    use futures::stream;

    struct Scripted;

    #[async_trait]
    impl LlmAdapter for Scripted {
        fn provider(&self) -> &str {
            "scripted"
        }

        async fn stream(
            &self,
            _options: GenerateOptions,
        ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
            let chunks = vec![
                Ok(StreamChunk::TextDelta {
                    index: 0,
                    text: "hello".to_owned(),
                }),
                Ok(StreamChunk::ReasoningDelta {
                    index: 1,
                    text: "think".to_owned(),
                }),
                Ok(StreamChunk::Usage {
                    usage: TokenUsage {
                        input_tokens: 1,
                        output_tokens: 2,
                        ..TokenUsage::default()
                    },
                }),
                Ok(StreamChunk::Finish {
                    reason: FinishReason::Stop,
                    replay_state: None,
                }),
            ];
            Ok(Box::pin(stream::iter(chunks)))
        }
    }

    fn options(session: &str, purpose: Option<&str>) -> GenerateOptions {
        let mut options = GenerateOptions::new("scripted", "model", Vec::new());
        options.session_id = Some(SessionId::new(session.to_owned()));
        options.purpose = purpose.map(str::to_owned);
        options
    }

    #[tokio::test]
    async fn forwards_root_text_and_reasoning_only() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tee = TeeAdapter::new(Arc::new(Scripted), tx.clone(), "root".to_owned());
        let mut stream = tee.stream(options("root", None)).await.expect("stream");
        let mut seen = Vec::new();
        while let Some(item) = stream.next().await {
            item.expect("chunk");
            while let Ok(event) = rx.try_recv() {
                seen.push(match event {
                    UiEvent::TextDelta(text) => format!("text:{text}"),
                    UiEvent::ReasoningDelta(text) => format!("reason:{text}"),
                    UiEvent::Finished { .. } => "done".to_owned(),
                });
            }
        }
        assert_eq!(
            seen,
            vec!["text:hello".to_owned(), "reason:think".to_owned()]
        );
    }

    #[tokio::test]
    async fn ignores_child_and_compaction_requests() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tee = TeeAdapter::new(Arc::new(Scripted), tx, "root".to_owned());
        for options in [options("child", None), options("root", Some("compaction"))] {
            let mut stream = tee.stream(options).await.expect("stream");
            while let Some(item) = stream.next().await {
                item.expect("chunk");
            }
        }
        assert!(rx.try_recv().is_err());
    }
}
