//! Reading a packaged entry skill's frontmatter and body.

use dsh_upstream_skills::{EntrySkill, is_skill_name, read_entry};

fn write(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("SKILL.md");
    std::fs::write(&path, text).expect("write");
    (directory, path)
}

#[test]
fn reads_a_valid_entry_skill_and_trims_its_body() {
    let (_directory, path) =
        write("---\nname: my-skill\ndescription: Does the thing\n---\n\n# Instructions\n\nBody.\n");
    assert_eq!(
        read_entry("upstream", &path).expect("entry"),
        EntrySkill {
            name: "my-skill".to_owned(),
            description: "Does the thing".to_owned(),
            content: "# Instructions\n\nBody.".to_owned(),
        }
    );
}

#[test]
fn accepts_crlf_frontmatter_and_quoted_values() {
    let (_directory, path) = write(
        "---\r\nname: \"quoted-skill\"\r\ndescription: \"Quoted description\"\r\n---\r\nBody\r\n",
    );
    let entry = read_entry("upstream", &path).expect("entry");
    assert_eq!(entry.name, "quoted-skill");
    assert_eq!(entry.description, "Quoted description");
    assert_eq!(entry.content, "Body");
}

#[test]
fn refuses_missing_or_incomplete_frontmatter() {
    let error_for = |text: &str| {
        let (_directory, path) = write(text);
        read_entry("upstream", &path).expect_err("refused")
    };
    let expected = "needs YAML frontmatter with a skill name and a description";
    for text in [
        "# No frontmatter\n",
        "---\nname: missing-description\n---\nBody\n",
        "---\nname: Bad_Name\ndescription: x\n---\n",
        "---\nname: -leading\ndescription: x\n---\n",
        "---\nname: ok\ndescription: ''\n---\n",
        "---\nname: [unterminated\ndescription: x\n---\n",
        "---\nname: 7\ndescription: x\n---\n",
    ] {
        let error = error_for(text);
        assert!(error.0.starts_with("upstream: "), "{error}");
        assert!(error.0.ends_with(expected), "{error}");
    }
}

#[test]
fn validates_kebab_case_skill_names() {
    for name in ["a", "my-skill", "skill-2", "two-words-here"] {
        assert!(is_skill_name(name), "{name}");
    }
    for name in [
        "",
        "Bad",
        "under_score",
        "-leading",
        "trailing-",
        "two--hyphens",
        "a b",
    ] {
        assert!(!is_skill_name(name), "{name}");
    }
}
