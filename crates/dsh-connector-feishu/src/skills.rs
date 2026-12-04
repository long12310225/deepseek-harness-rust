//! The packaged `feishu` entry skill, listed only while the CLI is installed.

use std::sync::Arc;

use async_trait::async_trait;
use dsh_skill::{
    BUNDLED_SKILL_RANK, SkillCandidate, SkillDefinition, SkillError, SkillInvocationPolicy,
    SkillLocator, SkillLookupOptions, SkillProvider, SkillProviderControl,
    SkillProviderObservation, SkillProviderRegistration, SkillRegistry,
};
use dsh_upstream_skills::{EntrySkill, parse_entry};

/// The packaged entry skill text.
pub const FEISHU_ENTRY: &str = include_str!("../skills/feishu/SKILL.md");

/// Provider name and entry skill name.
pub const PROVIDER: &str = "feishu";

/// Whether the Feishu CLI is installed.
pub type Installed = Arc<dyn Fn() -> bool + Send + Sync>;

/// Lists the packaged entry only when its CLI is installed.
pub struct FeishuSkillProvider {
    entry: EntrySkill,
    installed: Installed,
    control: SkillProviderControl,
}

impl std::fmt::Debug for FeishuSkillProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FeishuSkillProvider")
            .field("entry", &self.entry.name)
            .finish_non_exhaustive()
    }
}

impl FeishuSkillProvider {
    fn candidate(&self) -> SkillCandidate {
        SkillCandidate {
            path: None,
            name: self.entry.name.clone(),
            description: self.entry.description.clone(),
            when_to_use: None,
            invocation: SkillInvocationPolicy::BOTH,
            source: "bundled".to_owned(),
            provider: PROVIDER.to_owned(),
            resource_base: None,
            rank: BUNDLED_SKILL_RANK,
            locator: SkillLocator::Opaque(PROVIDER.to_owned()),
            metadata: None,
        }
    }

    fn definition(&self) -> SkillDefinition {
        SkillDefinition {
            path: None,
            name: self.entry.name.clone(),
            description: self.entry.description.clone(),
            when_to_use: None,
            invocation: SkillInvocationPolicy::BOTH,
            source: "bundled".to_owned(),
            provider: PROVIDER.to_owned(),
            resource_base: None,
            content: self.entry.content.clone(),
            metadata: None,
        }
    }
}

#[async_trait]
impl SkillProvider for FeishuSkillProvider {
    fn name(&self) -> &str {
        PROVIDER
    }

    async fn list(
        &self,
        _options: &SkillLookupOptions,
    ) -> Result<SkillProviderObservation, SkillError> {
        let candidates = if (self.installed)() {
            vec![self.candidate()]
        } else {
            Vec::new()
        };
        Ok(SkillProviderObservation {
            candidates,
            complete: true,
        })
    }

    async fn get(
        &self,
        candidate: &SkillCandidate,
        _options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError> {
        if (self.installed)() && candidate.name == self.entry.name {
            return Ok(Some(self.definition()));
        }
        Ok(None)
    }
}

/// A registered Feishu provider.
#[derive(Debug)]
pub struct FeishuSkillRegistration {
    registration: SkillProviderRegistration,
    provider: Arc<FeishuSkillProvider>,
}

impl FeishuSkillRegistration {
    /// Re-evaluate whether the CLI is installed after an install attempt.
    pub fn relist(&self) {
        self.provider.control.invalidate();
    }

    /// The registered provider name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.registration.name()
    }

    /// Remove the provider and its entry skill.
    pub fn dispose(self) {
        self.registration.dispose();
    }
}

/// Register the packaged Feishu entry skill.
///
/// # Errors
///
/// The packaged entry is malformed, a provider with the same name exists, or
/// the name is reserved.
pub fn register_feishu_skill(
    registry: &SkillRegistry,
    installed: Installed,
) -> Result<FeishuSkillRegistration, SkillError> {
    let entry = parse_entry(PROVIDER, "skills/feishu/SKILL.md", FEISHU_ENTRY)
        .map_err(|error| SkillError::invalid(error.0))?;
    let slot: Arc<std::sync::Mutex<Option<Arc<FeishuSkillProvider>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let registration = registry.register_provider({
        let slot = Arc::clone(&slot);
        move |control| {
            let provider = Arc::new(FeishuSkillProvider {
                entry,
                installed,
                control,
            });
            *slot.lock().expect("provider slot") = Some(Arc::clone(&provider));
            provider as Arc<dyn SkillProvider>
        }
    })?;
    let provider = slot
        .lock()
        .expect("provider slot")
        .take()
        .expect("provider constructed");
    Ok(FeishuSkillRegistration {
        registration,
        provider,
    })
}
