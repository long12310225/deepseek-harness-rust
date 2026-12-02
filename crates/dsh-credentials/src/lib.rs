//! Credential references, per-plugin credential records, and the provider seam.
//!
//! Port of the pinned oracle's credentials package group:
//!
//! - [`types`] is the Service Definition's key space — the branded
//!   [`CredentialRef`] (a POSIX shell identifier that doubles as the environment
//!   name it resolves through) and [`CredentialKey`] (`<scope>/<id>`), the
//!   stored-record union, and the UI-safe views;
//! - [`api_key`] is the one definition of a well-formed API key;
//! - [`provider::LocalCredentialProvider`] is the file-backed provider over
//!   `$DSH_HOME/.credentials.yaml`, layered over the environment in the
//!   oracle's precedence order (managed store, then inherited environment, then
//!   the invoking directory's `.env`, then the harness home's `.env`);
//! - [`document`] owns the versioned YAML layout, its strict parse, and the
//!   pre-release flat-layout boot migration;
//! - [`keychain`] is the port-only private-store seam.
//!
//! ## Contract highlights
//!
//! - **Resolution is per call.** No value is cached across operations, so a
//!   rotated stored key reaches the next request without a restart, and
//!   `describe` reports `configured`, `source`, and `writable` without ever
//!   returning the value; a stored value also reports a `masked` preview.
//! - **An empty stored value is absent.** `resolve` skips it and `describe`
//!   reports the reference unconfigured, while a stored *record* is configured
//!   by presence alone.
//! - **The managed store outranks the environment.** A stored key beats
//!   `DEEPSEEK_API_KEY=… dsh`, exactly as the oracle's stored-credential
//!   precedence decision records; `unset` reveals the environment again.
//! - **Records are durable and addressed by owner.** `modify_record` is the
//!   only write path, because a correct write depends on the current value.
//! - **Diagnostics never quote a value.** Parse failures report an error class
//!   and position only; ignore warnings name keys, never values.
//!
//! ## Port-only decisions
//!
//! 1. **The keychain seam.** The oracle ships no OS-keychain provider (its
//!    `credentials-local` README records one as deferred). This port adds
//!    [`keychain::KeychainBackend`] with a policy that never silently stores a
//!    plaintext value where a keychain was expected: `set`/`unset` write a
//!    backend only when it reports [`keychain::KeychainStatus::Available`], and
//!    otherwise use the oracle's own file store, whose documented properties
//!    are unchanged (owner-only mode, POSIX permission refusal, same-UID
//!    readability). [`keychain::host_keychain`] is explicitly unavailable in
//!    this build, with the reason recorded, because the crate forbids `unsafe`
//!    and so cannot call the platform credential-manager APIs directly.
//! 2. **Error codes.** The oracle words plain messages; the port keeps every
//!    message verbatim and adds a stable `code` on [`CredentialsError`].
//! 3. **Formatting fidelity.** The oracle edits a comment-preserving YAML tree,
//!    so comments and a hand-written value's spelling survive a write. The port
//!    re-renders the value tree: every entry, value, and foreign top-level key
//!    survives, comments and quoting style do not.
//! 4. **Watching.** The oracle debounces through `chokidar`; the port installs a
//!    `notify` watcher and exposes [`provider::LocalCredentialProvider::poll_external_change`]
//!    so the host drives the cadence and tests stay deterministic.
//! 5. **The environment snapshot.** The oracle reads a launcher-provided
//!    snapshot service; the port takes [`layers::EnvironmentLayers`] and loads
//!    the two `.env` files itself with a documented `util.parseEnv` subset.
//! 6. **Non-JSON values are structurally impossible.** `Date`, `bigint`,
//!    functions, cycles, and non-finite numbers cannot inhabit a
//!    `serde_json::Value`, so the oracle's rejection cases are type-enforced
//!    here rather than runtime-checked.

#![forbid(unsafe_code)]

pub mod api_key;
pub mod atomic;
pub mod document;
pub mod error;
pub mod home;
pub mod keychain;
pub mod layers;
pub mod provider;
pub mod types;

pub use api_key::{ApiKeyCheck, ApiKeyRejection, normalize_api_key};
pub use atomic::{DEFAULT_LOCK_WAIT_MS, FileLock, with_file_lock, write_file_atomic};
pub use document::{
    CREDENTIALS_FILENAME, CredentialsDocument, DOCUMENT_VERSION, parse_credentials_document,
    render_flat_layout_migration,
};
pub use error::{CredentialsError, codes};
pub use home::{DSH_HOME_KEY, resolve_dsh_home};
pub use keychain::{
    HOST_KEYCHAIN_UNAVAILABLE_REASON, KeychainBackend, KeychainStatus, MemoryKeychain,
    UnavailableKeychain, host_keychain,
};
pub use layers::{EnvironmentLayers, parse_dotenv, read_dotenv};
pub use provider::{
    CredentialProviderConfig, DOCUMENT_LOCK_WAIT, LocalCredentialProvider, ManagedStore,
    ResolvedSpec, mask_credential, resolve_spec,
};
pub use types::{
    CredentialDiagnostic, CredentialInfo, CredentialKey, CredentialRecord, CredentialRecordEntry,
    CredentialRecordInfo, CredentialRef, CredentialsEvent, DiagnosticLevel, KEY_SEGMENT_PATTERN,
    REF_PATTERN, RecordKind, ResolvedCredential, SOURCE_ENV, SOURCE_FILE, SOURCE_KEYCHAIN,
    SOURCE_PROJECT_ENV, SOURCE_USER_ENV, is_credential_key_segment, is_credential_ref_name,
};
