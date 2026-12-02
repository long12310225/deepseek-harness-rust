//! The reference half of the seam: grammar, layering, describe/masking, and the
//! document validation a boot performs.
//!
//! Mirrors `packages/credentials/credentials-local/tests/local.spec.ts` and
//! `packages/credentials/credentials/tests/*.spec.ts`.

mod support;

use dsh_credentials::{
    CredentialRef, EnvironmentLayers, LocalCredentialProvider, ManagedStore, SOURCE_ENV,
    SOURCE_FILE, SOURCE_KEYCHAIN, SOURCE_PROJECT_ENV, SOURCE_USER_ENV, is_credential_key_segment,
    is_credential_ref_name, mask_credential, parse_credentials_document,
    render_flat_layout_migration,
};
use support::{
    bullet, document_path, home, mask, provider, provider_with_keychain, provider_with_layers,
    read_document, write_document,
};

fn key() -> CredentialRef {
    CredentialRef::parse("DSH_CRED_TEST").expect("a valid reference")
}

fn other() -> CredentialRef {
    CredentialRef::parse("DSH_CRED_OTHER").expect("a valid reference")
}

#[test]
fn masked_preview_keeps_an_identifier_and_five_leading_four_trailing_code_points() {
    let cases: Vec<(String, String)> = vec![
        ("plain".to_owned(), mask(5)),
        ("abcdefghijklmnop".to_owned(), mask(16)),
        (
            "abcdefghijklmnopq".to_owned(),
            format!("abcde{}nopq", mask(8)),
        ),
        ("sk-abcdefghijklmn".to_owned(), mask(17)),
        ("sk-abcdefghijklmnop".to_owned(), mask(19)),
        (
            "sk-abcdefghijklmnopq".to_owned(),
            format!("sk-abcde{}nopq", mask(8)),
        ),
        (
            "vendor_abcdefghijklmnopq".to_owned(),
            format!("vendor_abcde{}nopq", mask(8)),
        ),
        (
            "sk-proj-abcdefghijklmnopq".to_owned(),
            format!("sk-proj-{}nopq", mask(13)),
        ),
        (
            "abc-def_abcdefghijklmnopq".to_owned(),
            format!("abc-def_a{}nopq", mask(12)),
        ),
        ("abcdefghijklmnop-".to_owned(), mask(17)),
        ("\u{1f600}".repeat(16), mask(16)),
        (
            "\u{1f600}".repeat(17),
            format!(
                "{}{}{}",
                "\u{1f600}".repeat(5),
                mask(8),
                "\u{1f600}".repeat(4)
            ),
        ),
        (
            format!("sk-{}", "\u{1f600}".repeat(17)),
            format!(
                "sk-{}{}{}",
                "\u{1f600}".repeat(5),
                mask(8),
                "\u{1f600}".repeat(4)
            ),
        ),
        (
            "\u{1f600}_abcdefghijklmno\u{1f600}\u{1f600}".to_owned(),
            format!("\u{1f600}_abcde{}no\u{1f600}\u{1f600}", mask(8)),
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(mask_credential(&value), expected, "masking {value}");
        assert_eq!(
            mask_credential(&value).chars().count(),
            value.chars().count(),
            "the preview is same-length in code points"
        );
        assert_ne!(mask_credential(&value), value);
    }
    assert_eq!(mask_credential("\u{1f600}"), mask(1));
    assert_eq!(bullet(), '\u{2022}');
}

#[test]
fn reference_grammar_is_a_posix_shell_identifier() {
    assert!(is_credential_ref_name("DEEPSEEK_API_KEY"));
    assert!(is_credential_ref_name("_x9"));
    assert!(!is_credential_ref_name(""));
    assert!(!is_credential_ref_name("1A"));
    assert!(!is_credential_ref_name("with-dash"));
    assert!(!is_credential_ref_name("with space"));

    let error = CredentialRef::parse("not-a-ref").expect_err("rejects a dashed name");
    assert_eq!(
        error.message,
        "credential ref \"not-a-ref\" must match /^[A-Za-z_][A-Za-z0-9_]*$/"
    );
    assert_eq!(error.code, dsh_credentials::codes::INVALID_REF);
    assert_eq!(
        CredentialRef::parse("DSH_CRED_TEST")
            .expect("valid")
            .as_str(),
        "DSH_CRED_TEST"
    );
}

#[test]
fn record_key_grammar_is_disjoint_from_the_reference_grammar() {
    assert!(is_credential_key_segment("llm-pi-ai"));
    assert!(!is_credential_key_segment("LLM-PI-AI"));
    let error = dsh_credentials::CredentialKey::new("llm-pi-ai", "OpenAI")
        .expect_err("rejects an uppercase id");
    assert_eq!(
        error.message,
        "credential key segment \"OpenAI\" must match /^[a-z][a-z0-9-]*$/"
    );
    let error = dsh_credentials::CredentialKey::parse("openai-codex")
        .expect_err("rejects a single segment");
    assert_eq!(
        error.message,
        "credential key \"openai-codex\" must be \"<scope>/<id>\""
    );
    let key = dsh_credentials::CredentialKey::parse("llm-pi-ai/openai-codex").expect("valid");
    assert_eq!(key.scope(), "llm-pi-ai");
    assert_eq!(key.id(), "openai-codex");
    assert_eq!(key.as_key(), "llm-pi-ai/openai-codex");
    assert!(CredentialRef::parse("llm-pi-ai/openai-codex").is_err());
}

#[test]
fn an_absent_file_is_an_empty_writable_store() {
    let dir = home();
    let store = provider(&document_path(&dir));
    assert_eq!(store.resolve(&key()).expect("resolve"), None);
    let info = store.describe(&key()).expect("describe");
    assert!(!info.configured);
    assert!(info.writable);
    assert_eq!(info.source, None);
    assert_eq!(info.masked, None);
    assert!(!document_path(&dir).exists());
}

#[test]
fn the_managed_file_wins_over_a_non_empty_process_environment() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: from-file\n");
    let mut layers = EnvironmentLayers::empty();
    layers.set_process("DSH_CRED_TEST", "from-env");
    let store = provider_with_layers(&path, layers);

    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "from-file");
    assert_eq!(resolved.source, SOURCE_FILE);
    let info = store.describe(&key()).expect("describe");
    assert_eq!(info.source.as_deref(), Some(SOURCE_FILE));
    assert_eq!(info.masked.as_deref(), Some(mask(9).as_str()));
}

#[test]
fn an_empty_environment_value_is_absent() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: stored\n");
    let mut layers = EnvironmentLayers::empty();
    layers.set_process("DSH_CRED_TEST", "");
    let store = provider_with_layers(&path, layers);

    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.source, SOURCE_FILE);

    let empty_store = provider_with_layers(&dir.path().join("absent.yaml"), {
        let mut layers = EnvironmentLayers::empty();
        layers.set_process("DSH_CRED_TEST", "");
        layers
    });
    assert_eq!(empty_store.resolve(&key()).expect("resolve"), None);
}

#[test]
fn a_saved_value_beats_the_launch_environment_and_unset_reveals_it_again() {
    let dir = home();
    let mut layers = EnvironmentLayers::empty();
    layers.set_process("DSH_CRED_TEST", "from-launch");
    let mut store = provider_with_layers(&document_path(&dir), layers);

    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "from-launch");
    assert_eq!(resolved.source, SOURCE_ENV);

    store.set(&key(), "stored").expect("set");
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "stored");
    assert_eq!(resolved.source, SOURCE_FILE);

    store.unset(&key()).expect("unset");
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "from-launch");
    assert_eq!(resolved.source, SOURCE_ENV);
}

#[test]
fn the_project_dotenv_ranks_over_the_user_dotenv_but_never_over_the_store() {
    let dir = home();
    let path = document_path(&dir);
    let mut layers = EnvironmentLayers::empty();
    layers.set_project("DSH_CRED_TEST", "from-project");
    layers.set_user("DSH_CRED_TEST", "from-user");
    layers.set_user("DSH_CRED_OTHER", "only-user");

    let store = provider_with_layers(&path, layers.clone());
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.source, SOURCE_PROJECT_ENV);
    let resolved = store.resolve(&other()).expect("resolve").expect("a value");
    assert_eq!(resolved.source, SOURCE_USER_ENV);
    let info = store.describe(&key()).expect("describe");
    assert_eq!(info.source.as_deref(), Some(SOURCE_PROJECT_ENV));
    assert_eq!(info.masked, None);

    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: stored\n");
    let store = provider_with_layers(&path, layers);
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "stored");
    assert_eq!(resolved.source, SOURCE_FILE);
}

#[test]
fn a_write_creates_the_document_in_the_oracle_layout() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    store.set(&key(), "sk-fresh").expect("set");
    assert_eq!(
        read_document(&path),
        "version: 1\nrefs:\n  DSH_CRED_TEST: sk-fresh\n"
    );
    assert_eq!(
        store.take_events(),
        vec![dsh_credentials::CredentialsEvent::ReferenceUpdated(key())]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn unsetting_the_only_entry_leaves_an_empty_mapping() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: only\n");
    let mut store = provider(&path);
    store.unset(&key()).expect("unset");
    assert_eq!(read_document(&path), "version: 1\nrefs: {}\n");
    let reopened = provider(&path);
    assert_eq!(reopened.resolve(&key()).expect("resolve"), None);
}

#[test]
fn an_empty_value_cannot_be_stored() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    let error = store.set(&key(), "").expect_err("rejects an empty value");
    assert_eq!(
        error.message,
        "credentials-local: an empty value cannot be stored for \"DSH_CRED_TEST\"; use unset"
    );
    assert_eq!(error.code, dsh_credentials::codes::EMPTY_VALUE);
}

#[test]
fn values_no_dotenv_line_could_represent_round_trip() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let multi_line = "line one\nline two";
    let mixed_quotes = "both ' and \"";
    store.set(&key(), multi_line).expect("set multi-line");
    store.set(&other(), mixed_quotes).expect("set quoted");

    let reopened = provider(&path);
    assert_eq!(
        reopened
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .value,
        multi_line
    );
    assert_eq!(
        reopened
            .resolve(&other())
            .expect("resolve")
            .expect("a value")
            .value,
        mixed_quotes
    );
    let info = reopened.describe(&key()).expect("describe");
    assert_eq!(
        info.masked.as_deref(),
        Some(format!("line {} two", mask(8)).as_str())
    );
}

#[test]
fn document_validation_fails_boot_with_the_oracle_texts() {
    let cases: Vec<(&str, &str, &str)> = vec![
        ("a non-mapping root", "just a string\n", "must be a mapping"),
        ("a sequence root", "- DSH_CRED_TEST\n", "must be a mapping"),
        (
            "the flat layout with a non-string value",
            "DSH_CRED_TEST: [nope]\n",
            "nest the existing 1 entry under",
        ),
        (
            "the flat layout with an empty value",
            "DSH_CRED_TEST: \"\"\n",
            "pre-release flat layout",
        ),
        (
            "the flat layout with an unaddressable key",
            "not-a-ref: value\n",
            "pre-release flat layout",
        ),
        (
            "the flat layout under document directives",
            "%YAML 1.2\n---\nDSH_CRED_TEST: a\n",
            "pre-release flat layout",
        ),
        (
            "a future version",
            "version: 2\nrefs: {}\n",
            "this build reads version 1",
        ),
        (
            "a non-mapping refs section",
            "version: 1\nrefs: nope\n",
            "\"refs\" in",
        ),
        (
            "a key that is not a POSIX identifier",
            "version: 1\nrefs:\n  not-a-ref: value\n",
            "credential ref",
        ),
        (
            "a non-string value",
            "version: 1\nrefs:\n  DSH_CRED_TEST: 123\n",
            "must be a string",
        ),
        (
            "an empty value",
            "version: 1\nrefs:\n  DSH_CRED_TEST: \"\"\n",
            "is empty",
        ),
        (
            "a record key that is not scoped",
            "version: 1\nrecords:\n  codex:\n    kind: grant\n    payload: 1\n",
            "must be \"<scope>/<id>\"",
        ),
        (
            "a record that is not a mapping",
            "version: 1\nrecords:\n  llm-pi-ai/codex: token\n",
            "must be a mapping",
        ),
        (
            "a record with no kind",
            "version: 1\nrecords:\n  llm-pi-ai/codex:\n    payload: 1\n",
            "has no kind",
        ),
        (
            "a record with an unknown kind",
            "version: 1\nrecords:\n  llm-pi-ai/codex:\n    kind: token\n",
            "has unknown kind \"token\"",
        ),
        (
            "a record with an unknown field",
            "version: 1\nrecords:\n  llm-pi-ai/codex:\n    kind: grant\n    payload: 1\n    extra: 2\n",
            "has unknown field \"extra\"",
        ),
        (
            "a grant with no payload",
            "version: 1\nrecords:\n  llm-pi-ai/codex:\n    kind: grant\n",
            "has no payload",
        ),
        (
            "a non-finite payload number",
            "version: 1\nrecords:\n  llm-pi-ai/codex:\n    kind: grant\n    payload:\n      ratio: .inf\n",
            "holds a non-finite number",
        ),
        (
            "an api-key record with an empty key",
            "version: 1\nrecords:\n  llm-pi-ai/acme:\n    kind: api-key\n    key: \"\"\n",
            "has a non-string or empty key",
        ),
        (
            "an api-key record env that is not a mapping",
            "version: 1\nrecords:\n  llm-pi-ai/acme:\n    kind: api-key\n    env: nope\n",
            "has a non-mapping env",
        ),
        (
            "an api-key record env value that is empty",
            "version: 1\nrecords:\n  llm-pi-ai/acme:\n    kind: api-key\n    env:\n      AWS_PROFILE: \"\"\n",
            "must be a non-empty string",
        ),
        (
            "a duplicate key",
            "version: 1\nrefs:\n  DSH_CRED_TEST: one\n  DSH_CRED_TEST: two\n",
            "DUPLICATE_KEY",
        ),
        (
            "malformed yaml",
            "DSH_CRED_TEST: \"unterminated\n",
            "invalid document",
        ),
    ];
    for (case, text, expected) in cases {
        let error = parse_credentials_document(text, ".credentials.yaml")
            .expect_err(&format!("{case} must be refused"));
        assert!(
            error.message.contains(expected),
            "case {case}: message {:?} does not contain {expected:?}",
            error.message
        );
    }
}

#[test]
fn an_empty_document_and_a_comment_only_document_are_the_empty_store() {
    for text in ["", "{}\n", "# nothing stored yet\n"] {
        let document = parse_credentials_document(text, ".credentials.yaml").expect("empty store");
        assert!(document.refs.is_empty());
        assert!(document.records.is_empty());
        assert!(document.ignored_keys.is_empty());
    }
}

#[test]
fn a_boot_fails_loud_on_an_invalid_document_rather_than_serving_nothing() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: 123\n");
    let error = LocalCredentialProvider::open(
        dsh_credentials::CredentialProviderConfig::for_path(&path).without_watch(),
    )
    .expect_err("refuses an invalid document");
    assert!(
        error.message.contains("must be a string"),
        "{}",
        error.message
    );
}

#[test]
fn a_diagnostic_never_quotes_a_credential_value() {
    let dir = home();
    let path = document_path(&dir);
    let secret = "sk-live-DO-NOT-LOG-abcdef123456";
    write_document(&path, &format!("DSH_CRED_TEST: \"{secret}\n"));
    let error = LocalCredentialProvider::open(
        dsh_credentials::CredentialProviderConfig::for_path(&path).without_watch(),
    )
    .expect_err("refuses a malformed document");
    assert!(
        error.message.contains("invalid document"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("at line"),
        "the position survives: {}",
        error.message
    );
    assert!(
        !error.message.contains(secret),
        "the value never rides: {}",
        error.message
    );
}

#[test]
fn an_unknown_top_level_key_boots_with_a_warning_and_survives_a_write() {
    let dir = home();
    let path = document_path(&dir);
    write_document(
        &path,
        "version: 1\nGITLAB_TOKEN: glpat-secret\nACCOUNT_ID: 9007199254740993\nrefs:\n  DSH_CRED_TEST: sk-file\n",
    );
    let mut store = provider(&path);
    assert_eq!(
        store
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .value,
        "sk-file"
    );
    let ignored = store.ignored_keys().to_vec();
    assert_eq!(
        ignored,
        vec!["GITLAB_TOKEN".to_owned(), "ACCOUNT_ID".to_owned()]
    );
    let diagnostics = store.take_diagnostics();
    let warning = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "CREDENTIALS_IGNORED_KEYS")
        .expect("an ignore warning");
    assert_eq!(
        warning.message,
        format!(
            "credentials-local: ignoring unknown top-level keys \"GITLAB_TOKEN\", \"ACCOUNT_ID\" in {}; only `refs` and `records` entries resolve",
            path.display()
        )
    );
    assert!(!warning.message.contains("glpat-secret"));

    store.set(&other(), "sk-other").expect("set");
    assert_eq!(
        read_document(&path),
        "version: 1\nGITLAB_TOKEN: glpat-secret\nACCOUNT_ID: 9007199254740993\nrefs:\n  DSH_CRED_TEST: sk-file\n  DSH_CRED_OTHER: sk-other\n"
    );
}

#[test]
fn an_unreachable_parent_is_a_misconfiguration() {
    let dir = home();
    let blocker = dir.path().join("occupied");
    std::fs::write(&blocker, "a regular file\n").expect("blocker");
    let error = LocalCredentialProvider::open(
        dsh_credentials::CredentialProviderConfig::for_path(blocker.join(".credentials.yaml"))
            .without_watch(),
    )
    .expect_err("refuses an unreachable path");
    assert!(
        error.message.contains("is not a directory"),
        "{}",
        error.message
    );
}

#[cfg(unix)]
#[test]
fn a_world_readable_document_is_refused_before_its_contents_are_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = home();
    let path = document_path(&dir);
    std::fs::write(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: leaked\n").expect("seed");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("loosen");
    let error = LocalCredentialProvider::open(
        dsh_credentials::CredentialProviderConfig::for_path(&path).without_watch(),
    )
    .expect_err("refuses a world-readable document");
    assert!(
        error
            .message
            .contains("is readable beyond its owner (mode 644)"),
        "{}",
        error.message
    );
    assert!(error.message.contains("chmod 600"));
}

#[test]
fn a_disposed_provider_refuses_writes() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    store.dispose();
    let error = store
        .set(&key(), "late")
        .expect_err("refuses after disposal");
    assert_eq!(
        error.message,
        "credentials-local is disposed: cannot set \"DSH_CRED_TEST\""
    );
    assert!(store.is_closed());
}

#[test]
fn a_rotation_reaches_the_next_read_without_a_restart() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    store.set(&key(), "sk-first-rotation-value").expect("set");
    assert_eq!(
        store.describe(&key()).expect("describe").masked.as_deref(),
        Some(format!("sk-first{}alue", mask(11)).as_str())
    );
    store
        .set(&key(), "sk-second-rotation-value")
        .expect("rotate");
    assert_eq!(
        store
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .value,
        "sk-second-rotation-value"
    );
    assert_eq!(
        provider(&path)
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .value,
        "sk-second-rotation-value"
    );
}

#[test]
fn the_spec_resolves_an_explicit_path_over_the_harness_home() {
    let dir = home();
    let config =
        dsh_credentials::CredentialProviderConfig::for_path(dir.path().join("custom.yaml"))
            .without_watch();
    let spec = dsh_credentials::resolve_spec(&config);
    assert_eq!(spec.filename, dir.path().join("custom.yaml"));
    assert!(!spec.watch);

    let mut config = dsh_credentials::CredentialProviderConfig::for_path(dir.path().join("x.yaml"));
    config.dsh_home = Some(dir.path().join("home"));
    config.path = None;
    config.watch = false;
    config.debounce = std::time::Duration::from_millis(5);
    let spec = dsh_credentials::resolve_spec(&config);
    assert_eq!(
        spec.filename,
        dir.path()
            .join("home")
            .join(dsh_credentials::CREDENTIALS_FILENAME)
    );
    assert_eq!(spec.debounce, std::time::Duration::from_millis(5));
}

#[test]
fn the_flat_layout_migration_nests_the_original_lines_verbatim() {
    let flat = [
        "# keys stored before the versioned layout",
        "DSH_CRED_TEST: stored",
        "",
        "# annotates the quoted entry",
        "DSH_CRED_OTHER: 'quoted value'",
        "DSH_CRED_BLOCK: |",
        "  first line",
        "  second line",
        "records: tricky",
    ]
    .join("\n")
        + "\n";
    let migrated = [
        "version: 1",
        "refs:",
        "  # keys stored before the versioned layout",
        "  DSH_CRED_TEST: stored",
        "",
        "  # annotates the quoted entry",
        "  DSH_CRED_OTHER: 'quoted value'",
        "  DSH_CRED_BLOCK: |",
        "    first line",
        "    second line",
        "  records: tricky",
    ]
    .join("\n")
        + "\n";
    assert_eq!(
        render_flat_layout_migration(&flat).as_deref(),
        Some(migrated.as_str())
    );
    assert_eq!(
        render_flat_layout_migration("DSH_CRED_TEST: bare").as_deref(),
        Some("version: 1\nrefs:\n  DSH_CRED_TEST: bare\n")
    );
    assert_eq!(render_flat_layout_migration("{}\n"), None);
    assert_eq!(render_flat_layout_migration("# nothing\n"), None);
    assert_eq!(render_flat_layout_migration("version: 1\nrefs: {}\n"), None);
    assert_eq!(render_flat_layout_migration("DSH_CRED_TEST: \"\"\n"), None);
    assert_eq!(render_flat_layout_migration("%YAML 1.2\n---\nA: b\n"), None);
}

#[test]
fn a_flat_document_is_upgraded_on_boot_and_serves_its_keys() {
    let dir = home();
    let path = document_path(&dir);
    write_document(
        &path,
        "DSH_CRED_TEST: stored\nDSH_CRED_OTHER: |\n  first\n  second\n",
    );
    let store = provider(&path);
    assert_eq!(
        read_document(&path),
        "version: 1\nrefs:\n  DSH_CRED_TEST: stored\n  DSH_CRED_OTHER: |\n    first\n    second\n"
    );
    assert_eq!(
        store
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .value,
        "stored"
    );
    assert_eq!(
        store
            .resolve(&other())
            .expect("resolve")
            .expect("a value")
            .value,
        "first\nsecond\n"
    );
    let diagnostics = provider(&path).take_diagnostics();
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "CREDENTIALS_IGNORED_KEYS")
    );
}

#[test]
fn an_unavailable_keychain_reports_the_file_store_without_failing() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let status = store.keychain_status();
    assert!(!status.is_available());
    assert!(
        status
            .reason()
            .expect("a reason")
            .contains("no OS keychain binding"),
        "{:?}",
        status.reason()
    );
    assert_eq!(store.managed_store(), ManagedStore::File);
    store.set(&key(), "sk-file-fallback").expect("set");
    assert_eq!(
        store
            .resolve(&key())
            .expect("resolve")
            .expect("a value")
            .source,
        SOURCE_FILE
    );
    assert!(read_document(&path).contains("sk-file-fallback"));
}

#[test]
fn an_available_keychain_is_the_writable_private_store() {
    let dir = home();
    let path = document_path(&dir);
    let keychain = std::sync::Arc::new(dsh_credentials::MemoryKeychain::new());
    let mut store = provider_with_keychain(&path, std::sync::Arc::clone(&keychain));
    assert_eq!(
        store.managed_store(),
        ManagedStore::Keychain { backend: "memory" }
    );
    store.set(&key(), "sk-private-store").expect("set");
    assert!(keychain.contains("DSH_CRED_TEST"));
    assert!(!path.exists(), "no plaintext document is written");
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.source, SOURCE_KEYCHAIN);

    // The keychain outranks a hand-written file value, because both are the
    // managed store and the private one is the more protective layer.
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: from-file\n");
    store.refresh();
    let resolved = store.resolve(&key()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "sk-private-store");
    assert_eq!(resolved.source, SOURCE_KEYCHAIN);
    let info = store.describe(&key()).expect("describe");
    assert_eq!(info.source.as_deref(), Some(SOURCE_KEYCHAIN));
    assert_eq!(info.masked.as_deref(), Some(mask(16).as_str()));

    store.unset(&key()).expect("unset");
    assert!(!keychain.contains("DSH_CRED_TEST"));
    // `unset` clears every managed source, so a shadowed file entry cannot
    // resurface as if it had always been the effective value.
    assert_eq!(store.resolve(&key()).expect("resolve"), None);
    assert_eq!(read_document(&path), "version: 1\nrefs: {}\n");
}

#[test]
fn deepseek_api_key_follows_the_stored_over_environment_precedence() {
    let dir = home();
    let reference = CredentialRef::parse("DEEPSEEK_API_KEY").expect("a valid reference");
    let mut layers = EnvironmentLayers::empty();
    layers.set_process("DEEPSEEK_API_KEY", "sk-from-environment");
    let mut store = provider_with_layers(&document_path(&dir), layers);

    let resolved = store
        .resolve(&reference)
        .expect("resolve")
        .expect("a value");
    assert_eq!(resolved.value, "sk-from-environment");
    assert_eq!(resolved.source, SOURCE_ENV);
    let info = store.describe(&reference).expect("describe");
    assert_eq!(info.source.as_deref(), Some(SOURCE_ENV));
    assert_eq!(
        info.masked, None,
        "an environment value has no stored preview"
    );

    store
        .set(&reference, "sk-stored")
        .expect("a stored key outranks the exported one");
    let resolved = store
        .resolve(&reference)
        .expect("resolve")
        .expect("a value");
    assert_eq!(resolved.value, "sk-stored");
    assert_eq!(resolved.source, SOURCE_FILE);

    store.unset(&reference).expect("unset");
    let resolved = store
        .resolve(&reference)
        .expect("resolve")
        .expect("a value");
    assert_eq!(resolved.value, "sk-from-environment");
    assert_eq!(resolved.source, SOURCE_ENV);
}

#[test]
fn an_api_key_is_trimmed_and_must_be_header_safe() {
    use dsh_credentials::{ApiKeyCheck, ApiKeyRejection, normalize_api_key};

    assert_eq!(
        normalize_api_key("  sk-live-key  "),
        ApiKeyCheck::Ok("sk-live-key".to_owned())
    );
    assert_eq!(
        normalize_api_key("   "),
        ApiKeyCheck::Rejected(ApiKeyRejection::Empty)
    );
    assert_eq!(
        normalize_api_key(""),
        ApiKeyCheck::Rejected(ApiKeyRejection::Empty)
    );
    assert_eq!(
        normalize_api_key("sk live"),
        ApiKeyCheck::Rejected(ApiKeyRejection::IllegalCharacters)
    );
    assert_eq!(
        normalize_api_key("sk-\u{4f60}\u{597d}"),
        ApiKeyCheck::Rejected(ApiKeyRejection::IllegalCharacters)
    );
    assert_eq!(
        normalize_api_key("sk-tab\tkey"),
        ApiKeyCheck::Rejected(ApiKeyRejection::IllegalCharacters)
    );
    assert_eq!(ApiKeyRejection::Empty.as_str(), "empty");
    assert_eq!(
        ApiKeyRejection::IllegalCharacters.as_str(),
        "illegalCharacters"
    );
    assert_eq!(
        normalize_api_key("sk-live-key").value(),
        Some("sk-live-key")
    );
    assert_eq!(
        normalize_api_key("").rejection(),
        Some(ApiKeyRejection::Empty)
    );
}

#[test]
fn the_dotenv_subset_parses_comments_quotes_and_escapes() {
    let text = [
        "# a comment",
        "",
        "PLAIN=value",
        "export EXPORTED=yes",
        "SPACED=  padded  ",
        "QUOTED='with space'",
        "ESCAPED=\"line\\nbreak\"",
        "TRAILING=value # a note",
        "EMPTY=",
    ]
    .join("\n");
    let entries = dsh_credentials::parse_dotenv(&text);
    assert_eq!(entries.get("PLAIN").map(String::as_str), Some("value"));
    assert_eq!(entries.get("EXPORTED").map(String::as_str), Some("yes"));
    assert_eq!(entries.get("SPACED").map(String::as_str), Some("padded"));
    assert_eq!(
        entries.get("QUOTED").map(String::as_str),
        Some("with space")
    );
    assert_eq!(
        entries.get("ESCAPED").map(String::as_str),
        Some("line\nbreak")
    );
    assert_eq!(entries.get("TRAILING").map(String::as_str), Some("value"));
    assert_eq!(entries.get("EMPTY").map(String::as_str), Some(""));
}

#[test]
fn the_two_dotenv_files_are_read_into_their_layers() {
    let home = tempfile::tempdir().expect("a temp dir");
    let project = tempfile::tempdir().expect("a project dir");
    std::fs::write(project.path().join(".env"), "DSH_CRED_TEST=from-project\n")
        .expect("project env");
    std::fs::write(
        home.path().join(".env"),
        "DSH_CRED_TEST=from-home\nDSH_CRED_OTHER=only-home\n",
    )
    .expect("home env");
    let mut layers = EnvironmentLayers::empty();
    let failures = layers.load_files(Some(project.path()), home.path());
    assert!(failures.is_empty());
    assert_eq!(
        layers.get("DSH_CRED_TEST"),
        Some((SOURCE_PROJECT_ENV, "from-project"))
    );
    assert_eq!(
        layers.get("DSH_CRED_OTHER"),
        Some((SOURCE_USER_ENV, "only-home"))
    );
    assert!(layers.has_files());

    // A store reading only the two files resolves through them, and the
    // harness-home `.env` is the last layer.
    let store = provider_with_layers(&document_path(&home), layers);
    let resolved = store.resolve(&other()).expect("resolve").expect("a value");
    assert_eq!(resolved.value, "only-home");
    assert_eq!(resolved.source, SOURCE_USER_ENV);
}
