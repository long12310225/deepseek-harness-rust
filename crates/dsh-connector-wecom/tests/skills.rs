//! The pinned WeCom upstream skill set and its packaged entry.

use dsh_connector_wecom::{register_wecom_skills, wecom_entry, wecom_skill_set};
use dsh_skill::{SkillLookupOptions, SkillRegistry};
use dsh_upstream_skills::{LocationRequest, StartConfig, resolve_location};

fn options() -> SkillLookupOptions {
    SkillLookupOptions {
        cwd: None,
        signal: None,
    }
}

#[test]
fn pins_the_official_wecom_guides() {
    let set = wecom_skill_set();
    assert_eq!(set.selection.repository, "WecomTeam/wecom-cli");
    assert_eq!(
        set.selection.commit,
        "4c74ff28838d8fba267eaab5179d9d56f9ca61ae"
    );
    assert_eq!(set.selection.directory, "skills");
    assert_eq!(set.selection.license, "LICENSE");
    assert_eq!(set.bytes, 1_754_686);
    assert_eq!(
        set.sha256,
        "c75045cc5297d5886c8a7ff01c993a782e50cbd4aa6f6559394b695157d52e10"
    );
    let entry = wecom_entry().expect("entry");
    assert_eq!(entry.name, "wecom");
    assert!(entry.description.starts_with("企业微信插件"));
    assert!(entry.content.starts_with("# 企业微信插件"));
}

#[tokio::test]
async fn lists_the_entry_once_the_guides_are_in_place() {
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let set = wecom_skill_set();
    let location = resolve_location(&LocationRequest {
        name: "wecom",
        sha256: &set.sha256,
        repository_directory: "skills",
        skills_dir: None,
        profile_pins: Some(&pins),
        cache_root: &cache,
    })
    .expect("location");
    std::fs::create_dir_all(&location.directory).expect("pin");

    let registry = SkillRegistry::new();
    let handle = register_wecom_skills(
        &registry,
        location,
        reqwest::Client::new(),
        StartConfig {
            urls: vec!["https://invalid.example".to_owned()],
            timeout_ms: 100,
        },
    )
    .expect("register");
    assert!(handle.installed());
    let summaries = registry.list(&options()).await.expect("list");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].name, "wecom");
    let definition = registry
        .get("wecom", &options())
        .await
        .expect("get")
        .expect("definition");
    assert_eq!(definition.provider, "wecom");
    assert!(definition.content.starts_with("# 企业微信插件"));

    handle.dispose();
    assert!(registry.list(&options()).await.expect("list").is_empty());
}
