//! Oracle-contract tests: exact descriptions, schemas, result text, and error
//! messages for the model-facing filesystem tools.

use super::*;
use dsh_tools::{
    Tool, ToolCall, ToolContext, ToolError, ToolExecutionResult, ToolOutput, ToolPipeline,
    ToolRegistry,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    fs: Arc<Fs>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = crate::canonical_path(dir.path()).expect("canonical tempdir");
    let fs = Arc::new(Fs::new(&base).expect("fs"));
    Fixture {
        _dir: dir,
        base,
        fs,
    }
}

fn context(fixture: &Fixture) -> ToolContext {
    ToolContext::new("call", fixture.fs.working_dir().to_path_buf())
}

fn path(fixture: &Fixture, name: &str) -> PathBuf {
    fixture.base.join(name)
}

fn shown(fixture: &Fixture, name: &str) -> String {
    crate::normalize(&fixture.base.join(name))
        .display()
        .to_string()
}

fn text(output: &ToolOutput) -> &str {
    output.content[0]["text"].as_str().expect("text content")
}

fn write_file(fixture: &Fixture, name: &str, content: &str) -> PathBuf {
    let target = path(fixture, name);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&target, content).expect("write fixture file");
    target
}

fn read_disk(fixture: &Fixture, name: &str) -> String {
    fs::read_to_string(path(fixture, name)).expect("read fixture file")
}

fn set_modified(target: &Path, seconds: u64) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(target)
        .expect("open for mtime");
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    file.set_times(fs::FileTimes::new().set_modified(time))
        .expect("set mtime");
}

async fn run<T: Tool>(tool: &T, arguments: Value) -> Result<ToolOutput, ToolError> {
    tool.execute(&arguments, &ToolContext::new("call", "/tmp"))
        .await
}

fn expect_error(result: Result<ToolOutput, ToolError>) -> ToolError {
    result.expect_err("expected tool error")
}

fn sep_join(parts: &[&str]) -> String {
    parts.join(std::path::MAIN_SEPARATOR_STR)
}

// --------------------------------------------------------------------- read

#[tokio::test]
async fn read_formats_line_numbered_content_with_footer() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "hello\nworld");
    let output = run(
        &ReadTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt"}),
    )
    .await
    .expect("read");
    assert_eq!(
        output.value,
        json!({
            "path": shown(&fixture, "a.txt"),
            "offset": 1,
            "lines": [{"number": 1, "text": "hello"}, {"number": 2, "text": "world"}],
            "totalLines": 2,
        })
    );
    assert_eq!(
        text(&output),
        format!(
            "<path>{}</path>\n<type>file</type>\n<content>\n1: hello\n2: world\n\n(End of file - total 2 lines)\n</content>",
            shown(&fixture, "a.txt")
        )
    );
}

#[tokio::test]
async fn read_empty_file_renders_only_the_footer() {
    let fixture = fixture();
    write_file(&fixture, "empty.txt", "");
    let output = run(
        &ReadTool::new(fixture.fs.clone()),
        json!({"file_path": "empty.txt"}),
    )
    .await
    .expect("read");
    assert_eq!(output.value["totalLines"], 0);
    assert_eq!(output.value["lines"], json!([]));
    assert_eq!(
        text(&output),
        format!(
            "<path>{}</path>\n<type>file</type>\n<content>\n(End of file - total 0 lines)\n</content>",
            shown(&fixture, "empty.txt")
        )
    );
}

#[tokio::test]
async fn read_paginates_with_offset_and_limit() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "one\ntwo\nthree\nfour");
    let output = run(
        &ReadTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt", "offset": 2, "limit": 2}),
    )
    .await
    .expect("read");
    assert_eq!(
        output.value["lines"],
        json!([{"number": 2, "text": "two"}, {"number": 3, "text": "three"}])
    );
    assert!(
        text(&output).contains("(Showing lines 2-3 of 4. Use offset=4 to continue.)"),
        "{}",
        text(&output)
    );
}

#[tokio::test]
async fn read_offset_past_eof_is_fs_not_found() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "one\ntwo\nthree\nfour");
    let error = expect_error(
        run(
            &ReadTool::new(fixture.fs.clone()),
            json!({"file_path": "a.txt", "offset": 5}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_NOT_FOUND");
    assert_eq!(
        error.message,
        format!(
            "offset 5 is out of range for \"{}\" (4 lines)",
            shown(&fixture, "a.txt")
        )
    );
}

#[tokio::test]
async fn read_validates_its_arguments() {
    let fixture = fixture();
    let tool = ReadTool::new(fixture.fs.clone());
    for (arguments, message) in [
        (
            json!({"file_path": "a.txt", "limit": 2001}),
            "invalid arguments: limit must be less than or equal to 2000",
        ),
        (
            json!({"file_path": "a.txt", "limit": 0}),
            "invalid arguments: limit must be a positive integer",
        ),
        (
            json!({"file_path": "a.txt", "offset": 0}),
            "invalid arguments: offset must be a positive integer",
        ),
        (
            json!({"file_path": "a.txt", "offset": 1.5}),
            "invalid arguments: offset must be a positive integer",
        ),
        (
            json!({"file_path": "   "}),
            "invalid arguments: file_path must be a non-empty string",
        ),
    ] {
        let error = expect_error(run(&tool, arguments).await);
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(error.message, message);
    }
}

#[tokio::test]
async fn read_requires_a_regular_utf8_text_file() {
    let fixture = fixture();
    fs::write(path(&fixture, "bin"), [0u8, 1, 2]).expect("write binary");
    fs::write(path(&fixture, "bad"), [0xFFu8, 0xFE]).expect("write invalid utf8");
    fs::create_dir(path(&fixture, "dir")).expect("mkdir");
    let tool = ReadTool::new(fixture.fs.clone());
    for (name, code, message) in [
        (
            "bin",
            "FS_NOT_TEXT",
            format!("cannot read \"{}\": binary file", shown(&fixture, "bin")),
        ),
        (
            "bad",
            "FS_NOT_TEXT",
            format!(
                "cannot read \"{}\": invalid UTF-8 text",
                shown(&fixture, "bad")
            ),
        ),
        (
            "dir",
            "FS_NOT_REGULAR_FILE",
            format!(
                "cannot read \"{}\": not a regular file",
                shown(&fixture, "dir")
            ),
        ),
        (
            "missing.txt",
            "FS_NOT_FOUND",
            format!(
                "cannot read \"{}\": not found",
                shown(&fixture, "missing.txt")
            ),
        ),
    ] {
        let error = expect_error(run(&tool, json!({"file_path": name})).await);
        assert_eq!(error.code, code, "{name}");
        assert_eq!(error.message, message, "{name}");
    }
}

#[tokio::test]
async fn read_truncates_long_lines_at_the_configured_length() {
    let fixture = fixture();
    let line = "x".repeat(2001);
    write_file(&fixture, "a.txt", &line);
    let output = run(
        &ReadTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt"}),
    )
    .await
    .expect("read");
    let returned = output.value["lines"][0]["text"].as_str().expect("line");
    assert!(returned.ends_with("... (line truncated to 2000 chars)"));
    assert_eq!(
        returned.chars().count(),
        2000 + "... (line truncated to 2000 chars)".chars().count()
    );
}

#[tokio::test]
async fn read_caps_selected_output_bytes_and_counts_every_line() {
    let fixture = fixture();
    let line = "x".repeat(2000);
    let content = (0..30)
        .map(|_| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    write_file(&fixture, "big.txt", &content);
    let output = run(
        &ReadTool::new(fixture.fs.clone()),
        json!({"file_path": "big.txt"}),
    )
    .await
    .expect("read");
    assert_eq!(output.value["totalLines"], 30);
    assert_eq!(output.value["lines"].as_array().expect("lines").len(), 25);
    assert!(
        text(&output).contains("(Output capped. Showing lines 1-25. Use offset=26 to continue.)"),
        "{}",
        text(&output)
    );
}

#[tokio::test]
async fn read_refuses_paths_outside_the_workspace() {
    let fixture = fixture();
    let error = expect_error(
        run(
            &ReadTool::new(fixture.fs.clone()),
            json!({"file_path": "../escape.txt"}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_PERMISSION_DENIED");
}

// -------------------------------------------------------------------- write

#[tokio::test]
async fn write_creates_a_file_with_the_exact_envelope() {
    let fixture = fixture();
    let output = run(
        &WriteTool::new(fixture.fs.clone()),
        json!({"file_path": "new.txt", "content": "line one\nline two\n"}),
    )
    .await
    .expect("write");
    assert_eq!(
        output.value,
        json!({
            "path": shown(&fixture, "new.txt"),
            "operation": "create",
            "before": null,
            "after": "line one\nline two\n",
        })
    );
    assert_eq!(
        text(&output),
        format!(
            "<path>{}</path>\n<type>file</type>\n<content>\nCreated file\n</content>",
            shown(&fixture, "new.txt")
        )
    );
    assert_eq!(read_disk(&fixture, "new.txt"), "line one\nline two\n");
}

#[tokio::test]
async fn write_updates_an_existing_file_and_reports_the_before_basis() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "old\r\n");
    let output = run(
        &WriteTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt", "content": "new\r\n"}),
    )
    .await
    .expect("write");
    assert_eq!(
        output.value,
        json!({
            "path": shown(&fixture, "a.txt"),
            "operation": "update",
            "before": "old\n",
            "after": "new\n",
        })
    );
    assert!(text(&output).contains("Updated file"));
    assert_eq!(read_disk(&fixture, "a.txt"), "new\r\n");
}

#[tokio::test]
async fn write_allows_empty_content_and_creates_parent_directories() {
    let fixture = fixture();
    let output = run(
        &WriteTool::new(fixture.fs.clone()),
        json!({"file_path": "nested/dir/note.txt", "content": ""}),
    )
    .await
    .expect("write");
    assert_eq!(output.value["operation"], "create");
    assert_eq!(output.value["after"], "");
    assert_eq!(read_disk(&fixture, "nested/dir/note.txt"), "");
}

#[tokio::test]
async fn write_validates_and_confines_its_arguments() {
    let fixture = fixture();
    let tool = WriteTool::new(fixture.fs.clone());
    for (arguments, code, message) in [
        (
            json!({"file_path": "   ", "content": "x"}),
            "INVALID_ARGS",
            "invalid arguments: file_path must be a non-empty string",
        ),
        (
            json!({"file_path": "../escape.txt", "content": "x"}),
            "FS_PERMISSION_DENIED",
            "",
        ),
    ] {
        let error = expect_error(run(&tool, arguments).await);
        assert_eq!(error.code, code);
        if !message.is_empty() {
            assert_eq!(error.message, message);
        }
    }
    fs::create_dir(path(&fixture, "dir")).expect("mkdir");
    let error = expect_error(run(&tool, json!({"file_path": "dir", "content": "x"})).await);
    assert_eq!(error.code, "FS_NOT_REGULAR_FILE");
    assert_eq!(
        error.message,
        format!(
            "cannot write \"{}\": not a regular file",
            shown(&fixture, "dir")
        )
    );
}

// --------------------------------------------------------------------- edit

#[tokio::test]
async fn edit_applies_a_unique_literal_replacement() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "hello world");
    let output = run(
        &EditTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt", "old_string": "world", "new_string": "there"}),
    )
    .await
    .expect("edit");
    assert_eq!(
        output.value,
        json!({
            "path": shown(&fixture, "a.txt"),
            "before": "hello world",
            "after": "hello there",
        })
    );
    assert_eq!(
        text(&output),
        format!(
            "The file {} has been updated successfully.",
            shown(&fixture, "a.txt")
        )
    );
    assert_eq!(read_disk(&fixture, "a.txt"), "hello there");
}

#[tokio::test]
async fn edit_replaces_all_matches_on_request() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "a a a");
    let output = run(
        &EditTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt", "old_string": "a", "new_string": "b", "replace_all": true}),
    )
    .await
    .expect("edit");
    assert_eq!(output.value["after"], "b b b");
    assert_eq!(
        text(&output),
        format!(
            "The file {} has been updated. All occurrences were successfully replaced.",
            shown(&fixture, "a.txt")
        )
    );
    assert_eq!(read_disk(&fixture, "a.txt"), "b b b");
}

#[tokio::test]
async fn edit_reports_missing_and_ambiguous_matches() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "a a a");
    let tool = EditTool::new(fixture.fs.clone());
    let error = expect_error(
        run(
            &tool,
            json!({"file_path": "a.txt", "old_string": "absent", "new_string": "x"}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_EDIT_NOT_FOUND");
    assert_eq!(
        error.message,
        format!(
            "old_string was not found in \"{}\"",
            shown(&fixture, "a.txt")
        )
    );
    let error = expect_error(
        run(
            &tool,
            json!({"file_path": "a.txt", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_AMBIGUOUS_EDIT");
    assert_eq!(
        error.message,
        format!(
            "old_string matched 3 times in \"{}\"; provide a more specific old_string or set replace_all to true",
            shown(&fixture, "a.txt")
        )
    );
    assert_eq!(read_disk(&fixture, "a.txt"), "a a a");
}

#[tokio::test]
async fn edit_validates_its_arguments() {
    let fixture = fixture();
    let tool = EditTool::new(fixture.fs.clone());
    write_file(&fixture, "a.txt", "x");
    for (arguments, message) in [
        (
            json!({"file_path": "a.txt", "old_string": "x", "new_string": "x"}),
            "invalid arguments: old_string and new_string must differ",
        ),
        (
            json!({"file_path": "a.txt", "old_string": "", "new_string": "y"}),
            "invalid arguments: old_string must be a non-empty string",
        ),
        (
            json!({"file_path": "  ", "old_string": "x", "new_string": "y"}),
            "invalid arguments: file_path must be a non-empty string",
        ),
    ] {
        let error = expect_error(run(&tool, arguments).await);
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(error.message, message);
    }
}

#[tokio::test]
async fn edit_reports_missing_and_binary_targets() {
    let fixture = fixture();
    let tool = EditTool::new(fixture.fs.clone());
    let error = expect_error(
        run(
            &tool,
            json!({"file_path": "missing.txt", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_STALE_VERSION");
    assert_eq!(
        error.message,
        format!(
            "cannot edit \"{}\": file changed since it was read",
            shown(&fixture, "missing.txt")
        )
    );
    fs::write(path(&fixture, "bin"), [0u8, 1, 2]).expect("write binary");
    let error = expect_error(
        run(
            &tool,
            json!({"file_path": "bin", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert_eq!(error.code, "FS_NOT_TEXT");
    assert_eq!(
        error.message,
        format!("cannot edit \"{}\": binary file", shown(&fixture, "bin"))
    );
}

#[tokio::test]
async fn edit_preserves_the_file_line_ending_style() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "one\r\ntwo\r\n");
    let output = run(
        &EditTool::new(fixture.fs.clone()),
        json!({"file_path": "a.txt", "old_string": "one\ntwo", "new_string": "three"}),
    )
    .await
    .expect("edit");
    assert_eq!(output.value["before"], "one\ntwo\n");
    assert_eq!(output.value["after"], "three\n");
    assert_eq!(read_disk(&fixture, "a.txt"), "three\r\n");
}

// -------------------------------------------------------------- apply_patch

fn patch_text(body: &str) -> String {
    format!("*** Begin Patch\n{body}*** End Patch\n")
}

#[tokio::test]
async fn apply_patch_commits_all_four_operation_kinds() {
    let fixture = fixture();
    write_file(&fixture, "edit.txt", "old\n");
    write_file(&fixture, "delete.txt", "gone\n");
    write_file(&fixture, "source.txt", "old\n");
    let input = patch_text(
        "*** Update File: edit.txt\n@@\n-old\n+new\n*** Add File: created.txt\n+new\n*** Delete File: delete.txt\n*** Update File: source.txt\n*** Move to: destination.txt\n@@\n-old\n+new\n",
    );
    let output = run(&PatchTool::new(fixture.fs.clone()), json!({"input": input}))
        .await
        .expect("patch");
    let operation = |index: usize, kind: &str, path: &str, line: usize| json!({"index": index, "kind": kind, "path": shown(&fixture, path), "patchLine": line});
    let mut expected_first = operation(0, "update", "edit.txt", 2);
    expected_first["status"] = json!("completed");
    expected_first["changes"] = json!([{
        "path": shown(&fixture, "edit.txt"),
        "before": "old\n",
        "after": "new\n",
    }]);
    let mut expected_second = operation(1, "add", "created.txt", 6);
    expected_second["status"] = json!("completed");
    expected_second["changes"] = json!([{
        "path": shown(&fixture, "created.txt"),
        "before": null,
        "after": "new\n",
    }]);
    let mut expected_third = operation(2, "delete", "delete.txt", 8);
    expected_third["status"] = json!("completed");
    expected_third["changes"] = json!([{
        "path": shown(&fixture, "delete.txt"),
        "before": "gone\n",
        "after": null,
    }]);
    let mut expected_fourth = operation(3, "move", "source.txt", 9);
    expected_fourth["destination"] = json!(shown(&fixture, "destination.txt"));
    expected_fourth["status"] = json!("completed");
    expected_fourth["changes"] = json!([
        {"path": shown(&fixture, "destination.txt"), "before": null, "after": "new\n"},
        {"path": shown(&fixture, "source.txt"), "before": "old\n", "after": null},
    ]);
    assert_eq!(
        output.value,
        json!({
            "phase": "commit",
            "cancelled": false,
            "operations": [
                expected_first,
                expected_second,
                expected_third,
                expected_fourth,
            ],
            "affectedPaths": [
                shown(&fixture, "edit.txt"),
                shown(&fixture, "created.txt"),
                shown(&fixture, "delete.txt"),
                shown(&fixture, "destination.txt"),
                shown(&fixture, "source.txt"),
            ],
        })
    );
    assert_eq!(
        text(&output),
        format!(
            "Success. Updated the following files:\nA {}\nM {}\nM {}\nD {}",
            shown(&fixture, "created.txt"),
            shown(&fixture, "edit.txt"),
            shown(&fixture, "destination.txt"),
            shown(&fixture, "delete.txt"),
        )
    );
    assert_eq!(read_disk(&fixture, "edit.txt"), "new\n");
    assert_eq!(read_disk(&fixture, "destination.txt"), "new\n");
    assert!(!path(&fixture, "source.txt").exists());
    assert!(!path(&fixture, "delete.txt").exists());
}

#[tokio::test]
async fn apply_patch_renders_the_empty_patch_confirmation() {
    let fixture = fixture();
    let output = run(
        &PatchTool::new(fixture.fs.clone()),
        json!({"input": patch_text("")}),
    )
    .await
    .expect("patch");
    assert_eq!(
        output.value,
        json!({"phase": "commit", "cancelled": false, "operations": [], "affectedPaths": []})
    );
    assert_eq!(text(&output), "Success. No operations in patch.");
}

#[tokio::test]
async fn apply_patch_reports_syntax_errors_verbatim() {
    let fixture = fixture();
    let error = expect_error(
        run(
            &PatchTool::new(fixture.fs.clone()),
            json!({"input": "invalid"}),
        )
        .await,
    );
    assert_eq!(error.code, "PATCH_SYNTAX");
    assert_eq!(
        error.message,
        "Invalid patch at line 1: Expected '*** Begin Patch'"
    );
}

#[tokio::test]
async fn apply_patch_aggregates_preflight_refusals_and_changes_nothing() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "old\n");
    let input = patch_text(
        "*** Update File: missing-a.txt\n@@\n-old\n+new\n*** Update File: missing-b.txt\n@@\n-old\n+new\n",
    );
    let error =
        expect_error(run(&PatchTool::new(fixture.fs.clone()), json!({"input": input})).await);
    assert_eq!(error.code, "FS_NOT_FOUND");
    assert_eq!(
        error.message,
        format!(
            "Patch rejected before any change (2 problems):\n- operation 1 (update {}, patch line 2): cannot edit \"{}\": not found\n- operation 2 (update {}, patch line 6): cannot edit \"{}\": not found",
            shown(&fixture, "missing-a.txt"),
            shown(&fixture, "missing-a.txt"),
            shown(&fixture, "missing-b.txt"),
            shown(&fixture, "missing-b.txt"),
        )
    );
}

#[tokio::test]
async fn apply_patch_reports_a_hunk_mismatch_with_preview() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "one\n");
    let input = patch_text("*** Update File: a.txt\n@@\n nope\n");
    let error =
        expect_error(run(&PatchTool::new(fixture.fs.clone()), json!({"input": input})).await);
    assert_eq!(error.code, "FS_PATCH_MISMATCH");
    assert_eq!(
        error.message,
        format!(
            "Patch rejected before any change (1 problems):\n- operation 1 (update {}, patch line 2): cannot patch \"{}\": hunk at patch line 3 (oldLines) does not match — nope",
            shown(&fixture, "a.txt"),
            shown(&fixture, "a.txt"),
        )
    );
    assert_eq!(read_disk(&fixture, "a.txt"), "one\n");
}

#[tokio::test]
async fn apply_patch_refuses_a_delete_of_a_missing_file() {
    let fixture = fixture();
    let input = patch_text("*** Delete File: gone.txt\n");
    let error =
        expect_error(run(&PatchTool::new(fixture.fs.clone()), json!({"input": input})).await);
    assert_eq!(error.code, "FS_NOT_FOUND");
    assert_eq!(
        error.message,
        format!(
            "Patch rejected before any change (1 problems):\n- operation 1 (delete {}, patch line 2): cannot delete \"{}\": not found",
            shown(&fixture, "gone.txt"),
            shown(&fixture, "gone.txt"),
        )
    );
}

#[tokio::test]
async fn apply_patch_refuses_moving_a_file_to_itself() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "x\n");
    let input = patch_text("*** Update File: a.txt\n*** Move to: a.txt\n@@\n-x\n+y\n");
    let error =
        expect_error(run(&PatchTool::new(fixture.fs.clone()), json!({"input": input})).await);
    assert_eq!(error.code, "FS_SAME_TARGET");
    assert!(
        error.message.contains(&format!(
            "cannot move \"{}\" to itself",
            shown(&fixture, "a.txt")
        )),
        "{}",
        error.message
    );
    assert_eq!(read_disk(&fixture, "a.txt"), "x\n");
}

#[cfg(unix)]
#[tokio::test]
async fn apply_patch_refuses_a_symbolic_link_source() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "x\n");
    std::os::unix::fs::symlink("a.txt", path(&fixture, "link")).expect("symlink");
    let input = patch_text("*** Delete File: link\n");
    let error =
        expect_error(run(&PatchTool::new(fixture.fs.clone()), json!({"input": input})).await);
    assert_eq!(error.code, "PATCH_SYMLINK_SOURCE");
    assert_eq!(
        error.message,
        format!(
            "Patch rejected before any change (1 problems):\n- operation 1 (delete {}, patch line 2): cannot delete \"{}\": path is a symbolic link — operate on its target path instead",
            shown(&fixture, "link"),
            shown(&fixture, "link"),
        )
    );
}

#[tokio::test]
async fn apply_patch_stops_at_the_first_commit_failure() {
    let fixture = fixture();
    write_file(&fixture, "blocked", "a file, not a directory\n");
    let input =
        patch_text("*** Add File: first.txt\n+one\n*** Add File: blocked/child.txt\n+two\n");
    let output = run(&PatchTool::new(fixture.fs.clone()), json!({"input": input}))
        .await
        .expect("patch");
    let rendered = text(&output);
    assert!(
        rendered.starts_with(&format!(
            "Patch stopped after 1 of 2 operations.\nCompleted:\nA {}\nFailed:\n- operation 2 (add {}",
            shown(&fixture, "first.txt"),
            shown(&fixture, "blocked/child.txt"),
        )),
        "{rendered}"
    );
    assert!(!rendered.contains("Not executed:"), "{rendered}");
    assert_eq!(output.value["operations"][0]["status"], "completed");
    assert_eq!(output.value["operations"][1]["status"], "failed");
    assert_eq!(read_disk(&fixture, "first.txt"), "one\n");
    assert!(!path(&fixture, "blocked/child.txt").exists());
}

// --------------------------------------------------------------------- glob

#[tokio::test]
async fn glob_lists_relative_paths_in_modification_time_order() {
    let fixture = fixture();
    let alpha = write_file(&fixture, "src/alpha.ts", "alpha");
    let beta = write_file(&fixture, "src/beta.ts", "beta");
    let hidden = write_file(&fixture, ".hidden.ts", "hidden");
    write_file(&fixture, ".git/config.ts", "ignored");
    write_file(&fixture, "notes.md", "notes");
    set_modified(&alpha, 1_000);
    set_modified(&beta, 2_000);
    set_modified(&hidden, 3_000);
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "**/*.ts"}),
    )
    .await
    .expect("glob");
    assert_eq!(output.value["root"], ".");
    assert_eq!(
        output.value["paths"],
        json!([
            sep_join(&["src", "alpha.ts"]),
            sep_join(&["src", "beta.ts"]),
            ".hidden.ts".to_owned(),
        ])
    );
    assert_eq!(
        text(&output),
        [
            sep_join(&["src", "alpha.ts"]),
            sep_join(&["src", "beta.ts"]),
            ".hidden.ts".to_owned(),
        ]
        .join("\n")
    );
}

#[tokio::test]
async fn glob_matches_basenames_at_any_depth_and_scopes_with_path() {
    let fixture = fixture();
    write_file(&fixture, "src/a.ts", "");
    write_file(&fixture, "top.ts", "");
    write_file(&fixture, "notes.md", "");
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "*.ts"}),
    )
    .await
    .expect("glob");
    let mut paths: Vec<String> = output.value["paths"]
        .as_array()
        .expect("paths")
        .iter()
        .map(|path| path.as_str().expect("path").to_owned())
        .collect();
    paths.sort();
    let mut expected = vec![sep_join(&["src", "a.ts"]), "top.ts".to_owned()];
    expected.sort();
    assert_eq!(paths, expected);
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "*.ts", "path": "src"}),
    )
    .await
    .expect("glob");
    assert_eq!(output.value["root"], "src");
    assert_eq!(output.value["paths"], json!([sep_join(&["src", "a.ts"])]));
    assert_eq!(text(&output), sep_join(&["src", "a.ts"]));
}

#[tokio::test]
async fn glob_matches_against_the_workdir_relative_path() {
    let fixture = fixture();
    write_file(&fixture, "src/a.ts", "");
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "src/*.ts", "path": "."}),
    )
    .await
    .expect("glob");
    let entry = format!(
        ".{}src{}a.ts",
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    );
    assert_eq!(output.value["paths"], json!([entry]));
}

#[tokio::test]
async fn glob_reports_no_files_found() {
    let fixture = fixture();
    write_file(&fixture, "notes.md", "");
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "*.nomatch"}),
    )
    .await
    .expect("glob");
    assert_eq!(output.value["paths"], json!([]));
    assert_eq!(text(&output), "No files found");
}

#[tokio::test]
async fn glob_excludes_vcs_internals_even_for_a_vcs_root() {
    let fixture = fixture();
    write_file(&fixture, ".git/config.ts", "never listed");
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "*", "path": ".git"}),
    )
    .await
    .expect("glob");
    assert_eq!(text(&output), "No files found");
}

#[tokio::test]
async fn glob_caps_at_one_hundred_paths_with_the_plain_footer() {
    let fixture = fixture();
    for index in 0..101 {
        write_file(&fixture, &format!("f{index:03}.txt"), "");
    }
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "*.txt"}),
    )
    .await
    .expect("glob");
    assert_eq!(output.value["paths"].as_array().expect("paths").len(), 101);
    assert!(
        text(&output).contains(
            "(Showing 100 of 101 paths. The complete result could not be saved; narrow pattern or path to see more.)"
        ),
        "{}",
        text(&output)
    );
}

#[tokio::test]
async fn glob_samples_over_cap_results_across_top_level_entries() {
    let fixture = fixture();
    for index in 0..60 {
        write_file(&fixture, &format!("alpha/f{index:03}.txt"), "");
    }
    for index in 0..41 {
        write_file(&fixture, &format!("beta/f{index:03}.txt"), "");
    }
    let output = run(
        &GlobTool::new(fixture.fs.clone()),
        json!({"pattern": "**/*.txt"}),
    )
    .await
    .expect("glob");
    let rendered = text(&output);
    assert!(
        rendered.contains(
            "sampled across 2 of the 2 top-level entries this pattern matched instead of taken in modification-time order."
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("(Showing 100 of 101 paths,"),
        "{rendered}"
    );
}

#[tokio::test]
async fn glob_validates_its_arguments_and_pattern() {
    let fixture = fixture();
    let tool = GlobTool::new(fixture.fs.clone());
    let error = expect_error(run(&tool, json!({"pattern": "  "})).await);
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "invalid arguments: pattern must be a non-empty string"
    );
    let error = expect_error(run(&tool, json!({"pattern": "*", "path": " "})).await);
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "invalid arguments: path must be a non-empty string when given"
    );
    let error = expect_error(run(&tool, json!({"pattern": "["})).await);
    assert_eq!(error.code, "SEARCH_INVALID_PATTERN");
    assert!(
        error
            .message
            .starts_with("glob pattern rejected by ripgrep:"),
        "{}",
        error.message
    );
}

// --------------------------------------------------------------------- grep

#[tokio::test]
async fn grep_groups_matches_by_file_with_line_numbers() {
    let fixture = fixture();
    write_file(&fixture, "a.ts", "const x = 1\nconst y = 2\n");
    write_file(&fixture, "b.ts", "const z = 3\n");
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "const"}),
    )
    .await
    .expect("grep");
    let matches = output.value["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 3);
    let rendered = text(&output);
    assert!(rendered.starts_with("Found 3 matches\n\n"), "{rendered}");
    assert!(
        rendered.contains("a.ts\nLine 1: const x = 1\nLine 2: const y = 2"),
        "{rendered}"
    );
    assert!(rendered.contains("b.ts\nLine 1: const z = 3"), "{rendered}");
}

#[tokio::test]
async fn grep_uses_the_singular_for_one_match() {
    let fixture = fixture();
    write_file(&fixture, "a.ts", "hit\n");
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "hit"}),
    )
    .await
    .expect("grep");
    assert_eq!(text(&output), "Found 1 match\n\na.ts\nLine 1: hit");
}

#[tokio::test]
async fn grep_reports_no_matches_found() {
    let fixture = fixture();
    write_file(&fixture, "a.ts", "nothing here\n");
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "absent"}),
    )
    .await
    .expect("grep");
    assert_eq!(text(&output), "No matches found");
    assert_eq!(output.value["matches"], json!([]));
}

#[tokio::test]
async fn grep_honors_the_include_filter() {
    let fixture = fixture();
    write_file(&fixture, "a.ts", "needle\n");
    write_file(&fixture, "b.md", "needle\n");
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "needle", "include": "*.ts"}),
    )
    .await
    .expect("grep");
    assert_eq!(
        text(&output),
        format!("Found 1 match\n\n{}\nLine 1: needle", sep_join(&["a.ts"]))
    );
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "needle", "include": "*.{ts,tsx}"}),
    )
    .await
    .expect("grep");
    assert!(text(&output).contains("Found 1 match"), "{}", text(&output));
}

#[tokio::test]
async fn grep_skips_hidden_and_vcs_files() {
    let fixture = fixture();
    write_file(&fixture, ".hidden.ts", "needle\n");
    write_file(&fixture, ".git/config.ts", "needle\n");
    write_file(&fixture, "visible.ts", "needle\n");
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "needle"}),
    )
    .await
    .expect("grep");
    assert_eq!(
        text(&output),
        format!("Found 1 match\n\n{}\nLine 1: needle", "visible.ts")
    );
}

#[tokio::test]
async fn grep_caps_matches_and_reports_the_unsaved_remainder() {
    let fixture = fixture();
    let content = (0..251).map(|_| "hit").collect::<Vec<_>>().join("\n");
    write_file(&fixture, "many.txt", &content);
    let output = run(
        &GrepTool::new(fixture.fs.clone()),
        json!({"pattern": "hit"}),
    )
    .await
    .expect("grep");
    assert_eq!(
        output.value["matches"].as_array().expect("matches").len(),
        251
    );
    let rendered = text(&output);
    assert!(
        rendered.starts_with("Found 250 of 251 matches\n\n"),
        "{rendered}"
    );
    assert_eq!(rendered.matches("Line ").count(), 250);
    assert!(
        rendered.ends_with(
            "(The complete result could not be saved; narrow pattern, path, or include to see more.)"
        ),
        "{rendered}"
    );
}

#[tokio::test]
async fn grep_previews_long_lines_at_the_byte_cap() {
    let fixture = fixture();
    let line = "aé".repeat(1000);
    write_file(&fixture, "long.txt", &format!("{line}\n"));
    let output = run(&GrepTool::new(fixture.fs.clone()), json!({"pattern": "a"}))
        .await
        .expect("grep");
    let rendered = text(&output);
    assert!(rendered.contains("(line truncated)"), "{rendered}");
    let preview = rendered
        .lines()
        .find(|line| line.starts_with("Line 1: "))
        .expect("preview line");
    assert!(preview.len() <= GREP_MAX_LINE_BYTES + " (line truncated)".len() + "Line 1: ".len());
}

#[tokio::test]
async fn grep_validates_its_arguments_and_regex() {
    let fixture = fixture();
    let tool = GrepTool::new(fixture.fs.clone());
    for (arguments, message) in [
        (
            json!({"pattern": ""}),
            "invalid arguments: pattern must be a non-empty string",
        ),
        (
            json!({"pattern": "x", "path": " "}),
            "invalid arguments: path must be a non-empty string when given",
        ),
        (
            json!({"pattern": "x", "include": "  "}),
            "invalid arguments: include must be a non-empty glob when given",
        ),
        (
            json!({"pattern": "x", "include": "!*.ts"}),
            "invalid arguments: include must be a positive glob filter; negated patterns (\"!…\") are not supported",
        ),
        (
            json!({"pattern": "x", "include": "*.ts,*.js"}),
            "invalid arguments: include must be one glob, not a comma-separated list (use {a,b} alternation instead)",
        ),
    ] {
        let error = expect_error(run(&tool, arguments).await);
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(error.message, message);
    }
    let error = expect_error(run(&tool, json!({"pattern": "("})).await);
    assert_eq!(error.code, "SEARCH_INVALID_PATTERN");
    assert!(
        error
            .message
            .starts_with("grep pattern rejected by ripgrep:"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("regex parse error"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn grep_treats_an_empty_include_as_omitted_and_accepts_whitespace_patterns() {
    let fixture = fixture();
    write_file(&fixture, "a.ts", "a b\n");
    let tool = GrepTool::new(fixture.fs.clone());
    let omitted = run(&tool, json!({"pattern": " ", "path": "."}))
        .await
        .expect("grep");
    let empty = run(&tool, json!({"pattern": " ", "path": ".", "include": ""}))
        .await
        .expect("grep");
    assert_eq!(text(&omitted), text(&empty));
    assert_eq!(
        text(&omitted),
        format!(
            "Found 1 match\n\n.{}a.ts\nLine 1: a b",
            std::path::MAIN_SEPARATOR
        )
    );
}

#[tokio::test]
async fn grep_reports_a_missing_target_as_search_failed() {
    let fixture = fixture();
    let error = expect_error(
        run(
            &GrepTool::new(fixture.fs.clone()),
            json!({"pattern": "x", "path": "no-such-dir"}),
        )
        .await,
    );
    assert_eq!(error.code, "SEARCH_FAILED");
    assert!(
        error.message.starts_with("grep search failed:"),
        "{}",
        error.message
    );
}

// ------------------------------------------------------------- registry

#[tokio::test]
async fn registry_accepts_every_tool_and_its_output_schema() {
    let fixture = fixture();
    write_file(&fixture, "a.txt", "hello\n");
    let mut registry = ToolRegistry::new();
    register_tools(&mut registry, fixture.fs.clone()).expect("register");
    assert_eq!(
        registry.names(),
        vec!["apply_patch", "edit", "glob", "grep", "read", "write"]
    );
    let result = registry
        .execute(
            ToolCall::new("call", "read", json!({"file_path": "a.txt"})),
            &context(&fixture),
            &ToolPipeline::default(),
        )
        .await;
    assert!(
        matches!(result, ToolExecutionResult::Success(ref success) if success.value["totalLines"] == 1),
        "{result:?}"
    );
    let result = registry
        .execute(
            ToolCall::new(
                "call",
                "write",
                json!({"file_path": "b.txt", "content": "x"}),
            ),
            &context(&fixture),
            &ToolPipeline::default(),
        )
        .await;
    assert!(
        matches!(result, ToolExecutionResult::Success(_)),
        "{result:?}"
    );
    let result = registry
        .execute(
            ToolCall::new("call", "apply_patch", json!({"input": patch_text("")})),
            &context(&fixture),
            &ToolPipeline::default(),
        )
        .await;
    assert!(
        matches!(result, ToolExecutionResult::Success(_)),
        "{result:?}"
    );
    let result = registry
        .execute(
            ToolCall::new(
                "call",
                "apply_patch",
                json!({"input": patch_text("*** Add File: added.txt\n+x\n")}),
            ),
            &context(&fixture),
            &ToolPipeline::default(),
        )
        .await;
    assert!(
        matches!(result, ToolExecutionResult::Success(ref success)
            if success.value["operations"][0]["status"] == "completed"),
        "{result:?}"
    );
}

#[test]
fn tool_schemas_match_the_oracle_contract() {
    let fixture = fixture();
    let mut registry = ToolRegistry::new();
    register_tools(&mut registry, fixture.fs.clone()).expect("register");
    let read = registry.get("read").expect("read");
    assert_eq!(
        read.description(),
        "Read a UTF-8 text file and return line-numbered content."
    );
    assert_eq!(
        read.parameters()["properties"]["file_path"]["description"],
        "Path to read, resolved by the filesystem backend."
    );
    assert_eq!(
        read.parameters()["properties"]["limit"]["description"],
        "Maximum number of lines to return. Defaults to 2000."
    );
    assert_eq!(read.parameters()["required"], json!(["file_path"]));
    assert_eq!(read.output_schema()["additionalProperties"], json!(false));

    let write = registry.get("write").expect("write");
    assert_eq!(
        write.description(),
        "Create or fully replace a UTF-8 text file."
    );
    assert_eq!(
        write.parameters()["required"],
        json!(["file_path", "content"])
    );

    let edit = registry.get("edit").expect("edit");
    assert_eq!(
        edit.description(),
        "Edit an existing UTF-8 text file by replacing literal text."
    );
    assert_eq!(
        edit.parameters()["properties"]["replace_all"]["description"],
        "Replace all matches. Defaults to false; when false, old_string must appear exactly once."
    );

    let patch = registry.get("apply_patch").expect("apply_patch");
    assert_eq!(
        patch.description(),
        "Create, update, delete, or move UTF-8 text files with one patch; prefer it over multiple edit calls when a change spans several files or separated regions."
    );
    assert_eq!(patch.parameters()["required"], json!(["input"]));

    let glob = registry.get("glob").expect("glob");
    assert_eq!(
        glob.description(),
        "Find files, not directories, whose paths match a glob pattern, including hidden and ignored files. Returns up to 100 paths in modification-time order; a larger result is sampled across top-level entries and reports where the complete list was saved."
    );
    assert_eq!(glob.parameters()["required"], json!(["pattern"]));

    let grep = registry.get("grep").expect("grep");
    assert_eq!(
        grep.description(),
        "Search file contents with a ripgrep regular expression. Returns matching lines with line numbers, grouped by file. Returns up to 250 matches; a larger result reports where the complete match list was saved."
    );
    assert_eq!(grep.parameters()["required"], json!(["pattern"]));
}
