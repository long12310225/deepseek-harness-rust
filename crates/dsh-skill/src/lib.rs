//! Agent skill provider registry and the `skill` tool.
//!
//! Ports the registry half of `packages/skill/skill/src/index.ts` and keeps the
//! single-root filesystem discovery the CLI used before the provider seam.

#![forbid(unsafe_code)]

mod error;
mod filesystem;
mod registry;
mod tool;
mod types;

pub use error::{
    CANCELLED, SKILL_INVALID_DEFINITION, SKILL_NOT_FOUND, SKILL_NOT_MODEL_INVOCABLE,
    SKILL_READ_FAILED, SkillError,
};
pub use filesystem::{FilesystemSkills, PROJECT_DSH_RANK};
pub use registry::{
    RuntimeSkillRegistration, SkillProvider, SkillProviderControl, SkillProviderRegistration,
    SkillRegistry, SkillSnapshot, is_model_invocable, is_user_invocable,
};
pub use tool::SkillTool;
pub use types::{
    BUNDLED_SKILL_RANK, RUNTIME_PROVIDER, RUNTIME_SKILL_RANK, SkillCandidate, SkillDefinition,
    SkillInvocationPolicy, SkillLocator, SkillLookupOptions, SkillProviderObservation,
    SkillRegistration, SkillResourceBase, SkillSummary, is_skill_name, runtime_candidate,
    validate_candidate, validate_definition, validate_registration,
};

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use dsh_tools::{Tool, ToolContext};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct MemoryProvider {
        name: String,
        candidates: Mutex<Vec<SkillCandidate>>,
        list_calls: AtomicUsize,
        get_calls: AtomicUsize,
        fail_list: AtomicBool,
        incomplete: AtomicBool,
        invalidate_on_list: AtomicBool,
        control: Mutex<Option<SkillProviderControl>>,
        loaded_name: Mutex<Option<String>>,
        hold_get: AtomicBool,
    }

    impl MemoryProvider {
        fn new(name: impl Into<String>, candidates: Vec<SkillCandidate>) -> Self {
            Self {
                name: name.into(),
                candidates: Mutex::new(candidates),
                list_calls: AtomicUsize::new(0),
                get_calls: AtomicUsize::new(0),
                fail_list: AtomicBool::new(false),
                incomplete: AtomicBool::new(false),
                invalidate_on_list: AtomicBool::new(false),
                control: Mutex::new(None),
                loaded_name: Mutex::new(None),
                hold_get: AtomicBool::new(false),
            }
        }

        fn list_calls(&self) -> usize {
            self.list_calls.load(Ordering::SeqCst)
        }

        fn get_calls(&self) -> usize {
            self.get_calls.load(Ordering::SeqCst)
        }

        fn control(&self) -> SkillProviderControl {
            self.control
                .lock()
                .unwrap()
                .clone()
                .expect("the provider was registered")
        }
    }

    #[async_trait]
    impl SkillProvider for MemoryProvider {
        fn name(&self) -> &str {
            &self.name
        }

        async fn list(
            &self,
            _options: &SkillLookupOptions,
        ) -> Result<SkillProviderObservation, SkillError> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            if self.invalidate_on_list.load(Ordering::SeqCst)
                && let Some(control) = self.control.lock().unwrap().clone()
            {
                control.invalidate();
            }
            if self.fail_list.load(Ordering::SeqCst) {
                return Err(SkillError::new(
                    SKILL_READ_FAILED,
                    "the provider is unavailable",
                ));
            }
            let candidates = self.candidates.lock().unwrap().clone();
            Ok(SkillProviderObservation {
                candidates,
                complete: !self.incomplete.load(Ordering::SeqCst),
            })
        }

        async fn get(
            &self,
            candidate: &SkillCandidate,
            options: &SkillLookupOptions,
        ) -> Result<Option<SkillDefinition>, SkillError> {
            self.get_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(token) = &options.signal
                && self.hold_get.load(Ordering::SeqCst)
            {
                token.cancelled().await;
                return Ok(None);
            }
            let body = match &candidate.locator {
                SkillLocator::Opaque(body) => body.clone(),
                SkillLocator::Runtime(_) => String::new(),
            };
            let loaded_name = self
                .loaded_name
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| candidate.name.clone());
            Ok(Some(SkillDefinition {
                path: candidate.path.clone(),
                name: loaded_name,
                description: candidate.description.clone(),
                when_to_use: candidate.when_to_use.clone(),
                invocation: candidate.invocation,
                source: candidate.source.clone(),
                provider: candidate.provider.clone(),
                resource_base: candidate.resource_base.clone(),
                content: body,
                metadata: None,
            }))
        }
    }

    fn memory_skill(
        provider: &str,
        name: &str,
        description: &str,
        rank: i32,
        body: &str,
    ) -> SkillCandidate {
        SkillCandidate {
            path: None,
            name: name.to_owned(),
            description: description.to_owned(),
            when_to_use: None,
            invocation: SkillInvocationPolicy::BOTH,
            source: "memory".to_owned(),
            provider: provider.to_owned(),
            resource_base: None,
            rank,
            locator: SkillLocator::Opaque(body.to_owned()),
            metadata: None,
        }
    }

    fn register(
        registry: &SkillRegistry,
        provider: Arc<MemoryProvider>,
    ) -> SkillProviderRegistration {
        registry
            .register_provider(move |control| {
                *provider.control.lock().unwrap() = Some(control);
                provider as Arc<dyn SkillProvider>
            })
            .expect("registered")
    }

    #[tokio::test]
    async fn registers_providers_resolves_duplicates_and_disposes() {
        let registry = SkillRegistry::new();
        let memory = Arc::new(MemoryProvider::new(
            "memory",
            vec![
                memory_skill("memory", "z-skill", "Z skill", 20, "Z body."),
                memory_skill("memory", "a-skill", "A skill", 10, "A body."),
                memory_skill("memory", "shadowed", "Lower priority", 20, "Low body."),
            ],
        ));
        let override_provider = Arc::new(MemoryProvider::new(
            "override",
            vec![memory_skill(
                "override",
                "shadowed",
                "Higher priority",
                5,
                "Override body.",
            )],
        ));
        let memory_registration = register(&registry, Arc::clone(&memory));
        let override_registration = register(&registry, override_provider);

        let listed = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        let shape: Vec<_> = listed
            .iter()
            .map(|skill| {
                (
                    skill.name.as_str(),
                    skill.description.as_str(),
                    skill.provider.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                ("a-skill", "A skill", "memory"),
                ("shadowed", "Higher priority", "override"),
                ("z-skill", "Z skill", "memory"),
            ]
        );
        assert_eq!(
            registry
                .get("shadowed", &SkillLookupOptions::default())
                .await
                .expect("get")
                .expect("loaded")
                .content,
            "Override body."
        );

        let duplicate = registry
            .register_provider(|_| Arc::new(MemoryProvider::new("memory", Vec::new())))
            .expect_err("duplicate");
        assert!(
            duplicate.message.contains("already registered"),
            "{duplicate}"
        );

        let mut reserved_control = None;
        let reserved = registry
            .register_provider(|control| {
                reserved_control = Some(control);
                Arc::new(MemoryProvider::new(RUNTIME_PROVIDER, Vec::new()))
            })
            .expect_err("reserved");
        assert!(reserved.message.contains("reserved"), "{reserved}");
        assert!(reserved_control.expect("control").is_aborted());

        let control = memory.control();
        memory_registration.dispose();
        assert!(control.is_aborted());
        let listed = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list after dispose");
        assert_eq!(
            listed
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["shadowed"]
        );
        override_registration.dispose();
    }

    #[tokio::test]
    async fn invocation_neutral_catalog_and_runtime_registrations() {
        let registry = SkillRegistry::new();
        let registrations = [
            ("both", None),
            (
                "model-only",
                Some(SkillInvocationPolicy {
                    model_invocable: true,
                    user_invocable: false,
                }),
            ),
            (
                "user-only",
                Some(SkillInvocationPolicy {
                    model_invocable: false,
                    user_invocable: true,
                }),
            ),
            (
                "trusted-only",
                Some(SkillInvocationPolicy {
                    model_invocable: false,
                    user_invocable: false,
                }),
            ),
        ];
        let mut handles = Vec::new();
        for (name, invocation) in registrations {
            handles.push(
                registry
                    .register(SkillRegistration {
                        path: None,
                        name: name.to_owned(),
                        description: name.to_owned(),
                        when_to_use: None,
                        invocation,
                        source: "runtime".to_owned(),
                        provider: None,
                        resource_base: None,
                        content: format!("{name} body."),
                        metadata: None,
                    })
                    .expect("registered"),
            );
        }
        let listed = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(
            listed
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["both", "model-only", "trusted-only", "user-only"]
        );
        let both = listed.iter().find(|skill| skill.name == "both").unwrap();
        assert_eq!(both.invocation, SkillInvocationPolicy::BOTH);
        assert_eq!(
            listed
                .iter()
                .filter(|skill| is_model_invocable(skill))
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["both", "model-only"]
        );
        assert_eq!(
            listed
                .iter()
                .filter(|skill| is_user_invocable(skill))
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["both", "user-only"]
        );
        assert_eq!(
            registry
                .get("trusted-only", &SkillLookupOptions::default())
                .await
                .expect("get")
                .expect("definition")
                .content,
            "trusted-only body."
        );

        let duplicate = registry
            .register(SkillRegistration {
                path: None,
                name: "both".to_owned(),
                description: "second".to_owned(),
                when_to_use: None,
                invocation: None,
                source: "runtime".to_owned(),
                provider: None,
                resource_base: None,
                content: "second body.".to_owned(),
                metadata: None,
            })
            .expect("duplicate is a no-op");
        duplicate.dispose();
        assert_eq!(
            registry
                .get("both", &SkillLookupOptions::default())
                .await
                .expect("get")
                .expect("definition")
                .content,
            "both body."
        );
        for handle in handles {
            handle.dispose();
        }
        assert!(
            registry
                .list(&SkillLookupOptions::default())
                .await
                .expect("list")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn validates_candidates_definitions_and_registrations() {
        let registry = SkillRegistry::new();
        let mut bad_name = memory_skill("bad", "Bad Name", "Description", 1, "body");
        bad_name.name = "Bad Name".to_owned();
        let provider = Arc::new(MemoryProvider::new("bad", vec![bad_name]));
        register(&registry, Arc::clone(&provider));
        let error = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect_err("invalid name");
        assert!(error.message.contains("invalid skill name"), "{error}");

        let registry = SkillRegistry::new();
        let empty = memory_skill("bad", "ok-skill", "", 1, "body");
        register(&registry, Arc::new(MemoryProvider::new("bad", vec![empty])));
        let error = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect_err("empty description");
        assert!(error.message.contains("without a description"), "{error}");

        let registry = SkillRegistry::new();
        let mismatch = memory_skill("other", "ok-skill", "Description", 1, "body");
        register(
            &registry,
            Arc::new(MemoryProvider::new("bad", vec![mismatch])),
        );
        let error = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect_err("provider mismatch");
        assert!(error.message.contains("for provider"), "{error}");

        let registry = SkillRegistry::new();
        let provider = Arc::new(MemoryProvider::new(
            "memory",
            vec![memory_skill("memory", "stable", "Stable", 1, "body")],
        ));
        *provider.loaded_name.lock().unwrap() = Some("Renamed".to_owned());
        register(&registry, Arc::clone(&provider));
        let error = registry
            .get("stable", &SkillLookupOptions::default())
            .await
            .expect_err("invalid loaded name");
        assert!(error.message.contains("invalid name"), "{error}");

        let invalid = registry
            .register(SkillRegistration {
                path: None,
                name: "Bad Name".to_owned(),
                description: "Description".to_owned(),
                when_to_use: None,
                invocation: None,
                source: "runtime".to_owned(),
                provider: None,
                resource_base: None,
                content: String::new(),
                metadata: None,
            })
            .expect_err("invalid runtime name");
        assert!(invalid.message.contains("invalid skill name"), "{invalid}");
    }

    #[tokio::test]
    async fn caches_discovery_skips_failing_providers_and_invalidates() {
        let registry = SkillRegistry::new();
        let good = Arc::new(MemoryProvider::new(
            "good",
            vec![memory_skill("good", "good-skill", "Good", 1, "Good body.")],
        ));
        let bad = Arc::new(MemoryProvider::new("bad", Vec::new()));
        bad.fail_list.store(true, Ordering::SeqCst);
        register(&registry, Arc::clone(&good));
        register(&registry, Arc::clone(&bad));

        let snapshot = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert_eq!(snapshot.skills.len(), 1);
        assert!(!snapshot.complete);
        assert_eq!(good.list_calls(), 1);
        assert_eq!(bad.list_calls(), 1);

        let snapshot = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert!(!snapshot.complete);
        assert_eq!(good.list_calls(), 2);
        assert_eq!(bad.list_calls(), 2);

        bad.fail_list.store(false, Ordering::SeqCst);
        registry
            .register(SkillRegistration {
                path: None,
                name: "runtime-skill".to_owned(),
                description: "Runtime".to_owned(),
                when_to_use: None,
                invocation: None,
                source: "runtime".to_owned(),
                provider: None,
                resource_base: None,
                content: "Runtime body.".to_owned(),
                metadata: None,
            })
            .expect("runtime");
        let snapshot = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert!(snapshot.complete);
        assert_eq!(
            snapshot
                .skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["good-skill", "runtime-skill"]
        );
    }

    #[tokio::test]
    async fn incomplete_observations_are_not_cached() {
        let registry = SkillRegistry::new();
        let provider = Arc::new(MemoryProvider::new(
            "partial",
            vec![memory_skill(
                "partial",
                "partial-skill",
                "Partial",
                1,
                "body",
            )],
        ));
        provider.incomplete.store(true, Ordering::SeqCst);
        register(&registry, Arc::clone(&provider));
        let first = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert!(!first.complete);
        assert_eq!(first.skills.len(), 1);
        let second = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert!(!second.complete);
        assert_eq!(provider.list_calls(), 2);
    }

    #[tokio::test]
    async fn provider_control_invalidates_only_while_live() {
        let registry = SkillRegistry::new();
        let first = Arc::new(MemoryProvider::new(
            "first",
            vec![memory_skill("first", "first-skill", "First", 1, "body")],
        ));
        let second = Arc::new(MemoryProvider::new(
            "second",
            vec![memory_skill("second", "second-skill", "Second", 1, "body")],
        ));
        let first_registration = register(&registry, Arc::clone(&first));
        let second_registration = register(&registry, Arc::clone(&second));
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(first.list_calls(), 1);
        assert_eq!(second.list_calls(), 1);

        let control = first.control();
        control.invalidate();
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(first.list_calls(), 2);
        assert_eq!(second.list_calls(), 2);

        first_registration.dispose();
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(second.list_calls(), 3);
        control.invalidate();
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(second.list_calls(), 3);
        second_registration.dispose();
    }

    #[tokio::test]
    async fn retries_in_flight_invalidation_and_bounds_to_uncached() {
        let registry = SkillRegistry::new();
        let retrying = Arc::new(MemoryProvider::new(
            "retrying",
            vec![memory_skill(
                "retrying",
                "retrying-skill",
                "Retrying",
                1,
                "body",
            )],
        ));
        retrying.invalidate_on_list.store(true, Ordering::SeqCst);
        register(&registry, Arc::clone(&retrying));
        let snapshot = registry
            .snapshot(&SkillLookupOptions::default())
            .await
            .expect("snapshot");
        assert_eq!(retrying.list_calls(), 2);
        assert!(!snapshot.complete);
        assert_eq!(snapshot.skills.len(), 1);
    }

    #[tokio::test]
    async fn changed_definition_identity_invalidates_the_catalog() {
        let registry = SkillRegistry::new();
        let provider = Arc::new(MemoryProvider::new(
            "memory",
            vec![memory_skill("memory", "stable", "Stable", 1, "body")],
        ));
        *provider.loaded_name.lock().unwrap() = Some("renamed".to_owned());
        register(&registry, Arc::clone(&provider));
        assert!(
            registry
                .get("stable", &SkillLookupOptions::default())
                .await
                .expect("get")
                .is_none()
        );
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(provider.list_calls(), 2);
    }

    #[tokio::test]
    async fn cancellation_stops_discovery_and_loading() {
        let registry = SkillRegistry::new();
        let provider = Arc::new(MemoryProvider::new(
            "memory",
            vec![memory_skill("memory", "held-skill", "Held", 1, "body")],
        ));
        provider.hold_get.store(true, Ordering::SeqCst);
        register(&registry, Arc::clone(&provider));
        registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");

        let token = CancellationToken::new();
        let cancelled_options = SkillLookupOptions {
            cwd: None,
            signal: Some(token.clone()),
        };
        token.cancel();
        let error = registry
            .get("held-skill", &cancelled_options)
            .await
            .expect_err("cancelled");
        assert_eq!(error.code, CANCELLED);
        assert_eq!(provider.get_calls(), 0);

        let token = CancellationToken::new();
        let options = SkillLookupOptions {
            cwd: None,
            signal: Some(token.clone()),
        };
        let cancelling = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            token.cancel();
        });
        let error = registry
            .get("held-skill", &options)
            .await
            .expect_err("cancelled during load");
        assert_eq!(error.code, CANCELLED);
        cancelling.await.expect("cancel task");
    }

    #[tokio::test]
    async fn filesystem_provider_lists_and_loads_skills() {
        let directory = tempfile::tempdir().expect("tempdir");
        let skill = directory.path().join("example");
        std::fs::create_dir_all(&skill).expect("mkdir");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: example\ndescription: An example\n---\n\n# Example\nBody.\n",
        )
        .expect("write");
        let registry = SkillRegistry::discover(directory.path());
        let listed = registry
            .list(&SkillLookupOptions::default())
            .await
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "example");
        assert_eq!(
            listed[0].resource_base,
            Some(SkillResourceBase::Directory(skill.clone()))
        );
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
                .expect("content")
                .contains("# Example")
        );
        let listed = tool
            .execute(&json!({}), &ToolContext::new("call", "/tmp"))
            .await
            .expect("list");
        assert_eq!(listed.value["skills"], json!(["example"]));
        let missing = tool
            .execute(
                &json!({"name": "missing"}),
                &ToolContext::new("call", "/tmp"),
            )
            .await
            .expect_err("missing");
        assert_eq!(missing.code, SKILL_NOT_FOUND);
    }

    #[test]
    fn cache_limit_and_name_grammar_validate() {
        assert!(SkillRegistry::with_cache_limit(0).is_err());
        assert!(is_skill_name("example"));
        assert!(is_skill_name("a1-b2"));
        for name in ["", "Example", "a--b", "-a", "a-", "a b", "a_b"] {
            assert!(!is_skill_name(name), "{name}");
        }
    }
}
