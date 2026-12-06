//! The `credentials` Remote namespace: the reference half of the credential
//! seam as a browser configuration page reads and writes it.
//!
//! Ported from the pinned oracle's
//! `@deepseek-ai/dsh-api-settings-controller/src/credentials.ts`. This is the
//! namespace the first-run Models page and its API-key step call:
//!
//! * `credentials/describe` answers presence, supplying source, writability, and
//!   an optional masked preview for a batch of references — never a value;
//! * `credentials/set` stores one literal under its reference; the value crosses
//!   this wire in one direction only;
//! * `credentials/unset` removes one reference again.
//!
//! ## Bounds and refusals, verbatim
//!
//! * One `describe` request carries at most [`MAX_DESCRIBE_REFS`] references;
//!   the fan-out bound keeps one authenticated request from starting unbounded
//!   provider work.
//! * A reference outside the POSIX-identifier grammar, an empty value, or a
//!   malformed batch is `gateway/bad-request` with the controller's
//!   `invalid payload for credentials.<method>` text.
//! * A deployment that mounts no credential provider answers `gateway/internal`
//!   with the composition diagnostic.
//! * A provider refusal on a write is `credential/rejected` carrying the
//!   provider's own message and only the reference as details, so no failure
//!   path can carry the value back out.
//!
//! The zod issue objects the oracle attaches to a malformed batch are not
//! reproduced field for field (their `code`/`expected`/`received` members are
//! schemastery-specific); the port emits one `{path, message}` entry per
//! offending value, and the failure code and message are the oracle's.

use crate::rpc::RpcFailure;
use dsh_credentials::{CredentialInfo, CredentialRef, CredentialsError, LocalCredentialProvider};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

/// Fan-out bound on one `describe` batch (`MAX_DESCRIBE_REFS`).
pub const MAX_DESCRIBE_REFS: usize = 64;

/// Composition diagnostic of a deployment with no credential provider.
pub const ABSENT_PROVIDER_MESSAGE: &str = "credentials service is absent: this deployment does not mount a credential provider (e.g. @deepseek-ai/dsh-credentials-local) in its composition";

/// Refusal code of a provider write this deployment cannot perform.
pub const REJECTED_CODE: &str = "credential/rejected";

/// The one malformed-batch refusal code the controller raises.
pub const BAD_REQUEST_CODE: &str = "gateway/bad-request";

/// The one composition failure code.
pub const INTERNAL_CODE: &str = "gateway/internal";

/// `invalid payload for credentials.describe`.
#[must_use]
pub fn invalid_describe() -> RpcFailure {
    RpcFailure::new(
        BAD_REQUEST_CODE,
        "invalid payload for credentials.describe",
        json!({ "issues": [] }),
    )
}

/// `invalid payload for credentials.set`.
#[must_use]
pub fn invalid_set() -> RpcFailure {
    RpcFailure::new(
        BAD_REQUEST_CODE,
        "invalid payload for credentials.set",
        json!({ "issues": [] }),
    )
}

/// `invalid payload for credentials.unset`.
#[must_use]
pub fn invalid_unset() -> RpcFailure {
    RpcFailure::new(
        BAD_REQUEST_CODE,
        "invalid payload for credentials.unset",
        json!({ "issues": [] }),
    )
}

/// One provider refusal on a write, as `credential/rejected`.
#[must_use]
pub fn rejected(reference: &str, message: &str) -> RpcFailure {
    RpcFailure::new(REJECTED_CODE, message, json!({ "ref": reference }))
}

/// One malformed batch entry appended to a refusal's `issues` array.
fn invalid_describe_entry(index: usize, message: &str) -> RpcFailure {
    RpcFailure::new(
        BAD_REQUEST_CODE,
        "invalid payload for credentials.describe",
        json!({ "issues": [{ "path": ["refs", index], "message": message }] }),
    )
}

/// The host credential provider this namespace writes through.
///
/// The oracle reads and writes its provider asynchronously; the port's provider
/// is synchronous, so this seam takes `&self` and the implementation owns its
/// own short lock. A value never crosses this interface back to the caller.
pub trait CredentialStore: Send + Sync {
    /// Describe one reference without exposing its value.
    ///
    /// # Errors
    ///
    /// Propagates a provider failure.
    fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialsError>;

    /// Durably store one non-empty value under its reference.
    ///
    /// # Errors
    ///
    /// Propagates a provider refusal.
    fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialsError>;

    /// Remove one reference from the managed store.
    ///
    /// # Errors
    ///
    /// Propagates a provider refusal.
    fn unset(&self, reference: &CredentialRef) -> Result<(), CredentialsError>;
}

impl CredentialStore for Mutex<LocalCredentialProvider> {
    fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialsError> {
        let provider = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        provider.describe(reference)
    }

    fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialsError> {
        let mut provider = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        provider.set(reference, value)
    }

    fn unset(&self, reference: &CredentialRef) -> Result<(), CredentialsError> {
        let mut provider = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        provider.unset(reference)
    }
}

/// The `credentials` namespace of one web host.
#[derive(Clone, Default)]
pub struct CredentialsApi {
    store: Option<Arc<dyn CredentialStore>>,
}

impl std::fmt::Debug for CredentialsApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialsApi")
            .field("mounted", &self.store.is_some())
            .finish()
    }
}

impl CredentialsApi {
    /// A host that mounts no credential provider.
    #[must_use]
    pub fn unavailable() -> Self {
        Self { store: None }
    }

    /// A host over one credential provider.
    #[must_use]
    pub fn with_store(store: Arc<dyn CredentialStore>) -> Self {
        Self { store: Some(store) }
    }

    /// Whether this host mounts a credential provider.
    #[must_use]
    pub fn mounted(&self) -> bool {
        self.store.is_some()
    }

    /// Whether one reference currently resolves to a configured credential.
    ///
    /// Used by the model catalog to expose only provider routes the host can
    /// actually authenticate, matching the oracle's live `llm.listProviders`.
    #[must_use]
    pub fn configured(&self, reference: &str) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        let Ok(reference) = CredentialRef::parse(reference) else {
            return false;
        };
        store.describe(&reference).is_ok_and(|info| info.configured)
    }

    /// `credentials/describe`.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for a non-array or absent batch, the
    /// controller's `gateway/bad-request` for a batch that violates the grammar
    /// or the fan-out bound, and `gateway/internal` when no provider is mounted.
    pub fn describe(&self, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let Some(refs) = args.get("refs") else {
            return Err(invalid_describe());
        };
        let Some(refs) = refs.as_array() else {
            return Err(invalid_describe());
        };
        if refs.len() > MAX_DESCRIBE_REFS {
            return Err(RpcFailure::new(
                BAD_REQUEST_CODE,
                "invalid payload for credentials.describe",
                json!({ "issues": [{ "path": ["refs"], "message": "too many references" }] }),
            ));
        }
        let mut branded = Vec::with_capacity(refs.len());
        for (index, reference) in refs.iter().enumerate() {
            let Some(reference) = reference.as_str() else {
                return Err(invalid_describe_entry(index, "expected a string reference"));
            };
            if !dsh_credentials::is_credential_ref_name(reference) {
                return Err(invalid_describe_entry(
                    index,
                    &format!("invalid reference {}", crate::rpc::quoted(reference)),
                ));
            }
            branded.push(reference.to_owned());
        }
        let store = self.provider()?;
        let mut entries = Map::new();
        for reference in branded {
            let branded = CredentialRef::parse(&reference).map_err(provider_failure)?;
            let info = store.describe(&branded).map_err(provider_failure)?;
            entries.insert(reference, project_info(&info));
        }
        Ok(Value::Object(entries))
    }

    /// `credentials/set`.
    ///
    /// # Errors
    ///
    /// Returns `gateway/arguments-invalid` for an absent field, the controller's
    /// `gateway/bad-request` for an empty value or an invalid reference,
    /// `credential/rejected` for a provider refusal, and `gateway/internal` when
    /// no provider is mounted.
    pub fn set(&self, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let Some(reference) = args.get("ref").and_then(Value::as_str) else {
            return Err(invalid_set());
        };
        let Some(value) = args.get("value").and_then(Value::as_str) else {
            return Err(invalid_set());
        };
        if value.is_empty() || !dsh_credentials::is_credential_ref_name(reference) {
            return Err(invalid_set());
        }
        let branded = CredentialRef::parse(reference).map_err(provider_failure)?;
        let store = self.provider()?;
        store
            .set(&branded, value)
            .map_err(|error| rejected(reference, &error.message))?;
        Ok(Value::Null)
    }

    /// `credentials/unset`.
    ///
    /// # Errors
    ///
    /// Returns the controller's `gateway/bad-request` for an invalid reference,
    /// `credential/rejected` for a provider refusal, and `gateway/internal` when
    /// no provider is mounted.
    pub fn unset(&self, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let Some(reference) = args.get("ref").and_then(Value::as_str) else {
            return Err(invalid_unset());
        };
        if !dsh_credentials::is_credential_ref_name(reference) {
            return Err(invalid_unset());
        }
        let branded = CredentialRef::parse(reference).map_err(provider_failure)?;
        let store = self.provider()?;
        store
            .unset(&branded)
            .map_err(|error| rejected(reference, &error.message))?;
        Ok(Value::Null)
    }

    fn provider(&self) -> Result<&Arc<dyn CredentialStore>, RpcFailure> {
        self.store
            .as_ref()
            .ok_or_else(|| RpcFailure::new(INTERNAL_CODE, ABSENT_PROVIDER_MESSAGE, json!({})))
    }
}

/// Copy exactly the fields [`CredentialInfo`] declares, in the controller's
/// order: a provider answer carrying anything else never reaches the caller.
#[must_use]
pub fn project_info(info: &CredentialInfo) -> Value {
    let mut projected = Map::new();
    projected.insert("configured".to_owned(), Value::Bool(info.configured));
    if let Some(source) = &info.source {
        projected.insert("source".to_owned(), Value::String(source.clone()));
    }
    projected.insert("writable".to_owned(), Value::Bool(info.writable));
    if let Some(masked) = &info.masked {
        projected.insert("masked".to_owned(), Value::String(masked.clone()));
    }
    Value::Object(projected)
}

/// One provider read failure: the controller does not classify these, so the
/// gateway's internal code carries the provider's own message.
fn provider_failure(error: CredentialsError) -> RpcFailure {
    RpcFailure::new(INTERNAL_CODE, error.message, json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A provider whose answers the test controls.
    struct Fixture {
        configured: Mutex<bool>,
        stored: Mutex<Vec<(String, String)>>,
        describe: Mutex<Option<CredentialInfo>>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                configured: Mutex::new(false),
                stored: Mutex::new(Vec::new()),
                describe: Mutex::new(None),
            }
        }
    }

    impl CredentialStore for Fixture {
        fn describe(&self, _reference: &CredentialRef) -> Result<CredentialInfo, CredentialsError> {
            if let Some(info) = self.describe.lock().expect("lock").clone() {
                return Ok(info);
            }
            Ok(CredentialInfo::unconfigured(true))
        }

        fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialsError> {
            self.stored
                .lock()
                .expect("lock")
                .push((reference.as_str().to_owned(), value.to_owned()));
            *self.configured.lock().expect("lock") = true;
            Ok(())
        }

        fn unset(&self, _reference: &CredentialRef) -> Result<(), CredentialsError> {
            *self.configured.lock().expect("lock") = false;
            Ok(())
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    #[test]
    fn an_unmounted_provider_reports_the_composition_diagnostic() {
        let api = CredentialsApi::unavailable();
        assert!(!api.mounted());
        let failure = api
            .describe(&args(json!({ "refs": ["DEEPSEEK_API_KEY"] })))
            .expect_err("absent");
        assert_eq!(failure.code, "gateway/internal");
        assert_eq!(failure.message, ABSENT_PROVIDER_MESSAGE);
        assert_eq!(failure.details, json!({}));
        assert_eq!(
            api.set(&args(json!({ "ref": "DEEPSEEK_API_KEY", "value": "sk-1" })))
                .expect_err("absent")
                .code,
            "gateway/internal"
        );
    }

    #[test]
    fn describe_projects_every_configured_field() {
        let fixture = Arc::new(Fixture::new());
        *fixture.describe.lock().expect("lock") =
            Some(CredentialInfo::configured("file", Some("sk-…".to_owned())));
        let api = CredentialsApi::with_store(fixture);
        let value = api
            .describe(&args(json!({ "refs": ["DEEPSEEK_API_KEY", "OTHER_KEY"] })))
            .expect("describe");
        assert_eq!(
            value,
            json!({
                "DEEPSEEK_API_KEY": {
                    "configured": true, "source": "file", "writable": true, "masked": "sk-…",
                },
                "OTHER_KEY": {
                    "configured": true, "source": "file", "writable": true, "masked": "sk-…",
                },
            })
        );
    }

    #[test]
    fn malformed_batches_report_the_controller_refusals() {
        let api = CredentialsApi::unavailable();
        let failure = api
            .describe(&args(json!({ "refs": "DEEPSEEK_API_KEY" })))
            .expect_err("string batch");
        assert_eq!(failure.code, "gateway/bad-request");
        assert_eq!(failure.message, "invalid payload for credentials.describe");
        let failure = api
            .describe(&args(json!({ "refs": ["not a ref"] })))
            .expect_err("grammar");
        assert_eq!(failure.code, "gateway/bad-request");
        assert_eq!(
            failure.details,
            json!({ "issues": [{ "path": ["refs", 0], "message": "invalid reference \"not a ref\"" }] })
        );
        let mut too_many = Vec::new();
        for index in 0..=MAX_DESCRIBE_REFS {
            too_many.push(format!("KEY_{index}"));
        }
        let failure = api
            .describe(&args(json!({ "refs": too_many })))
            .expect_err("bound");
        assert_eq!(failure.code, "gateway/bad-request");
        let failure = api
            .set(&args(json!({ "ref": "DEEPSEEK_API_KEY", "value": "" })))
            .expect_err("empty value");
        assert_eq!(failure.message, "invalid payload for credentials.set");
        let failure = api
            .unset(&args(json!({ "ref": "1BAD" })))
            .expect_err("grammar");
        assert_eq!(failure.message, "invalid payload for credentials.unset");
    }

    #[test]
    fn a_provider_write_refusal_never_carries_the_value() {
        struct Refusing;
        impl CredentialStore for Refusing {
            fn describe(
                &self,
                _reference: &CredentialRef,
            ) -> Result<CredentialInfo, CredentialsError> {
                Ok(CredentialInfo::unconfigured(false))
            }

            fn set(
                &self,
                _reference: &CredentialRef,
                _value: &str,
            ) -> Result<(), CredentialsError> {
                Err(CredentialsError::new(
                    "CREDENTIALS_READ_ONLY",
                    "credentials-local: the document is read-only",
                ))
            }

            fn unset(&self, _reference: &CredentialRef) -> Result<(), CredentialsError> {
                Ok(())
            }
        }
        let api = CredentialsApi::with_store(Arc::new(Refusing));
        let failure = api
            .set(&args(
                json!({ "ref": "DEEPSEEK_API_KEY", "value": "sk-secret" }),
            ))
            .expect_err("refused");
        assert_eq!(failure.code, "credential/rejected");
        assert_eq!(
            failure.message,
            "credentials-local: the document is read-only"
        );
        assert_eq!(failure.details, json!({ "ref": "DEEPSEEK_API_KEY" }));
        assert!(!failure.details.to_string().contains("sk-secret"));
    }
}
