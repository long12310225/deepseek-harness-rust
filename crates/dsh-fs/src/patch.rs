//! Model-facing `apply_patch`: parse a Codex-style patch, preflight every
//! operation, then commit sequentially with truthful partial results.

use crate::patch_parse::{HunkFailure, PatchHunk, PatchOperation, apply_hunks, parse_patch};
use crate::{FsTarget, invalid_arguments, text, text_output};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug)]
struct OperationRecord {
    index: usize,
    kind: &'static str,
    path: String,
    destination: Option<String>,
    patch_line: usize,
}

impl OperationRecord {
    fn labelled(&self) -> String {
        format!(
            "- operation {} ({} {}, patch line {})",
            self.index + 1,
            self.kind,
            self.path,
            self.patch_line
        )
    }
}

#[derive(Clone, Debug)]
struct FileChange {
    path: String,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Clone, Debug)]
struct PatchFailure {
    code: String,
    message: String,
    hunk_line: Option<usize>,
}

impl PatchFailure {
    fn from_error(error: ToolError) -> Self {
        Self {
            code: error.code,
            message: error.message,
            hunk_line: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Refusal {
    operation: OperationRecord,
    failure: PatchFailure,
}

enum PlannedKind {
    Add {
        content: String,
    },
    Update {
        hunks: Vec<PatchHunk>,
    },
    Delete,
    Move {
        destination: FsTarget,
        hunks: Vec<PatchHunk>,
    },
}

struct PlannedOperation {
    record: OperationRecord,
    target: FsTarget,
    kind: PlannedKind,
}

#[derive(Clone, Debug)]
struct SimulatedFile {
    exists: bool,
    is_file: bool,
    content: Option<String>,
}

struct Preflight {
    states: HashMap<PathBuf, SimulatedFile>,
}

impl Preflight {
    fn new() -> Self {
        Self {
            states: HashMap::new(),
        }
    }

    fn state(&mut self, target: &FsTarget) -> SimulatedFile {
        if let Some(state) = self.states.get(&target.canonical) {
            return state.clone();
        }
        let (exists, is_file) = match std::fs::metadata(&target.canonical) {
            Ok(metadata) => (true, metadata.is_file()),
            Err(_) => (false, false),
        };
        let state = SimulatedFile {
            exists,
            is_file,
            content: None,
        };
        self.states.insert(target.canonical.clone(), state.clone());
        state
    }

    fn publish(&mut self, target: &FsTarget, content: Option<String>) {
        self.states.insert(
            target.canonical.clone(),
            SimulatedFile {
                exists: content.is_some(),
                is_file: content.is_some(),
                content,
            },
        );
    }

    fn regular(state: &SimulatedFile, target: &FsTarget) -> Result<(), PatchFailure> {
        if state.exists && !state.is_file {
            return Err(PatchFailure {
                code: "FS_NOT_REGULAR_FILE".to_owned(),
                message: format!(
                    "cannot modify \"{}\": not a regular file",
                    target.display.display()
                ),
                hunk_line: None,
            });
        }
        Ok(())
    }

    fn source(state: &SimulatedFile, target: &FsTarget, kind: &str) -> Result<(), PatchFailure> {
        if !state.exists {
            return Err(PatchFailure {
                code: "FS_NOT_FOUND".to_owned(),
                message: format!("cannot {kind} \"{}\": not found", target.display.display()),
                hunk_line: None,
            });
        }
        Self::regular(state, target)
    }

    fn destination(state: &SimulatedFile, target: &FsTarget) -> Result<(), PatchFailure> {
        if state.exists && !state.is_file {
            return Err(PatchFailure {
                code: "FS_NOT_REGULAR_FILE".to_owned(),
                message: format!(
                    "cannot modify \"{}\": not a regular file",
                    target.display.display()
                ),
                hunk_line: None,
            });
        }
        Ok(())
    }

    fn content(&mut self, target: &FsTarget) -> Result<String, PatchFailure> {
        if let Some(state) = self.states.get(&target.canonical) {
            if let Some(content) = &state.content {
                return Ok(content.clone());
            }
        }
        let text = text::read_whole_text(target, "read").map_err(PatchFailure::from_error)?;
        if text.contains('\0') {
            return Err(PatchFailure {
                code: "FS_NOT_TEXT".to_owned(),
                message: format!("cannot patch \"{}\": binary file", target.display.display()),
                hunk_line: None,
            });
        }
        let content = text::normalize_line_endings(&text);
        if let Some(state) = self.states.get_mut(&target.canonical) {
            state.content = Some(content.clone());
        }
        Ok(content)
    }

    fn apply(
        target: &FsTarget,
        content: &str,
        hunks: &[PatchHunk],
    ) -> Result<String, PatchFailure> {
        apply_hunks(content, hunks).map_err(|failure| mismatch_failure(target, &failure, true))
    }

    fn simulate(&mut self, operation: &PlannedOperation) -> Result<(), PatchFailure> {
        let target = &operation.target;
        if let PlannedKind::Move { destination, .. } = &operation.kind {
            if target.canonical == destination.canonical {
                return Err(PatchFailure {
                    code: "FS_SAME_TARGET".to_owned(),
                    message: format!("cannot move \"{}\" to itself", target.display.display()),
                    hunk_line: None,
                });
            }
        }
        if matches!(
            operation.kind,
            PlannedKind::Delete | PlannedKind::Move { .. }
        ) {
            let kind = if matches!(operation.kind, PlannedKind::Delete) {
                "delete"
            } else {
                "move"
            };
            if let Ok(metadata) = std::fs::symlink_metadata(&target.display) {
                if metadata.file_type().is_symlink() {
                    return Err(PatchFailure {
                        code: "PATCH_SYMLINK_SOURCE".to_owned(),
                        message: format!(
                            "cannot {kind} \"{}\": path is a symbolic link — operate on its target path instead",
                            target.display.display()
                        ),
                        hunk_line: None,
                    });
                }
            }
        }
        match &operation.kind {
            PlannedKind::Add { content } => {
                let state = self.state(target);
                Self::destination(&state, target)?;
                self.publish(target, Some(content.clone()));
                Ok(())
            }
            PlannedKind::Delete => {
                let state = self.state(target);
                Self::source(&state, target, "delete")?;
                self.publish(target, None);
                Ok(())
            }
            PlannedKind::Update { hunks } => {
                let state = self.state(target);
                Self::source(&state, target, "edit")?;
                let content = self.content(target)?;
                let after = Self::apply(target, &content, hunks)?;
                self.publish(target, Some(after));
                Ok(())
            }
            PlannedKind::Move { destination, hunks } => {
                let state = self.state(target);
                Self::source(&state, target, "move")?;
                let destination_state = self.state(destination);
                Self::destination(&destination_state, destination)?;
                let content = self.content(target)?;
                let after = Self::apply(target, &content, hunks)?;
                self.publish(destination, Some(after));
                self.publish(target, None);
                Ok(())
            }
        }
    }
}

fn mismatch_failure(target: &FsTarget, failure: &HunkFailure, with_preview: bool) -> PatchFailure {
    let stage = failure.stage.as_str();
    let detail = if with_preview {
        let first = failure.pattern.first().cloned().unwrap_or_default();
        let characters: Vec<char> = first.chars().collect();
        let preview = if characters.len() > 80 {
            format!("{}…", characters[..80].iter().collect::<String>())
        } else {
            first
        };
        format!(
            "cannot patch \"{}\": hunk at patch line {} ({stage}) does not match — {preview}",
            target.display.display(),
            failure.hunk_line_number
        )
    } else {
        format!(
            "cannot patch \"{}\": hunk at patch line {} ({stage}) does not match",
            target.display.display(),
            failure.hunk_line_number
        )
    };
    PatchFailure {
        code: "FS_PATCH_MISMATCH".to_owned(),
        message: detail,
        hunk_line: Some(failure.hunk_line_number),
    }
}

#[derive(Clone, Debug)]
enum Outcome {
    Completed {
        operation: OperationRecord,
        changes: Vec<FileChange>,
    },
    Failed {
        operation: OperationRecord,
        failure: PatchFailure,
        changes: Vec<FileChange>,
    },
    Skipped {
        operation: OperationRecord,
    },
}

impl Outcome {
    fn operation(&self) -> &OperationRecord {
        match self {
            Self::Completed { operation, .. }
            | Self::Failed { operation, .. }
            | Self::Skipped { operation } => operation,
        }
    }

    fn changes(&self) -> &[FileChange] {
        match self {
            Self::Completed { changes, .. } | Self::Failed { changes, .. } => changes,
            Self::Skipped { .. } => &[],
        }
    }

    fn status(&self) -> &'static str {
        match self {
            Self::Completed { .. } => "completed",
            Self::Failed { .. } => "failed",
            Self::Skipped { .. } => "skipped",
        }
    }
}

struct CommitReport {
    outcomes: Vec<Outcome>,
    cancelled: bool,
}

impl CommitReport {
    fn stopped(&self) -> bool {
        self.cancelled
            || self
                .outcomes
                .iter()
                .any(|outcome| !matches!(outcome, Outcome::Completed { .. }))
    }

    fn affected_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = Vec::new();
        for outcome in &self.outcomes {
            for change in outcome.changes() {
                if !paths.contains(&change.path) {
                    paths.push(change.path.clone());
                }
            }
        }
        paths
    }
}

fn completed_lines(outcomes: &[Outcome]) -> Vec<String> {
    ["add", "update", "delete"]
        .into_iter()
        .flat_map(|kind| {
            outcomes
                .iter()
                .filter(move |outcome| {
                    matches!(outcome, Outcome::Completed { operation, .. }
                        if (if operation.kind == "move" { "update" } else { operation.kind }) == kind)
                })
                .map(move |outcome| {
                    let operation = outcome.operation();
                    let path = operation.destination.as_deref().unwrap_or(&operation.path);
                    let marker = match kind {
                        "add" => "A",
                        "delete" => "D",
                        _ => "M",
                    };
                    format!("{marker} {path}")
                })
        })
        .collect()
}

fn render_patch(report: &CommitReport) -> String {
    if !report.stopped() {
        if report.outcomes.is_empty() {
            return "Success. No operations in patch.".to_owned();
        }
        return std::iter::once("Success. Updated the following files:".to_owned())
            .chain(completed_lines(&report.outcomes))
            .collect::<Vec<_>>()
            .join("\n");
    }
    let completed = report
        .outcomes
        .iter()
        .filter(|outcome| matches!(outcome, Outcome::Completed { .. }))
        .count();
    let mut lines = vec![format!(
        "Patch stopped after {completed} of {} operations.",
        report.outcomes.len()
    )];
    if completed > 0 {
        lines.push("Completed:".to_owned());
        lines.extend(completed_lines(&report.outcomes));
    }
    for (status, title) in [
        ("failed", "Failed:"),
        ("unknown", "Outcome unknown:"),
        ("skipped", "Not executed:"),
    ] {
        let matching: Vec<&Outcome> = report
            .outcomes
            .iter()
            .filter(|outcome| outcome.status() == status)
            .collect();
        if matching.is_empty() {
            continue;
        }
        lines.push(title.to_owned());
        for outcome in matching {
            let operation = outcome.operation();
            let label = format!(
                "- operation {} ({} {}",
                operation.index + 1,
                operation.kind,
                operation.path
            );
            if status == "skipped" {
                lines.push(format!("{label})"));
                continue;
            }
            let destination = operation
                .destination
                .as_ref()
                .map(|destination| format!(" -> {destination}"))
                .unwrap_or_default();
            let failure = match outcome {
                Outcome::Failed { failure, .. } => failure,
                _ => continue,
            };
            lines.push(format!(
                "{label}{destination}, patch line {}): {}",
                operation.patch_line, failure.message
            ));
            if status == "failed" && operation.kind == "move" && !outcome.changes().is_empty() {
                lines.push(format!(
                    "  destination {} was written; source {} remains",
                    operation.destination.as_deref().unwrap_or_default(),
                    operation.path
                ));
            }
        }
    }
    lines.join("\n")
}

fn outcome_value(outcome: &Outcome) -> Value {
    let operation = outcome.operation();
    let mut object = Map::new();
    object.insert("index".to_owned(), json!(operation.index));
    object.insert("kind".to_owned(), json!(operation.kind));
    object.insert("path".to_owned(), json!(operation.path));
    if let Some(destination) = &operation.destination {
        object.insert("destination".to_owned(), json!(destination));
    }
    object.insert("patchLine".to_owned(), json!(operation.patch_line));
    object.insert("status".to_owned(), json!(outcome.status()));
    if let Outcome::Failed { failure, .. } = outcome {
        object.insert("code".to_owned(), json!(failure.code));
        object.insert("message".to_owned(), json!(failure.message));
        if let Some(hunk_line) = failure.hunk_line {
            object.insert("hunkLine".to_owned(), json!(hunk_line));
        }
    }
    if !outcome.changes().is_empty() {
        let changes: Vec<Value> = outcome
            .changes()
            .iter()
            .map(|change| {
                json!({
                    "path": change.path,
                    "before": change.before,
                    "after": change.after,
                })
            })
            .collect();
        object.insert("changes".to_owned(), Value::Array(changes));
    }
    Value::Object(object)
}

fn commit_value(report: &CommitReport) -> Value {
    json!({
        "phase": "commit",
        "cancelled": report.cancelled,
        "operations": report.outcomes.iter().map(outcome_value).collect::<Vec<_>>(),
        "affectedPaths": report.affected_paths(),
    })
}

fn refusal_message(refusals: &[Refusal]) -> String {
    let lines: Vec<String> = refusals
        .iter()
        .map(|refusal| {
            format!(
                "{}: {}",
                refusal.operation.labelled(),
                refusal.failure.message
            )
        })
        .collect();
    format!(
        "Patch rejected before any change ({} problems):\n{}",
        refusals.len(),
        lines.join("\n")
    )
}

/// `apply_patch` tool.
pub struct PatchTool {
    fs: Arc<crate::Fs>,
}

impl PatchTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }

    fn plan(&self, patch: &str) -> Result<(Vec<PlannedOperation>, Vec<Refusal>), PatchError> {
        let parsed = parse_patch(patch).map_err(PatchError)?;
        let mut operations = Vec::new();
        let mut refusals = Vec::new();
        for (index, operation) in parsed.into_iter().enumerate() {
            let move_to = match &operation {
                PatchOperation::Update { move_to, .. } => move_to.clone(),
                _ => None,
            };
            let kind = match &operation {
                PatchOperation::Add { .. } => "add",
                PatchOperation::Delete { .. } => "delete",
                PatchOperation::Update { .. } if move_to.is_some() => "move",
                PatchOperation::Update { .. } => "update",
            };
            let mut record = OperationRecord {
                index,
                kind,
                path: operation.path().to_owned(),
                destination: move_to,
                patch_line: operation.line_number(),
            };
            match self.plan_one(&operation, &mut record) {
                Ok(planned) => operations.push(planned),
                Err(failure) => refusals.push(Refusal {
                    operation: record,
                    failure,
                }),
            }
        }
        Ok((operations, refusals))
    }

    fn plan_one(
        &self,
        operation: &PatchOperation,
        record: &mut OperationRecord,
    ) -> Result<PlannedOperation, PatchFailure> {
        let target = self
            .fs
            .resolve_write_target(operation.path())
            .map_err(PatchFailure::from_error)?;
        record.path = target.display_string();
        match operation {
            PatchOperation::Add { content, .. } => Ok(PlannedOperation {
                record: record.clone(),
                target,
                kind: PlannedKind::Add {
                    content: content.clone(),
                },
            }),
            PatchOperation::Delete { .. } => Ok(PlannedOperation {
                record: record.clone(),
                target,
                kind: PlannedKind::Delete,
            }),
            PatchOperation::Update { hunks, move_to, .. } => {
                if let Some(move_to) = move_to {
                    let destination = self
                        .fs
                        .resolve_write_target(move_to)
                        .map_err(PatchFailure::from_error)?;
                    record.destination = Some(destination.display_string());
                    Ok(PlannedOperation {
                        record: record.clone(),
                        target,
                        kind: PlannedKind::Move {
                            destination,
                            hunks: hunks.clone(),
                        },
                    })
                } else {
                    Ok(PlannedOperation {
                        record: record.clone(),
                        target,
                        kind: PlannedKind::Update {
                            hunks: hunks.clone(),
                        },
                    })
                }
            }
        }
    }

    fn preflight(&self, operations: &[PlannedOperation]) -> Vec<Refusal> {
        let mut preflight = Preflight::new();
        let mut refusals = Vec::new();
        for operation in operations {
            if let Err(failure) = preflight.simulate(operation) {
                refusals.push(Refusal {
                    operation: operation.record.clone(),
                    failure,
                });
            }
        }
        refusals
    }

    fn commit(&self, operations: &[PlannedOperation], context: &ToolContext) -> CommitReport {
        let mut outcomes: Vec<Outcome> = operations
            .iter()
            .map(|operation| Outcome::Skipped {
                operation: operation.record.clone(),
            })
            .collect();
        let mut cancelled = false;
        for (index, operation) in operations.iter().enumerate() {
            if context.signal.is_cancelled() {
                cancelled = true;
                break;
            }
            outcomes[index] = self.commit_one(operation);
            if !matches!(outcomes[index], Outcome::Completed { .. }) {
                cancelled = context.signal.is_cancelled();
                break;
            }
        }
        CommitReport {
            outcomes,
            cancelled,
        }
    }

    fn commit_one(&self, operation: &PlannedOperation) -> Outcome {
        let target = &operation.target;
        let record = operation.record.clone();
        match &operation.kind {
            PlannedKind::Add { content } => {
                let result = (|| -> Result<FileChange, ToolError> {
                    let before = if (content.len() as u64) < text::DIFF_BASIS_MAX_BYTES {
                        text::read_text_for_diff(target)
                    } else {
                        None
                    };
                    let mode = std::fs::metadata(&target.canonical)
                        .ok()
                        .and_then(|metadata| text::file_mode(&metadata));
                    text::write_file_atomic(target, content, mode)?;
                    Ok(FileChange {
                        path: target.canonical_string(),
                        before,
                        after: Some(text::normalize_line_endings(content)),
                    })
                })();
                match result {
                    Ok(change) => Outcome::Completed {
                        operation: record,
                        changes: vec![change],
                    },
                    Err(error) => failed_outcome(record, error, Vec::new()),
                }
            }
            PlannedKind::Update { hunks } => {
                let result = (|| -> Result<FileChange, ToolError> {
                    let (before, line_endings) = text::read_for_edit(target)?;
                    let after = apply_hunks(&before, hunks)
                        .map_err(|failure| commit_mismatch(target, &failure))?;
                    let content = text::restore_line_endings(&after, line_endings);
                    let mode = std::fs::metadata(&target.canonical)
                        .ok()
                        .and_then(|metadata| text::file_mode(&metadata));
                    text::write_file_atomic(target, &content, mode)?;
                    Ok(FileChange {
                        path: target.canonical_string(),
                        before: Some(before),
                        after: Some(after),
                    })
                })();
                match result {
                    Ok(change) => Outcome::Completed {
                        operation: record,
                        changes: vec![change],
                    },
                    Err(error) => failed_outcome(record, error, Vec::new()),
                }
            }
            PlannedKind::Delete => {
                let result = (|| -> Result<FileChange, ToolError> {
                    let before = text::read_text_for_diff(target);
                    text::remove_file(target)?;
                    Ok(FileChange {
                        path: target.canonical_string(),
                        before,
                        after: None,
                    })
                })();
                match result {
                    Ok(change) => Outcome::Completed {
                        operation: record,
                        changes: vec![change],
                    },
                    Err(error) => failed_outcome(record, error, Vec::new()),
                }
            }
            PlannedKind::Move { destination, hunks } => {
                let (source_before, line_endings) = match text::read_for_edit(target) {
                    Ok(read) => read,
                    Err(error) => return failed_outcome(record, error, Vec::new()),
                };
                let after = match apply_hunks(&source_before, hunks) {
                    Ok(after) => after,
                    Err(failure) => {
                        return failed_outcome(
                            record,
                            commit_mismatch(target, &failure),
                            Vec::new(),
                        );
                    }
                };
                let content = text::restore_line_endings(&after, line_endings);
                let destination_before = if (content.len() as u64) < text::DIFF_BASIS_MAX_BYTES {
                    text::read_text_for_diff(destination)
                } else {
                    None
                };
                let source_mode = std::fs::metadata(&target.canonical)
                    .ok()
                    .and_then(|metadata| text::file_mode(&metadata));
                if let Err(error) = text::write_file_atomic(destination, &content, source_mode) {
                    return failed_outcome(record, error, Vec::new());
                }
                let destination_change = FileChange {
                    path: destination.canonical_string(),
                    before: destination_before,
                    after: Some(after),
                };
                match text::remove_file(target) {
                    Ok(()) => {
                        let source_before =
                            if (source_before.len() as u64) < text::DIFF_BASIS_MAX_BYTES {
                                Some(source_before)
                            } else {
                                None
                            };
                        Outcome::Completed {
                            operation: record,
                            changes: vec![
                                destination_change,
                                FileChange {
                                    path: target.canonical_string(),
                                    before: source_before,
                                    after: None,
                                },
                            ],
                        }
                    }
                    Err(error) => failed_outcome(record, error, vec![destination_change]),
                }
            }
        }
    }
}

fn commit_mismatch(target: &FsTarget, failure: &HunkFailure) -> ToolError {
    let mismatch = mismatch_failure(target, failure, false);
    ToolError::new(mismatch.code, mismatch.message)
}

fn failed_outcome(
    operation: OperationRecord,
    error: ToolError,
    changes: Vec<FileChange>,
) -> Outcome {
    Outcome::Failed {
        operation,
        failure: PatchFailure::from_error(error),
        changes,
    }
}

struct PatchError(crate::patch_parse::PatchParseError);

#[async_trait::async_trait]
impl Tool for PatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &str {
        "Create, update, delete, or move UTF-8 text files with one patch; prefer it over multiple edit calls when a change spans several files or separated regions."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "input",
                json!({
                    "type": "string",
                    "description": "Patch text: start with *** Begin Patch and end with *** End Patch. Use *** Add File: path with + lines; *** Update File: path, optionally followed by *** Move to: path, with @@ or @@ context and space-prefixed context, + added, or - removed lines; *** End of File anchors the last hunk to the file end. Use *** Delete File: path to delete. Paths are relative to the Session working directory.",
                }),
            )],
            &["input"],
        )
    }

    fn output_schema(&self) -> Value {
        let change_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "path": {"type": "string"},
                "before": {"oneOf": [{"type": "string"}, {"type": "null"}]},
                "after": {"oneOf": [{"type": "string"}, {"type": "null"}]},
            },
            "required": ["path", "before", "after"],
        });
        let operation_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "index": {"type": "integer"},
                "kind": {"type": "string", "enum": ["add", "update", "delete", "move"]},
                "path": {"type": "string"},
                "destination": {"type": "string"},
                "patchLine": {"type": "integer"},
                "status": {"type": "string", "enum": ["completed", "failed", "unknown", "skipped"]},
                "code": {"type": "string"},
                "message": {"type": "string"},
                "hunkLine": {"type": "integer"},
                "changes": {"type": "array", "items": change_schema},
            },
            "required": ["index", "kind", "path", "patchLine", "status"],
        });
        object_schema(
            &[
                ("phase", json!({"type": "string", "const": "commit"})),
                ("cancelled", json!({"type": "boolean"})),
                (
                    "operations",
                    json!({"type": "array", "items": operation_schema}),
                ),
                (
                    "affectedPaths",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
            ],
            &["phase", "cancelled", "operations", "affectedPaths"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = arguments
            .get("input")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("input must be a string"))?;
        let (operations, refusals) = match self.plan(input) {
            Ok(planned) => planned,
            Err(PatchError(error)) => {
                return Err(ToolError::new("PATCH_SYNTAX", error.to_string()));
            }
        };
        let mut refusals = refusals;
        refusals.extend(self.preflight(&operations));
        refusals.sort_by_key(|refusal| refusal.operation.index);
        if let Some(first) = refusals.first() {
            return Err(ToolError::new(
                first.failure.code.clone(),
                refusal_message(&refusals),
            ));
        }
        let report = self.commit(&operations, context);
        let rendered = render_patch(&report);
        Ok(ToolOutput::new(
            commit_value(&report),
            text_output(rendered),
        ))
    }
}
