//! Bind one upstream registration to the skill provider registry.
//!
//! Ports `register()` and `UpstreamSkillProvider` from
//! `packages/connector/upstream-skills/src/index.ts`: the registration lists its
//! entry skill only while the pinned files are in place, starts the download at
//! load unless they already are, and invalidates the catalog once a download
//! settles.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use dsh_skill::{
    SkillCandidate, SkillDefinition, SkillError, SkillInvocationPolicy, SkillLocator,
    SkillLookupOptions, SkillProvider, SkillProviderControl, SkillProviderObservation,
    SkillProviderRegistration, SkillRegistry, SkillResourceBase,
};
use tokio_util::sync::CancellationToken;

use crate::provider::{
    InstallConfig, InstallError, ResourceBase, StartConfig, UpstreamRegistration,
    UpstreamSkillCandidate, UpstreamSkillDefinition,
};

/// One registration exposed as a skill provider.
pub struct UpstreamSkillProvider {
    registration: Arc<UpstreamRegistration>,
    control: SkillProviderControl,
    client: reqwest::Client,
    config: StartConfig,
}

impl UpstreamSkillProvider {
    fn start(self: &Arc<Self>) {
        let registration = Arc::clone(&self.registration);
        let control = self.control.clone();
        let settle = control.clone();
        registration.start_with(
            self.client.clone(),
            self.config.clone(),
            self.control.signal().clone(),
            move || settle.invalidate(),
        );
    }
}

#[async_trait]
impl SkillProvider for UpstreamSkillProvider {
    fn name(&self) -> &str {
        self.registration.provider_name()
    }

    async fn list(
        &self,
        _options: &SkillLookupOptions,
    ) -> Result<SkillProviderObservation, SkillError> {
        Ok(SkillProviderObservation {
            candidates: self
                .registration
                .candidate()
                .map(to_skill_candidate)
                .into_iter()
                .collect(),
            complete: true,
        })
    }

    async fn get(
        &self,
        _candidate: &SkillCandidate,
        _options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError> {
        Ok(self.registration.definition().map(to_skill_definition))
    }
}

/// The handle a host uses to read and wait for one registration's files.
#[derive(Debug)]
pub struct UpstreamSkillHandle {
    registration: Arc<UpstreamRegistration>,
    provider: SkillProviderRegistration,
    client: reqwest::Client,
    config: StartConfig,
}

impl UpstreamSkillHandle {
    /// The upstream registration behind the provider.
    #[must_use]
    pub fn registration(&self) -> &Arc<UpstreamRegistration> {
        &self.registration
    }

    /// The skill provider's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.provider.name()
    }

    /// The directory the entry skill resolves relative paths against.
    #[must_use]
    pub fn directory(&self) -> &Path {
        self.registration.directory()
    }

    /// Whether the pinned files are in place.
    #[must_use]
    pub fn installed(&self) -> bool {
        self.registration.installed()
    }

    /// Wait for the files, joining or starting the download.
    ///
    /// # Errors
    ///
    /// The caller's cancellation, a missing configured `skillsDir`, every
    /// download source failing, a publish failure, or a prune read failure.
    pub async fn install(&self, cancellation: &CancellationToken) -> Result<(), InstallError> {
        let mut download_warn = |_message: &str, _error: &crate::ArchiveFetchError| {};
        let mut prune_warn = |_path: &Path, _error: &std::io::Error| {};
        self.registration
            .install(
                &self.client,
                InstallConfig {
                    urls: &self.config.urls,
                    timeout_ms: self.config.timeout_ms,
                },
                cancellation,
                &mut download_warn,
                &mut prune_warn,
            )
            .await?;
        self.provider.invalidate();
        Ok(())
    }

    /// Withdraw the registration: remove the entry skill and cancel a running
    /// download.
    pub fn dispose(self) {
        self.provider.dispose();
    }
}

/// Register one upstream registration as a skill provider.
///
/// The download starts immediately unless the files are in place, matching the
/// oracle's load-time start.
///
/// # Errors
///
/// A provider with the same name is already registered, or the name is
/// reserved.
pub fn register_upstream(
    registry: &SkillRegistry,
    registration: Arc<UpstreamRegistration>,
    client: reqwest::Client,
    config: StartConfig,
) -> Result<UpstreamSkillHandle, SkillError> {
    register_handle(registry, registration, client, config)
}

/// Register an upstream entry supplied as packaged text rather than a file.
///
/// # Errors
///
/// A provider with the same name is already registered, or the name is
/// reserved.
pub fn register_upstream_entry(
    registry: &SkillRegistry,
    request: UpstreamEntryRequest,
    client: reqwest::Client,
    config: StartConfig,
) -> Result<UpstreamSkillHandle, SkillError> {
    let registration = Arc::new(UpstreamRegistration::from_entry(
        request.provider,
        request.entry_path,
        request.entry,
        request.set,
        request.location,
    ));
    register_handle(registry, registration, client, config)
}

/// A packaged entry and its pinned set for [`register_upstream_entry`].
pub struct UpstreamEntryRequest<'a> {
    /// Provider name.
    pub provider: &'a str,
    /// Path used by the candidate's locator and diagnostics.
    pub entry_path: &'a Path,
    /// Entry skill parsed from packaged text.
    pub entry: crate::entry::EntrySkill,
    /// Pinned file set.
    pub set: crate::UpstreamSkillSet,
    /// Chosen pin directory.
    pub location: crate::UpstreamLocation,
}

fn register_handle(
    registry: &SkillRegistry,
    registration: Arc<UpstreamRegistration>,
    client: reqwest::Client,
    config: StartConfig,
) -> Result<UpstreamSkillHandle, SkillError> {
    let provider_registration = registry.register_provider({
        let registration = Arc::clone(&registration);
        let client = client.clone();
        let config = config.clone();
        move |control| {
            let provider = Arc::new(UpstreamSkillProvider {
                registration,
                control,
                client,
                config,
            });
            provider.start();
            provider as Arc<dyn SkillProvider>
        }
    })?;
    Ok(UpstreamSkillHandle {
        registration,
        provider: provider_registration,
        client,
        config,
    })
}

fn to_skill_candidate(candidate: &UpstreamSkillCandidate) -> SkillCandidate {
    SkillCandidate {
        path: Some(candidate.path.clone()),
        name: candidate.name.clone(),
        description: candidate.description.clone(),
        when_to_use: None,
        invocation: invocation(candidate.invocation),
        source: candidate.source.clone(),
        provider: candidate.provider.clone(),
        resource_base: Some(resource_base(&candidate.resource_base)),
        rank: candidate.rank,
        locator: SkillLocator::Opaque(candidate.locator.clone()),
        metadata: None,
    }
}

fn to_skill_definition(definition: &UpstreamSkillDefinition) -> SkillDefinition {
    SkillDefinition {
        path: Some(definition.path.clone()),
        name: definition.name.clone(),
        description: definition.description.clone(),
        when_to_use: None,
        invocation: invocation(definition.invocation),
        source: definition.source.clone(),
        provider: definition.provider.clone(),
        resource_base: Some(resource_base(&definition.resource_base)),
        content: definition.content.clone(),
        metadata: None,
    }
}

fn invocation(policy: crate::provider::InvocationPolicy) -> SkillInvocationPolicy {
    SkillInvocationPolicy {
        model_invocable: policy.model_invocable,
        user_invocable: policy.user_invocable,
    }
}

fn resource_base(base: &ResourceBase) -> SkillResourceBase {
    match base {
        ResourceBase::Directory(path) => SkillResourceBase::Directory(path.clone()),
        ResourceBase::Url(url) => SkillResourceBase::Url(url.clone()),
        ResourceBase::Opaque(description) => SkillResourceBase::Opaque(description.clone()),
    }
}
