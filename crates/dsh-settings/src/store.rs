//! The settings service: namespaces, layered values, revisioned edits, and one
//! atomic document.
//!
//! Port of `packages/settings/settings/src/index.ts` (`SettingsForms`). A
//! namespace is one uniquely addressed profile plugin entry, its schema is the
//! per-namespace typed declaration, and every read returns the resolved value,
//! the composition base, and the raw user section, each projected to the fields
//! a form may edit.
//!
//! Write paths mirror the oracle:
//!
//! - [`SettingsStore::update`] merges submitted fields into the user section;
//! - [`SettingsStore::replace`] resets the live fields to the inherited
//!   configuration before applying the submitted section;
//! - [`SettingsStore::mutate`] applies path-addressed edits, resolving an
//!   `unset` against the inherited layer so removing an override restores the
//!   inherited value instead of deleting the field;
//! - every write validates the complete form and refuses a stale revision
//!   before persistence, and a section equal to the inherited one is removed
//!   from the document rather than pinned.
//!
//! Revisions follow the oracle: a namespace starts at revision 0 and increments
//! whenever a `describe` observes a changed raw entry (schema, base, or user
//! section); a removed namespace increments once and publishes
//! `settings/document-updated`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use indexmap::IndexMap;
use notify::Watcher as _;
use serde_json::{Map as JsonMap, Value};

use crate::atomic::with_file_lock;
use crate::document::{
    LEGACY_SETTINGS_FILENAME, SETTINGS_DOCUMENT_FILENAME, SettingsDocument, watch_directory,
};
use crate::edits::{
    SettingsPathOpRef, apply_mutation, clone_json_shaped, not_volatile, validate_paths,
};
use crate::error::{SettingsError, codes};
use crate::redact::redact_secrets;
use crate::schema::{
    Schema, is_volatile_path, merge_layers, project_form, resolve_config, validate_value,
    volatile_form,
};
use crate::types::{
    DiagnosticLevel, PagePolicyToken, SettingsDescribeValue, SettingsDiagnostic, SettingsEvent,
    SettingsNamespaceView, SettingsPathOp, SettingsSecretView,
};

/// How long a document write waits for the cross-process writer lock.
pub const DOCUMENT_LOCK_WAIT: Duration = Duration::from_millis(30_000);

/// One registered namespace: the profile entry id, its schema, and the
/// composition base the user layer sits on.
#[derive(Clone, Debug)]
pub struct NamespaceSpec {
    /// The profile entry id.
    pub id: String,
    /// The entry's typed schema.
    pub schema: Schema,
    /// The inherited (composition) configuration layer.
    pub base: Value,
}

impl NamespaceSpec {
    /// A namespace with an empty composition base.
    #[must_use]
    pub fn new(id: impl Into<String>, schema: Schema) -> Self {
        Self {
            id: id.into(),
            schema,
            base: Value::Object(JsonMap::new()),
        }
    }

    /// Give the namespace its composition base layer.
    #[must_use]
    pub fn with_base(mut self, base: Value) -> Self {
        self.base = base;
        self
    }

    /// Build a namespace from a standard JSON Schema and composition base.
    ///
    /// # Errors
    ///
    /// The schema is not a JSON object or contains an unsupported root.
    pub fn from_standard(
        id: impl Into<String>,
        schema: &Value,
        base: Value,
    ) -> Result<Self, String> {
        Ok(Self::new(id, Schema::from_standard_json(schema)?).with_base(base))
    }
}

/// Configuration for one settings store.
#[derive(Clone, Debug)]
pub struct SettingsStoreConfig {
    /// The harness home (`$DSH_HOME`).
    pub home: PathBuf,
    /// The profile name whose document this store owns.
    pub profile: String,
    /// Every namespace the profile composition mounts.
    pub namespaces: Vec<NamespaceSpec>,
    /// Whether to watch the document for external edits.
    pub watch: bool,
}

impl SettingsStoreConfig {
    /// A config for one profile under one harness home.
    #[must_use]
    pub fn new(home: impl Into<PathBuf>, profile: impl Into<String>) -> Self {
        Self {
            home: home.into(),
            profile: profile.into(),
            namespaces: Vec::new(),
            watch: false,
        }
    }

    /// Register one namespace.
    #[must_use]
    pub fn with_namespace(mut self, spec: NamespaceSpec) -> Self {
        self.namespaces.push(spec);
        self
    }

    /// Register several namespaces.
    #[must_use]
    pub fn with_namespaces(mut self, specs: impl IntoIterator<Item = NamespaceSpec>) -> Self {
        self.namespaces.extend(specs);
        self
    }

    /// Watch the document for external edits.
    #[must_use]
    pub fn with_watch(mut self) -> Self {
        self.watch = true;
        self
    }
}

/// One active namespace's state.
#[derive(Clone, Debug)]
struct NamespaceState {
    schema: Schema,
    base: Value,
    user: Value,
    auto_generate: bool,
    policy: Option<u64>,
}

/// One namespace's revision bookkeeping.
#[derive(Clone, Debug)]
struct RevisionState {
    fingerprint: Option<String>,
    revision: u64,
}

/// One live document watcher; dropping it stops notifications.
#[derive(Debug)]
struct DocumentWatcher {
    _watcher: notify::RecommendedWatcher,
    receiver: Receiver<PathBuf>,
}

/// The settings service.
#[derive(Debug)]
pub struct SettingsStore {
    home: PathBuf,
    profile: String,
    document_path: PathBuf,
    legacy_path: PathBuf,
    document: SettingsDocument,
    namespaces: IndexMap<String, NamespaceState>,
    revisions: BTreeMap<String, RevisionState>,
    events: Vec<SettingsEvent>,
    diagnostics: Vec<SettingsDiagnostic>,
    imported: Vec<String>,
    watcher: Option<DocumentWatcher>,
    closed: bool,
    next_policy: u64,
}

impl SettingsStore {
    /// Open the store for one profile: load (and migrate) its document, register
    /// the composition's namespaces, then import the removed legacy
    /// `settings.yaml` once.
    ///
    /// # Errors
    ///
    /// Fails when the document cannot be read or trusted, or when two
    /// namespaces share an id.
    pub fn open(config: SettingsStoreConfig) -> Result<Self, SettingsError> {
        let profile_dir = config.home.join("profiles").join(&config.profile);
        let document_path = profile_dir.join(SETTINGS_DOCUMENT_FILENAME);
        let legacy_path = config.home.join(LEGACY_SETTINGS_FILENAME);
        let (document, migrated) = SettingsDocument::load(&document_path)?;
        let mut store = Self {
            home: config.home,
            profile: config.profile,
            document_path,
            legacy_path,
            document,
            namespaces: IndexMap::new(),
            revisions: BTreeMap::new(),
            events: Vec::new(),
            diagnostics: Vec::new(),
            imported: Vec::new(),
            watcher: None,
            closed: false,
            next_policy: 1,
        };
        if migrated {
            store.document.save(&store.document_path)?;
            store.info(
                "SETTINGS_MIGRATED",
                &format!(
                    "settings: migrated {} to the version {} layout",
                    store.document_path.display(),
                    crate::document::DOCUMENT_VERSION
                ),
            );
        }
        for spec in config.namespaces {
            store.register_namespace(spec)?;
        }
        store.import_legacy_document();
        if config.watch {
            store.start_watcher();
        }
        Ok(store)
    }

    /// The document this store owns.
    #[must_use]
    pub fn document_path(&self) -> &Path {
        &self.document_path
    }

    /// The harness home this store was opened under.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The profile this store serves.
    #[must_use]
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Whether the profile accepts writes; `false` would disable every write
    /// control. The oracle answers `true` unconditionally.
    #[must_use]
    pub fn writable(&self) -> bool {
        true
    }

    /// Whether the configuration editor owns a local document.
    #[must_use]
    pub fn has_document(&self) -> bool {
        self.document_path.is_file()
    }

    /// Whether the store has been disposed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Locate the document for native editing, creating it when it is absent.
    ///
    /// # Errors
    ///
    /// Fails when the document cannot be written.
    pub fn prepare_document(&self) -> Result<PathBuf, SettingsError> {
        if !self.document_path.is_file() {
            self.document.save(&self.document_path)?;
        }
        Ok(self.document_path.clone())
    }

    /// Register one namespace; its stored user section is adopted from the
    /// document.
    ///
    /// # Errors
    ///
    /// Fails when the id is already registered.
    pub fn register_namespace(&mut self, spec: NamespaceSpec) -> Result<(), SettingsError> {
        if self.namespaces.contains_key(&spec.id) {
            return Err(SettingsError::new(
                codes::INVALID_INPUT,
                format!("settings namespace \"{}\" is already registered", spec.id),
            ));
        }
        let user = self
            .document
            .user_section(&spec.id)
            .cloned()
            .unwrap_or_else(|| Value::Object(JsonMap::new()));
        self.namespaces.insert(
            spec.id,
            NamespaceState {
                schema: spec.schema,
                base: spec.base,
                user,
                auto_generate: true,
                policy: None,
            },
        );
        Ok(())
    }

    /// Remove one namespace, as a disabled or removed profile entry would. The
    /// next describe publishes the removal once.
    ///
    /// # Errors
    ///
    /// Fails when the id is not registered.
    pub fn remove_namespace(&mut self, id: &str) -> Result<(), SettingsError> {
        if self.namespaces.shift_remove(id).is_none() {
            return Err(unknown_namespace(id));
        }
        Ok(())
    }

    /// Read every registered namespace's form.
    ///
    /// A namespace without a volatile field has no form and is omitted, exactly
    /// as the oracle omits it.
    pub fn describe(&mut self, redact: bool) -> Vec<SettingsNamespaceView> {
        let ids: Vec<String> = self.namespaces.keys().cloned().collect();
        let mut views = Vec::new();
        for id in ids {
            let Some(mut view) = self.build_view(&id, redact) else {
                continue;
            };
            let (revision, changed) = self.bump_revision(&id);
            view.revision = revision;
            if changed {
                self.events.push(SettingsEvent {
                    ns: id.clone(),
                    revision,
                });
            }
            views.push(view);
        }
        self.publish_removals();
        views
    }

    /// Describe the whole document for a configuration page.
    pub fn describe_value(&mut self, redact: bool) -> SettingsDescribeValue {
        SettingsDescribeValue {
            writable: self.writable(),
            has_document: self.has_document(),
            namespaces: self.describe(redact),
        }
    }

    /// Merge editable fields into one namespace's user section.
    ///
    /// # Errors
    ///
    /// Fails for an unknown namespace, a non-volatile field, an invalid value,
    /// or a stale revision.
    pub fn update(
        &mut self,
        ns: &str,
        patch: &Value,
        expected: Option<u64>,
    ) -> Result<(), SettingsError> {
        let patch = clone_json_shaped(patch)?;
        self.write(ns, expected, &[], move |current, _base, _schema| {
            Ok(merge_layers(current, &patch))
        })
    }

    /// Reset the live fields to the inherited configuration, then set the
    /// supplied fields.
    ///
    /// # Errors
    ///
    /// Fails for an unknown namespace, a non-volatile field, an invalid value,
    /// or a stale revision.
    pub fn replace(
        &mut self,
        ns: &str,
        section: &Value,
        expected: Option<u64>,
    ) -> Result<(), SettingsError> {
        let section = clone_json_shaped(section)?;
        self.write(ns, expected, &[], move |_current, base, _schema| {
            Ok(merge_layers(base, &section))
        })
    }

    /// Apply path-addressed edits without restating redacted secrets.
    ///
    /// # Errors
    ///
    /// Fails for an unknown namespace, a non-volatile field, an out-of-range
    /// array index, an invalid value, or a stale revision.
    pub fn mutate(
        &mut self,
        ns: &str,
        ops: &[SettingsPathOp],
        expected: Option<u64>,
    ) -> Result<(), SettingsError> {
        let paths: Vec<Vec<String>> = ops.iter().map(|op| op.path().to_vec()).collect();
        self.write(ns, expected, &paths, move |current, base, schema| {
            let mut value = current.clone();
            for op in ops {
                let borrowed = match op {
                    SettingsPathOp::Set { path, value } => SettingsPathOpRef::Set { path, value },
                    SettingsPathOp::Unset { path } => SettingsPathOpRef::Unset { path },
                };
                value = apply_mutation(&value, base, &borrowed, schema)?;
            }
            Ok(value)
        })
    }

    /// Register the calling instance's page policy; `auto` defaults to true on
    /// registration and returns to true when the policy is released.
    ///
    /// # Errors
    ///
    /// Fails for an unknown namespace or when this namespace already has a
    /// registered policy.
    pub fn configure(&mut self, ns: &str, auto: bool) -> Result<PagePolicyToken, SettingsError> {
        let Some(state) = self.namespaces.get_mut(ns) else {
            return Err(unknown_namespace(ns));
        };
        if state.policy.is_some() {
            return Err(SettingsError::new(
                codes::POLICY_CONFIGURED,
                "Settings presentation is already configured for this plugin instance",
            ));
        }
        let token = self.next_policy;
        self.next_policy += 1;
        state.policy = Some(token);
        state.auto_generate = auto;
        let revision = self.bump_revision(ns).0;
        self.events.push(SettingsEvent {
            ns: ns.to_owned(),
            revision,
        });
        Ok(PagePolicyToken {
            ns: ns.to_owned(),
            token,
        })
    }

    /// Release one page policy; a policy that was already superseded is left
    /// alone.
    pub fn release_policy(&mut self, policy: PagePolicyToken) {
        let Some(state) = self.namespaces.get_mut(&policy.ns) else {
            return;
        };
        if state.policy != Some(policy.token) {
            return;
        }
        state.policy = None;
        state.auto_generate = true;
        let revision = self.bump_revision_internal(&policy.ns);
        self.events.push(SettingsEvent {
            ns: policy.ns,
            revision,
        });
    }

    /// The stored user section of one namespace.
    #[must_use]
    pub fn user_section(&self, ns: &str) -> Option<&Value> {
        self.namespaces.get(ns).map(|state| &state.user)
    }

    /// The namespaces that were successfully imported from the legacy document.
    #[must_use]
    pub fn imported_sections(&self) -> &[String] {
        &self.imported
    }

    /// Re-read the document, publishing any namespace whose user section changed.
    ///
    /// # Errors
    ///
    /// Fails when the document is unreadable or invalid.
    pub fn reload_from_disk(&mut self) -> Result<Vec<SettingsEvent>, SettingsError> {
        let (document, migrated) = SettingsDocument::load(&self.document_path)?;
        if migrated {
            document.save(&self.document_path)?;
        }
        let mut changed = false;
        for (id, state) in &mut self.namespaces {
            let user = document
                .user_section(id)
                .cloned()
                .unwrap_or_else(|| Value::Object(JsonMap::new()));
            if user != state.user {
                state.user = user;
                changed = true;
            }
        }
        self.document = document;
        let before = self.events.len();
        if changed {
            self.describe(false);
        }
        Ok(self.events[before..].to_vec())
    }

    /// Drain watcher notifications and reload when the document changed.
    ///
    /// # Errors
    ///
    /// Propagates a reload failure.
    pub fn poll_external_change(&mut self) -> Result<bool, SettingsError> {
        let fired = match &self.watcher {
            None => false,
            Some(watcher) => {
                let mut fired = false;
                while watcher.receiver.try_recv().is_ok() {
                    fired = true;
                }
                fired
            }
        };
        if !fired {
            return Ok(false);
        }
        self.reload_from_disk()?;
        Ok(true)
    }

    /// Take every event queued since the last drain.
    pub fn take_events(&mut self) -> Vec<SettingsEvent> {
        std::mem::take(&mut self.events)
    }

    /// Take every diagnostic queued since the last drain.
    pub fn take_diagnostics(&mut self) -> Vec<SettingsDiagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Dispose the store: refuse writes and stop watching.
    pub fn dispose(&mut self) {
        self.closed = true;
        self.watcher = None;
    }

    /// One revisioned write.
    fn write<F>(
        &mut self,
        ns: &str,
        expected: Option<u64>,
        paths: &[Vec<String>],
        change: F,
    ) -> Result<(), SettingsError>
    where
        F: FnOnce(&Value, &Value, &Schema) -> Result<Value, SettingsError>,
    {
        if self.closed {
            return Err(SettingsError::new(
                codes::DISPOSED,
                "settings: the store is disposed",
            ));
        }
        let Some(state) = self.namespaces.get(ns) else {
            return Err(unknown_namespace(ns));
        };
        let schema = state.schema.clone();
        let base_raw = state.base.clone();
        let user = state.user.clone();
        let Some(form) = volatile_form(&schema) else {
            return Err(SettingsError::new(
                codes::NO_VOLATILE_FIELDS,
                format!("Plugin entry \"{ns}\" has no volatile fields"),
            ));
        };
        for path in paths {
            if !path.is_empty() && !is_volatile_path(&schema, path) {
                return Err(not_volatile(path));
            }
        }
        let (revision, changed) = self.bump_revision(ns);
        if changed {
            self.events.push(SettingsEvent {
                ns: ns.to_owned(),
                revision,
            });
        }
        if let Some(expected) = expected
            && expected != revision
        {
            return Err(SettingsError::conflict(ns, expected, revision));
        }
        let base = project_form(&form, &resolve_config(&schema, &base_raw));
        // `current` is the resolved effective config projected to the form, the
        // same value the oracle hands its change callback: defaults resolved on
        // top of the base, with the user section applied last.
        let effective = merge_layers(&base_raw, &user);
        let current = project_form(&form, &resolve_config(&schema, &effective));
        let next = change(&current, &base, &schema)?;
        let next = clone_json_shaped(&next)?;
        let mut path = Vec::new();
        validate_paths(&schema, &form, &next, &mut path)?;
        validate_value(&form, &next, &[])?;
        let stored = if next == base {
            Value::Object(JsonMap::new())
        } else {
            next
        };
        self.store_user(ns, stored)?;
        let _ = self.describe(false);
        Ok(())
    }

    /// Persist one namespace's user section and adopt it.
    fn store_user(&mut self, ns: &str, user: Value) -> Result<(), SettingsError> {
        let path = self.document_path.clone();
        // The writer lock is a sibling of the document, so its directory must
        // exist before the lock can be created.
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| SettingsError::io(parent, "create the parent of", &error))?;
        }
        with_file_lock(&path, DOCUMENT_LOCK_WAIT, || {
            if user.as_object().is_some_and(JsonMap::is_empty) {
                self.document.remove_user_section(ns);
            } else {
                self.document.set_user_section(ns, &user);
            }
            self.document.save(&path)?;
            if let Some(state) = self.namespaces.get_mut(ns) {
                state.user = user.clone();
            }
            Ok(())
        })
    }

    /// Build one namespace's view, or report that it has no form.
    fn build_view(&self, ns: &str, redact: bool) -> Option<SettingsNamespaceView> {
        let state = self.namespaces.get(ns)?;
        let form = volatile_form(&state.schema)?;
        let user_raw = project_form(&form, &state.user);
        let base_raw = project_form(&form, &resolve_config(&state.schema, &state.base));
        let effective = merge_layers(&state.base, &state.user);
        let value_raw = project_form(&form, &resolve_config(&state.schema, &effective));
        let (value, base, user, secrets) = if redact {
            let value = redact_secrets(&form, Some(&value_raw));
            let base = redact_secrets(&form, Some(&base_raw));
            let user = redact_secrets(&form, Some(&user_raw));
            let secrets = value.secrets.iter().map(SettingsSecretView::from).collect();
            (
                value.value.unwrap_or(Value::Null),
                base.value,
                user.value,
                secrets,
            )
        } else {
            (value_raw, Some(base_raw), Some(user_raw), Vec::new())
        };
        Some(SettingsNamespaceView {
            auto_generate: state.auto_generate,
            ns: ns.to_owned(),
            schema: form.to_json(),
            value,
            base,
            user,
            applies: "live".to_owned(),
            secrets,
            revision: 0,
        })
    }

    /// The fingerprint one namespace's revision tracks.
    fn fingerprint(&self, ns: &str) -> Option<String> {
        let state = self.namespaces.get(ns)?;
        let form = volatile_form(&state.schema)?;
        let raw = Value::Array(vec![form.to_json(), state.base.clone(), state.user.clone()]);
        Some(serde_json::to_string(&raw).unwrap_or_default())
    }

    /// Update one namespace's revision record, reporting the revision and
    /// whether it changed.
    fn bump_revision(&mut self, ns: &str) -> (u64, bool) {
        let fingerprint = self.fingerprint(ns);
        match self.revisions.get_mut(ns) {
            Some(state) => {
                let changed = state.fingerprint != fingerprint;
                if changed {
                    state.revision += 1;
                    state.fingerprint = fingerprint;
                }
                (state.revision, changed)
            }
            None => {
                self.revisions.insert(
                    ns.to_owned(),
                    RevisionState {
                        fingerprint,
                        revision: 0,
                    },
                );
                (0, false)
            }
        }
    }

    /// The current revision of one namespace, creating its record if needed.
    fn bump_revision_internal(&mut self, ns: &str) -> u64 {
        self.bump_revision(ns).0
    }

    /// Publish the removal of every namespace that is no longer registered.
    fn publish_removals(&mut self) {
        let removed: Vec<String> = self
            .revisions
            .iter()
            .filter(|(ns, state)| state.fingerprint.is_some() && !self.namespaces.contains_key(*ns))
            .map(|(ns, _)| ns.clone())
            .collect();
        for ns in removed {
            let (revision, _) = self.bump_revision(&ns);
            self.events.push(SettingsEvent { ns, revision });
        }
    }

    /// Move the removed legacy document's sections into the registered
    /// namespaces once, then keep the renamed file.
    fn import_legacy_document(&mut self) {
        if !self.legacy_path.is_file() {
            return;
        }
        let legacy = self.legacy_path.clone();
        let imported = PathBuf::from(format!("{}.imported", legacy.display()));
        if let Err(error) = std::fs::rename(&legacy, &imported) {
            self.error(
                "SETTINGS_IMPORT_RENAME",
                &format!(
                    "settings: cannot rename {} to {}: {error}",
                    legacy.display(),
                    imported.display()
                ),
            );
            return;
        }
        let text = match std::fs::read_to_string(&imported) {
            Ok(text) => text,
            Err(error) => {
                self.error(
                    "SETTINGS_IMPORT_READ",
                    &format!("settings: cannot read {}: {error}", imported.display()),
                );
                return;
            }
        };
        let sections = match parse_legacy_sections(&text, &imported) {
            Ok(sections) => sections,
            Err(message) => {
                self.error("SETTINGS_IMPORT_PARSE", &message);
                return;
            }
        };
        for (section, values) in sections {
            let ns = legacy_section_entry(&section).to_owned();
            match self.update(&ns, &values, None) {
                Ok(()) => self.imported.push(ns),
                Err(error) => {
                    self.warn(
                        "SETTINGS_IMPORT_REJECTED",
                        &format!(
                            "settings: section {section} of {} was not imported into entry {ns}",
                            imported.display()
                        ),
                    );
                    self.warn("SETTINGS_IMPORT_REJECTED", &error.message);
                }
            }
        }
        self.info(
            "SETTINGS_IMPORTED",
            &format!(
                "settings: imported {} into profile {}",
                imported.display(),
                self.profile
            ),
        );
    }

    /// Start the filesystem watcher; a failure is a diagnostic, not a boot error.
    fn start_watcher(&mut self) {
        let target = self.document_path.clone();
        let directory = watch_directory(&target);
        // The watcher can only watch an existing directory, and boot may happen
        // before the first write creates it.
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.warn(
                "SETTINGS_WATCHER_ERROR",
                &format!("settings: watcher error on {}: {error}", target.display()),
            );
            return;
        }
        let wanted = target.clone();
        let (sender, receiver) = std::sync::mpsc::channel::<PathBuf>();
        let handler = move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else {
                return;
            };
            if event.paths.iter().any(|path| path == &wanted) {
                let _ = sender.send(wanted.clone());
            }
        };
        let mut watcher = match notify::recommended_watcher(handler) {
            Ok(watcher) => watcher,
            Err(error) => {
                self.warn(
                    "SETTINGS_WATCHER_ERROR",
                    &format!("settings: watcher error on {}: {error}", target.display()),
                );
                return;
            }
        };
        match watcher.watch(&directory, notify::RecursiveMode::NonRecursive) {
            Ok(()) => {
                self.watcher = Some(DocumentWatcher {
                    _watcher: watcher,
                    receiver,
                });
            }
            Err(error) => {
                self.warn(
                    "SETTINGS_WATCHER_ERROR",
                    &format!("settings: watcher error on {}: {error}", target.display()),
                );
            }
        }
    }

    fn warn(&mut self, code: &'static str, message: &str) {
        self.diagnostics.push(SettingsDiagnostic {
            level: DiagnosticLevel::Warn,
            code,
            message: message.to_owned(),
        });
    }

    fn error(&mut self, code: &'static str, message: &str) {
        self.diagnostics.push(SettingsDiagnostic {
            level: DiagnosticLevel::Error,
            code,
            message: message.to_owned(),
        });
    }

    fn info(&mut self, code: &'static str, message: &str) {
        self.diagnostics.push(SettingsDiagnostic {
            level: DiagnosticLevel::Info,
            code,
            message: message.to_owned(),
        });
    }
}

/// The oracle's unknown-entry refusal.
#[must_use]
pub fn unknown_namespace(ns: &str) -> SettingsError {
    SettingsError::new(
        codes::UNKNOWN_NAMESPACE,
        format!("No configurable plugin entry \"{ns}\""),
    )
}

/// Entry ids of the removed `settings.yaml` sections whose owning entry carries
/// another id.
#[must_use]
pub fn legacy_section_entry(section: &str) -> &str {
    match section {
        "ui-developer-tools" => "ui-settings",
        "ui-onboarding" => "ui-settings-general",
        "shell" => {
            if cfg!(windows) {
                "pwsh-sandbox"
            } else {
                "bash-sandbox"
            }
        }
        other => other,
    }
}

/// Parse the removed legacy document into `(section, values)` pairs.
fn parse_legacy_sections(text: &str, path: &Path) -> Result<Vec<(String, Value)>, String> {
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|error| {
        let at = match error.location() {
            Some(location) => format!(" at line {}, column {}", location.line(), location.column()),
            None => String::new(),
        };
        format!(
            "settings: {} is not a valid YAML document{at}",
            path.display()
        )
    })?;
    let serde_yaml_ng::Value::Mapping(sections) = parsed else {
        return Err(format!(
            "settings: {} must be a mapping of entries",
            path.display()
        ));
    };
    let mut entries = Vec::new();
    for (key, value) in sections {
        let serde_yaml_ng::Value::String(section) = key else {
            return Err(format!(
                "settings: {} holds a section key that is not a string",
                path.display()
            ));
        };
        let values = yaml_to_json(&value).ok_or_else(|| {
            format!(
                "settings: section {section} of {} holds a value JSON cannot represent",
                path.display()
            )
        })?;
        entries.push((section, values));
    }
    Ok(entries)
}

/// Convert one legacy YAML value into JSON, refusing what JSON cannot spell.
fn yaml_to_json(value: &serde_yaml_ng::Value) -> Option<Value> {
    match value {
        serde_yaml_ng::Value::Null => Some(Value::Null),
        serde_yaml_ng::Value::Bool(flag) => Some(Value::Bool(*flag)),
        serde_yaml_ng::Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                Some(Value::from(value))
            } else if let Some(value) = number.as_u64() {
                Some(Value::from(value))
            } else {
                number.as_f64().and_then(|value| {
                    if value.is_finite() {
                        serde_json::Number::from_f64(value).map(Value::Number)
                    } else {
                        None
                    }
                })
            }
        }
        serde_yaml_ng::Value::String(text) => Some(Value::String(text.clone())),
        serde_yaml_ng::Value::Sequence(items) => items
            .iter()
            .map(yaml_to_json)
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        serde_yaml_ng::Value::Mapping(entries) => {
            let mut mapped = JsonMap::new();
            for (key, value) in entries {
                let serde_yaml_ng::Value::String(key) = key else {
                    return None;
                };
                mapped.insert(key.clone(), yaml_to_json(value)?);
            }
            Some(Value::Object(mapped))
        }
        serde_yaml_ng::Value::Tagged(_) => None,
    }
}
