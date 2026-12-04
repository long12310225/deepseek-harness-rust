//! A project-skills directory provider.
//!
//! The oracle's concrete filesystem provider lives in
//! `packages/skill/skill-filesystem` and discovers several roots with watchers.
//! This port keeps the single-root discovery the CLI previously performed, now
//! behind the provider contract so a host can compose it with other providers.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::error::{SKILL_READ_FAILED, SkillError};
use crate::registry::SkillProvider;
use crate::types::{
    SkillCandidate, SkillDefinition, SkillInvocationPolicy, SkillLocator, SkillLookupOptions,
    SkillProviderObservation, SkillResourceBase,
};

/// Precedence rank of the project's `.dsh/skills` root in the oracle.
pub const PROJECT_DSH_RANK: i32 = 100;

/// One directory of `SKILL.md` files exposed as a provider.
pub struct FilesystemSkills {
    root: PathBuf,
    provider: String,
    source: String,
    rank: i32,
}

impl FilesystemSkills {
    /// Discover `SKILL.md` files under `root` as project skills.
    #[must_use]
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            provider: "filesystem".to_owned(),
            source: "project-dsh".to_owned(),
            rank: PROJECT_DSH_RANK,
        }
    }

    /// Override the provider/source labels and precedence rank.
    #[must_use]
    pub fn with_metadata(
        mut self,
        provider: impl Into<String>,
        source: impl Into<String>,
        rank: i32,
    ) -> Self {
        self.provider = provider.into();
        self.source = source.into();
        self.rank = rank;
        self
    }

    /// The scanned root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[async_trait]
impl SkillProvider for FilesystemSkills {
    fn name(&self) -> &str {
        &self.provider
    }

    async fn list(
        &self,
        _options: &SkillLookupOptions,
    ) -> Result<SkillProviderObservation, SkillError> {
        let candidates = discover(&self.root, &self.provider, &self.source, self.rank);
        Ok(candidates.into())
    }

    async fn get(
        &self,
        candidate: &SkillCandidate,
        _options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError> {
        let Some(path) = &candidate.path else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(path).map_err(|error| {
            SkillError::new(
                SKILL_READ_FAILED,
                format!("could not read {}: {error}", path.display()),
            )
        })?;
        let Some((name, description, body)) = parse_skill(&text) else {
            return Ok(None);
        };
        Ok(Some(SkillDefinition {
            path: Some(path.clone()),
            name,
            description,
            when_to_use: None,
            invocation: candidate.invocation,
            source: candidate.source.clone(),
            provider: candidate.provider.clone(),
            resource_base: candidate.resource_base.clone(),
            content: body,
            metadata: None,
        }))
    }
}

fn discover(root: &Path, provider: &str, source: &str, rank: i32) -> Vec<SkillCandidate> {
    let mut candidates = Vec::new();
    for entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_name() != "SKILL.md" || !entry.file_type().is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Some((name, description, _body)) = parse_skill(&text) else {
            continue;
        };
        let directory = entry
            .path()
            .parent()
            .map_or_else(|| root.to_path_buf(), Path::to_path_buf);
        candidates.push(SkillCandidate {
            path: Some(entry.path().to_path_buf()),
            name,
            description,
            when_to_use: None,
            invocation: SkillInvocationPolicy::BOTH,
            source: source.to_owned(),
            provider: provider.to_owned(),
            resource_base: Some(SkillResourceBase::Directory(directory)),
            rank,
            locator: SkillLocator::Opaque(entry.path().to_string_lossy().into_owned()),
            metadata: None,
        });
    }
    candidates.sort_by(|left, right| left.name.cmp(&right.name));
    candidates
}

fn parse_skill(text: &str) -> Option<(String, String, String)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let front = &rest[..end];
    let body = rest.get(end + 4..).unwrap_or("").trim_start().to_owned();
    let mut name = None;
    let mut description = None;
    for line in front.lines() {
        if let Some(value) = line.strip_prefix("name:") {
            name = Some(value.trim().trim_matches('"').to_owned());
        } else if let Some(value) = line.strip_prefix("description:") {
            description = Some(value.trim().trim_matches('"').to_owned());
        }
    }
    Some((name?, description.unwrap_or_default(), body))
}
