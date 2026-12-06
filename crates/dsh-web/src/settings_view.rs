//! The `settings` Remote namespace: the redacted layered reads and the
//! revisioned writes a configuration page performs.
//!
//! Ported from the pinned oracle's
//! `@deepseek-ai/dsh-api-settings-controller/src/index.ts` (`SettingsController`)
//! over the settings seam this workspace already ports
//! (`dsh_settings::SettingsStore`):
//!
//! * `settings/describe` reports provider writability, local-document presence,
//!   and one redacted view per namespace — every `role('secret')` field is
//!   removed and reported as `{path, set}` instead;
//! * `settings/update` merges a patch, `settings/replace` rewrites a section,
//!   and `settings/mutate` applies path-addressed edits, each fenced by the
//!   revision the caller read and each answering with the namespace's new
//!   redacted view;
//! * a stale revision is `settings/conflict` (the caller must re-read), and
//!   every other refusal is `settings/rejected` with the seam's own message.
//!
//! A deployment that mounts no settings provider keeps the empty read shape this
//! port has always answered (writable `false`, no namespaces) — that is the
//! documentation of W6.1's composed-empty host, not a claim that a provider
//! exists — and its writes fail closed with the oracle's `gateway/internal`
//! composition diagnostic.
//!
//! The namespace view is projected field by field onto the oracle's camelCase
//! wire form; the port's seam types serialize snake_case and carry no wire
//! contract of their own.

use crate::rpc::RpcFailure;
use dsh_settings::{
    SettingsError, SettingsNamespaceView, SettingsPathOp, SettingsStore, codes as settings_codes,
};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

/// Composition diagnostic of a deployment with no settings provider.
pub const ABSENT_PROVIDER_MESSAGE: &str = "settings service is absent: mount @deepseek-ai/dsh-settings with @deepseek-ai/dsh-config-editor in the profile composition";

/// The write mode a refusal names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsWriteMode {
    /// Merge the supplied fields.
    Update,
    /// Replace the whole section.
    Replace,
    /// Apply path-addressed edits.
    Mutate,
}

impl SettingsWriteMode {
    /// The mode name the wire diagnostics use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Replace => "replace",
            Self::Mutate => "mutate",
        }
    }
}

/// What one namespace write set out to do.
#[derive(Clone, Debug)]
pub enum SettingsWrite {
    /// Merge this patch into the user section.
    Update(Value),
    /// Replace the user section with this value.
    Replace(Value),
    /// Apply these path ops against the stored section.
    Mutate(Vec<SettingsPathOp>),
}

impl SettingsWrite {
    fn mode(&self) -> SettingsWriteMode {
        match self {
            Self::Update(_) => SettingsWriteMode::Update,
            Self::Replace(_) => SettingsWriteMode::Replace,
            Self::Mutate(_) => SettingsWriteMode::Mutate,
        }
    }
}

/// Settings the host serves: one optional provider plus the static empty view.
/// How a settings hook applies its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsHookMode {
    /// Merge the value into the current config.
    Update,
    /// Replace the config with the value.
    Replace,
}

/// Hook invoked after a successful settings write.
pub type SettingsWriteHook = Arc<dyn Fn(&str, SettingsHookMode, &Value) + Send + Sync>;

#[derive(Clone)]
pub struct SettingsView {
    /// Whether the provider accepts writes.
    pub writable: bool,
    /// One redacted namespace view per registered namespace (static view only).
    pub namespaces: Vec<Value>,
    store: Option<Arc<Mutex<SettingsStore>>>,
    on_write: Option<SettingsWriteHook>,
}

impl std::fmt::Debug for SettingsView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsView")
            .field("writable", &self.writable)
            .field("namespaces", &self.namespaces.len())
            .field("mounted", &self.store.is_some())
            .finish()
    }
}

impl SettingsView {
    /// The empty view of a host that composes no settings provider.
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            writable: false,
            namespaces: Vec::new(),
            store: None,
            on_write: None,
        }
    }

    /// Prepare the local settings document and return its absolute path.
    ///
    /// # Errors
    ///
    /// No provider is composed, or the document cannot be created.
    pub fn prepare_document(&self) -> Result<std::path::PathBuf, String> {
        let Some(store) = &self.store else {
            return Err(ABSENT_PROVIDER_MESSAGE.to_owned());
        };
        let store = store
            .lock()
            .map_err(|_| "settings store lock is poisoned".to_owned())?;
        let path = store.document_path().to_path_buf();
        if !path.is_file() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            std::fs::write(&path, "{}\n")
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }
        Ok(path)
    }

    /// A view over one composed settings store.
    #[must_use]
    pub fn with_write_hook(mut self, hook: SettingsWriteHook) -> Self {
        self.on_write = Some(hook);
        self
    }

    pub fn with_store(store: Arc<Mutex<SettingsStore>>) -> Self {
        Self {
            writable: store.lock().is_ok_and(|store| store.writable()),
            namespaces: Vec::new(),
            store: Some(store),
            on_write: None,
        }
    }

    /// Whether this host mounts a settings provider.
    #[must_use]
    pub fn mounted(&self) -> bool {
        self.store.is_some()
    }

    /// `settings/describe` wire value.
    #[must_use]
    pub fn describe(&self) -> Value {
        let Some(store) = &self.store else {
            return json!({
                "writable": self.writable,
                "hasDocument": true,
                "namespaces": self.namespaces,
            });
        };
        let mut store = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let writable = store.writable();
        let namespaces: Vec<Value> = store.describe(true).iter().map(namespace_view).collect();
        json!({
            "writable": writable,
            "hasDocument": true,
            "namespaces": namespaces,
        })
    }

    /// Read one namespace's stored user section, when a store is mounted.
    #[must_use]
    pub fn user_section(&self, ns: &str) -> Option<Value> {
        let store = self.store.as_ref()?;
        let store = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.user_section(ns).cloned()
    }

    /// Apply one write and answer with the namespace's new redacted view.
    ///
    /// # Errors
    ///
    /// Returns `gateway/bad-request` for an empty namespace, `gateway/internal`
    /// when no provider is mounted or the namespace vanishes after the write,
    /// `settings/conflict` for a stale revision, and `settings/rejected` for
    /// every other provider refusal.
    pub fn write(
        &self,
        ns: &str,
        write: &SettingsWrite,
        expected_revision: Option<u64>,
    ) -> Result<Value, RpcFailure> {
        let mode = write.mode();
        if ns.is_empty() {
            return Err(RpcFailure::new(
                "gateway/bad-request",
                format!("invalid payload for settings.{}", mode.as_str()),
                json!({ "issues": [{ "path": ["ns"], "message": "must not be empty" }] }),
            ));
        }
        let Some(store) = &self.store else {
            return Err(RpcFailure::new(
                "gateway/internal",
                ABSENT_PROVIDER_MESSAGE,
                json!({}),
            ));
        };
        let mut store = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let applied = match write {
            SettingsWrite::Update(patch) => store.update(ns, patch, expected_revision),
            SettingsWrite::Replace(section) => store.replace(ns, section, expected_revision),
            SettingsWrite::Mutate(ops) => store.mutate(ns, ops, expected_revision),
        };
        if let Err(error) = applied {
            return Err(classify(ns, expected_revision, &error, &mut store));
        }
        let descriptor = store
            .describe(true)
            .into_iter()
            .find(|candidate| candidate.ns == ns);
        drop(store);
        if let Some(view) = &descriptor
            && let Some(hook) = &self.on_write
        {
            match write {
                SettingsWrite::Update(patch) => hook(ns, SettingsHookMode::Update, patch),
                SettingsWrite::Replace(section) => {
                    hook(ns, SettingsHookMode::Replace, section);
                }
                SettingsWrite::Mutate(_) => {
                    let section = view.user.clone().unwrap_or_else(|| view.value.clone());
                    hook(ns, SettingsHookMode::Replace, &section);
                }
            }
        }
        match descriptor {
            Some(view) => Ok(namespace_view(&view)),
            None => Err(RpcFailure::new(
                "gateway/internal",
                format!(
                    "settings namespace {ns:?} was disposed after the {}",
                    mode.as_str()
                ),
                json!({}),
            )),
        }
    }
}

/// Classify one seam refusal: a stale writer is its own outcome, not a malformed
/// request, so the caller re-reads and re-applies instead of treating the write
/// as invalid.
fn classify(
    ns: &str,
    expected_revision: Option<u64>,
    error: &SettingsError,
    store: &mut SettingsStore,
) -> RpcFailure {
    if error.code == settings_codes::CONFLICT {
        let actual = store
            .describe(true)
            .into_iter()
            .find(|candidate| candidate.ns == ns)
            .map_or(0, |view| view.revision);
        return RpcFailure::new(
            "settings/conflict",
            error.message.clone(),
            json!({
                "ns": ns,
                "expected": expected_revision.unwrap_or(actual),
                "actual": actual,
            }),
        );
    }
    RpcFailure::new(
        "settings/rejected",
        error.message.clone(),
        json!({ "ns": ns }),
    )
}

/// Project one seam view onto the configuration page's wire form, field by
/// field, so a provider answer carrying extra fields never reaches the caller.
#[must_use]
pub fn namespace_view(view: &SettingsNamespaceView) -> Value {
    let mut projected = Map::new();
    projected.insert("ns".to_owned(), Value::String(view.ns.clone()));
    projected.insert("autoGenerate".to_owned(), Value::Bool(view.auto_generate));
    projected.insert("schema".to_owned(), view.schema.clone());
    projected.insert("value".to_owned(), view.value.clone());
    if let Some(base) = &view.base {
        projected.insert("base".to_owned(), base.clone());
    }
    if let Some(user) = &view.user {
        projected.insert("user".to_owned(), user.clone());
    }
    projected.insert("applies".to_owned(), Value::String(view.applies.clone()));
    projected.insert(
        "secrets".to_owned(),
        Value::Array(
            view.secrets
                .iter()
                .map(|secret| json!({ "path": secret.path, "set": secret.set }))
                .collect(),
        ),
    );
    projected.insert("revision".to_owned(), json!(view.revision));
    Value::Object(projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_settings::{NamespaceSpec, Schema, SettingsStoreConfig};

    fn schema() -> Schema {
        Schema::object([
            (
                "apiKeyEnv",
                Schema::string()
                    .volatile()
                    .default(json!("DEEPSEEK_API_KEY")),
            ),
            (
                "models",
                Schema::array(Schema::string())
                    .volatile()
                    .default(json!(["deepseek-chat"])),
            ),
        ])
        .volatile()
    }

    fn store(home: &std::path::Path) -> Arc<Mutex<SettingsStore>> {
        let config = SettingsStoreConfig::new(home, "test")
            .with_namespace(NamespaceSpec::new("llm-deepseek", schema()));
        Arc::new(Mutex::new(SettingsStore::open(config).expect("store")))
    }

    #[test]
    fn a_write_hook_receives_a_successful_update_patch() {
        let home = tempfile::tempdir().expect("home");
        let seen = Arc::new(Mutex::new(Vec::<(String, SettingsHookMode, Value)>::new()));
        let sink = Arc::clone(&seen);
        let view = SettingsView::with_store(store(home.path())).with_write_hook(Arc::new(
            move |ns: &str, mode: SettingsHookMode, patch: &Value| {
                sink.lock()
                    .unwrap()
                    .push((ns.to_owned(), mode, patch.clone()));
            },
        ));
        view.write(
            "llm-deepseek",
            &SettingsWrite::Update(json!({"apiKeyEnv": "OTHER_KEY"})),
            None,
        )
        .expect("write");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                "llm-deepseek".to_owned(),
                SettingsHookMode::Update,
                json!({"apiKeyEnv": "OTHER_KEY"})
            )]
        );
        let stale = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Update(json!({"apiKeyEnv": "STALE"})),
                Some(0),
            )
            .expect_err("stale");
        assert_eq!(stale.code, "settings/conflict");
        assert_eq!(seen.lock().unwrap().len(), 1);
        view.write(
            "llm-deepseek",
            &SettingsWrite::Replace(json!({"apiKeyEnv": "REPLACED"})),
            None,
        )
        .expect("replace");
        assert_eq!(
            seen.lock()
                .unwrap()
                .last()
                .map(|entry| (entry.0.as_str(), entry.1)),
            Some(("llm-deepseek", SettingsHookMode::Replace))
        );
    }

    #[test]
    fn an_unmounted_provider_keeps_the_empty_read_and_fails_writes_closed() {
        let view = SettingsView::unavailable();
        assert!(!view.mounted());
        assert_eq!(
            view.describe(),
            json!({ "writable": false, "hasDocument": true, "namespaces": [] })
        );
        let failure = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Update(json!({ "apiKeyEnv": "X" })),
                None,
            )
            .expect_err("absent provider");
        assert_eq!(failure.code, "gateway/internal");
        assert_eq!(failure.message, ABSENT_PROVIDER_MESSAGE);
    }

    #[test]
    fn a_mounted_provider_reads_namespaces_and_applies_revisioned_writes() {
        let home = tempfile::tempdir().expect("home");
        let view = SettingsView::with_store(store(home.path()));
        assert!(view.mounted());
        let described = view.describe();
        assert_eq!(described["writable"], true);
        assert_eq!(described["hasDocument"], true);
        let namespaces = described["namespaces"].as_array().expect("namespaces");
        assert_eq!(namespaces.len(), 1);
        assert_eq!(namespaces[0]["ns"], "llm-deepseek");
        assert_eq!(namespaces[0]["applies"], "live");
        assert_eq!(namespaces[0]["revision"], 0);
        assert_eq!(namespaces[0]["value"]["apiKeyEnv"], "DEEPSEEK_API_KEY");
        let written = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Update(json!({ "apiKeyEnv": "OTHER_KEY" })),
                Some(0),
            )
            .expect("write");
        assert_eq!(written["revision"], 1);
        assert_eq!(written["user"]["apiKeyEnv"], "OTHER_KEY");
        let failure = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Update(json!({ "apiKeyEnv": "STALE" })),
                Some(0),
            )
            .expect_err("stale revision");
        assert_eq!(failure.code, "settings/conflict");
        assert_eq!(failure.details["ns"], "llm-deepseek");
        assert_eq!(failure.details["expected"], 0);
        assert_eq!(failure.details["actual"], 1);
        let failure = view
            .write("nope", &SettingsWrite::Update(json!({})), None)
            .expect_err("unknown namespace");
        assert_eq!(failure.code, "settings/rejected");
        assert_eq!(failure.details["ns"], "nope");
        let failure = view
            .write("", &SettingsWrite::Update(json!({})), None)
            .expect_err("empty namespace");
        assert_eq!(failure.code, "gateway/bad-request");
        assert_eq!(failure.message, "invalid payload for settings.update");
    }

    #[test]
    fn path_ops_replace_and_unset_reach_the_seam() {
        let home = tempfile::tempdir().expect("home");
        let view = SettingsView::with_store(store(home.path()));
        view.write(
            "llm-deepseek",
            &SettingsWrite::Mutate(vec![SettingsPathOp::set(["apiKeyEnv"], json!("K1"))]),
            Some(0),
        )
        .expect("mutate");
        let replaced = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Replace(json!({ "models": ["m1"] })),
                None,
            )
            .expect("replace");
        assert_eq!(replaced["value"]["models"], json!(["m1"]));
        assert_eq!(replaced["user"]["models"], json!(["m1"]));
        let unset = view
            .write(
                "llm-deepseek",
                &SettingsWrite::Mutate(vec![SettingsPathOp::unset(["models"])]),
                None,
            )
            .expect("unset");
        // `unset` returns the field to the inherited configuration, which is the
        // schema's declared default when the base declares none.
        assert_eq!(unset["user"], json!({}));
        assert_eq!(unset["value"]["models"], json!(["deepseek-chat"]));
    }

    #[test]
    fn the_projection_renames_the_seam_fields() {
        let view = SettingsNamespaceView {
            auto_generate: true,
            ns: "ns".to_owned(),
            schema: json!({ "type": "object" }),
            value: json!({}),
            base: None,
            user: None,
            applies: "live".to_owned(),
            secrets: vec![],
            revision: 7,
        };
        let projected = namespace_view(&view);
        assert_eq!(
            projected,
            json!({
                "ns": "ns",
                "autoGenerate": true,
                "schema": { "type": "object" },
                "value": {},
                "applies": "live",
                "secrets": [],
                "revision": 7,
            })
        );
    }
    #[test]
    fn prepares_the_settings_document() {
        let home = tempfile::tempdir().expect("home");
        let config = dsh_settings::SettingsStoreConfig::new(home.path(), "web");
        let store = dsh_settings::SettingsStore::open(config).expect("store");
        let view = SettingsView::with_store(Arc::new(Mutex::new(store)));
        let path = view.prepare_document().expect("prepare");
        assert!(path.is_file(), "{}", path.display());
        assert!(path.to_string_lossy().ends_with("settings.patch.json"));
    }

    #[test]
    fn an_unmounted_provider_has_no_document() {
        let error = SettingsView::unavailable().prepare_document().unwrap_err();
        assert!(error.contains("settings service is absent"));
    }
}
