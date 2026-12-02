//! The shared log-recorded compaction transaction and its durable events.
//!
//! A successful run appends `compaction/start`, a log-only
//! `compaction/summary`, the replacement `user/message` checkpoint, and
//! `compaction/end`. The bracket is the durable compaction lock: a crash leaves
//! a detectable unmatched start rather than an end that falsely claims success.

use crate::error::{CompactionError, CompactionErrorKind};
use crate::estimate::estimate_message;
use crate::measure::{MeasuredNode, Measurement};
use crate::pairing::{is_system_head, tool_pairing_balanced_after, tool_pairing_balanced_before};
use crate::summarizer::{SummarizationInput, SummaryResult, frame_summary};
use crate::surface::{routed_request, surface_nodes};
use async_trait::async_trait;
use dsh_session::{SessionEvent, SessionStore, SurfaceOp};
use dsh_types::{SessionSeq, ToolSchema};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

/// Result of a successful compaction operation.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionResult {
    /// Stable identity shared by this compaction's durable lifecycle.
    pub compaction_id: String,
    /// Human command that initiated this compaction, when it was manual.
    pub source_command_id: Option<String>,
    /// The seq of the appended `compaction/start` event.
    pub start_seq: u64,
    /// The seq of the appended `compaction/summary` event.
    pub summary_seq: u64,
    /// The seq of the appended `compaction/end` event.
    pub end_seq: u64,
    /// The summary content blocks produced by the backend.
    pub summary: Vec<Value>,
    /// The first and last shadowed surface-node seqs, in surface order.
    pub shadowed_range: (u64, u64),
    /// The seqs of all shadowed surface nodes, in surface order.
    pub shadowed_seqs: Vec<u64>,
    /// Heuristic token price of the shadowed content.
    pub shadowed_token_count: u64,
}

/// Message source carried by a concrete compaction checkpoint.
#[must_use]
pub fn compact_checkpoint_source(compaction_id: &str, source_command_id: Option<&str>) -> Value {
    let mut source = Map::new();
    source.insert(
        "kind".to_owned(),
        Value::String("compact-checkpoint".to_owned()),
    );
    source.insert(
        "compactionId".to_owned(),
        Value::String(compaction_id.to_owned()),
    );
    if let Some(command_id) = source_command_id {
        source.insert(
            "sourceCommandId".to_owned(),
            Value::String(command_id.to_owned()),
        );
    }
    Value::Object(source)
}

/// Whether a persisted message source identifies a compaction checkpoint.
#[must_use]
pub fn is_compact_checkpoint_source(source: &Value) -> bool {
    source.get("kind").and_then(Value::as_str) == Some("compact-checkpoint")
}

/// Which durable bracket owner a transaction uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BracketOwner {
    /// Automatic compaction enclosed in the open turn.
    CurrentTurn,
    /// Standalone manual transaction between turns.
    Standalone,
}

/// Surface relationship that must survive asynchronous summarization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stability {
    /// Every priced surface node must be unchanged.
    WholeSurface,
    /// Only the selected span must remain the same replacement target.
    SelectedSpan,
}

/// Per-transaction options.
pub struct CompactionTransactionOptions {
    /// Bracket owner.
    pub owner: BracketOwner,
    /// Stability rule.
    pub stability: Stability,
    /// Manual command that initiated this transaction.
    pub source_command_id: Option<String>,
    /// Optional durability checkpoint after a successfully closed bracket.
    ///
    /// `Sync` as well as `Send`: the transaction holds these options across the
    /// summarization `await`, so a caller that runs compaction from a spawned
    /// task needs the whole option set to cross threads by reference.
    pub flush: Option<Box<dyn FnMut() -> Result<(), String> + Send + Sync>>,
}

impl CompactionTransactionOptions {
    /// Options for one automatic current-turn transaction.
    #[must_use]
    pub fn automatic(stability: Stability) -> Self {
        Self {
            owner: BracketOwner::CurrentTurn,
            stability,
            source_command_id: None,
            flush: None,
        }
    }

    /// Options for one standalone manual transaction.
    #[must_use]
    pub fn manual(source_command_id: Option<String>) -> Self {
        Self {
            owner: BracketOwner::Standalone,
            stability: Stability::SelectedSpan,
            source_command_id,
            flush: None,
        }
    }
}

/// Open-turn, unmatched-compaction, and latest seed-boundary state.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionEntryState {
    /// The open turn number, when a `turn/start` is unmatched.
    pub open_turn: Option<u64>,
    /// The latest unmatched opening marker, when one is live.
    pub unmatched_compaction_start: Option<(u64, Value)>,
    /// The newest constructor-seed boundary.
    pub latest_end_seed_seq: Option<u64>,
}

/// Durable dependencies a compaction transaction reads.
#[async_trait]
pub trait RegionDependencies: Send + Sync {
    /// Measure the store's pressure and positional surface.
    fn measure(&self, store: &SessionStore) -> Result<Measurement, CompactionError>;
    /// Run one summary call over the prepared input.
    async fn summarize(
        &self,
        input: &SummarizationInput,
        signal: Option<&CancellationToken>,
    ) -> Result<SummaryResult, CompactionError>;
    /// Recover a failed summary by recording a durable input change.
    fn recover(
        &mut self,
        error: &CompactionError,
        store: &mut SessionStore,
        source_event_seqs: &[u64],
        signal: Option<&CancellationToken>,
    ) -> bool;
    /// Price a synthesized replacement message under the fixed heuristic.
    fn estimate_framed_message(&self, content: &[Value]) -> u64;
}

/// One validated inclusive span of current surface positions.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceSelection {
    /// Inclusive first surface seq.
    pub start: SessionSeq,
    /// Inclusive last surface seq.
    pub end: SessionSeq,
    /// Index of `start` in surface order.
    pub start_index: usize,
    /// Index of `end` in surface order.
    pub end_index: usize,
    /// Every shadowed surface seq, in surface order.
    pub shadowed_seqs: Vec<SessionSeq>,
}

/// A selection with its priced snapshot and replay input.
struct PreparedCompaction {
    selection: SurfaceSelection,
    measurement_nodes: Vec<MeasuredNode>,
    selected_nodes: Vec<MeasuredNode>,
    shadowed_token_count: u64,
    shadowed_route_token_count: u64,
    input: SummarizationInput,
}

/// Which stage produced a failure, for the manual failure taxonomy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransactionStage {
    Summary,
    Commit,
}

struct TransactionFailure {
    stage: TransactionStage,
    error: CompactionError,
}

impl TransactionFailure {
    fn summary(error: CompactionError) -> Self {
        Self {
            stage: TransactionStage::Summary,
            error,
        }
    }

    fn commit(error: CompactionError) -> Self {
        Self {
            stage: TransactionStage::Commit,
            error,
        }
    }
}

impl From<CompactionError> for TransactionFailure {
    fn from(error: CompactionError) -> Self {
        Self::summary(error)
    }
}

fn cancelled(signal: Option<&CancellationToken>) -> bool {
    signal.is_some_and(CancellationToken::is_cancelled)
}

fn cancelled_error() -> CompactionError {
    CompactionError::cancelled("compaction was cancelled")
}

/// Run the single compaction transaction over one selected positional span.
///
/// Selection and validation are read-only. Idle/log validation and
/// `compaction/start` are synchronously adjacent, so the durable opening marker
/// is the compaction lock before summarization yields. Every later failure makes
/// exactly one `compaction/end` attempt; a failed close deliberately leaves the
/// unmatched start detectable.
pub async fn compact_surface_region(
    dependencies: &mut dyn RegionDependencies,
    store: &mut SessionStore,
    start: SessionSeq,
    end: SessionSeq,
    options: &mut CompactionTransactionOptions,
    signal: Option<&CancellationToken>,
) -> Result<CompactionResult, CompactionError> {
    let manual = options.owner == BracketOwner::Standalone;
    if manual && cancelled(signal) {
        return Err(CompactionError::cancelled(
            "manual compaction was cancelled",
        ));
    }
    let selection = validate_surface_region(store, start, end)?;
    let entry_state = inspect_entry_state(store);
    assert_compaction_inactive(&entry_state, "compaction")?;

    let owner = match options.owner {
        BracketOwner::Standalone => {
            if entry_state.open_turn.is_some() {
                return Err(CompactionError::busy(
                    "manual compaction: the session already has an open turn",
                ));
            }
            None
        }
        BracketOwner::CurrentTurn => Some(entry_state.open_turn.ok_or_else(|| {
            CompactionError::invalid(
                "compactRegion: no open turn — automatic compaction events must be enclosed in a turn",
            )
        })?),
    };

    let compaction_id = uuid::Uuid::new_v4().to_string();
    let lifecycle = lifecycle_data(&compaction_id, options.source_command_id.as_deref(), owner);
    let start_event = store
        .append("compaction/start", lifecycle.clone(), None, Vec::new())
        .map_err(session_error)?;

    let outcome = run_transaction(
        dependencies,
        store,
        &start_event,
        selection,
        options,
        signal,
        manual,
    )
    .await;

    match outcome {
        Ok(pending) => {
            let end_event = match store.append("compaction/end", lifecycle, None, Vec::new()) {
                Ok(event) => event,
                Err(error) => {
                    let error = session_error(error);
                    return Err(if manual {
                        CompactionError::commit("manual compaction did not commit cleanly")
                    } else {
                        error
                    });
                }
            };
            if let Some(flush) = options.flush.as_mut()
                && let Err(flush_error) = flush()
            {
                return Err(if manual {
                    CompactionError::persistence("manual compaction durability checkpoint failed")
                } else {
                    CompactionError::invalid(format!(
                        "compaction durability checkpoint failed: {flush_error}"
                    ))
                });
            }
            if manual && cancelled(signal) {
                return Err(CompactionError::cancelled(
                    "manual compaction was cancelled",
                ));
            }
            Ok(CompactionResult {
                end_seq: end_event.seq.get(),
                ..pending
            })
        }
        Err(failure) => {
            let close = store.append(
                "compaction/end",
                lifecycle_with_error(&lifecycle, &failure.error.to_string()),
                None,
                Vec::new(),
            );
            if let Err(close_error) = close {
                let close_error = session_error(close_error);
                return Err(if manual {
                    CompactionError::commit("manual compaction did not commit cleanly")
                } else {
                    close_error
                });
            }
            Err(if manual {
                manual_failure(failure.stage, failure.error)
            } else {
                failure.error
            })
        }
    }
}

async fn run_transaction(
    dependencies: &mut dyn RegionDependencies,
    store: &mut SessionStore,
    start_event: &SessionEvent,
    selection: SurfaceSelection,
    options: &CompactionTransactionOptions,
    signal: Option<&CancellationToken>,
    manual: bool,
) -> Result<CompactionResult, TransactionFailure> {
    let mut prepared = prepare_compaction(dependencies, store, selection)?;
    let summary = loop {
        if cancelled(signal) {
            return Err(TransactionFailure::summary(cancelled_error()));
        }
        match dependencies.summarize(&prepared.input, signal).await {
            Ok(result) => break result,
            Err(error) => {
                if cancelled(signal) {
                    return Err(TransactionFailure::summary(error));
                }
                assert_stable(dependencies, store, &prepared, options.stability)?;
                let shadowed: Vec<u64> = prepared
                    .selection
                    .shadowed_seqs
                    .iter()
                    .map(|seq| seq.get())
                    .collect();
                if !dependencies.recover(&error, store, &shadowed, signal) {
                    return Err(TransactionFailure::summary(error));
                }
                let selection = validate_surface_region(
                    store,
                    prepared.selection.start,
                    prepared.selection.end,
                )?;
                prepared = prepare_compaction(dependencies, store, selection)?;
            }
        }
    };

    if manual && cancelled(signal) {
        return Err(TransactionFailure::summary(cancelled_error()));
    }
    assert_stable(dependencies, store, &prepared, options.stability)?;

    let checkpoint = checkpoint_message(
        prepared_compaction_id(start_event),
        options.source_command_id.as_deref(),
        &summary,
    );
    let framed = dependencies.estimate_framed_message(
        checkpoint
            .get("content")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
    );
    if framed >= prepared.shadowed_route_token_count {
        return Err(TransactionFailure::summary(CompactionError::summary(
            format!(
                "summary is not smaller than the shadowed content ({framed} estimated framed \
                 tokens >= {})",
                prepared.shadowed_route_token_count
            ),
        )));
    }

    commit_compaction_body(store, start_event, &prepared, &summary, checkpoint)
        .map_err(TransactionFailure::commit)
}

fn manual_failure(stage: TransactionStage, error: CompactionError) -> CompactionError {
    if stage == TransactionStage::Commit {
        return CompactionError::commit("manual compaction did not commit cleanly");
    }
    if error.kind() == CompactionErrorKind::Changed {
        return CompactionError::changed("the compacted history changed during manual compaction");
    }
    if error.kind() == CompactionErrorKind::Cancelled {
        return error;
    }
    CompactionError::summary("manual compaction could not produce a smaller summary")
}

fn session_error(error: dsh_session::SessionFormatError) -> CompactionError {
    CompactionError::invalid(error.to_string())
}

fn lifecycle_data(
    compaction_id: &str,
    source_command_id: Option<&str>,
    turn: Option<u64>,
) -> Value {
    let mut data = Map::new();
    data.insert(
        "compactionId".to_owned(),
        Value::String(compaction_id.to_owned()),
    );
    if let Some(command_id) = source_command_id {
        data.insert(
            "sourceCommandId".to_owned(),
            Value::String(command_id.to_owned()),
        );
    }
    data.insert(
        "turn".to_owned(),
        turn.map_or(Value::Null, |turn| Value::Number(turn.into())),
    );
    Value::Object(data)
}

fn lifecycle_with_error(lifecycle: &Value, error: &str) -> Value {
    let mut data = lifecycle.as_object().cloned().unwrap_or_default();
    data.insert("error".to_owned(), Value::String(error.to_owned()));
    Value::Object(data)
}

/// Inspect open-turn, unmatched-compaction, and latest seed-boundary state.
#[must_use]
pub fn inspect_entry_state(store: &SessionStore) -> CompactionEntryState {
    let mut open_turn = None;
    let mut open_turn_known = false;
    let mut unmatched_compaction_start = None;
    let mut compaction_entry_known = false;
    let mut latest_end_seed_seq = None;
    for event in store.artifact().events.iter().rev() {
        if latest_end_seed_seq.is_none() && event.event_type == "session/end-seed" {
            latest_end_seed_seq = Some(event.seq.get());
        }
        if !compaction_entry_known {
            if event.event_type == "compaction/start" {
                unmatched_compaction_start = Some((event.seq.get(), event.data.clone()));
                compaction_entry_known = true;
            } else if event.event_type == "compaction/end" {
                compaction_entry_known = true;
            }
        }
        if !open_turn_known {
            if event.event_type == "turn/start" {
                open_turn = event.data.get("turn").and_then(Value::as_u64);
                open_turn_known = true;
            } else if event.event_type == "turn/end" {
                open_turn_known = true;
            }
        }
        if open_turn_known && compaction_entry_known && latest_end_seed_seq.is_some() {
            break;
        }
    }
    CompactionEntryState {
        open_turn,
        unmatched_compaction_start,
        latest_end_seed_seq,
    }
}

/// Reject a durable unmatched compaction marker unless a later seed boundary
/// proves that its owner belongs to an earlier session lifecycle.
pub fn assert_compaction_inactive(
    state: &CompactionEntryState,
    stage: &str,
) -> Result<(), CompactionError> {
    let Some((start_seq, _)) = &state.unmatched_compaction_start else {
        return Ok(());
    };
    if state
        .latest_end_seed_seq
        .is_some_and(|seed_seq| seed_seq > *start_seq)
    {
        return Ok(());
    }
    Err(CompactionError::busy(format!(
        "{stage}: compaction already in progress; the session compaction lock is already active"
    )))
}

/// Recheck the durable compaction lock after an asynchronous policy decision.
pub fn assert_no_active_compaction(
    store: &SessionStore,
    stage: &str,
) -> Result<(), CompactionError> {
    assert_compaction_inactive(&inspect_entry_state(store), stage)
}

/// Validate one requested surface-position span before asynchronous work begins.
pub fn validate_surface_region(
    store: &SessionStore,
    start: SessionSeq,
    end: SessionSeq,
) -> Result<SurfaceSelection, CompactionError> {
    let nodes = surface_nodes(store)?;
    let start_index = nodes.iter().position(|seq| *seq == start).ok_or_else(|| {
        CompactionError::invalid(format!(
            "compactRegion: start seq {start} not found in surface"
        ))
    })?;
    let end_index = nodes.iter().position(|seq| *seq == end).ok_or_else(|| {
        CompactionError::invalid(format!("compactRegion: end seq {end} not found in surface"))
    })?;
    if start_index > end_index {
        return Err(CompactionError::invalid(format!(
            "compactRegion: start seq {start} (position {start_index}) is after end seq {end} \
             (position {end_index}) on the surface"
        )));
    }
    if start_index == 0 && is_system_head(store, nodes[0]) {
        return Err(CompactionError::invalid(
            "compactRegion: the selected range includes the protected initial system message",
        ));
    }
    if !tool_pairing_balanced_before(store, nodes[start_index])? {
        return Err(CompactionError::invalid(format!(
            "compactRegion: start seq {start} is not a balanced boundary (would split a step's \
             tool-call/result pair)"
        )));
    }
    if !tool_pairing_balanced_after(store, nodes[end_index])? {
        return Err(CompactionError::invalid(format!(
            "compactRegion: end seq {end} is not a balanced boundary (would split a step, or the \
             step is still open)"
        )));
    }
    Ok(SurfaceSelection {
        start,
        end,
        start_index,
        end_index,
        shadowed_seqs: nodes[start_index..=end_index].to_vec(),
    })
}

fn prepare_compaction(
    dependencies: &dyn RegionDependencies,
    store: &SessionStore,
    selection: SurfaceSelection,
) -> Result<PreparedCompaction, CompactionError> {
    let measurement = dependencies.measure(store)?;
    let selected_nodes: Vec<MeasuredNode> = measurement
        .nodes
        .get(selection.start_index..=selection.end_index)
        .unwrap_or(&[])
        .to_vec();
    if selected_nodes.len() != selection.shadowed_seqs.len()
        || selected_nodes
            .iter()
            .zip(selection.shadowed_seqs.iter())
            .any(|(node, seq)| node.seq != *seq)
    {
        return Err(CompactionError::changed(
            "compaction: selected surface changed before summarization began",
        ));
    }
    let shadowed_token_count: u64 = selected_nodes
        .iter()
        .map(|node| node.heuristic_tokens)
        .sum();
    let shadowed_route_token_count: u64 = selected_nodes.iter().map(|node| node.tokens).sum();
    let input = build_summarization_input(store, &selection.shadowed_seqs)?;
    Ok(PreparedCompaction {
        selection,
        measurement_nodes: measurement.nodes,
        selected_nodes,
        shadowed_token_count,
        shadowed_route_token_count,
        input,
    })
}

/// Reconstruct the last routed request's cacheable prefix for the shadowed region.
///
/// Durable `image/offload` decisions are message projections, so the replayed
/// input carries the same offloaded marks the next request would send.
pub fn build_summarization_input(
    store: &SessionStore,
    shadowed_seqs: &[SessionSeq],
) -> Result<SummarizationInput, CompactionError> {
    let header = routed_request(store);
    let projected = crate::image_offload::project_image_offloads(store)?;
    let nodes = surface_nodes(store)?;
    let mut messages = Vec::new();
    if let Some(head) = nodes.first()
        && is_system_head(store, *head)
        && let Some(message) = projected.get(&head.get())
    {
        messages.push(parse_message(message)?);
    }
    for seq in shadowed_seqs {
        if let Some(message) = projected.get(&seq.get()) {
            messages.push(parse_message(message)?);
        }
    }
    let tools = match header.and_then(|header| header.tools) {
        None | Some(Value::Null) => None,
        Some(value) => {
            let tools: Vec<ToolSchema> = serde_json::from_value(value).map_err(|error| {
                CompactionError::invalid(format!("compaction: invalid request tools: {error}"))
            })?;
            Some(tools)
        }
    };
    Ok(SummarizationInput { tools, messages })
}

fn parse_message(value: &Value) -> Result<dsh_types::Message, CompactionError> {
    serde_json::from_value::<dsh_types::Message>(value.clone()).map_err(|error| {
        CompactionError::invalid(format!(
            "compaction: projected message is not valid: {error}"
        ))
    })
}

fn checkpoint_message(
    compaction_id: &str,
    source_command_id: Option<&str>,
    summary: &SummaryResult,
) -> Value {
    json!({
        "role": "user",
        "id": uuid::Uuid::new_v4().to_string(),
        "content": frame_summary(&summary.summary),
        "source": compact_checkpoint_source(compaction_id, source_command_id),
    })
}

fn commit_compaction_body(
    store: &mut SessionStore,
    start_event: &SessionEvent,
    prepared: &PreparedCompaction,
    summary: &SummaryResult,
    checkpoint_message: Value,
) -> Result<CompactionResult, CompactionError> {
    let compaction_id = prepared_compaction_id(start_event).to_owned();
    let source_command_id = start_event
        .data
        .get("sourceCommandId")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut data = Map::new();
    data.insert(
        "compactionId".to_owned(),
        Value::String(compaction_id.clone()),
    );
    if let Some(command_id) = source_command_id.as_deref() {
        data.insert(
            "sourceCommandId".to_owned(),
            Value::String(command_id.to_owned()),
        );
    }
    data.insert("summary".to_owned(), Value::Array(summary.summary.clone()));
    if summary.llm_stream_call {
        data.insert(
            "rawOutput".to_owned(),
            Value::Array(summary.raw_output.clone()),
        );
        data.insert("llmStreamCall".to_owned(), Value::Bool(true));
    } else if !summary.raw_output.is_empty() {
        data.insert(
            "rawOutput".to_owned(),
            Value::Array(summary.raw_output.clone()),
        );
    }
    data.insert(
        "shadowedRange".to_owned(),
        json!({
            "start": prepared.selection.start.get(),
            "end": prepared.selection.end.get(),
        }),
    );
    data.insert(
        "shadowedSeqs".to_owned(),
        Value::Array(
            prepared
                .selection
                .shadowed_seqs
                .iter()
                .map(|seq| Value::Number(seq.get().into()))
                .collect(),
        ),
    );
    data.insert(
        "shadowedTokenCount".to_owned(),
        Value::Number(prepared.shadowed_token_count.into()),
    );
    data.insert(
        "provider".to_owned(),
        Value::String(summary.provider.clone()),
    );
    data.insert("model".to_owned(), Value::String(summary.model.clone()));
    if let Some(max_tokens) = summary.max_tokens {
        data.insert("maxTokens".to_owned(), Value::Number(max_tokens.into()));
    }
    if let Some(usage) = summary.usage {
        data.insert(
            "usage".to_owned(),
            serde_json::to_value(usage).unwrap_or(Value::Null),
        );
    }
    let summary_event = store
        .append("compaction/summary", Value::Object(data), None, Vec::new())
        .map_err(session_error)?;

    let mut sources = vec![start_event.seq.get(), summary_event.seq.get()];
    sources.extend(prepared.selection.shadowed_seqs.iter().map(|seq| seq.get()));
    store
        .append(
            "user/message",
            checkpoint_message,
            Some(SurfaceOp::Replace {
                start: prepared.selection.start,
                end: prepared.selection.end,
            }),
            sources,
        )
        .map_err(session_error)?;

    Ok(CompactionResult {
        compaction_id,
        source_command_id,
        start_seq: start_event.seq.get(),
        summary_seq: summary_event.seq.get(),
        end_seq: 0,
        summary: summary.summary.clone(),
        shadowed_range: (prepared.selection.start.get(), prepared.selection.end.get()),
        shadowed_seqs: prepared
            .selection
            .shadowed_seqs
            .iter()
            .map(|seq| seq.get())
            .collect(),
        shadowed_token_count: prepared.shadowed_token_count,
    })
}

fn prepared_compaction_id(start_event: &SessionEvent) -> &str {
    start_event
        .data
        .get("compactionId")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn assert_stable(
    dependencies: &dyn RegionDependencies,
    store: &SessionStore,
    prepared: &PreparedCompaction,
    stability: Stability,
) -> Result<(), CompactionError> {
    match stability {
        Stability::WholeSurface => {
            let current = dependencies.measure(store)?;
            if current.nodes != prepared.measurement_nodes {
                return Err(CompactionError::changed(
                    "compaction: session surface changed during summarization",
                ));
            }
            Ok(())
        }
        Stability::SelectedSpan => {
            let current =
                validate_surface_region(store, prepared.selection.start, prepared.selection.end)
                    .map_err(|_| {
                        CompactionError::changed(
                            "compaction: the selected span is no longer a valid replacement target",
                        )
                    })?;
            if current.shadowed_seqs != prepared.selection.shadowed_seqs {
                return Err(CompactionError::changed(
                    "compaction: the selected span changed during summarization",
                ));
            }
            let measured = dependencies.measure(store)?;
            let current_nodes: Vec<MeasuredNode> = measured
                .nodes
                .get(current.start_index..=current.end_index)
                .unwrap_or(&[])
                .to_vec();
            if current_nodes != prepared.selected_nodes {
                return Err(CompactionError::changed(
                    "compaction: the selected span was rewritten during summarization",
                ));
            }
            Ok(())
        }
    }
}

/// Price one synthesized replacement message under the fixed heuristic.
#[must_use]
pub fn estimate_framed_message(content: &[Value]) -> u64 {
    estimate_message("user", content)
}
