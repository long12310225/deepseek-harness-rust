//! The record half of the seam plus the document's write and migration rules.
//!
//! Mirrors `packages/credentials/credentials-local/tests/records.spec.ts` and
//! `migration.spec.ts`.

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use dsh_credentials::{
    CredentialKey, CredentialProviderConfig, CredentialRecord, CredentialsEvent,
    LocalCredentialProvider, MemoryKeychain, RecordKind, codes,
};
use serde_json::json;
use support::{
    document_path, home, provider, provider_with_keychain, read_document, write_document,
};

fn codex() -> CredentialKey {
    CredentialKey::new("llm-pi-ai", "openai-codex").expect("a valid key")
}

fn bedrock() -> CredentialKey {
    CredentialKey::new("llm-pi-ai", "amazon-bedrock").expect("a valid key")
}

fn other_owner() -> CredentialKey {
    CredentialKey::new("llm-kimi", "openai-codex").expect("a valid key")
}

fn put(
    store: &mut LocalCredentialProvider,
    key: &CredentialKey,
    record: CredentialRecord,
) -> Option<CredentialRecord> {
    store
        .modify_record(key, move |_current| Ok(Some(record)))
        .expect("write the record")
}

#[test]
fn a_grant_payload_rides_back_exactly_as_its_owner_wrote_it() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let payload = json!({
        "type": "oauth",
        "access": "at",
        "refresh": "rt",
        "expires": 1_786_000_000_000_i64,
        "accountId": "acct_1"
    });
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(payload.clone()),
    );

    assert_eq!(
        store.read_record(&codex()),
        Some(CredentialRecord::grant(payload.clone()))
    );
    let reopened = provider(&path);
    assert_eq!(
        reopened.read_record(&codex()),
        Some(CredentialRecord::grant(payload))
    );
}

#[test]
fn a_record_carrying_no_key_and_no_environment_is_configured() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    put(
        &mut store,
        &bedrock(),
        CredentialRecord::api_key(None, None),
    );
    let info = store.describe_record(&bedrock());
    assert!(info.configured);
    assert_eq!(info.kind, Some(RecordKind::ApiKey));
    assert!(info.writable);
}

#[test]
fn an_absent_record_is_unconfigured_but_writable() {
    let dir = home();
    let store = provider(&document_path(&dir));
    let info = store.describe_record(&codex());
    assert!(!info.configured);
    assert_eq!(info.kind, None);
    assert!(info.writable);
    assert_eq!(store.read_record(&codex()), None);
}

#[test]
fn provider_environment_values_are_stored_beside_or_instead_of_a_key() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let env = BTreeMap::from([("AWS_PROFILE".to_owned(), "prod".to_owned())]);
    put(
        &mut store,
        &bedrock(),
        CredentialRecord::api_key(None, Some(env.clone())),
    );
    assert_eq!(
        store.read_record(&bedrock()),
        Some(CredentialRecord::api_key(None, Some(env)))
    );
    assert!(read_document(&path).contains("AWS_PROFILE: prod"));
}

#[test]
fn references_and_records_share_one_document_without_disturbing_each_other() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let reference = dsh_credentials::CredentialRef::parse("DSH_RECORDS_KEY").expect("valid ref");
    store.set(&reference, "sk-live").expect("set");
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"token": "t"})),
    );

    assert_eq!(
        read_document(&path),
        "version: 1\nrefs:\n  DSH_RECORDS_KEY: sk-live\nrecords:\n  llm-pi-ai/openai-codex:\n    kind: grant\n    payload:\n      token: t\n"
    );
    assert_eq!(
        store
            .resolve(&reference)
            .expect("resolve")
            .expect("a value")
            .value,
        "sk-live"
    );
}

#[test]
fn every_record_shape_is_read_back_off_disk() {
    let dir = home();
    let path = document_path(&dir);
    write_document(
        &path,
        "version: 1\nrecords:\n  llm-pi-ai/openai-codex:\n    kind: grant\n    payload:\n      access: at\n  llm-pi-ai/amazon-bedrock:\n    kind: api-key\n    env:\n      AWS_PROFILE: prod\n  llm-pi-ai/azure:\n    kind: api-key\n    key: sk-azure\n  llm-pi-ai/both:\n    kind: api-key\n    key: sk-both\n    env:\n      REGION: eu\n  llm-pi-ai/ambient:\n    kind: api-key\n",
    );
    let store = provider(&path);
    assert_eq!(
        store.read_record(&codex()),
        Some(CredentialRecord::grant(json!({"access": "at"})))
    );
    assert_eq!(
        store.read_record(&bedrock()),
        Some(CredentialRecord::api_key(
            None,
            Some(BTreeMap::from([(
                "AWS_PROFILE".to_owned(),
                "prod".to_owned()
            )]))
        ))
    );
    let azure = CredentialKey::new("llm-pi-ai", "azure").expect("valid");
    assert_eq!(
        store.read_record(&azure),
        Some(CredentialRecord::api_key(Some("sk-azure".to_owned()), None))
    );
    let both = CredentialKey::new("llm-pi-ai", "both").expect("valid");
    assert_eq!(
        store.read_record(&both),
        Some(CredentialRecord::api_key(
            Some("sk-both".to_owned()),
            Some(BTreeMap::from([("REGION".to_owned(), "eu".to_owned())]))
        ))
    );
    let ambient = CredentialKey::new("llm-pi-ai", "ambient").expect("valid");
    assert_eq!(
        store.read_record(&ambient),
        Some(CredentialRecord::api_key(None, None))
    );
}

#[test]
fn records_enumerate_by_address_and_tag_without_values() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"secret": "do-not-list"})),
    );
    put(
        &mut store,
        &bedrock(),
        CredentialRecord::api_key(Some("sk-listed".to_owned()), None),
    );
    let listed = store.list_records();
    assert_eq!(
        listed,
        vec![
            dsh_credentials::CredentialRecordEntry {
                key: codex(),
                kind: RecordKind::Grant
            },
            dsh_credentials::CredentialRecordEntry {
                key: bedrock(),
                kind: RecordKind::ApiKey
            },
        ]
    );
    let rendered = serde_json::to_string(&listed).expect("serializes");
    assert!(!rendered.contains("do-not-list"));
    assert!(!rendered.contains("sk-listed"));
}

#[test]
fn a_mutation_sees_the_current_record_and_a_declined_mutation_changes_nothing() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"expires": 1})),
    );
    let _ = store.take_events();
    let before = read_document(&path);

    let mut seen = None;
    let result = store
        .modify_record(&codex(), |current| {
            seen = current.cloned();
            Ok(None)
        })
        .expect("decline");
    assert_eq!(seen, Some(CredentialRecord::grant(json!({"expires": 1}))));
    assert_eq!(result, Some(CredentialRecord::grant(json!({"expires": 1}))));
    assert_eq!(read_document(&path), before);
    assert_eq!(store.take_events(), vec![]);
}

#[test]
fn a_committed_write_and_delete_announce_but_an_absent_delete_stays_silent() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    let _ = store.take_events();
    put(&mut store, &codex(), CredentialRecord::grant(json!(1)));
    store.delete_record(&codex()).expect("delete");
    store.delete_record(&codex()).expect("absent delete");
    assert_eq!(
        store.take_events(),
        vec![
            CredentialsEvent::RecordUpdated(codex()),
            CredentialsEvent::RecordUpdated(codex()),
        ]
    );
    assert_eq!(store.read_record(&codex()), None);
}

#[test]
fn an_unobserved_external_record_edit_is_folded_into_a_write() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"v": 1})),
    );
    write_document(
        &path,
        "version: 1\nrecords:\n  llm-pi-ai/openai-codex:\n    kind: grant\n    payload:\n      v: 1\n  llm-pi-ai/amazon-bedrock:\n    kind: api-key\n    env:\n      AWS_PROFILE: prod\n",
    );
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"v": 2})),
    );
    assert_eq!(
        store.read_record(&bedrock()),
        Some(CredentialRecord::api_key(
            None,
            Some(BTreeMap::from([(
                "AWS_PROFILE".to_owned(),
                "prod".to_owned()
            )]))
        ))
    );
    assert_eq!(
        store.read_record(&codex()),
        Some(CredentialRecord::grant(json!({"v": 2})))
    );
}

#[test]
fn two_providers_writing_one_document_keep_both_records() {
    let dir = home();
    let path = document_path(&dir);
    let mut first = provider(&path);
    let mut second = provider(&path);
    for value in 1..=3 {
        put(
            &mut first,
            &codex(),
            CredentialRecord::grant(json!({"v": value})),
        );
        put(
            &mut second,
            &bedrock(),
            CredentialRecord::grant(json!({"v": value})),
        );
    }
    let reread = provider(&path);
    assert_eq!(
        reread.read_record(&codex()),
        Some(CredentialRecord::grant(json!({"v": 3})))
    );
    assert_eq!(
        reread.read_record(&bedrock()),
        Some(CredentialRecord::grant(json!({"v": 3})))
    );
}

#[test]
fn an_api_key_record_the_document_could_not_read_back_is_refused_before_rendering() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);

    let error = store
        .modify_record(&codex(), |_| {
            Ok(Some(CredentialRecord::api_key(Some(String::new()), None)))
        })
        .expect_err("empty key");
    assert_eq!(
        error.message,
        "credentials-local: record \"llm-pi-ai/openai-codex\" has an empty key; omit the field instead"
    );
    assert_eq!(error.code, codes::INVALID_RECORD);

    let error = store
        .modify_record(&codex(), |_| {
            Ok(Some(CredentialRecord::api_key(
                None,
                Some(BTreeMap::from([(
                    "not a name".to_owned(),
                    "value".to_owned(),
                )])),
            )))
        })
        .expect_err("invalid env name");
    assert!(error.message.contains("must match"), "{}", error.message);

    let error = store
        .modify_record(&codex(), |_| {
            Ok(Some(CredentialRecord::api_key(
                None,
                Some(BTreeMap::from([("AWS_REGION".to_owned(), String::new())])),
            )))
        })
        .expect_err("empty env value");
    assert_eq!(
        error.message,
        "credentials-local: record \"llm-pi-ai/openai-codex\" env \"AWS_REGION\" must be a non-empty string"
    );
    assert_eq!(store.read_record(&codex()), None);
    assert!(!path.exists(), "a refused record leaves nothing behind");
}

#[test]
fn two_owners_of_the_same_provider_id_stay_apart() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"owner": "pi-ai"})),
    );
    put(
        &mut store,
        &other_owner(),
        CredentialRecord::grant(json!({"owner": "kimi"})),
    );
    assert_eq!(
        store.read_record(&codex()),
        Some(CredentialRecord::grant(json!({"owner": "pi-ai"})))
    );
    assert_eq!(
        store.read_record(&other_owner()),
        Some(CredentialRecord::grant(json!({"owner": "kimi"})))
    );
}

#[test]
fn a_disposed_provider_refuses_record_writes() {
    let dir = home();
    let mut store = provider(&document_path(&dir));
    store.dispose();
    let error = store
        .modify_record(&codex(), |_| Ok(Some(CredentialRecord::grant(json!(1)))))
        .expect_err("refuses after disposal");
    assert_eq!(
        error.message,
        "credentials-local is disposed: cannot modify \"llm-pi-ai/openai-codex\""
    );
    let error = store
        .delete_record(&codex())
        .expect_err("refuses after disposal");
    assert_eq!(
        error.message,
        "credentials-local is disposed: cannot delete \"llm-pi-ai/openai-codex\""
    );
}

#[test]
fn a_reload_replaces_the_snapshot_wholesale_and_publishes_changes() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: boot\n");
    let mut store = provider(&path);
    let reference = dsh_credentials::CredentialRef::parse("DSH_CRED_TEST").expect("valid");
    let other = dsh_credentials::CredentialRef::parse("DSH_CRED_OTHER").expect("valid");
    let _ = store.take_events();

    write_document(
        &path,
        "version: 1\nrefs:\n  DSH_CRED_TEST: live\n  DSH_CRED_OTHER: extra\n",
    );
    let events = store.reload().expect("reload");
    assert!(events.contains(&CredentialsEvent::ReferenceUpdated(reference.clone())));
    assert!(events.contains(&CredentialsEvent::ReferenceUpdated(other.clone())));
    assert_eq!(
        store
            .resolve(&reference)
            .expect("resolve")
            .expect("a value")
            .value,
        "live"
    );
    let _ = store.take_events();

    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: live\n");
    store.refresh();
    assert_eq!(store.resolve(&other).expect("resolve"), None);
    assert_eq!(
        store.take_events(),
        vec![CredentialsEvent::ReferenceUpdated(other)]
    );
}

#[test]
fn a_reload_that_fails_keeps_the_last_good_document() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: good\n");
    let mut store = provider(&path);
    let reference = dsh_credentials::CredentialRef::parse("DSH_CRED_TEST").expect("valid");
    write_document(&path, "DSH_CRED_TEST: \"unterminated\n");
    store.refresh();
    assert_eq!(
        store
            .resolve(&reference)
            .expect("resolve")
            .expect("a value")
            .value,
        "good"
    );
    let diagnostics = store.take_diagnostics();
    let warning = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "CREDENTIALS_RELOAD_FAILED")
        .expect("a reload warning");
    assert_eq!(
        warning.message,
        format!(
            "credentials-local: reload failed at {}; keeping the last good document",
            path.display()
        )
    );
    assert!(
        !warning.message.contains("unterminated") || warning.message.contains("invalid document")
    );
}

#[test]
fn a_write_fails_loud_when_the_on_disk_document_became_invalid() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    write_document(&path, "DSH_CRED_TEST: \"unterminated\n");
    let error = store
        .set(
            &dsh_credentials::CredentialRef::parse("DSH_CRED_OTHER").expect("valid"),
            "lands",
        )
        .expect_err("refuses to overwrite what it cannot read");
    assert!(
        error.message.contains("invalid document"),
        "{}",
        error.message
    );
    assert_eq!(read_document(&path), "DSH_CRED_TEST: \"unterminated\n");
}

#[test]
fn a_keychain_value_and_a_file_record_do_not_collide() {
    let dir = home();
    let path = document_path(&dir);
    let keychain = Arc::new(MemoryKeychain::new());
    let mut store = provider_with_keychain(&path, Arc::clone(&keychain));
    let reference = dsh_credentials::CredentialRef::parse("DSH_CRED_TEST").expect("valid");
    store.set(&reference, "sk-private").expect("set");
    put(
        &mut store,
        &codex(),
        CredentialRecord::grant(json!({"token": "t"})),
    );
    assert_eq!(
        store.read_record(&codex()),
        Some(CredentialRecord::grant(json!({"token": "t"})))
    );
    assert!(read_document(&path).contains("records:"));
    assert!(!read_document(&path).contains("sk-private"));
}

#[test]
fn an_atomic_write_leaves_no_temp_file_behind() {
    let dir = home();
    let path = document_path(&dir);
    let mut store = provider(&path);
    let reference = dsh_credentials::CredentialRef::parse("DSH_CRED_TEST").expect("valid");
    store.set(&reference, "sk-one").expect("set");
    store.set(&reference, "sk-two").expect("rotate");
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .expect("list the home")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp") || name.ends_with(".lock"))
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    assert_eq!(
        read_document(&path),
        "version: 1\nrefs:\n  DSH_CRED_TEST: sk-two\n"
    );
}

#[test]
fn the_default_config_reads_the_inherited_environment() {
    let config = CredentialProviderConfig::default();
    assert!(config.watch);
    assert_eq!(config.debounce, std::time::Duration::from_millis(100));
    assert_eq!(config.path, None);
    assert!(config.keychain.is_none());
    assert!(
        config.load_dotenv,
        "the default configuration loads the two .env layers"
    );
    assert!(!CredentialProviderConfig::for_path("x.yaml").load_dotenv);
}

#[test]
fn the_watcher_publishes_an_external_edit_and_suppresses_its_own_writes() {
    let dir = home();
    let path = document_path(&dir);
    write_document(&path, "version: 1\nrefs:\n  DSH_CRED_TEST: boot\n");
    let mut store = LocalCredentialProvider::open(CredentialProviderConfig::for_path(&path))
        .expect("open with the watcher");
    let reference = dsh_credentials::CredentialRef::parse("DSH_CRED_TEST").expect("valid");
    let other = dsh_credentials::CredentialRef::parse("DSH_CRED_OTHER").expect("valid");
    let _ = store.take_events();

    write_document(
        &path,
        "version: 1\nrefs:\n  DSH_CRED_TEST: live\n  DSH_CRED_OTHER: extra\n",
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
    assert_eq!(
        store
            .resolve(&reference)
            .expect("resolve")
            .expect("a value")
            .value,
        "live"
    );
    assert_eq!(
        store
            .resolve(&other)
            .expect("resolve")
            .expect("a value")
            .value,
        "extra"
    );
    let events = store.take_events();
    assert!(events.contains(&CredentialsEvent::ReferenceUpdated(reference.clone())));
    assert!(events.contains(&CredentialsEvent::ReferenceUpdated(other)));

    // A self-write publishes exactly its own event; the watcher echo of our own
    // content is recognized by the text cache.
    let _ = store.take_events();
    let before = store.take_events().len();
    store.set(&reference, "self-written").expect("set");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let _ = store.poll_external_change().expect("poll");
    assert_eq!(store.take_events().len(), before + 1);
    assert_eq!(
        store
            .resolve(&reference)
            .expect("resolve")
            .expect("a value")
            .value,
        "self-written"
    );
}
