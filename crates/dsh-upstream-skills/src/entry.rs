//! The packaged entry skill of one upstream skill registration.
//!
//! Ports `readEntry` from `packages/connector/upstream-skills/src/index.ts`:
//! YAML frontmatter must carry a valid kebab-case skill name and a non-empty
//! description, and the markdown body after the frontmatter is the skill's
//! content.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

static FRONTMATTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^---\r?\n(.*?)\r?\n---(?:\r?\n|$)").expect("frontmatter"));
static SKILL_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").expect("skill name"));

/// The entry skill read from one packaged `SKILL.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntrySkill {
    /// Kebab-case skill name.
    pub name: String,
    /// Non-empty routing description.
    pub description: String,
    /// Markdown body after the frontmatter, trimmed.
    pub content: String,
}

/// Whether a string is a valid kebab-case skill name.
#[must_use]
pub fn is_skill_name(name: &str) -> bool {
    SKILL_NAME.is_match(name)
}

/// Read an entry skill's name and description from its YAML frontmatter, and
/// its body after the frontmatter.
///
/// # Errors
///
/// The file cannot be read, or the frontmatter is missing or does not carry a
/// valid skill name and a non-empty description.
pub fn read_entry(provider: &str, entry: &Path) -> Result<EntrySkill, EntryError> {
    let raw = std::fs::read_to_string(entry).map_err(|error| EntryError(error.to_string()))?;
    parse_entry(provider, &entry.display().to_string(), &raw)
}

/// Read an entry skill from already loaded markdown text; `label` names it in
/// diagnostics.
///
/// # Errors
///
/// The frontmatter is missing or does not carry a valid skill name and a
/// non-empty description.
pub fn parse_entry(provider: &str, label: &str, raw: &str) -> Result<EntrySkill, EntryError> {
    let Some(frontmatter) = FRONTMATTER.captures(raw) else {
        return Err(missing(provider, label));
    };
    let metadata: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(frontmatter.get(1).map_or("", |capture| capture.as_str()))
            .map_err(|_error| missing(provider, label))?;
    let fields = metadata.as_mapping();
    let name = fields
        .and_then(|fields| fields.get("name"))
        .and_then(serde_yaml_ng::Value::as_str)
        .filter(|name| is_skill_name(name))
        .ok_or_else(|| missing(provider, label))?;
    let description = fields
        .and_then(|fields| fields.get("description"))
        .and_then(serde_yaml_ng::Value::as_str)
        .filter(|description| !description.is_empty())
        .ok_or_else(|| missing(provider, label))?;
    let whole = frontmatter.get(0).map_or("", |capture| capture.as_str());
    Ok(EntrySkill {
        name: name.to_owned(),
        description: description.to_owned(),
        content: raw.get(whole.len()..).unwrap_or_default().trim().to_owned(),
    })
}

/// Why an entry skill was not readable.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EntryError(pub String);

fn missing(provider: &str, label: &str) -> EntryError {
    EntryError(format!(
        "{provider}: {label} needs YAML frontmatter with a skill name and a description"
    ))
}
