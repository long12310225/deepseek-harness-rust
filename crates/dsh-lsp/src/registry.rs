//! The LSP capability seam: a provider registry with per-query, order-independent
//! selection by file extension.
//!
//! Ports `packages/lsp/lsp/src/index.ts`. A provider reserves a non-empty id and
//! an exclusive set of normalized extensions atomically; a failed registration
//! publishes nothing, and its [`LspRegistration`] releases every reservation
//! together.

use crate::error::LspError;
use crate::seam::{LspProviderQuery, LspQueryRequest, LspQueryResult};
use async_trait::async_trait;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio_util::sync::CancellationToken;

/// A language-server backend registered on the seam.
#[async_trait]
pub trait LspProvider: Send + Sync {
    /// Stable provider identity.
    fn id(&self) -> &str;

    /// Lowercase leading-dot extension → LSP language id.
    fn extension_to_language(&self) -> &BTreeMap<String, String>;

    /// Run one query; the seam has already selected this provider and derived
    /// the language id.
    async fn query(
        &self,
        request: &LspProviderQuery,
        cancellation: Option<&CancellationToken>,
    ) -> Result<LspQueryResult, LspError>;
}

/// Extract a file's final extension as a lowercase leading-dot key.
#[must_use]
pub fn final_extension(file_path: &str) -> String {
    let last_separator = file_path
        .rfind('/')
        .into_iter()
        .chain(file_path.rfind('\\'))
        .max();
    let base = last_separator.map_or(file_path, |index| &file_path[index + 1..]);
    let Some(dot) = base.rfind('.') else {
        return String::new();
    };
    if dot == 0 {
        return String::new();
    }
    base[dot..].to_lowercase()
}

#[derive(Clone)]
struct Route {
    provider: Arc<dyn LspProvider>,
    language_id: String,
}

#[derive(Default)]
struct RegistryState {
    ids: BTreeSet<String>,
    routes: BTreeMap<String, Route>,
}

/// The provider registry behind `ctx.lsp`.
#[derive(Default)]
pub struct LspRegistry {
    state: Arc<Mutex<RegistryState>>,
}

impl LspRegistry {
    /// Build an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve one provider's id and every extension atomically.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_PROVIDER` for a malformed id or extension table, and
    /// `LSP_CONFLICT` for an id or extension already reserved.
    pub fn register_provider(
        &self,
        provider: Arc<dyn LspProvider>,
    ) -> Result<LspRegistration, LspError> {
        let id = provider.id().to_owned();
        if id.trim().is_empty() {
            return Err(LspError::invalid_provider(
                "an LSP provider id must be a non-empty string",
            ));
        }
        let extended = provider.extension_to_language();
        if extended.is_empty() {
            return Err(LspError::invalid_provider(format!(
                "LSP provider \"{id}\" registers no file extensions"
            )));
        }
        let mut pending: BTreeMap<String, String> = BTreeMap::new();
        for (raw_extension, language_id) in extended {
            let extension = normalize_extension(raw_extension);
            if !valid_extension(&extension) {
                return Err(LspError::invalid_provider(format!(
                    "LSP provider \"{id}\" maps an invalid extension \"{raw_extension}\""
                )));
            }
            if language_id.trim().is_empty() {
                return Err(LspError::invalid_provider(format!(
                    "LSP provider \"{id}\" maps extension \"{extension}\" to an empty language id"
                )));
            }
            if pending.contains_key(&extension) {
                return Err(LspError::invalid_provider(format!(
                    "LSP provider \"{id}\" maps extension \"{extension}\" more than once"
                )));
            }
            pending.insert(extension, language_id.clone());
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.ids.contains(&id) {
            return Err(LspError::conflict(format!(
                "an LSP provider with id \"{id}\" is already registered"
            )));
        }
        for extension in pending.keys() {
            if state.routes.contains_key(extension) {
                return Err(LspError::conflict(format!(
                    "extension \"{extension}\" is already handled by another LSP provider"
                )));
            }
        }
        state.ids.insert(id.clone());
        for (extension, language_id) in &pending {
            state.routes.insert(
                extension.clone(),
                Route {
                    provider: Arc::clone(&provider),
                    language_id: language_id.clone(),
                },
            );
        }
        drop(state);
        Ok(LspRegistration {
            inner: Arc::new(Registration {
                id,
                extensions: pending.into_keys().collect(),
                state: Arc::clone(&self.state),
                disposed: AtomicBool::new(false),
            }),
        })
    }

    /// Select a provider by the file's extension and run one query.
    ///
    /// # Errors
    ///
    /// `LSP_UNAVAILABLE` when no provider handles the extension, or the
    /// provider's own failure.
    pub async fn query(
        &self,
        request: &LspQueryRequest,
        cancellation: Option<&CancellationToken>,
    ) -> Result<LspQueryResult, LspError> {
        let route = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state
                .routes
                .get(&final_extension(&request.file_path))
                .cloned()
        };
        let Some(route) = route else {
            return Err(LspError::unavailable(format!(
                "no LSP provider handles \"{}\"",
                request.file_path
            )));
        };
        route
            .provider
            .query(
                &LspProviderQuery {
                    operation: request.operation,
                    file_path: request.file_path.clone(),
                    position: request.position,
                    workspace_root: request.workspace_root.clone(),
                    language_id: route.language_id,
                },
                cancellation,
            )
            .await
    }
}

/// One registration; dropping or disposing it releases the id and extensions.
pub struct LspRegistration {
    inner: Arc<Registration>,
}

impl std::fmt::Debug for LspRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspRegistration")
            .field("id", &self.inner.id)
            .finish_non_exhaustive()
    }
}

impl LspRegistration {
    /// Release the id and every extension. Idempotent.
    pub fn dispose(&self) {
        self.inner.release();
    }

    /// The reserved provider id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.inner.id
    }
}

struct Registration {
    id: String,
    extensions: Vec<String>,
    state: Arc<Mutex<RegistryState>>,
    disposed: AtomicBool,
}

impl Registration {
    fn release(&self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.ids.remove(&self.id);
        for extension in &self.extensions {
            state.routes.remove(extension);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.release();
    }
}

fn normalize_extension(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.starts_with('.') {
        lower
    } else {
        format!(".{lower}")
    }
}

fn valid_extension(extension: &str) -> bool {
    extension
        .strip_prefix('.')
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(['.', '/', '\\']))
}
