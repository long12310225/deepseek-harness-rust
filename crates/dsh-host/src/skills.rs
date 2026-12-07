//! Filesystem skill catalog behind `skills/list`.
//!
//! Ports the local provider in `packages/skill/skill-filesystem`: project roots
//! (`<cwd>/.dsh/skills`, `<cwd>/.agents/skills`), user roots
//! (`$DSH_HOME/skills`, `~/.agents/skills`), and an optional bundled root are
//! scanned for `SKILL.md`, front matter is parsed, and the first root to name a
//! skill wins (D-128).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use dsh_web::{SessionSource, SkillFailure, SkillsSource};

/// The maximum directory depth scanned below one skill root.
pub const SKILL_SCAN_DEPTH: usize = 4;

/// The filesystem catalog.
pub struct LiveSkills {
    sessions: Arc<dyn SessionSource>,
    dsh_home: PathBuf,
    agents_home: PathBuf,
    bundled: Option<PathBuf>,
}

impl std::fmt::Debug for LiveSkills {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveSkills")
            .field("dsh_home", &self.dsh_home)
            .field("bundled", &self.bundled)
            .finish_non_exhaustive()
    }
}

impl LiveSkills {
    /// Build the catalog for one Harness home.
    #[must_use]
    pub fn new(sessions: Arc<dyn SessionSource>, dsh_home: impl Into<PathBuf>) -> Self {
        let dsh_home = dsh_home.into();
        ensure_skill_directories(&dsh_home);
        let agents_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".agents");
        let bundled = std::env::var_os("DSH_BUNDLED_SKILL_DIR").map(PathBuf::from);
        Self {
            sessions,
            dsh_home,
            agents_home,
            bundled,
        }
    }

    fn roots(&self, cwd: &Path) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(bundled) = &self.bundled {
            roots.push(bundled.clone());
        }
        roots.push(cwd.join(".dsh").join("skills"));
        roots.push(cwd.join(".agents").join("skills"));
        roots.push(self.dsh_home.join("skills"));
        roots.push(self.agents_home.join("skills"));
        roots
    }
}

/// Create the conventional user skill roots so scanners see an empty store
/// instead of `ENOENT`.
///
/// The Rust catalog tolerates a missing root, but third-party skill browsers
/// call `scandir` and surface the error. `~/.workbuddy/skills` is the
/// skill-center plugin's second default source; create it only when that
/// plugin is installed.
pub fn ensure_skill_directories(dsh_home: &std::path::Path) {
    let _ = std::fs::create_dir_all(dsh_home.join("skills"));
    let Some(user_home) = dsh_home.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(user_home.join(".agents").join("skills"));
    if dsh_home
        .join("profiles/web/node_modules/dsh-skill-center")
        .is_dir()
    {
        let _ = std::fs::create_dir_all(user_home.join(".workbuddy").join("skills"));
    }
}

/// Parse one `SKILL.md` front matter block.
#[must_use]
pub fn parse_front_matter(text: &str) -> Map<String, Value> {
    let mut values = Map::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return values;
    }
    let mut nested_key: Option<String> = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if indented {
            if let Some(parent) = &nested_key {
                let nested = values
                    .entry(parent.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(object) = nested {
                    object.insert(key.to_owned(), parse_scalar(value));
                }
            }
            continue;
        }
        if value.is_empty() {
            nested_key = Some(key.to_owned());
            values.insert(key.to_owned(), Value::Object(Map::new()));
        } else {
            nested_key = None;
            values.insert(key.to_owned(), parse_scalar(value));
        }
    }
    values
}

fn parse_scalar(value: &str) -> Value {
    let unquoted = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value);
    match unquoted {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        other => Value::String(other.to_owned()),
    }
}

fn scan_root(root: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(level) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<_> = level.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name != ".dsh" && name != ".agents" {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            scan_root(&entry.path(), depth - 1, found);
        } else if name == "SKILL.md" {
            found.push(entry.path());
        }
    }
}

impl SkillsSource for LiveSkills {
    fn list(&self, session_id: &str) -> Result<Vec<Value>, SkillFailure> {
        let artifact = self.sessions.artifact(session_id).map_err(|_| {
            SkillFailure::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let Some(cwd) = &artifact.header.cwd else {
            return Ok(Vec::new());
        };
        let mut skills: BTreeMap<String, Value> = BTreeMap::new();
        for root in self.roots(Path::new(cwd)) {
            let mut files = Vec::new();
            scan_root(&root, SKILL_SCAN_DEPTH, &mut files);
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let front = parse_front_matter(&text);
                let Some(name) = front.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let Some(description) = front.get("description").and_then(Value::as_str) else {
                    continue;
                };
                let invocation = front.get("invocation").and_then(Value::as_object);
                let user_invocable = invocation
                    .and_then(|invocation| invocation.get("userInvocable"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if !user_invocable {
                    continue;
                }
                let model_invocable = invocation
                    .and_then(|invocation| invocation.get("modelInvocable"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut value = json!({
                    "name": name,
                    "path": crate::paths::slash(&file.to_string_lossy()),
                    "description": description,
                    "modelInvocable": model_invocable,
                });
                if let Some(when) = front.get("whenToUse").and_then(Value::as_str) {
                    value["whenToUse"] = json!(when);
                }
                skills.entry(name.to_owned()).or_insert(value);
            }
        }
        Ok(skills.into_values().collect())
    }
}

/// Open one catalog for a Harness home.
#[must_use]
pub fn live_skills(sessions: Arc<dyn SessionSource>, home: &Path) -> Arc<LiveSkills> {
    Arc::new(LiveSkills::new(sessions, home))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;
    use dsh_web::MemorySessions;

    fn write_skill(path: &Path, name: &str, description: &str, extra: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).expect("dir");
        std::fs::write(
            path,
            format!("---\nname: {name}\ndescription: {description}\n{extra}---\n\n# {name}\n"),
        )
        .expect("skill");
    }

    fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Arc<LiveSkills>) {
        let cwd = tempfile::tempdir().expect("cwd");
        let home = tempfile::tempdir().expect("home");
        write_skill(
            &cwd.path().join(".dsh/skills/alpha/SKILL.md"),
            "alpha",
            "Project alpha",
            "whenToUse: When alpha\n",
        );
        write_skill(
            &cwd.path().join(".agents/skills/beta/SKILL.md"),
            "beta",
            "Project beta",
            "invocation:\n  modelInvocable: false\n",
        );
        write_skill(
            &home.path().join("skills/alpha/SKILL.md"),
            "alpha",
            "User alpha (shadowed)",
            "",
        );
        write_skill(
            &home.path().join("skills/gamma/SKILL.md"),
            "gamma",
            "User gamma",
            "invocation:\n  userInvocable: false\n",
        );
        let sessions = Arc::new(MemorySessions::new());
        let mut header = SessionHeader::new(SessionId::new("s-1"), 1);
        header.cwd = Some(cwd.path().to_string_lossy().into_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        let sessions: Arc<dyn SessionSource> = sessions;
        let skills = live_skills(sessions, home.path());
        (cwd, home, skills)
    }

    #[test]
    fn scans_roots_shadows_names_and_filters_user_invocable() {
        let (_cwd, _home, skills) = fixture();
        let list = skills.list("s-1").expect("list");
        let names: Vec<&str> = list.iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
        let alpha = &list[0];
        assert_eq!(alpha["description"], "Project alpha");
        assert_eq!(alpha["whenToUse"], "When alpha");
        assert!(
            alpha["path"]
                .as_str()
                .expect("path")
                .replace('\\', "/")
                .contains(".dsh/skills/alpha")
        );
        assert_eq!(list[1]["modelInvocable"], false);
        assert!(!names.contains(&"gamma"));
    }

    #[test]
    fn unknown_sessions_answer_session_not_found() {
        let (_cwd, _home, skills) = fixture();
        let error = skills.list("missing").unwrap_err();
        assert_eq!(error.code, "session/not-found");
        assert_eq!(error.details, json!({ "sessionId": "missing" }));
    }

    #[test]
    fn creates_the_conventional_skill_roots() {
        let root = tempfile::tempdir().expect("root");
        let dsh_home = root.path().join(".dsh");
        std::fs::create_dir_all(dsh_home.join("profiles/web/node_modules/dsh-skill-center"))
            .expect("plugin");
        ensure_skill_directories(&dsh_home);
        assert!(dsh_home.join("skills").is_dir());
        assert!(root.path().join(".agents/skills").is_dir());
        assert!(root.path().join(".workbuddy/skills").is_dir());
    }

    #[test]
    fn parses_front_matter_fields_and_nested_invocation() {
        let front = parse_front_matter(
            "---\nname: demo\ndescription: \"Quoted\"\nwhenToUse: Use it\ninvocation:\n  modelInvocable: false\n  userInvocable: true\n---\n",
        );
        assert_eq!(front["name"], "demo");
        assert_eq!(front["description"], "Quoted");
        assert_eq!(front["whenToUse"], "Use it");
        assert_eq!(front["invocation"]["modelInvocable"], false);
        assert_eq!(front["invocation"]["userInvocable"], true);
    }
}
