//! The packaged `wecom` entry skill and the pinned upstream guides it indexes.

use std::path::Path;

use dsh_skill::{SkillError, SkillRegistry};
use dsh_upstream_skills::{
    EntrySkill, StartConfig, UpstreamEntryRequest, UpstreamLocation, UpstreamSkillHandle,
    UpstreamSkillSelection, UpstreamSkillSet, parse_entry, register_upstream_entry,
};

/// Provider name and entry skill name.
pub const PROVIDER: &str = "wecom";

/// The packaged entry skill text.
pub const WECOM_ENTRY: &str = include_str!("../skills/wecom/SKILL.md");

/// Every guide of the official WeCom CLI repository at the verified commit.
#[must_use]
pub fn wecom_skill_set() -> UpstreamSkillSet {
    UpstreamSkillSet {
        selection: UpstreamSkillSelection {
            repository: "WecomTeam/wecom-cli".to_owned(),
            commit: "4c74ff28838d8fba267eaab5179d9d56f9ca61ae".to_owned(),
            directory: "skills".to_owned(),
            exclude: Vec::new(),
            license: "LICENSE".to_owned(),
        },
        bytes: 1_754_686,
        sha256: "c75045cc5297d5886c8a7ff01c993a782e50cbd4aa6f6559394b695157d52e10".to_owned(),
    }
}

/// The packaged entry skill parsed from its text.
///
/// # Errors
///
/// The packaged entry is malformed.
pub fn wecom_entry() -> Result<EntrySkill, SkillError> {
    parse_entry(PROVIDER, "skills/wecom/SKILL.md", WECOM_ENTRY)
        .map_err(|error| SkillError::invalid(error.0))
}

/// Register the WeCom entry skill and start downloading the guides it indexes.
///
/// # Errors
///
/// The packaged entry is malformed, the provider name is already registered or
/// reserved, or its cache paths are unavailable.
pub fn register_wecom_skills(
    registry: &SkillRegistry,
    location: UpstreamLocation,
    client: reqwest::Client,
    config: StartConfig,
) -> Result<UpstreamSkillHandle, SkillError> {
    let entry = wecom_entry()?;
    register_upstream_entry(
        registry,
        UpstreamEntryRequest {
            provider: PROVIDER,
            entry_path: Path::new("skills/wecom/SKILL.md"),
            entry,
            set: wecom_skill_set(),
            location,
        },
        client,
        config,
    )
}
