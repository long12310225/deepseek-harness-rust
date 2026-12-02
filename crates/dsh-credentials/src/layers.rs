//! The environment layers a reference falls back through.
//!
//! Port of the layer half of `packages/credentials/credentials-local`: the
//! layer order is the oracle's — the inherited process environment, then the
//! invoking directory's `.env` (the project layer), then the harness home's
//! `.env` (the user layer) — and the managed store always outranks all three.
//! Windows treats variable names case-insensitively, as the oracle's launch
//! environment snapshot does.
//!
//! `.env` parsing is a documented subset of Node's `util.parseEnv`: `KEY=value`
//! lines, `#` comments, an optional `export` prefix, and single- or
//! double-quoted values with the common backslash escapes. Multi-line values,
//! `${…}` expansion, and the bootstrap-name policy (which belongs to app boot,
//! still unported) are not implemented.

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::CredentialsError;
use crate::types::{SOURCE_ENV, SOURCE_PROJECT_ENV, SOURCE_USER_ENV};

/// One environment layer, keyed by the name a lookup folds to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentLayers {
    process: BTreeMap<String, String>,
    project: BTreeMap<String, String>,
    user: BTreeMap<String, String>,
}

impl EnvironmentLayers {
    /// No layer supplies anything.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// The inherited process environment as the only layer.
    #[must_use]
    pub fn from_process() -> Self {
        let mut layers = Self::empty();
        for (name, value) in std::env::vars() {
            layers.set_process(&name, value);
        }
        layers
    }

    /// Add one inherited-environment entry.
    pub fn set_process(&mut self, name: &str, value: impl Into<String>) {
        self.process.insert(lookup_key(name), value.into());
    }

    /// Add one invoking-directory `.env` entry.
    pub fn set_project(&mut self, name: &str, value: impl Into<String>) {
        self.project.insert(lookup_key(name), value.into());
    }

    /// Add one harness-home `.env` entry.
    pub fn set_user(&mut self, name: &str, value: impl Into<String>) {
        self.user.insert(lookup_key(name), value.into());
    }

    /// Load `<project_dir>/.env` and `<home>/.env` into the matching layers.
    ///
    /// An absent file is not an error; an unreadable one is reported to the
    /// caller so the provider can warn and keep the lower layers.
    pub fn load_files(&mut self, project_dir: Option<&Path>, home: &Path) -> Vec<CredentialsError> {
        let mut failures = Vec::new();
        if let Some(dir) = project_dir {
            let path = dir.join(".env");
            match read_dotenv(&path) {
                Ok(Some(entries)) => {
                    for (name, value) in entries {
                        self.project.insert(lookup_key(&name), value);
                    }
                }
                Ok(None) => {}
                Err(error) => failures.push(error),
            }
        }
        let path = home.join(".env");
        match read_dotenv(&path) {
            Ok(Some(entries)) => {
                for (name, value) in entries {
                    self.user.insert(lookup_key(&name), value);
                }
            }
            Ok(None) => {}
            Err(error) => failures.push(error),
        }
        failures
    }

    /// Resolve one name across every layer in canonical trust order.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<(&'static str, &str)> {
        self.get_from(name, &[SOURCE_ENV, SOURCE_PROJECT_ENV, SOURCE_USER_ENV])
    }

    /// Resolve one name only from `sources`, retaining canonical trust order.
    #[must_use]
    pub fn get_from(&self, name: &str, sources: &[&str]) -> Option<(&'static str, &str)> {
        let key = lookup_key(name);
        for (source, layer) in [
            (SOURCE_ENV, &self.process),
            (SOURCE_PROJECT_ENV, &self.project),
            (SOURCE_USER_ENV, &self.user),
        ] {
            if !sources.contains(&source) {
                continue;
            }
            if let Some(value) = layer.get(&key) {
                return Some((source, value.as_str()));
            }
        }
        None
    }

    /// Whether a layer other than the inherited process environment loaded anything.
    #[must_use]
    pub fn has_files(&self) -> bool {
        !self.project.is_empty() || !self.user.is_empty()
    }
}

/// Read one `.env` file; `Ok(None)` means the file does not exist.
///
/// # Errors
///
/// Fails when the file exists but cannot be read.
pub fn read_dotenv(path: &Path) -> Result<Option<BTreeMap<String, String>>, CredentialsError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(parse_dotenv(&text))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CredentialsError::io(path, "read", &error)),
    }
}

/// Parse `.env` text into entries.
#[must_use]
pub fn parse_dotenv(text: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((name, raw)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        entries.insert(name.to_owned(), unquote(raw.trim()));
    }
    entries
}

/// Strip one layer of quoting and the escapes a double-quoted value carries.
fn unquote(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let Some(&first) = chars.first() else {
        return String::new();
    };
    if first == '\'' || first == '"' {
        let mut value = String::new();
        let mut index = 1;
        while index < chars.len() {
            let char = chars[index];
            if char == first {
                return value;
            }
            if first == '"'
                && char == '\\'
                && let Some(escaped) = chars.get(index + 1)
            {
                value.push(match escaped {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => *other,
                });
                index += 2;
                continue;
            }
            value.push(char);
            index += 1;
        }
        return value;
    }
    // An unquoted value ends at an unescaped `#` introduced by whitespace.
    let mut value = String::new();
    let mut previous_whitespace = false;
    for char in chars {
        if char == '#' && previous_whitespace {
            break;
        }
        previous_whitespace = char.is_whitespace();
        value.push(char);
    }
    value.trim().to_owned()
}

/// The map key one variable name resolves under: Windows folds case, every
/// other platform stays exact.
fn lookup_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_uppercase()
    } else {
        name.to_owned()
    }
}
