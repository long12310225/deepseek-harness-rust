//! Diff-note position mapping, matching `position.spec.ts`.

use dsh_forge::{DiffSide, ForgeLineComment};
use dsh_forge_gitlab::{PositionVersion, VersionFile, text_position};
use serde_json::json;
use sha1::{Digest as _, Sha1};

fn version() -> PositionVersion {
    PositionVersion {
        base: "base".to_owned(),
        start: "start".to_owned(),
        head: "head".to_owned(),
    }
}

fn changed() -> VersionFile {
    VersionFile {
        old_path: "src/app.js".to_owned(),
        new_path: "src/app.js".to_owned(),
        diff: [
            "--- a/src/app.js",
            "+++ b/src/app.js",
            "@@ -2,8 +2,8 @@ export const value1 = 1",
            " v2",
            " v3",
            " v4",
            "-v5",
            "-v6",
            "+five",
            "+six",
            " v7",
            " v8",
            " v9",
            "@@ -17,7 +17,6 @@ export const value16 = 16",
            " v17",
            " v18",
            " v19",
            "-v20",
            " v21",
            " v22",
            " v23",
            "@@ -28,6 +27,7 @@ export const value27 = 27",
            " v28",
            " v29",
            " v30",
            "+inserted",
            " v31",
            " v32",
            " v33",
            "\\ No newline at end of file",
        ]
        .join("\n"),
    }
}

fn comment(side: DiffSide, start: u64, end: u64) -> ForgeLineComment {
    ForgeLineComment {
        path: "src/app.js".to_owned(),
        side,
        start_line: start,
        end_line: end,
        body: "x".to_owned(),
    }
}

fn code(path: &str, old: i64, new: i64) -> String {
    let hash: String = Sha1::digest(path.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hash}_{old}_{new}")
}

#[test]
fn names_an_added_line_by_its_new_line() {
    assert_eq!(
        text_position(&version(), &changed(), &comment(DiffSide::Right, 6, 6)),
        Some(json!({
            "position_type": "text", "base_sha": "base", "start_sha": "start", "head_sha": "head",
            "old_path": "src/app.js", "new_path": "src/app.js",
            "old_line": null, "new_line": 6
        }))
    );
}

#[test]
fn numbers_lines_on_both_sides() {
    let cases = [
        (DiffSide::Left, 20, json!(20), json!(null)),
        (DiffSide::Right, 4, json!(4), json!(4)),
        (DiffSide::Left, 22, json!(22), json!(21)),
        (DiffSide::Right, 12, json!(12), json!(12)),
        (DiffSide::Right, 26, json!(27), json!(26)),
        (DiffSide::Right, 38, json!(38), json!(38)),
        (DiffSide::Left, 38, json!(38), json!(38)),
        (DiffSide::Right, 1, json!(1), json!(1)),
    ];
    for (side, line, old, new) in cases {
        let position =
            text_position(&version(), &changed(), &comment(side, line, line)).expect("position");
        assert_eq!(position["old_line"], old, "{side:?} {line}");
        assert_eq!(position["new_line"], new, "{side:?} {line}");
    }
}

#[test]
fn places_a_range_at_its_last_line() {
    let position =
        text_position(&version(), &changed(), &comment(DiffSide::Right, 3, 6)).expect("position");
    assert_eq!(position["old_line"], json!(null));
    assert_eq!(position["new_line"], json!(6));
    assert_eq!(
        position["line_range"]["start"],
        json!({"type": null, "old_line": 3, "new_line": 3, "line_code": code("src/app.js", 3, 3)})
    );
    assert_eq!(
        position["line_range"]["end"],
        json!({"type": "new", "old_line": null, "new_line": 6, "line_code": code("src/app.js", 7, 6)})
    );

    let position =
        text_position(&version(), &changed(), &comment(DiffSide::Left, 4, 6)).expect("position");
    assert_eq!(position["old_line"], json!(6));
    assert_eq!(position["new_line"], json!(null));
    assert_eq!(
        position["line_range"]["end"],
        json!({"type": "old", "old_line": 6, "new_line": null, "line_code": code("src/app.js", 6, 5)})
    );
}

#[test]
fn handles_an_added_file_a_deleted_file_and_a_rename() {
    let added = VersionFile {
        old_path: "new.js".to_owned(),
        new_path: "new.js".to_owned(),
        diff: "--- /dev/null\n+++ b/new.js\n@@ -0,0 +1,2 @@\n+a\n+b\n".to_owned(),
    };
    let position =
        text_position(&version(), &added, &comment(DiffSide::Right, 1, 2)).expect("added");
    assert_eq!(
        position["line_range"]["start"]["line_code"],
        json!(code("new.js", 0, 1))
    );
    assert_eq!(position["line_range"]["end"]["new_line"], json!(2));

    let deleted = VersionFile {
        old_path: "gone.js".to_owned(),
        new_path: "gone.js".to_owned(),
        diff: "@@ -1,2 +0,0 @@\n-a\n-b\n".to_owned(),
    };
    let position =
        text_position(&version(), &deleted, &comment(DiffSide::Left, 2, 2)).expect("deleted");
    assert_eq!(position["old_line"], json!(2));
    assert_eq!(position["new_line"], json!(null));

    let renamed = VersionFile {
        old_path: "old.js".to_owned(),
        new_path: "new.js".to_owned(),
        diff: "@@ -1,2 +1,2 @@\n a\n-b\n+c\n".to_owned(),
    };
    let mut note = comment(DiffSide::Right, 1, 2);
    note.path = "new.js".to_owned();
    let position = text_position(&version(), &renamed, &note).expect("renamed");
    assert_eq!(position["old_path"], json!("old.js"));
    assert_eq!(position["new_path"], json!("new.js"));
    assert_eq!(
        position["line_range"]["start"]["line_code"],
        json!(code("new.js", 1, 1))
    );
}

#[test]
fn places_nothing_before_line_one_or_in_an_unparseable_diff() {
    assert_eq!(
        text_position(&version(), &changed(), &comment(DiffSide::Right, 0, 0)),
        None
    );
    assert_eq!(
        text_position(&version(), &changed(), &comment(DiffSide::Right, 0, 3)),
        None
    );
    let broken = VersionFile {
        diff: "@@ -1,5 +1,5 @@\n a\n@@ -9 +9 @@\n b\n".to_owned(),
        ..changed()
    };
    assert_eq!(
        text_position(&version(), &broken, &comment(DiffSide::Right, 1, 1)),
        None
    );
}
