//! The settings document the port owns.
//!
//! The oracle's settings service does not own a document: its user layer lives
//! inside the active profile's patch (`$DSH_HOME/profiles/<name>/cordis.patch.yml`),
//! which `@deepseek-ai/dsh-config-editor` persists, and the only `$DSH_HOME`
//! file it names itself is the *legacy* `settings.yaml` it imports once and
//! renames to `settings.yaml.imported`. That config-editor/loader unit (Wave 7)
//! is not ported, so this crate owns one explicit document for the user layer:
//!
//! ```json
//! {"version":1,"namespaces":{"<ns>":{"config":{...}}}}
//! ```
//!
//! at `$DSH_HOME/profiles/<profile>/settings.patch.json`. The layout is a
//! port-only decision recorded in the crate documentation; the document
//! preserves unknown top-level keys, is written atomically, and is migrated in
//! place from the pre-versioned port layout (a bare `{"<ns>": {...}}` mapping).
//! Its user section holds the projected live (volatile) fields only; the
//! oracle's patch also carries ordinary config and `!!js` expressions, which
//! belong to the unported loader unit.

use std::path::{Path, PathBuf};

use serde_json::{Map as JsonMap, Value};

use crate::atomic::write_file_atomic;
use crate::error::{SettingsError, codes};

/// Basename of the settings document inside the profile directory.
pub const SETTINGS_DOCUMENT_FILENAME: &str = "settings.patch.json";

/// Basename of the removed legacy document inside the harness home.
pub const LEGACY_SETTINGS_FILENAME: &str = "settings.yaml";

/// The document layout this build reads and writes.
pub const DOCUMENT_VERSION: u64 = 1;

/// One parsed settings document: the whole root object, so top-level keys this
/// build does not read survive a write.
#[derive(Clone, Debug, Default)]
pub struct SettingsDocument {
    root: JsonMap<String, Value>,
}

impl SettingsDocument {
    /// A fresh document carrying this build's version stamp.
    #[must_use]
    pub fn empty() -> Self {
        let mut root = JsonMap::new();
        root.insert("version".to_owned(), Value::from(DOCUMENT_VERSION));
        root.insert("namespaces".to_owned(), Value::Object(JsonMap::new()));
        Self { root }
    }

    /// Load one document, migrating the pre-versioned port layout in place.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but is not a JSON object, declares a version
    /// this build does not read, or holds a malformed `namespaces` section.
    pub fn load(path: &Path) -> Result<(Self, bool), SettingsError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Self::empty(), false));
            }
            Err(error) => return Err(SettingsError::io(path, "read", &error)),
        };
        let parsed: Value = serde_json::from_str(&text).map_err(|error| {
            SettingsError::new(
                codes::INVALID_DOCUMENT,
                format!("settings: {} is not valid JSON: {error}", path.display()),
            )
        })?;
        let Value::Object(root) = parsed else {
            return Err(SettingsError::new(
                codes::INVALID_DOCUMENT,
                format!("settings: {} must be a mapping", path.display()),
            ));
        };
        let mut document = Self { root };
        let migrated = document.migrate()?;
        document.validate_version(path)?;
        document.validate_namespaces(path)?;
        Ok((document, migrated))
    }

    /// Whether a namespace entry exists.
    #[must_use]
    pub fn has_namespace(&self, ns: &str) -> bool {
        self.namespaces()
            .is_some_and(|namespaces| namespaces.contains_key(ns))
    }

    /// One namespace's stored user section.
    #[must_use]
    pub fn user_section(&self, ns: &str) -> Option<&Value> {
        let namespaces = self.namespaces()?;
        let entry = namespaces.get(ns)?.as_object()?;
        match entry.get("config") {
            None => None,
            Some(config) if config.is_object() => Some(config),
            Some(_) => None,
        }
    }

    /// Every stored namespace id.
    #[must_use]
    pub fn namespace_ids(&self) -> Vec<String> {
        self.namespaces()
            .map(|namespaces| namespaces.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Store one namespace's user section.
    pub fn set_user_section(&mut self, ns: &str, section: &Value) {
        self.ensure_namespaces();
        let namespaces = self
            .root
            .get_mut("namespaces")
            .and_then(Value::as_object_mut)
            .expect("an object was just ensured");
        let entry = namespaces
            .entry(ns.to_owned())
            .or_insert_with(|| Value::Object(JsonMap::new()));
        if !entry.is_object() {
            *entry = Value::Object(JsonMap::new());
        }
        entry
            .as_object_mut()
            .expect("an object was just ensured")
            .insert("config".to_owned(), section.clone());
    }

    /// Remove one namespace's user section, dropping the entry when it holds
    /// nothing else.
    pub fn remove_user_section(&mut self, ns: &str) {
        let Some(namespaces) = self
            .root
            .get_mut("namespaces")
            .and_then(Value::as_object_mut)
        else {
            return;
        };
        let drop_entry = match namespaces.get_mut(ns).and_then(Value::as_object_mut) {
            None => false,
            Some(entry) => {
                entry.remove("config");
                entry.is_empty()
            }
        };
        if drop_entry {
            namespaces.remove(ns);
        }
    }

    /// The document's next text.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = serde_json::to_string(&Value::Object(self.root.clone()))
            .unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    /// Replace the file with this document atomically.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        write_file_atomic(path, &self.render())
    }

    /// The namespaces mapping, when the document holds one.
    fn namespaces(&self) -> Option<&JsonMap<String, Value>> {
        self.root.get("namespaces").and_then(Value::as_object)
    }

    /// Create the namespaces mapping when it is absent.
    fn ensure_namespaces(&mut self) {
        if !self.root.get("namespaces").is_some_and(Value::is_object) {
            self.root
                .insert("namespaces".to_owned(), Value::Object(JsonMap::new()));
        }
    }

    /// Migrate the pre-versioned port layout (a bare `{"<ns>": {...}}` mapping)
    /// to the version-1 layout, stamping the version first.
    fn migrate(&mut self) -> Result<bool, SettingsError> {
        if self.root.contains_key("version") {
            return Ok(false);
        }
        let mut namespaces = JsonMap::new();
        for (key, value) in std::mem::take(&mut self.root) {
            let section = if value.is_object() {
                value
            } else {
                return Err(SettingsError::new(
                    codes::INVALID_DOCUMENT,
                    format!("settings: namespace \"{key}\" must hold a mapping"),
                ));
            };
            let mut entry = JsonMap::new();
            entry.insert("config".to_owned(), section);
            namespaces.insert(key, Value::Object(entry));
        }
        let mut root = JsonMap::new();
        root.insert("version".to_owned(), Value::from(DOCUMENT_VERSION));
        root.insert("namespaces".to_owned(), Value::Object(namespaces));
        self.root = root;
        Ok(true)
    }

    /// Check the declared document version.
    fn validate_version(&self, path: &Path) -> Result<(), SettingsError> {
        let version = self.root.get("version").cloned().unwrap_or(Value::Null);
        if version.as_u64() != Some(DOCUMENT_VERSION) {
            return Err(SettingsError::new(
                codes::DOCUMENT_VERSION,
                format!(
                    "settings: {} declares version {}; this build reads version {DOCUMENT_VERSION}",
                    path.display(),
                    serde_json::to_string(&version).unwrap_or_else(|_| "?".to_owned())
                ),
            ));
        }
        Ok(())
    }

    /// Check the namespaces mapping.
    fn validate_namespaces(&self, path: &Path) -> Result<(), SettingsError> {
        let Some(namespaces) = self.root.get("namespaces") else {
            return Ok(());
        };
        let Some(namespaces) = namespaces.as_object() else {
            return Err(SettingsError::new(
                codes::INVALID_DOCUMENT,
                format!(
                    "settings: \"namespaces\" in {} must be a mapping",
                    path.display()
                ),
            ));
        };
        for (key, entry) in namespaces {
            let Some(entry) = entry.as_object() else {
                return Err(SettingsError::new(
                    codes::INVALID_DOCUMENT,
                    format!(
                        "settings: namespace \"{key}\" in {} must be a mapping",
                        path.display()
                    ),
                ));
            };
            if !entry.get("config").is_none_or(Value::is_object) {
                return Err(SettingsError::new(
                    codes::INVALID_DOCUMENT,
                    format!(
                        "settings: namespace \"{key}\" config in {} must be a mapping",
                        path.display()
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// The parent directories of `path`, for a watcher that must exist before the
/// document does.
#[must_use]
pub fn watch_directory(path: &Path) -> PathBuf {
    path.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}
