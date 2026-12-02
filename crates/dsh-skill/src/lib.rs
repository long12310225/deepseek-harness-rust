//! Skill discovery and the `skill` tool.

#![forbid(unsafe_code)]

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// One discovered skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// Skill name from frontmatter.
    pub name: String,
    /// Short description from frontmatter.
    pub description: String,
    /// `SKILL.md` path.
    pub path: PathBuf,
    /// Markdown body after frontmatter.
    pub body: String,
}

/// Skills by name.
#[derive(Clone, Debug, Default)]
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    /// Discover `SKILL.md` files under `root`.
    pub fn discover(root: impl AsRef<Path>) -> Self {
        let mut skills = Vec::new();
        for entry in WalkDir::new(root)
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
            let Some((name, description, body)) = parse_skill(&text) else {
                continue;
            };
            skills.push(Skill {
                name,
                description,
                path: entry.path().to_path_buf(),
                body,
            });
        }
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        Self { skills }
    }

    /// All skills in name order.
    #[must_use]
    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    /// Find one skill by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }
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

/// The `skill` tool.
pub struct SkillTool {
    registry: SkillRegistry,
}

impl SkillTool {
    /// Build the tool.
    #[must_use]
    pub fn new(registry: SkillRegistry) -> Self {
        Self { registry }
    }
}

#[async_trait::async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn description(&self) -> &str {
        "List available skills or load one skill's full instructions."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "name",
                json!({"type": "string", "description": "Skill name; omit to list."}),
            )],
            &[],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("name", json!({"type": "string"})),
                ("content", json!({"type": "string"})),
                (
                    "skills",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
            ],
            &[],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if let Some(name) = arguments.get("name").and_then(Value::as_str) {
            let skill = self.registry.get(name).ok_or_else(|| {
                ToolError::new("SKILL_NOT_FOUND", format!("unknown skill {name}"))
            })?;
            return Ok(ToolOutput::new(
                json!({"name": skill.name, "content": skill.body}),
                vec![json!({"type": "text", "text": skill.body})],
            ));
        }
        let names: Vec<String> = self
            .registry
            .skills()
            .iter()
            .map(|skill| skill.name.clone())
            .collect();
        let text = if names.is_empty() {
            "No skills available".to_owned()
        } else {
            self.registry
                .skills()
                .iter()
                .map(|skill| format!("{}: {}", skill.name, skill.description))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutput::new(
            json!({"skills": names}),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn discovers_and_loads_skills() {
        let dir = tempfile::tempdir().expect("tempdir");
        let skill = dir.path().join("example");
        fs::create_dir_all(&skill).expect("mkdir");
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: example\ndescription: An example\n---\n\n# Example\nBody.\n",
        )
        .expect("write");
        let registry = SkillRegistry::discover(dir.path());
        assert_eq!(registry.skills().len(), 1);
        let tool = SkillTool::new(registry);
        let output = tool
            .execute(
                &json!({"name": "example"}),
                &ToolContext::new("call", "/tmp"),
            )
            .await
            .expect("load");
        assert!(
            output.value["content"]
                .as_str()
                .unwrap()
                .contains("# Example")
        );
    }
}
