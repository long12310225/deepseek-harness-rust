//! The skill provider registry: provider catalogs, rank precedence, caching,
//! runtime contributions, and on-demand body loading.
//!
//! Ports the global layer of `SkillRegistry` in
//! `packages/skill/skill/src/index.ts`. The oracle files registrations into the
//! caller's scope layer and merges a scope's chain over the global layer; this
//! port has no `dsh-scope` yet, so every registration and read uses the global
//! layer. See D-035.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::{CANCELLED, SKILL_INVALID_DEFINITION, SkillError};
use crate::filesystem::FilesystemSkills;
use crate::types::{
    RUNTIME_PROVIDER, SkillCandidate, SkillDefinition, SkillLocator, SkillLookupOptions,
    SkillProviderObservation, SkillRegistration, SkillSummary, is_skill_name, runtime_candidate,
    validate_candidate, validate_definition, validate_registration,
};

/// Provider interface for one source of skills.
#[async_trait]
pub trait SkillProvider: Send + Sync {
    /// Unique provider name in the registry.
    fn name(&self) -> &str;
    /// List the provider's candidates for one lookup.
    async fn list(
        &self,
        options: &SkillLookupOptions,
    ) -> Result<SkillProviderObservation, SkillError>;
    /// Load one previously listed candidate's body.
    async fn get(
        &self,
        candidate: &SkillCandidate,
        options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError>;
}

/// Registration-scoped lifecycle and invalidation capability.
#[derive(Clone)]
pub struct SkillProviderControl {
    inner: Arc<RegistryInner>,
    active: Arc<AtomicBool>,
    cancellation: CancellationToken,
}

impl SkillProviderControl {
    /// Aborts when the registration is disposed.
    #[must_use]
    pub fn signal(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Whether this registration is already aborted.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    /// Invalidate completed catalogs while this exact registration is live.
    pub fn invalidate(&self) {
        if self.active.load(Ordering::Acquire) {
            self.inner.invalidate();
        }
    }
}

/// The effect handle of one provider registration.
pub struct SkillProviderRegistration {
    inner: Arc<RegistryInner>,
    name: String,
    active: Arc<AtomicBool>,
    cancellation: CancellationToken,
}

impl std::fmt::Debug for SkillProviderRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SkillProviderRegistration")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl SkillProviderRegistration {
    /// The registered provider's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Invalidate completed catalogs regardless of later disposal.
    pub fn invalidate(&self) {
        self.inner.invalidate();
    }

    /// Remove the provider and abort its lifecycle.
    pub fn dispose(self) {
        self.dispose_inner();
    }

    fn dispose_inner(&self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        {
            let mut providers = lock(&self.inner.providers);
            providers.retain(|entry| entry.provider.name() != self.name);
        }
        self.cancellation.cancel();
        self.inner.invalidate();
    }
}

/// The effect handle of one runtime skill registration.
pub struct RuntimeSkillRegistration {
    inner: Arc<RegistryInner>,
    name: String,
    active: Arc<AtomicBool>,
}

impl std::fmt::Debug for RuntimeSkillRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeSkillRegistration")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl RuntimeSkillRegistration {
    /// The registered skill's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Remove the runtime contribution.
    pub fn dispose(self) {
        self.dispose_inner();
    }

    fn dispose_inner(&self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        {
            let mut runtime = lock(&self.inner.runtime);
            runtime.remove(&self.name);
        }
        self.inner.invalidate();
    }
}

/// The invocation-neutral catalog plus whether discovery was complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSnapshot {
    /// Every winning skill in name order.
    pub skills: Vec<SkillSummary>,
    /// Whether every provider finished discovery and the result was cached.
    pub complete: bool,
}

/// The layered registry of skill providers, its runtime contributions, and its
/// completed catalog cache.
#[derive(Clone)]
pub struct SkillRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    providers: Mutex<Vec<ProviderEntry>>,
    runtime: Mutex<HashMap<String, SkillDefinition>>,
    next_order: AtomicU64,
    revision: AtomicU64,
    cache: Mutex<Cache>,
    cache_limit: usize,
}

struct ProviderEntry {
    provider: Arc<dyn SkillProvider>,
    order: u64,
    active: Arc<AtomicBool>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<CacheKey, HashMap<String, IndexedCandidate>>,
    order: VecDeque<CacheKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    cwd: Option<PathBuf>,
    revision: u64,
}

#[derive(Clone)]
struct IndexedCandidate {
    candidate: SkillCandidate,
    provider: Option<Arc<dyn SkillProvider>>,
    provider_order: i64,
    local_order: usize,
    active: Option<Arc<AtomicBool>>,
}

struct CollectResult {
    entries: HashMap<String, IndexedCandidate>,
    cacheable: bool,
}

struct ProviderSnapshot {
    provider: Arc<dyn SkillProvider>,
    order: u64,
    active: Arc<AtomicBool>,
}

impl Default for SkillRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillRegistry {
    /// Build a registry with the oracle's 128-entry catalog cache.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache_limit(128).expect("the default cache limit is positive")
    }

    /// Build a registry with an explicit completed-catalog cache bound.
    ///
    /// # Errors
    ///
    /// A cache limit below one, matching the oracle's constructor validation.
    pub fn with_cache_limit(cache_limit: usize) -> Result<Self, SkillError> {
        if cache_limit == 0 {
            return Err(SkillError::new(
                SKILL_INVALID_DEFINITION,
                "skill: collectCacheMaxEntries must be an integer greater than or equal to 1",
            ));
        }
        Ok(Self {
            inner: Arc::new(RegistryInner {
                providers: Mutex::new(Vec::new()),
                runtime: Mutex::new(HashMap::new()),
                next_order: AtomicU64::new(0),
                revision: AtomicU64::new(0),
                cache: Mutex::new(Cache::default()),
                cache_limit,
            }),
        })
    }

    /// Build a registry that lists the `SKILL.md` files under `root` through a
    /// filesystem provider at the project rank.
    #[must_use]
    pub fn discover(root: impl AsRef<std::path::Path>) -> Self {
        let registry = Self::new();
        let provider = Arc::new(FilesystemSkills::new(root.as_ref()));
        let registration = registry.register_provider(move |_control| provider);
        // A fresh registry cannot hold the filesystem provider's name already;
        // dropping the handle intentionally leaves the provider registered
        // because the registry itself owns the composition lifetime.
        drop(registration);
        registry
    }

    /// Register a provider through a synchronous factory.
    ///
    /// # Errors
    ///
    /// An empty or reserved provider name, or a name already registered.
    pub fn register_provider<F>(&self, create: F) -> Result<SkillProviderRegistration, SkillError>
    where
        F: FnOnce(SkillProviderControl) -> Arc<dyn SkillProvider>,
    {
        let active = Arc::new(AtomicBool::new(true));
        let cancellation = CancellationToken::new();
        let control = SkillProviderControl {
            inner: Arc::clone(&self.inner),
            active: Arc::clone(&active),
            cancellation: cancellation.clone(),
        };
        let provider = create(control);
        let name = provider.name().to_owned();
        if name.is_empty() {
            active.store(false, Ordering::Release);
            cancellation.cancel();
            return Err(SkillError::invalid(
                "a skill provider name must not be empty".to_owned(),
            ));
        }
        if name == RUNTIME_PROVIDER {
            active.store(false, Ordering::Release);
            cancellation.cancel();
            return Err(SkillError::invalid(format!(
                "\"{RUNTIME_PROVIDER}\" is reserved for runtime skill registrations"
            )));
        }
        let order = self.inner.next_order.fetch_add(1, Ordering::Relaxed);
        {
            let mut providers = lock(&self.inner.providers);
            if providers.iter().any(|entry| entry.provider.name() == name) {
                drop(providers);
                active.store(false, Ordering::Release);
                cancellation.cancel();
                return Err(SkillError::invalid(format!(
                    "a skill provider named \"{name}\" is already registered"
                )));
            }
            providers.push(ProviderEntry {
                provider,
                order,
                active: Arc::clone(&active),
            });
        }
        self.inner.invalidate();
        Ok(SkillProviderRegistration {
            inner: Arc::clone(&self.inner),
            name,
            active,
            cancellation,
        })
    }

    /// Register a borrowed readonly runtime skill.
    ///
    /// Same-name runtime entries are first-wins; a duplicate receives an
    /// inactive no-op handle, as the oracle warns and returns a no-op disposer.
    ///
    /// # Errors
    ///
    /// An invalid name or an empty description.
    pub fn register(
        &self,
        registration: SkillRegistration,
    ) -> Result<RuntimeSkillRegistration, SkillError> {
        validate_registration(&registration)?;
        let definition = registration.definition();
        let name = definition.name.clone();
        let active = Arc::new(AtomicBool::new(true));
        {
            let mut runtime = lock(&self.inner.runtime);
            if runtime.contains_key(&name) {
                active.store(false, Ordering::Release);
            } else {
                runtime.insert(name.clone(), definition);
            }
        }
        if !active.load(Ordering::Acquire) {
            return Ok(RuntimeSkillRegistration {
                inner: Arc::clone(&self.inner),
                name,
                active,
            });
        }
        self.inner.invalidate();
        Ok(RuntimeSkillRegistration {
            inner: Arc::clone(&self.inner),
            name,
            active,
        })
    }

    /// List the invocation-neutral winning summaries for one lookup.
    ///
    /// # Errors
    ///
    /// A provider contract violation or caller cancellation.
    pub async fn list(
        &self,
        options: &SkillLookupOptions,
    ) -> Result<Vec<SkillSummary>, SkillError> {
        Ok(self.snapshot(options).await?.skills)
    }

    /// Observe the current catalog and whether discovery completed.
    ///
    /// # Errors
    ///
    /// A provider contract violation or caller cancellation.
    pub async fn snapshot(
        &self,
        options: &SkillLookupOptions,
    ) -> Result<SkillSnapshot, SkillError> {
        let collected = self.collect(options).await?;
        let mut skills: Vec<SkillSummary> = collected
            .entries
            .values()
            .map(|entry| entry.candidate.summary())
            .collect();
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(SkillSnapshot {
            skills,
            complete: collected.cacheable,
        })
    }

    /// Load the winning candidate's complete definition.
    ///
    /// # Errors
    ///
    /// A provider contract violation, a provider load failure, or caller
    /// cancellation.
    pub async fn get(
        &self,
        name: &str,
        options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError> {
        if !is_skill_name(name) {
            return Ok(None);
        }
        let collected = self.collect(options).await?;
        throw_if_cancelled(options)?;
        let Some(entry) = collected.entries.get(name) else {
            return Ok(None);
        };
        let definition = match &entry.provider {
            None => match &entry.candidate.locator {
                SkillLocator::Runtime(definition) => Some((**definition).clone()),
                SkillLocator::Opaque(_) => None,
            },
            Some(provider) => {
                await_with_cancellation(provider.get(&entry.candidate, options), options).await?
            }
        };
        let Some(definition) = definition else {
            return Ok(None);
        };
        validate_definition(&definition)?;
        if definition.name != entry.candidate.name {
            self.invalidate_entry(entry);
            return Ok(None);
        }
        Ok(Some(definition))
    }

    fn invalidate_entry(&self, entry: &IndexedCandidate) {
        let live = entry
            .active
            .as_ref()
            .is_none_or(|active| active.load(Ordering::Acquire));
        if live {
            self.inner.invalidate();
        }
    }

    async fn collect(&self, options: &SkillLookupOptions) -> Result<CollectResult, SkillError> {
        throw_if_cancelled(options)?;
        let mut attempt = 1;
        loop {
            let revision = self.inner.revision.load(Ordering::Acquire);
            let key = CacheKey {
                cwd: options.cwd.clone(),
                revision,
            };
            if let Some(entries) = lock(&self.inner.cache).entries.get(&key).cloned() {
                return Ok(CollectResult {
                    entries,
                    cacheable: true,
                });
            }
            let result = self.collect_fresh(options).await?;
            throw_if_cancelled(options)?;
            if revision != self.inner.revision.load(Ordering::Acquire) {
                if attempt < 2 {
                    attempt += 1;
                    continue;
                }
                return Ok(CollectResult {
                    entries: result.entries,
                    cacheable: false,
                });
            }
            if result.cacheable {
                let mut cache = lock(&self.inner.cache);
                if cache.entries.contains_key(&key) {
                    cache.entries.insert(key.clone(), result.entries.clone());
                } else {
                    cache.entries.insert(key.clone(), result.entries.clone());
                    cache.order.push_back(key);
                    while cache.entries.len() > self.inner.cache_limit {
                        if let Some(oldest) = cache.order.pop_front() {
                            cache.entries.remove(&oldest);
                        } else {
                            break;
                        }
                    }
                }
            }
            return Ok(result);
        }
    }

    async fn collect_fresh(
        &self,
        options: &SkillLookupOptions,
    ) -> Result<CollectResult, SkillError> {
        let runtime: Vec<SkillDefinition> = {
            let runtime = lock(&self.inner.runtime);
            let mut definitions: Vec<SkillDefinition> = runtime.values().cloned().collect();
            definitions.sort_by(|left, right| left.name.cmp(&right.name));
            definitions
        };
        let mut candidates: Vec<IndexedCandidate> = runtime
            .iter()
            .enumerate()
            .map(|(local_order, definition)| IndexedCandidate {
                candidate: runtime_candidate(definition),
                provider: None,
                provider_order: -1,
                local_order,
                active: None,
            })
            .collect();
        let providers: Vec<ProviderSnapshot> = {
            let providers = lock(&self.inner.providers);
            providers
                .iter()
                .map(|entry| ProviderSnapshot {
                    provider: Arc::clone(&entry.provider),
                    order: entry.order,
                    active: Arc::clone(&entry.active),
                })
                .collect()
        };
        let mut cacheable = true;
        for provider in providers {
            throw_if_cancelled(options)?;
            let observation =
                match await_with_cancellation(provider.provider.list(options), options).await {
                    Ok(observation) => observation,
                    Err(error) if error.code == CANCELLED => return Err(error),
                    Err(_) => {
                        cacheable = false;
                        continue;
                    }
                };
            if !observation.complete {
                cacheable = false;
            }
            for (local_order, candidate) in observation.candidates.into_iter().enumerate() {
                validate_candidate(&candidate, provider.provider.name())?;
                candidates.push(IndexedCandidate {
                    candidate,
                    provider: Some(Arc::clone(&provider.provider)),
                    provider_order: provider.order as i64,
                    local_order,
                    active: Some(Arc::clone(&provider.active)),
                });
            }
        }
        candidates.sort_by(|left, right| {
            left.candidate
                .rank
                .cmp(&right.candidate.rank)
                .then(left.provider_order.cmp(&right.provider_order))
                .then(left.local_order.cmp(&right.local_order))
        });
        let mut entries = HashMap::new();
        for entry in candidates {
            entries.entry(entry.candidate.name.clone()).or_insert(entry);
        }
        Ok(CollectResult { entries, cacheable })
    }
}

impl RegistryInner {
    fn invalidate(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        let mut cache = lock(&self.cache);
        cache.entries.clear();
        cache.order.clear();
    }
}

fn throw_if_cancelled(options: &SkillLookupOptions) -> Result<(), SkillError> {
    if options
        .signal
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(SkillError::cancelled());
    }
    Ok(())
}

async fn await_with_cancellation<F, T>(
    future: F,
    options: &SkillLookupOptions,
) -> Result<T, SkillError>
where
    F: Future<Output = Result<T, SkillError>>,
{
    match &options.signal {
        None => future.await,
        Some(token) => {
            if token.is_cancelled() {
                return Err(SkillError::cancelled());
            }
            tokio::select! {
                biased;
                () = token.cancelled() => Err(SkillError::cancelled()),
                result = future => result,
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The invocation policy helper used by consumers that only advertise model
/// skills.
#[must_use]
pub fn is_model_invocable(summary: &SkillSummary) -> bool {
    summary.invocation.model_invocable
}

/// The invocation policy helper used by human-facing command catalogs.
#[must_use]
pub fn is_user_invocable(summary: &SkillSummary) -> bool {
    summary.invocation.user_invocable
}
