//! The file-backed credentials provider, layered over the keychain seam and
//! the environment.
//!
//! Port of `packages/credentials/credentials-local/src/index.ts`. Resolution is
//! per call, with no cross-operation cache - that read is the hot-update
//! mechanism - and the first layer holding a non-empty value wins:
//!
//! ```text
//! keychain backend                      (port-only private store)
//! > $DSH_HOME/.credentials.yaml         (provider-managed, written by set/unset)
//! > inherited process environment       (fallback; never written)
//! > <invocation cwd>/.env               (fallback; never written)
//! > $DSH_HOME/.env                      (fallback; never written)
//! ```
//!
//! The managed store outranks every environment layer because a credential the
//! user explicitly saved in the product must take effect consistently for every
//! provider; the oracle records that decision in
//! `.agents/notes/implemented/architecture/2026-10-09-stored-credential-precedence.md`.
//! The keychain sits above the file because both are the managed store and the
//! keychain is the private one; it exists only in this port.
//!
//! Every write re-reads the document under a cross-process writer lock before
//! patching only its own entry, and an external edit is folded in rather than
//! overwritten. A reload replaces the parsed snapshot wholesale, so a deleted
//! entry never lingers in memory. Diagnostics never quote a value.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use indexmap::IndexMap;
use notify::Watcher as _;

use crate::atomic::{with_file_lock, write_file_atomic};
use crate::document::{
    CREDENTIALS_FILENAME, CredentialsDocument, parse_credentials_document,
    render_flat_layout_migration,
};
use crate::error::{CredentialsError, codes};
use crate::home::resolve_dsh_home;
use crate::keychain::{KeychainBackend, KeychainStatus, host_keychain};
use crate::layers::EnvironmentLayers;
use crate::types::{
    CredentialDiagnostic, CredentialInfo, CredentialKey, CredentialRecord, CredentialRecordEntry,
    CredentialRecordInfo, CredentialRef, CredentialsEvent, DiagnosticLevel, ResolvedCredential,
    SOURCE_FILE, SOURCE_KEYCHAIN,
};

/// Version 1 of the document layout: an unversioned key means "no credentials".
const DOCUMENT_VERSION: usize = 1;

/// How long a document write waits for the cross-process writer lock.
pub const DOCUMENT_LOCK_WAIT: Duration = Duration::from_millis(30_000);

/// The bullet a masked preview repeats.
const MASK_BULLET: char = '\u{2022}';

/// Plugin config: file location, environment layers, hot-reload, and keychain.
#[derive(Clone, Debug)]
pub struct CredentialProviderConfig {
    /// Credentials document path; defaults to `.credentials.yaml` under the harness home.
    pub path: Option<PathBuf>,
    /// Harness home used when `path` is omitted; defaults to `$DSH_HOME` or `~/.dsh`.
    pub dsh_home: Option<PathBuf>,
    /// Watch the document and publish external edits; defaults to true.
    pub watch: bool,
    /// Watcher write-settle window in milliseconds; defaults to 100.
    pub debounce: Duration,
    /// The environment layers references fall back through.
    pub layers: EnvironmentLayers,
    /// Whether [`LocalCredentialProvider::open`] also loads the invoking
    /// directory's `.env` and the harness home's `.env` into `layers`.
    ///
    /// A caller that supplies a complete layer set turns this off; the default
    /// configuration turns it on, matching the oracle's launcher-provided
    /// snapshot.
    pub load_dotenv: bool,
    /// The private store consulted before the document; defaults to [`host_keychain`].
    pub keychain: Option<Arc<dyn KeychainBackend>>,
}

impl Default for CredentialProviderConfig {
    fn default() -> Self {
        Self {
            path: None,
            dsh_home: None,
            watch: true,
            debounce: Duration::from_millis(100),
            // The oracle's default layer is the inherited environment snapshot.
            layers: EnvironmentLayers::from_process(),
            load_dotenv: true,
            keychain: None,
        }
    }
}

impl CredentialProviderConfig {
    /// A config for one explicit document path whose environment layers are
    /// exactly what the caller supplies (no process environment, no `.env` files).
    #[must_use]
    pub fn for_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            layers: EnvironmentLayers::empty(),
            load_dotenv: false,
            ..Self::default()
        }
    }

    /// Disable the document watcher.
    #[must_use]
    pub fn without_watch(mut self) -> Self {
        self.watch = false;
        self
    }

    /// Use `layers` as the environment snapshot.
    #[must_use]
    pub fn with_layers(mut self, layers: EnvironmentLayers) -> Self {
        self.layers = layers;
        self.load_dotenv = false;
        self
    }

    /// Use `keychain` as the private store.
    #[must_use]
    pub fn with_keychain(mut self, keychain: Arc<dyn KeychainBackend>) -> Self {
        self.keychain = Some(keychain);
        self
    }
}

/// Fully resolved provider parameters; defaulting happens here, never inline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSpec {
    /// Absolute path of the credentials document.
    pub filename: PathBuf,
    /// Whether external edits are watched.
    pub watch: bool,
    /// Watcher write-settle window.
    pub debounce: Duration,
}

/// Resolve the runtime spec from plugin config: an explicit `path` wins,
/// otherwise the document lives at `<harness home>/.credentials.yaml`.
#[must_use]
pub fn resolve_spec(config: &CredentialProviderConfig) -> ResolvedSpec {
    let filename = match &config.path {
        Some(path) => absolute(path.clone()),
        None => resolve_dsh_home(config.dsh_home.as_deref()).join(CREDENTIALS_FILENAME),
    };
    ResolvedSpec {
        filename,
        watch: config.watch,
        debounce: config.debounce,
    }
}

/// Where `set`/`unset` write for the current process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagedStore {
    /// The private keychain backend can be written.
    Keychain {
        /// The backend id.
        backend: &'static str,
    },
    /// The oracle's file store is the writable managed source.
    File,
}

/// One live document watcher; dropping it stops notifications.
#[derive(Debug)]
struct DocumentWatcher {
    _watcher: notify::RecommendedWatcher,
    receiver: Receiver<PathBuf>,
}

/// File-backed credentials provider.
#[derive(Debug)]
pub struct LocalCredentialProvider {
    spec: ResolvedSpec,
    layers: EnvironmentLayers,
    keychain: Arc<dyn KeychainBackend>,
    /// Raw text of the last read or persisted document; `None` while absent.
    text: Option<String>,
    /// Parsed reference snapshot, replaced wholesale on every reload.
    values: IndexMap<String, String>,
    /// Parsed record snapshot, replaced wholesale on every reload.
    records: IndexMap<String, CredentialRecord>,
    ignored_keys: Vec<String>,
    events: Vec<CredentialsEvent>,
    diagnostics: Vec<CredentialDiagnostic>,
    watcher: Option<DocumentWatcher>,
    closed: bool,
}

impl LocalCredentialProvider {
    /// Open the store: an absent file is an empty store, an invalid one fails
    /// the boot, and a recognized pre-release flat document is upgraded first.
    ///
    /// # Errors
    ///
    /// Fails when the document exists but cannot be trusted: unreadable,
    /// world-readable on POSIX, malformed, or carrying an entry this build
    /// cannot address.
    pub fn open(config: CredentialProviderConfig) -> Result<Self, CredentialsError> {
        let spec = resolve_spec(&config);
        let keychain = config.keychain.unwrap_or_else(host_keychain);
        let mut provider = Self {
            spec,
            layers: config.layers,
            keychain,
            text: None,
            values: IndexMap::new(),
            records: IndexMap::new(),
            ignored_keys: Vec::new(),
            events: Vec::new(),
            diagnostics: Vec::new(),
            watcher: None,
            closed: false,
        };
        let failures = if config.load_dotenv {
            provider.load_environment_files()
        } else {
            Vec::new()
        };
        for failure in failures {
            provider.warn(
                "CREDENTIALS_ENV_LAYER_FAILED",
                &format!("credentials-local: failed to load an environment layer: {failure}"),
            );
        }
        provider.load_initial()?;
        if provider.spec.watch {
            provider.start_watcher();
        }
        Ok(provider)
    }

    /// The document this provider owns.
    #[must_use]
    pub fn filename(&self) -> &Path {
        &self.spec.filename
    }

    /// The resolved spec (path, watch flag, debounce).
    #[must_use]
    pub fn spec(&self) -> &ResolvedSpec {
        &self.spec
    }

    /// The environment layers this provider resolves through.
    #[must_use]
    pub fn layers(&self) -> &EnvironmentLayers {
        &self.layers
    }

    /// Whether the provider has been disposed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The private store's reachability.
    #[must_use]
    pub fn keychain_status(&self) -> KeychainStatus {
        self.keychain.status()
    }

    /// Where a `set`/`unset` would write right now.
    #[must_use]
    pub fn managed_store(&self) -> ManagedStore {
        if self.keychain.status().is_available() {
            ManagedStore::Keychain {
                backend: self.keychain.id(),
            }
        } else {
            ManagedStore::File
        }
    }

    /// Every reference currently stored in the document.
    #[must_use]
    pub fn stored_references(&self) -> Vec<CredentialRef> {
        self.values
            .keys()
            .filter_map(|name| CredentialRef::parse(name).ok())
            .collect()
    }

    /// Top-level document keys this build does not read.
    #[must_use]
    pub fn ignored_keys(&self) -> &[String] {
        &self.ignored_keys
    }

    /// Resolve one reference to its current value.
    ///
    /// # Errors
    ///
    /// Propagates a keychain backend failure; a missing value is not an error.
    pub fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialsError> {
        let account = reference.as_str();
        let keychain_value = if self.keychain.status().is_available() {
            self.keychain.get(account)?
        } else {
            None
        };
        if let Some(value) = keychain_value.filter(|value| !value.is_empty()) {
            return Ok(Some(ResolvedCredential {
                value,
                source: SOURCE_KEYCHAIN.to_owned(),
            }));
        }
        if let Some(value) = self.values.get(account) {
            return Ok(Some(ResolvedCredential {
                value: value.clone(),
                source: SOURCE_FILE.to_owned(),
            }));
        }
        Ok(self
            .layers
            .get(account)
            .filter(|(_, value)| !value.is_empty())
            .map(|(source, value)| ResolvedCredential {
                value: value.to_owned(),
                source: source.to_owned(),
            }))
    }

    /// Describe one reference for configuration surfaces without exposing the
    /// full value.
    ///
    /// # Errors
    ///
    /// Propagates a keychain backend failure.
    pub fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialsError> {
        let account = reference.as_str();
        let keychain_value = if self.keychain.status().is_available() {
            self.keychain.get(account)?
        } else {
            None
        };
        if let Some(value) = keychain_value.filter(|value| !value.is_empty()) {
            return Ok(CredentialInfo::configured(
                SOURCE_KEYCHAIN,
                Some(mask_credential(&value)),
            ));
        }
        if let Some(value) = self.values.get(account) {
            return Ok(CredentialInfo::configured(
                SOURCE_FILE,
                Some(mask_credential(value)),
            ));
        }
        if let Some((source, _value)) = self
            .layers
            .get(account)
            .filter(|(_, value)| !value.is_empty())
        {
            return Ok(CredentialInfo::configured(source, None));
        }
        Ok(CredentialInfo::unconfigured(true))
    }

    /// Durably store one value. The stored value takes precedence over every
    /// ambient fallback, and an empty value is rejected.
    ///
    /// # Errors
    ///
    /// Fails on an empty value, a disposed provider, a keychain write failure,
    /// or a document that cannot be written.
    pub fn set(&mut self, reference: &CredentialRef, value: &str) -> Result<(), CredentialsError> {
        if self.closed {
            return Err(disposed(&format!("cannot set \"{reference}\"")));
        }
        if value.is_empty() {
            return Err(CredentialsError::new(
                codes::EMPTY_VALUE,
                format!(
                    "credentials-local: an empty value cannot be stored for \"{reference}\"; use unset"
                ),
            ));
        }
        if self.keychain.status().is_available() {
            self.keychain.set(reference.as_str(), value)?;
            self.events
                .push(CredentialsEvent::ReferenceUpdated(reference.clone()));
            return Ok(());
        }
        if self.write_reference(reference, Some(value))? {
            self.events
                .push(CredentialsEvent::ReferenceUpdated(reference.clone()));
        }
        Ok(())
    }

    /// Remove one reference from every managed source; removing an absent
    /// reference is a no-op, and ambient fallbacks may become effective again.
    ///
    /// # Errors
    ///
    /// Fails on a disposed provider, a keychain failure, or a document that
    /// cannot be written.
    pub fn unset(&mut self, reference: &CredentialRef) -> Result<(), CredentialsError> {
        if self.closed {
            return Err(disposed(&format!("cannot unset \"{reference}\"")));
        }
        let mut changed = false;
        if self.keychain.status().is_available() {
            let held = self.keychain.get(reference.as_str())?.is_some();
            if held {
                self.keychain.delete(reference.as_str())?;
                changed = true;
            }
        }
        changed |= self.write_reference(reference, None)?;
        if changed {
            self.events
                .push(CredentialsEvent::ReferenceUpdated(reference.clone()));
        }
        Ok(())
    }

    /// Read one stored record; the payload is returned exactly as its owner wrote it.
    #[must_use]
    pub fn read_record(&self, key: &CredentialKey) -> Option<CredentialRecord> {
        self.records.get(&key.as_key()).cloned()
    }

    /// Describe one record without exposing its value.
    #[must_use]
    pub fn describe_record(&self, key: &CredentialKey) -> CredentialRecordInfo {
        match self.records.get(&key.as_key()) {
            None => CredentialRecordInfo::absent(true),
            Some(record) => CredentialRecordInfo::stored(record.kind(), true),
        }
    }

    /// Enumerate every stored record's address and tag, values excluded.
    #[must_use]
    pub fn list_records(&self) -> Vec<CredentialRecordEntry> {
        self.records
            .iter()
            .filter_map(|(key, record)| {
                CredentialKey::parse(key)
                    .ok()
                    .map(|key| CredentialRecordEntry {
                        key,
                        kind: record.kind(),
                    })
            })
            .collect()
    }

    /// Serialized read-modify-write over one record - the only write path.
    ///
    /// `mutate` sees the record as it stands at the moment the write is
    /// exclusive, and returning `None` leaves the entry untouched.
    ///
    /// # Errors
    ///
    /// Fails on a disposed provider, a mutation failure, a record the document
    /// could not read back, or a document that cannot be written.
    pub fn modify_record<F>(
        &mut self,
        key: &CredentialKey,
        mutate: F,
    ) -> Result<Option<CredentialRecord>, CredentialsError>
    where
        F: FnOnce(Option<&CredentialRecord>) -> Result<Option<CredentialRecord>, CredentialsError>,
    {
        if self.closed {
            return Err(disposed(&format!("cannot modify \"{key}\"")));
        }
        let filename = self.spec.filename.clone();
        let key_text = key.as_key();
        with_file_lock(&filename, DOCUMENT_LOCK_WAIT, || {
            self.reconcile()?;
            let current = self.records.get(&key_text).cloned();
            let Some(next) = mutate(current.as_ref())? else {
                return Ok(current);
            };
            assert_storable_record(key, &next)?;
            let mut document = self.document()?;
            document.set_record(&key_text, &next);
            let next_text = document.render()?;
            write_file_atomic(&filename, &next_text, Some(0o600), Some(0o700))?;
            self.text = Some(next_text);
            self.records.insert(key_text, next.clone());
            self.events
                .push(CredentialsEvent::RecordUpdated(key.clone()));
            Ok(Some(next))
        })
    }

    /// Remove one record; removing an absent record is a no-op.
    ///
    /// # Errors
    ///
    /// Fails on a disposed provider or a document that cannot be written.
    pub fn delete_record(&mut self, key: &CredentialKey) -> Result<(), CredentialsError> {
        if self.closed {
            return Err(disposed(&format!("cannot delete \"{key}\"")));
        }
        let filename = self.spec.filename.clone();
        let key_text = key.as_key();
        with_file_lock(&filename, DOCUMENT_LOCK_WAIT, || {
            self.reconcile()?;
            if !self.records.contains_key(&key_text) {
                return Ok(());
            }
            let mut document = self.document()?;
            document.remove_record(&key_text);
            let next_text = document.render()?;
            write_file_atomic(&filename, &next_text, Some(0o600), Some(0o700))?;
            self.text = Some(next_text);
            self.records.shift_remove(&key_text);
            self.events
                .push(CredentialsEvent::RecordUpdated(key.clone()));
            Ok(())
        })
    }

    /// Re-read the document and publish any difference into the store.
    ///
    /// # Errors
    ///
    /// Fails when the document is unreadable or invalid, so each caller picks
    /// its policy: a refresh warns, a write fails loud rather than overwriting a
    /// document it could not understand.
    pub fn reload(&mut self) -> Result<Vec<CredentialsEvent>, CredentialsError> {
        let before = self.events.len();
        self.reconcile()?;
        Ok(self.events[before..].to_vec())
    }

    /// Re-read the document, keeping the last good snapshot and warning on failure.
    pub fn refresh(&mut self) {
        if let Err(error) = self.reconcile() {
            let filename = self.spec.filename.display().to_string();
            self.warn(
                "CREDENTIALS_RELOAD_FAILED",
                &format!(
                    "credentials-local: reload failed at {filename}; keeping the last good document"
                ),
            );
            self.warn("CREDENTIALS_RELOAD_FAILED", &error.message);
        }
    }

    /// Drain watcher notifications and reload when the document changed.
    ///
    /// Returns whether a reload ran. The oracle debounces through `chokidar`;
    /// this port exposes the polled step instead, so a host drives the cadence
    /// and tests stay deterministic.
    ///
    /// # Errors
    ///
    /// Propagates a reload failure.
    pub fn poll_external_change(&mut self) -> Result<bool, CredentialsError> {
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
        self.reload()?;
        Ok(true)
    }

    /// Take every event queued since the last drain.
    pub fn take_events(&mut self) -> Vec<CredentialsEvent> {
        std::mem::take(&mut self.events)
    }

    /// Take every diagnostic queued since the last drain.
    pub fn take_diagnostics(&mut self) -> Vec<CredentialDiagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Dispose the provider: refuse new writes and stop watching.
    pub fn dispose(&mut self) {
        self.closed = true;
        self.watcher = None;
    }

    /// Set (or delete, with `None`) one reference in the document.
    ///
    /// Returns whether the document changed.
    fn write_reference(
        &mut self,
        reference: &CredentialRef,
        value: Option<&str>,
    ) -> Result<bool, CredentialsError> {
        let filename = self.spec.filename.clone();
        let name = reference.as_str().to_owned();
        with_file_lock(&filename, DOCUMENT_LOCK_WAIT, || {
            // Fold in any on-disk state this process has not observed yet so the
            // edit can never resurrect a stale document.
            self.reconcile()?;
            let existing = self.values.get(&name).cloned();
            if value.is_none() && existing.is_none() {
                return Ok(false);
            }
            let mut document = self.document()?;
            match value {
                Some(value) => document.set_ref(&name, value),
                None => {
                    document.remove_ref(&name);
                }
            }
            let next_text = document.render()?;
            write_file_atomic(&filename, &next_text, Some(0o600), Some(0o700))?;
            self.text = Some(next_text);
            match value {
                Some(value) => {
                    self.values.insert(name.clone(), value.to_owned());
                }
                None => {
                    self.values.shift_remove(&name);
                }
            }
            Ok(true)
        })
    }

    /// Parse the cached text into an editable document.
    fn document(&self) -> Result<CredentialsDocument, CredentialsError> {
        match &self.text {
            Some(text) => parse_credentials_document(text, &self.filename_text()),
            None => Ok(CredentialsDocument::new_empty()),
        }
    }

    /// Boot read: an absent file is an empty store; an invalid one fails the boot.
    fn load_initial(&mut self) -> Result<(), CredentialsError> {
        self.assert_owner_only()?;
        let filename = self.spec.filename.clone();
        let mut text = match std::fs::read_to_string(&filename) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(CredentialsError::io(&filename, "read", &error)),
        };
        if render_flat_layout_migration(&text).is_some() {
            text = self.migrate_flat_document()?;
        }
        let document = parse_credentials_document(&text, &self.filename_text())?;
        self.warn_ignored_keys(&document);
        self.values = document.refs;
        self.records = document.records;
        self.ignored_keys = document.ignored_keys;
        self.text = Some(text);
        Ok(())
    }

    /// One-shot upgrade of the recognized pre-release flat layout, under the
    /// document's writer lock and re-reading first.
    fn migrate_flat_document(&mut self) -> Result<String, CredentialsError> {
        let filename = self.spec.filename.clone();
        with_file_lock(&filename, DOCUMENT_LOCK_WAIT, || {
            let current = std::fs::read_to_string(&filename)
                .map_err(|error| CredentialsError::io(&filename, "read", &error))?;
            let Some(migrated) = render_flat_layout_migration(&current) else {
                return Ok(current);
            };
            write_file_atomic(&filename, &migrated, Some(0o600), Some(0o700))?;
            self.info(
                "CREDENTIALS_MIGRATED",
                &format!(
                    "credentials-local: migrated {} to the version {DOCUMENT_VERSION} layout; values are unchanged",
                    filename.display()
                ),
            );
            Ok(migrated)
        })
    }

    /// Compare the on-disk text against the cache and publish any difference.
    fn reconcile(&mut self) -> Result<(), CredentialsError> {
        self.assert_owner_only()?;
        let filename = self.spec.filename.clone();
        let text = match std::fs::read_to_string(&filename) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(CredentialsError::io(&filename, "read", &error)),
        };
        if text == self.text || self.closed {
            return Ok(());
        }
        let document = match &text {
            Some(text) => parse_credentials_document(text, &self.filename_text())?,
            None => CredentialsDocument::default(),
        };
        self.warn_ignored_keys(&document);
        let changed_refs = changed_references(&self.values, &document.refs);
        let changed_record_keys = changed_records(&self.records, &document.records);
        self.text = text;
        self.values = document.refs;
        self.records = document.records;
        self.ignored_keys = document.ignored_keys;
        for reference in changed_refs {
            self.events
                .push(CredentialsEvent::ReferenceUpdated(reference));
        }
        for key in changed_record_keys {
            self.events.push(CredentialsEvent::RecordUpdated(key));
        }
        Ok(())
    }

    /// Reject a credentials document other OS users can read, before its
    /// contents are read at all.
    ///
    /// POSIX only: Windows has no mode to inspect, so the check is skipped
    /// there rather than faked, and the file's protection is whatever the
    /// create and replace APIs express. An absent file is fine as long as its
    /// parent is a directory this process can create files in.
    fn assert_owner_only(&self) -> Result<(), CredentialsError> {
        let filename = &self.spec.filename;
        match std::fs::metadata(filename) {
            Ok(metadata) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mode = metadata.permissions().mode();
                    if mode & 0o077 != 0 {
                        return Err(CredentialsError::new(
                            codes::PERMISSIONS,
                            format!(
                                "credentials-local: {} is readable beyond its owner (mode {:o}); run \"chmod 600 {}\" before starting again",
                                filename.display(),
                                mode & 0o777,
                                filename.display()
                            ),
                        ));
                    }
                }
                #[cfg(not(unix))]
                let _ = metadata;
                Ok(())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                // A regular file in the parent position surfaces as ENOTDIR on
                // some platforms, not ENOENT; both mean the document is absent
                // and the parent decides whether it can be created.
                let Some(parent) = filename.parent() else {
                    return Ok(());
                };
                match std::fs::metadata(parent) {
                    Ok(metadata) if !metadata.is_dir() => Err(CredentialsError::new(
                        codes::IO,
                        format!(
                            "credentials-local: cannot reach {}: {} is not a directory",
                            filename.display(),
                            parent.display()
                        ),
                    )),
                    Ok(_) => Ok(()),
                    Err(parent_error) if parent_error.kind() == std::io::ErrorKind::NotFound => {
                        Ok(())
                    }
                    Err(parent_error) => {
                        Err(CredentialsError::io(parent, "inspect", &parent_error))
                    }
                }
            }
            Err(error) => Err(CredentialsError::io(filename, "inspect", &error)),
        }
    }

    /// Load the two `.env` layers next to the inherited environment.
    fn load_environment_files(&mut self) -> Vec<CredentialsError> {
        let home = resolve_dsh_home(None);
        let project = std::env::current_dir().ok();
        self.layers.load_files(project.as_deref(), &home)
    }

    /// Start the filesystem watcher; a failure is a diagnostic, not a boot error.
    fn start_watcher(&mut self) {
        let target = self.spec.filename.clone();
        let directory = target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        // The watcher can only watch an existing directory, and boot may happen
        // before the first write creates it.
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.warn(
                "CREDENTIALS_WATCHER_ERROR",
                &format!(
                    "credentials-local: watcher error on {}: {error}",
                    target.display()
                ),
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
                    "CREDENTIALS_WATCHER_ERROR",
                    &format!(
                        "credentials-local: watcher error on {}: {error}",
                        target.display()
                    ),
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
                    "CREDENTIALS_WATCHER_ERROR",
                    &format!(
                        "credentials-local: watcher error on {}: {error}",
                        target.display()
                    ),
                );
            }
        }
    }

    /// Report top-level keys that resolve nothing; only key names are printed.
    fn warn_ignored_keys(&mut self, document: &CredentialsDocument) {
        if document.ignored_keys.is_empty() {
            return;
        }
        let keys = document
            .ignored_keys
            .iter()
            .map(|key| format!("\"{key}\""))
            .collect::<Vec<_>>()
            .join(", ");
        self.warn(
            "CREDENTIALS_IGNORED_KEYS",
            &format!(
                "credentials-local: ignoring unknown top-level keys {keys} in {}; only `refs` and `records` entries resolve",
                self.spec.filename.display()
            ),
        );
    }

    fn warn(&mut self, code: &'static str, message: &str) {
        self.diagnostics.push(CredentialDiagnostic {
            level: DiagnosticLevel::Warn,
            code,
            message: message.to_owned(),
        });
    }

    fn info(&mut self, code: &'static str, message: &str) {
        self.diagnostics.push(CredentialDiagnostic {
            level: DiagnosticLevel::Info,
            code,
            message: message.to_owned(),
        });
    }

    fn filename_text(&self) -> String {
        self.spec.filename.display().to_string()
    }
}

/// The oracle's disposed-provider diagnostic.
fn disposed(action: &str) -> CredentialsError {
    CredentialsError::new(
        codes::DISPOSED,
        format!("credentials-local is disposed: {action}"),
    )
}

/// Reject an api-key record the read path could not admit, before it is
/// rendered.
fn assert_storable_record(
    key: &CredentialKey,
    record: &CredentialRecord,
) -> Result<(), CredentialsError> {
    match record {
        // A payload is a `serde_json::Value`, so a Date, a BigInt, a function,
        // or a non-finite number cannot reach this path: the type system
        // enforces the oracle's JSON round-trip rule at the boundary.
        CredentialRecord::Grant { .. } => Ok(()),
        CredentialRecord::ApiKey { key: secret, env } => {
            if secret.as_deref() == Some("") {
                return Err(CredentialsError::new(
                    codes::INVALID_RECORD,
                    format!(
                        "credentials-local: record \"{key}\" has an empty key; omit the field instead"
                    ),
                ));
            }
            for (name, value) in env.iter().flatten() {
                CredentialRef::parse(name)?;
                if value.is_empty() {
                    return Err(CredentialsError::new(
                        codes::INVALID_RECORD,
                        format!(
                            "credentials-local: record \"{key}\" env \"{name}\" must be a non-empty string"
                        ),
                    ));
                }
            }
            Ok(())
        }
    }
}

/// Entries whose stored value changed.
fn changed_references(
    previous: &IndexMap<String, String>,
    next: &IndexMap<String, String>,
) -> Vec<CredentialRef> {
    let mut changed: Vec<CredentialRef> = Vec::new();
    for name in previous.keys().chain(next.keys()) {
        if previous.get(name) == next.get(name) || changed.iter().any(|seen| seen.as_str() == name)
        {
            continue;
        }
        if let Ok(reference) = CredentialRef::parse(name) {
            changed.push(reference);
        }
    }
    changed
}

/// Records whose stored value changed; key order is ignored.
fn changed_records(
    previous: &IndexMap<String, CredentialRecord>,
    next: &IndexMap<String, CredentialRecord>,
) -> Vec<CredentialKey> {
    let mut changed: Vec<CredentialKey> = Vec::new();
    for name in previous.keys().chain(next.keys()) {
        if previous.get(name) == next.get(name) || changed.iter().any(|seen| seen.as_key() == *name)
        {
            continue;
        }
        if let Ok(key) = CredentialKey::parse(name) {
            changed.push(key);
        }
    }
    changed
}

/// Keep the provider identifier and five leading/four trailing key code points
/// only when at least eight key code points stay hidden; otherwise mask all.
///
/// The preview is same-length in Unicode code points, exactly as the oracle's
/// `Array.from`-based implementation is; combining sequences are not treated as
/// one grapheme.
#[must_use]
pub fn mask_credential(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let provider_end = chars
        .iter()
        .position(|char| *char == '-' || *char == '_')
        .map_or(0, |index| index + 1);
    let hidden = chars.len() as isize - provider_end as isize - 5 - 4;
    if hidden < 8 {
        return std::iter::repeat_n(MASK_BULLET, chars.len()).collect();
    }
    let mut masked: String = chars[..provider_end + 5].iter().collect();
    masked.extend(std::iter::repeat_n(MASK_BULLET, hidden as usize));
    masked.extend(chars[chars.len() - 4..].iter());
    masked
}

/// Resolve an absolute path against the current directory.
fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(&path))
        .unwrap_or(path)
}
