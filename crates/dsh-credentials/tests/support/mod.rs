//! Shared fixtures for the credentials integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use dsh_credentials::{
    CredentialProviderConfig, EnvironmentLayers, LocalCredentialProvider, MemoryKeychain,
};
use tempfile::TempDir;

/// A throwaway harness home.
#[must_use]
pub fn home() -> TempDir {
    tempfile::tempdir().expect("a temp dir")
}

/// The credentials document inside `home`.
#[must_use]
pub fn document_path(home: &TempDir) -> PathBuf {
    home.path().join(".credentials.yaml")
}

/// Write a document with owner-only permissions, as the provider creates it.
pub fn write_document(path: &Path, text: &str) {
    std::fs::write(path, text).expect("seed the document");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .expect("seed owner-only mode");
    }
}

/// Read a document back.
#[must_use]
pub fn read_document(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read the document")
}

/// Open a provider over one explicit path with no environment layers.
#[must_use]
pub fn provider(path: &Path) -> LocalCredentialProvider {
    LocalCredentialProvider::open(CredentialProviderConfig::for_path(path).without_watch())
        .expect("the store opens")
}

/// Open a provider over one path with explicit environment layers.
#[must_use]
pub fn provider_with_layers(path: &Path, layers: EnvironmentLayers) -> LocalCredentialProvider {
    LocalCredentialProvider::open(
        CredentialProviderConfig::for_path(path)
            .without_watch()
            .with_layers(layers),
    )
    .expect("the store opens")
}

/// Open a provider over one path with an explicit keychain backend.
#[must_use]
pub fn provider_with_keychain(
    path: &Path,
    keychain: std::sync::Arc<MemoryKeychain>,
) -> LocalCredentialProvider {
    LocalCredentialProvider::open(
        CredentialProviderConfig::for_path(path)
            .without_watch()
            .with_keychain(keychain),
    )
    .expect("the store opens")
}

/// The unmasked bullet used by a masked preview.
#[must_use]
pub fn bullet() -> char {
    '\u{2022}'
}

/// A mask of `count` bullets.
#[must_use]
pub fn mask(count: usize) -> String {
    std::iter::repeat_n(bullet(), count).collect()
}
