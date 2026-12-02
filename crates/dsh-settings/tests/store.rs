//! The settings service: layered reads, defaults, path edits, revisions,
//! redaction, migration, the legacy import, and atomic persistence.
//!
//! Mirrors `packages/settings/settings/tests/configuration.spec.ts` and
//! `configuration-inheritance.spec.ts` at the value-layer level.

use std::path::{Path, PathBuf};

use dsh_settings::{
    NamespaceSpec, Schema, SettingsPathOp, SettingsStore, SettingsStoreConfig, codes,
    legacy_section_entry,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn probe_schema() -> Schema {
    Schema::object([
        ("ordinary", Schema::string().required()),
        (
            "count",
            Schema::number()
                .bounds(Some(1.0), None)
                .default(json!(2))
                .volatile(),
        ),
        ("token", Schema::string().secret().volatile()),
        (
            "list",
            Schema::array(Schema::object([
                ("name", Schema::string().required()),
                ("token", Schema::string().secret()),
            ]))
            .volatile(),
        ),
    ])
}

fn model_schema() -> Schema {
    Schema::object([
        ("provider", Schema::string().volatile()),
        ("model", Schema::string().volatile()),
    ])
}

fn first() -> NamespaceSpec {
    NamespaceSpec::new("first", probe_schema())
        .with_base(json!({"ordinary": "fixed", "token": "private"}))
}

fn second() -> NamespaceSpec {
    NamespaceSpec::new("second", probe_schema()).with_base(json!({"ordinary": "second"}))
}

fn config(home: &Path) -> SettingsStoreConfig {
    SettingsStoreConfig::new(home, "test")
        .with_namespace(first())
        .with_namespace(second())
}

fn open(home: &TempDir) -> SettingsStore {
    SettingsStore::open(config(home.path())).expect("the store opens")
}

fn document_path(home: &TempDir) -> PathBuf {
    home.path()
        .join("profiles")
        .join("test")
        .join(dsh_settings::SETTINGS_DOCUMENT_FILENAME)
}

fn read_document(home: &TempDir) -> String {
    std::fs::read_to_string(document_path(home)).expect("read the document")
}

fn write_document(home: &TempDir, text: &str) {
    let path = document_path(home);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the profile dir");
    std::fs::write(path, text).expect("seed the document");
}

fn view(store: &mut SettingsStore, ns: &str) -> dsh_settings::SettingsNamespaceView {
    store
        .describe(true)
        .into_iter()
        .find(|view| view.ns == ns)
        .expect("the namespace describes")
}

#[test]
fn a_read_reports_defaults_the_layers_and_the_secret_slot_but_never_the_secret() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let first = view(&mut store, "first");
    assert_eq!(first.value, json!({"count": 2, "list": []}));
    assert!(first.auto_generate);
    assert_eq!(first.applies, "live");
    assert_eq!(first.revision, 0);
    assert_eq!(
        first.secrets,
        vec![dsh_settings::SettingsSecretView {
            path: vec!["token".to_owned()],
            set: true
        }]
    );
    let rendered = serde_json::to_string(&first).expect("serializes");
    assert!(!rendered.contains("private"));
    assert_eq!(first.base, Some(json!({"count": 2, "list": []})));
    assert_eq!(
        first.schema["type"],
        json!("object"),
        "the serialized schema envelope rides along"
    );
    assert_eq!(first.schema["dict"]["count"]["type"], json!("number"));
    assert_eq!(first.schema["dict"]["count"]["meta"]["min"], json!(1.0));
    assert_eq!(
        first.schema["dict"]["token"]["meta"]["role"],
        json!("secret")
    );
    assert!(
        first.schema["dict"]["count"]["meta"]
            .get("volatile")
            .is_none(),
        "the form strips volatile metadata"
    );

    // The unredacted read still carries the value, which is what a Host-side
    // writer needs to merge without restating secrets.
    let raw = store
        .describe(false)
        .into_iter()
        .find(|view| view.ns == "first")
        .expect("describes");
    assert_eq!(
        raw.value,
        json!({"count": 2, "token": "private", "list": []})
    );
}

#[test]
fn instances_stay_isolated_and_ordinary_fields_are_hidden() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    assert_eq!(
        view(&mut store, "first").value,
        json!({"count": 5, "list": []})
    );
    assert_eq!(
        view(&mut store, "second").value,
        json!({"count": 2, "list": []})
    );
    store
        .mutate("first", &[SettingsPathOp::unset(["count"])], None)
        .expect("unset");
    assert_eq!(
        view(&mut store, "first").value,
        json!({"count": 2, "list": []})
    );
}

#[test]
fn a_write_persists_the_oracle_layout_atomically() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    assert_eq!(
        read_document(&home),
        "{\"version\":1,\"namespaces\":{\"first\":{\"config\":{\"count\":5,\"token\":\"private\",\"list\":[]}}}}\n"
    );
    let leftovers: Vec<String> =
        std::fs::read_dir(document_path(&home).parent().expect("a parent"))
            .expect("list the profile dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp") || name.ends_with(".lock"))
            .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(document_path(&home))
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn invalid_values_and_non_volatile_fields_are_refused_without_touching_the_document() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    let before = read_document(&home);

    let error = store
        .update("first", &json!({"count": 0}), None)
        .expect_err("min bound");
    assert_eq!(error.code, codes::INVALID_VALUE);
    assert_eq!(error.message, "Config field \"count\" must be >= 1");

    let error = store
        .update("first", &json!({"ordinary": "changed"}), None)
        .expect_err("ordinary field");
    assert_eq!(error.code, codes::NOT_VOLATILE);
    assert_eq!(error.message, "Config field \"ordinary\" is not volatile");

    assert_eq!(read_document(&home), before);
}

#[test]
fn an_unknown_namespace_and_a_namespaced_without_volatile_fields_are_refused_by_name() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let error = store
        .update("missing", &json!({}), None)
        .expect_err("unknown");
    assert_eq!(error.code, codes::UNKNOWN_NAMESPACE);
    assert_eq!(error.message, "No configurable plugin entry \"missing\"");

    let config = SettingsStoreConfig::new(home.path(), "test").with_namespace(NamespaceSpec::new(
        "plain",
        Schema::object([("ordinary", Schema::string())]),
    ));
    let mut plain = SettingsStore::open(config).expect("opens");
    let error = plain
        .update("plain", &json!({}), None)
        .expect_err("no form");
    assert_eq!(error.code, codes::NO_VOLATILE_FIELDS);
    assert_eq!(
        error.message,
        "Plugin entry \"plain\" has no volatile fields"
    );
    assert!(
        plain.describe(true).is_empty(),
        "a namespace without a form is omitted"
    );
}

#[test]
fn a_write_refuses_a_stale_revision_with_the_oracle_message() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    assert_eq!(view(&mut store, "first").revision, 0);
    store
        .update("first", &json!({"count": 7}), Some(0))
        .expect("the current revision writes");
    assert_eq!(view(&mut store, "first").revision, 1);

    let error = store
        .update("first", &json!({"count": 8}), Some(0))
        .expect_err("stale revision");
    assert_eq!(error.code, codes::CONFLICT);
    assert_eq!(
        error.message,
        "settings namespace \"first\" changed since it was read (expected revision 0, now 1)"
    );
    assert_eq!(view(&mut store, "first").value["count"], json!(7));
}

#[test]
fn array_paths_append_edit_and_remove_without_restating_secrets() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update(
            "first",
            &json!({"list": [{"name": "first", "token": "hidden"}]}),
            None,
        )
        .expect("seed the list");
    store
        .mutate(
            "first",
            &[
                SettingsPathOp::set(["list", "0", "name"], json!("renamed")),
                SettingsPathOp::set(["list", "1"], json!({"name": "second"})),
            ],
            None,
        )
        .expect("edit the list");
    let raw = store
        .describe(false)
        .into_iter()
        .find(|view| view.ns == "first")
        .expect("describes");
    assert_eq!(
        raw.value["list"],
        json!([{"name": "renamed", "token": "hidden"}, {"name": "second"}])
    );
    store
        .mutate("first", &[SettingsPathOp::unset(["list", "1"])], None)
        .expect("remove the row");
    assert_eq!(
        view(&mut store, "first").value["list"],
        json!([{"name": "renamed"}])
    );
}

#[test]
fn out_of_range_array_paths_and_a_non_object_root_are_refused() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"list": [{"name": "one"}]}), None)
        .expect("seed");
    for path in [
        vec!["list", "-1"],
        vec!["list", "2"],
        vec!["list", "1", "name"],
    ] {
        let error = store
            .mutate(
                "first",
                &[SettingsPathOp::set(path.clone(), json!("x"))],
                None,
            )
            .expect_err("out of range");
        assert_eq!(error.code, codes::INVALID_INPUT, "path {path:?}");
        assert!(
            error.message.starts_with("Config array index \""),
            "{}",
            error.message
        );
        assert!(
            error.message.ends_with("is out of range"),
            "{}",
            error.message
        );
    }
    let error = store
        .mutate(
            "first",
            &[SettingsPathOp::set(Vec::<String>::new(), json!([]))],
            None,
        )
        .expect_err("non-object root");
    assert_eq!(error.message, "Config root must be a plain object");
    let error = store
        .update("first", &json!([]), None)
        .expect_err("non-plain root");
    assert_eq!(error.message, "Config $ contains a non-plain root");
}

#[test]
fn a_replacement_resets_live_fields_and_removes_the_pinned_section() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update(
            "first",
            &json!({"count": 7, "list": [{"name": "custom"}]}),
            None,
        )
        .expect("update");
    store.replace("first", &json!({}), None).expect("replace");
    assert_eq!(
        store
            .describe(false)
            .into_iter()
            .find(|view| view.ns == "first")
            .expect("describes")
            .value,
        json!({"count": 2, "token": "private", "list": []})
    );
    assert_eq!(
        read_document(&home),
        "{\"version\":1,\"namespaces\":{}}\n",
        "a section equal to the inherited one is not pinned"
    );
}

#[test]
fn unsetting_an_inherited_secret_restores_it_without_returning_it_to_forms() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"token": "changed"}), None)
        .expect("override the secret");
    store
        .mutate("first", &[SettingsPathOp::unset(["token"])], None)
        .expect("restore the secret");
    let raw = store
        .describe(false)
        .into_iter()
        .find(|view| view.ns == "first")
        .expect("describes");
    assert_eq!(raw.value["token"], json!("private"));
    let rendered = serde_json::to_string(&store.describe(true)).expect("serializes");
    assert!(!rendered.contains("private"));
}

#[test]
fn a_removed_namespace_is_invalidated_once() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let original = view(&mut store, "first");
    let _ = store.take_events();
    store.remove_namespace("first").expect("remove");
    assert!(!store.describe(true).iter().any(|view| view.ns == "first"));
    let updates = store.take_events();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].ns, "first");
    assert_eq!(updates[0].revision, original.revision + 1);
    assert_eq!(updates[0].event_name(), "settings/document-updated");
    store.describe(true);
    assert!(store.take_events().is_empty(), "the removal publishes once");
}

#[test]
fn a_page_policy_is_reversible_and_scoped_to_its_instance() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    assert!(view(&mut store, "first").auto_generate);
    assert!(view(&mut store, "second").auto_generate);
    let policy = store.configure("first", false).expect("configure");
    assert!(!view(&mut store, "first").auto_generate);
    assert!(view(&mut store, "second").auto_generate);
    let error = store
        .configure("first", true)
        .expect_err("already configured");
    assert_eq!(error.code, codes::POLICY_CONFIGURED);
    assert_eq!(
        error.message,
        "Settings presentation is already configured for this plugin instance"
    );
    store.release_policy(policy.clone());
    assert!(view(&mut store, "first").auto_generate);
    let released = store.configure("first", false).expect("reconfigure");
    store.release_policy(policy);
    assert!(
        !view(&mut store, "first").auto_generate,
        "a superseded policy release is a no-op"
    );
    store.release_policy(released);
    assert!(view(&mut store, "first").auto_generate);
}

#[test]
fn a_pre_versioned_document_is_migrated_in_place() {
    let home = tempfile::tempdir().expect("a temp dir");
    write_document(&home, "{\"first\":{\"count\":7}}\n");
    let mut store = open(&home);
    assert_eq!(
        read_document(&home),
        "{\"version\":1,\"namespaces\":{\"first\":{\"config\":{\"count\":7}}}}\n"
    );
    assert_eq!(view(&mut store, "first").value["count"], json!(7));
    let diagnostics = store.take_diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SETTINGS_MIGRATED")
    );
}

#[test]
fn a_future_document_version_is_refused() {
    let home = tempfile::tempdir().expect("a temp dir");
    write_document(&home, "{\"version\":2,\"namespaces\":{}}\n");
    let error = SettingsStore::open(config(home.path())).expect_err("wrong version");
    assert_eq!(error.code, codes::DOCUMENT_VERSION);
    assert_eq!(
        error.message,
        format!(
            "settings: {} declares version 2; this build reads version 1",
            document_path(&home).display()
        )
    );
}

#[test]
fn the_legacy_document_is_imported_once_and_rejected_sections_stay_in_the_renamed_file() {
    let home = tempfile::tempdir().expect("a temp dir");
    let legacy = home.path().join("settings.yaml");
    std::fs::write(
        &legacy,
        "default-model:\n  model: legacy\nfirst:\n  ordinary: rejected\nmissing:\n  count: 1\n",
    )
    .expect("seed the legacy document");
    let store_config = config(home.path()).with_namespace(
        NamespaceSpec::new("default-model", model_schema())
            .with_base(json!({"provider": "test", "model": "original"})),
    );
    let mut store = SettingsStore::open(store_config.clone()).expect("opens");
    assert!(!legacy.exists());
    let imported = home.path().join("settings.yaml.imported");
    let text = std::fs::read_to_string(&imported).expect("the renamed file");
    assert!(text.contains("rejected"));
    assert_eq!(store.imported_sections(), &["default-model".to_owned()]);
    let diagnostics = store.take_diagnostics();
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "SETTINGS_IMPORT_REJECTED"
            && diagnostic.message.contains("section first of")
            && diagnostic
                .message
                .contains("was not imported into entry first")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "SETTINGS_IMPORTED" && diagnostic.message.contains("into profile test")
    }));
    assert_eq!(
        store
            .describe(true)
            .into_iter()
            .find(|view| view.ns == "default-model")
            .expect("the imported namespace describes")
            .value["model"],
        json!("legacy")
    );
    assert!(read_document(&home).contains("\"model\":\"legacy\""));

    // A second boot finds no legacy document and imports nothing again.
    let reopened = SettingsStore::open(store_config).expect("opens again");
    assert!(reopened.imported_sections().is_empty());
}

#[test]
fn an_empty_legacy_document_is_renamed_without_a_write() {
    let home = tempfile::tempdir().expect("a temp dir");
    std::fs::write(home.path().join("settings.yaml"), "").expect("seed");
    let store = SettingsStore::open(config(home.path())).expect("opens");
    assert!(store.imported_sections().is_empty());
    assert_eq!(
        std::fs::read_to_string(home.path().join("settings.yaml.imported")).expect("renamed"),
        ""
    );
}

#[test]
fn legacy_section_ids_are_remapped_by_name() {
    assert_eq!(legacy_section_entry("ui-developer-tools"), "ui-settings");
    assert_eq!(legacy_section_entry("ui-onboarding"), "ui-settings-general");
    assert_eq!(
        legacy_section_entry("shell"),
        if cfg!(windows) {
            "pwsh-sandbox"
        } else {
            "bash-sandbox"
        }
    );
    assert_eq!(legacy_section_entry("default-model"), "default-model");
}

#[test]
fn an_external_edit_is_folded_into_the_next_write_and_published_on_reload() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    write_document(
        &home,
        "{\"version\":1,\"namespaces\":{\"first\":{\"config\":{\"count\":9}},\"second\":{\"config\":{\"count\":3}}}}\n",
    );
    let events = store.reload_from_disk().expect("reload");
    assert!(!events.is_empty());
    assert_eq!(view(&mut store, "second").value["count"], json!(3));
    assert_eq!(view(&mut store, "first").value["count"], json!(9));

    // A write still lands on the document, keeping the foreign namespace.
    store
        .update("first", &json!({"count": 6}), None)
        .expect("update");
    let document = read_document(&home);
    assert!(document.contains("\"second\":{\"config\":{\"count\":3}}"));
    assert!(document.contains("\"count\":6"));
}

#[test]
fn a_disposed_store_refuses_writes() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    store.dispose();
    let error = store
        .update("first", &json!({"count": 5}), None)
        .expect_err("disposed");
    assert_eq!(error.code, codes::DISPOSED);
    assert_eq!(error.message, "settings: the store is disposed");
}

#[test]
fn the_describe_value_reports_writability_and_document_presence() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let value = store.describe_value(true);
    assert!(value.writable);
    assert!(!value.has_document);
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    let value = store.describe_value(true);
    assert!(value.has_document);
    assert_eq!(value.namespaces.len(), 2);
    let path = store.prepare_document().expect("prepares");
    assert_eq!(path, document_path(&home));
}

#[test]
fn the_document_is_created_on_first_write_with_a_trailing_newline() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    assert!(!document_path(&home).exists());
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    let text = read_document(&home);
    assert!(text.ends_with('\n'));
    assert!(!text.contains("\n\n"));
}

#[test]
fn the_schema_of_one_namespace_survives_a_round_trip_through_the_serialized_envelope() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let view = view(&mut store, "first");
    let rendered: Value = serde_json::from_str(&serde_json::to_string(&view.schema).expect("ser"))
        .expect("deserializes");
    assert_eq!(rendered["dict"]["list"]["type"], json!("array"));
    assert_eq!(rendered["dict"]["list"]["meta"]["volatile"], Value::Null);
    assert_eq!(rendered["dict"]["list"]["inner"]["type"], json!("object"));
}

#[test]
fn the_store_reports_its_home_and_profile() {
    let home = tempfile::tempdir().expect("a temp dir");
    let store = open(&home);
    assert_eq!(store.home(), home.path());
    assert_eq!(store.profile(), "test");
    assert!(store.writable());
}

#[test]
fn the_base_and_user_layers_are_reported_beside_the_resolved_value() {
    let home = tempfile::tempdir().expect("a temp dir");
    let mut store = open(&home);
    let initial = view(&mut store, "first");
    assert_eq!(initial.base, Some(json!({"count": 2, "list": []})));
    assert_eq!(initial.user, Some(json!({})));

    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    let after = view(&mut store, "first");
    assert_eq!(after.value, json!({"count": 5, "list": []}));
    assert_eq!(after.base, Some(json!({"count": 2, "list": []})));
    assert_eq!(after.user, Some(json!({"count": 5, "list": []})));
    assert!(
        serde_json::to_string(&after)
            .expect("serializes")
            .contains("\"applies\":\"live\""),
        "the view states that the owner applies changes live"
    );
}

#[test]
fn the_watcher_publishes_an_external_edit() {
    let home = tempfile::tempdir().expect("a temp dir");
    let store_config = config(home.path()).with_watch();
    let mut store = SettingsStore::open(store_config).expect("opens with the watcher");
    store
        .update("first", &json!({"count": 5}), None)
        .expect("update");
    write_document(
        &home,
        "{\"version\":1,\"namespaces\":{\"first\":{\"config\":{\"count\":9}}}}\n",
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if store.poll_external_change().expect("poll") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the watcher reported no event within ten seconds"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(view(&mut store, "first").value["count"], json!(9));
}
