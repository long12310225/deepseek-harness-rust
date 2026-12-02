//! Anonymous identity creation, adoption, persistence, and best-effort failure.
//!
//! Port of `@deepseek-ai/dsh-anonymous-user-id/tests/anonymous-user-id.spec.ts`:
//! a bare UUID line under the harness home, memoized per resolved path, adopted
//! when valid, replaced when corrupt, and still usable when the home is
//! unwritable.

use dsh_telemetry::{
    ANONYMOUS_USER_ID_FILE_NAME, AnonymousUserId, anonymous_user_id_path,
    get_or_create_anonymous_user_id, read_persisted_id,
};

const KNOWN: &str = "11111111-1111-4111-8111-111111111111";

#[test]
fn creates_a_bare_uuid_line_under_the_harness_home() {
    let home = tempfile::tempdir().expect("temp home");
    let id = get_or_create_anonymous_user_id(home.path());

    let path = anonymous_user_id_path(home.path());
    assert_eq!(
        path.file_name().and_then(std::ffi::OsStr::to_str),
        Some(ANONYMOUS_USER_ID_FILE_NAME)
    );
    let text = std::fs::read_to_string(&path).expect("id file exists");
    assert_eq!(text, format!("{id}\n"));
    assert_eq!(AnonymousUserId::parse(id.as_str()), Some(id.clone()));
    assert_eq!(read_persisted_id(&path), Some(id.clone()));
}

#[test]
fn returns_the_same_id_on_every_later_call() {
    let home = tempfile::tempdir().expect("temp home");
    let first = get_or_create_anonymous_user_id(home.path());
    let path = anonymous_user_id_path(home.path());
    let text = std::fs::read_to_string(&path).expect("id file exists");

    let second = get_or_create_anonymous_user_id(home.path());
    assert_eq!(first, second);
    assert_eq!(
        std::fs::read_to_string(&path).expect("id file exists"),
        text
    );
}

#[test]
fn adopts_a_persisted_valid_id() {
    let home = tempfile::tempdir().expect("temp home");
    let path = anonymous_user_id_path(home.path());
    std::fs::write(&path, format!("{KNOWN}\n")).expect("seed id");

    let id = get_or_create_anonymous_user_id(home.path());
    assert_eq!(id.as_str(), KNOWN);
    assert_eq!(id.to_string(), KNOWN);
}

#[test]
fn replaces_a_corrupt_file() {
    let home = tempfile::tempdir().expect("temp home");
    let path = anonymous_user_id_path(home.path());
    std::fs::write(&path, "not-a-uuid\n").expect("seed corrupt file");

    let id = get_or_create_anonymous_user_id(home.path());
    assert!(AnonymousUserId::parse(id.as_str()).is_some());
    assert_eq!(
        std::fs::read_to_string(&path).expect("id file exists"),
        format!("{id}\n")
    );
}

#[test]
fn a_deleted_file_keeps_the_process_memoized_id() {
    let home = tempfile::tempdir().expect("temp home");
    let first = get_or_create_anonymous_user_id(home.path());
    let path = anonymous_user_id_path(home.path());
    std::fs::remove_file(&path).expect("remove id file");

    let again = get_or_create_anonymous_user_id(home.path());
    assert_eq!(first, again);
    assert!(!path.exists());
}

#[test]
fn an_unwritable_home_still_yields_a_usable_id() {
    // A file where the harness home should be makes every create/write fail.
    let directory = tempfile::tempdir().expect("temp dir");
    let home = directory.path().join("home-is-a-file");
    std::fs::write(&home, b"not a directory").expect("seed file");

    let id = get_or_create_anonymous_user_id(&home);
    assert!(AnonymousUserId::parse(id.as_str()).is_some());
    assert!(!anonymous_user_id_path(&home).exists());
}

#[test]
fn rejects_text_that_is_not_a_uuid() {
    assert_eq!(AnonymousUserId::parse(""), None);
    assert_eq!(AnonymousUserId::parse("not-a-uuid"), None);
    assert_eq!(
        AnonymousUserId::parse(KNOWN).map(|id| id.as_str().to_owned()),
        Some(KNOWN.to_owned())
    );
}
