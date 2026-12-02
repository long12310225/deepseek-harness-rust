//! Deterministic replay adapter for recorded assistant streams.
//!
//! Replay consumes the session `stream` records (packed or individual chunks)
//! and emits the same provider-neutral chunks a live adapter would.

#![forbid(unsafe_code)]

use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, StreamChunk, TimedChunk};
use dsh_types::{LlmFailure, ToolCallId};
use serde_json::Value;
use std::sync::Mutex;

/// Replays one fixed chunk script for every request.
pub struct ReplayAdapter {
    provider: String,
    chunks: Mutex<Vec<Vec<StreamChunk>>>,
}

impl ReplayAdapter {
    /// Build an adapter that replays `chunks` on each request.
    #[must_use]
    pub fn new(provider: impl Into<String>, chunks: Vec<StreamChunk>) -> Self {
        Self {
            provider: provider.into(),
            chunks: Mutex::new(vec![chunks]),
        }
    }

    /// Build an adapter from session `stream` records.
    pub fn from_stream_records(
        provider: impl Into<String>,
        records: &[Value],
    ) -> Result<Self, String> {
        let timed = stream_records_to_chunks(records)?;
        Ok(Self::new(
            provider,
            timed.into_iter().map(|timed| timed.chunk).collect(),
        ))
    }

    /// Build an adapter that consumes one script per request, in reverse order
    /// of the provided list (so the last script is replayed first).
    #[must_use]
    pub fn sequence(provider: impl Into<String>, scripts: Vec<Vec<StreamChunk>>) -> Self {
        Self {
            provider: provider.into(),
            chunks: Mutex::new(scripts),
        }
    }
}

#[async_trait::async_trait]
impl LlmAdapter for ReplayAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        _options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        let chunks = self
            .chunks
            .lock()
            .map(|mut chunks| chunks.pop().unwrap_or_default())
            .unwrap_or_default();
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

/// Decode session `stream` records into timestamped chunks.
pub fn stream_records_to_chunks(records: &[Value]) -> Result<Vec<TimedChunk>, String> {
    let mut output = Vec::new();
    for record in records {
        let kind = record
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "stream record requires type".to_owned())?;
        match kind {
            "chunk" => {
                let time = record
                    .get("time")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "chunk record requires time".to_owned())?;
                let chunk = record
                    .get("chunk")
                    .cloned()
                    .ok_or_else(|| "chunk record requires chunk".to_owned())?;
                let chunk: StreamChunk = serde_json::from_value(chunk)
                    .map_err(|error| format!("invalid stream chunk: {error}"))?;
                output.push(TimedChunk { time, chunk });
            }
            "text-chunks" | "reasoning-chunks" => {
                let time0 = record
                    .get("time0")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "packed record requires time0".to_owned())?;
                let index = record
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "packed record requires index".to_owned())?;
                let texts = record
                    .get("texts")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "packed record requires texts".to_owned())?;
                let gaps = deltas(record)?;
                let mut time = time0;
                for (member, text) in texts.iter().enumerate() {
                    if member > 0 {
                        time += gaps.get(member - 1).copied().unwrap_or(0);
                    }
                    let text = text
                        .as_str()
                        .ok_or_else(|| "packed text member must be a string".to_owned())?;
                    output.push(TimedChunk {
                        time,
                        chunk: if kind == "text-chunks" {
                            StreamChunk::TextDelta {
                                index,
                                text: text.to_owned(),
                            }
                        } else {
                            StreamChunk::ReasoningDelta {
                                index,
                                text: text.to_owned(),
                            }
                        },
                    });
                }
            }
            "tool-call-chunks" => {
                let time0 = record
                    .get("time0")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "packed record requires time0".to_owned())?;
                let index = record
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "packed record requires index".to_owned())?;
                let id = record
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tool-call-chunks requires id".to_owned())?;
                let name = record
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let args = record
                    .get("args")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "tool-call-chunks requires args".to_owned())?;
                let gaps = deltas(record)?;
                let mut time = time0;
                for (member, arg) in args.iter().enumerate() {
                    if member > 0 {
                        time += gaps.get(member - 1).copied().unwrap_or(0);
                    }
                    let arg = arg
                        .as_str()
                        .ok_or_else(|| "tool-call member must be a string".to_owned())?;
                    output.push(TimedChunk {
                        time,
                        chunk: StreamChunk::ToolCallDelta {
                            index,
                            id: ToolCallId::new(id),
                            name: name.clone(),
                            arguments_delta: arg.to_owned(),
                        },
                    });
                }
            }
            other => return Err(format!("unsupported stream record type {other}")),
        }
    }
    Ok(output)
}

fn deltas(record: &Value) -> Result<Vec<u64>, String> {
    record
        .get("dt")
        .and_then(Value::as_array)
        .ok_or_else(|| "packed record requires dt".to_owned())?
        .iter()
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| "dt members must be non-negative integers".to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use serde_json::json;

    #[test]
    fn decodes_packed_text_and_tool_records() {
        let records = vec![
            json!({"type": "text-chunks", "time0": 5, "index": 0, "dt": [1], "texts": ["a", "b"]}),
            json!({"type": "tool-call-chunks", "time0": 7, "index": 1, "dt": [2], "id": "call_1", "name": "bash", "args": ["{", "}"]}),
        ];
        let chunks = stream_records_to_chunks(&records).expect("decodes");
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[1].time, 6);
        assert!(
            matches!(&chunks[3].chunk, StreamChunk::ToolCallDelta { arguments_delta, .. } if arguments_delta == "}")
        );
    }

    #[tokio::test]
    async fn replays_a_fixed_script() {
        let adapter = ReplayAdapter::new(
            "replay",
            vec![StreamChunk::TextDelta {
                index: 0,
                text: "hello".to_owned(),
            }],
        );
        let mut stream = adapter
            .stream(GenerateOptions::new("replay", "m", Vec::new()))
            .await
            .expect("stream");
        let first = stream.next().await.expect("chunk").expect("ok");
        assert!(matches!(first, StreamChunk::TextDelta { text, .. } if text == "hello"));
    }
}
