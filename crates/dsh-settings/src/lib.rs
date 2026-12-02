//! Namespaced settings with a typed schema per namespace, layered values,
//! revisioned path edits, and one atomic document.
//!
//! Port of the pinned oracle's `packages/settings/settings`:
//!
//! - [`schema`] models one typed schema per namespace and derives the live form
//!   ([`schema::volatile_form`]), the projected value ([`schema::project_form`]),
//!   the defaults resolution, and validation;
//! - [`redact`] removes every `role('secret')` field before a value crosses a
//!   wire boundary and records each slot's configured state;
//! - [`edits`] applies the `set`/`unset` path ops, including the array index
//!   rules and the `unset`-restores-the-inherited-value rule;
//! - [`store::SettingsStore`] owns the namespaces, the layered `value`/`base`/
//!   `user` views, optimistic revisions, the write paths, the legacy
//!   `settings.yaml` import, and the document.
//!
//! ## Contract highlights
//!
//! - **Layers are explicit.** A view's `value` resolves schema defaults, then
//!   the composition base, then the package's user section; `base` and `user`
//!   are reported beside it so a form can mark overridden fields.
//! - **Revisions are optimistic.** A write sends back the revision it read, and
//!   a stale one is refused with the oracle's `SETTINGS_CONFLICT` message
//!   instead of overwriting a concurrent change.
//! - **Writes validate before they persist.** Only live form fields may be
//!   edited, the complete section is validated against the namespace schema, and
//!   a section equal to the inherited one is removed rather than pinned.
//! - **Secrets never ride.** A redacted read removes every declared secret and
//!   reports only its path and whether it is set.
//!
//! ## Port-only decisions
//!
//! 1. **The document.** The oracle's user layer lives in the active profile's
//!    patch (`$DSH_HOME/profiles/<name>/cordis.patch.yml`), written by the
//!    config-editor/loader unit (Wave 7, unported). This crate owns
//!    `$DSH_HOME/profiles/<profile>/settings.patch.json`, a JSON document with
//!    `{"version":1,"namespaces":{"<ns>":{"config":{...}}}}`, written atomically
//!    under a cross-process writer lock and migrated in place from the
//!    pre-versioned port layout. The legacy `$DSH_HOME/settings.yaml` import —
//!    rename first, then one `update` per section, with rejected sections left
//!    in `settings.yaml.imported` — is ported as the oracle words it.
//! 2. **Validation wording.** The oracle's validation failures come from
//!    schemastery; the port words its own under `SETTINGS_INVALID_VALUE`.
//! 3. **Error codes.** The oracle ships `SETTINGS_CONFLICT`; the port adds a
//!    stable code to every other failure while keeping each message verbatim.
//! 4. **Page policy ownership.** The oracle keys a policy to the calling Cordis
//!    fiber; the port returns a [`types::PagePolicyToken`] the caller releases,
//!    because the port has no fiber to own it.
//! 5. **Live application.** The oracle re-applies an edit through the Loader
//!    without remounting the plugin. The port's store owns only the value layer;
//!    a consumer reads the store again, and `applies` stays `live` because the
//!    next read observes the new value.
//! 6. **Non-JSON values are structurally impossible.** `Date`, functions,
//!    cycles, and non-finite numbers cannot inhabit a `serde_json::Value`, so
//!    the oracle's rejection cases are type-enforced here.

#![forbid(unsafe_code)]

pub mod atomic;
pub mod document;
pub mod edits;
pub mod error;
pub mod redact;
pub mod schema;
pub mod store;
pub mod types;

pub use document::{
    DOCUMENT_VERSION, LEGACY_SETTINGS_FILENAME, SETTINGS_DOCUMENT_FILENAME, SettingsDocument,
};
pub use edits::{
    SettingsPathOpRef, apply_mutation, apply_path_op, clone_json_shaped, not_volatile,
    validate_paths,
};
pub use error::{SettingsError, codes};
pub use redact::{RedactedSecret, RedactedValue, redact_secrets};
pub use schema::{
    Schema, SchemaKind, SchemaMeta, SchemaRole, is_volatile_path, merge_layers, plain_schema,
    project_form, resolve_config, validate_value, volatile_form,
};
pub use store::{
    DOCUMENT_LOCK_WAIT, NamespaceSpec, SettingsStore, SettingsStoreConfig, legacy_section_entry,
    unknown_namespace,
};
pub use types::{
    DiagnosticLevel, PagePolicyToken, SettingsDescribeValue, SettingsDiagnostic, SettingsEvent,
    SettingsNamespaceView, SettingsPathOp, SettingsSecretView,
};
