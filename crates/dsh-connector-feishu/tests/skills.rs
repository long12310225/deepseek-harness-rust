//! The packaged Feishu entry skill follows its CLI installation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dsh_connector_feishu::{PROVIDER, register_feishu_skill};
use dsh_skill::{SkillLookupOptions, SkillRegistry};

fn options() -> SkillLookupOptions {
    SkillLookupOptions {
        cwd: None,
        signal: None,
    }
}

#[tokio::test]
async fn lists_the_entry_only_while_the_cli_is_installed() {
    let registry = SkillRegistry::new();
    let installed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&installed);
    let registration =
        register_feishu_skill(&registry, Arc::new(move || flag.load(Ordering::SeqCst)))
            .expect("register");
    assert_eq!(registration.name(), PROVIDER);
    assert!(registry.list(&options()).await.expect("list").is_empty());

    installed.store(true, Ordering::SeqCst);
    registration.relist();
    let summaries = registry.list(&options()).await.expect("list");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].name, "feishu");
    let definition = registry
        .get("feishu", &options())
        .await
        .expect("get")
        .expect("definition");
    assert_eq!(definition.provider, PROVIDER);
    assert!(definition.content.starts_with("# Feishu in DSH"));
    assert!(definition.description.starts_with("Feishu ("));

    registration.dispose();
    assert!(registry.list(&options()).await.expect("list").is_empty());
}
