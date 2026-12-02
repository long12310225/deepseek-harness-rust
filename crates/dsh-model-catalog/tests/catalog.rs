//! Catalog lookups, shipped metadata, exact-route resolution, context-window
//! resolution, default selection, and the browser projection.
//!
//! Every expected value here is read from the pinned oracle:
//! `packages/llm/llm-deepseek/src/models.ts` (`DEFAULT_MODELS`),
//! `src/model-info.ts` (`modelInfo`, `catalogModelInfo`),
//! `packages/llm/llm/src/index.ts` (`resolveModelInfo` normalization and the
//! `no adapter registered for provider "..."` refusal),
//! `packages/api/session-controller/src/catalog.ts` (`buildModelCatalog`), and
//! `packages/bundle/base/cordis.patch.yml` (`agent-default-model`).

use dsh_model_catalog::{
    CatalogError, ModelCatalog, ModelInfo, ModelModality, ModelReasoningInfo, ModelSelection,
    ReasoningEffortLevel, SystemPromptUpdate, ThinkingPolicy, ToolUpdate, codes,
};

fn model_ids(models: &[ModelInfo]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

fn effort_ids(reasoning: &ModelReasoningInfo) -> Vec<&str> {
    reasoning
        .efforts
        .iter()
        .map(|effort| effort.id.as_str())
        .collect()
}

#[test]
fn default_selection_is_the_base_bundle_selection() {
    let catalog = ModelCatalog::shipped();
    let selection = catalog.default_selection();
    assert_eq!(selection.provider, "deepseek-official");
    assert_eq!(selection.model, "deepseek-flash");
    assert_eq!(selection.reasoning_effort, None);
}

#[test]
fn shipped_providers_keep_the_oracle_names() {
    let catalog = ModelCatalog::shipped();
    let providers: Vec<(String, String)> = catalog
        .providers()
        .into_iter()
        .map(|provider| (provider.id, provider.name))
        .collect();
    assert_eq!(
        providers,
        vec![
            ("deepseek".to_owned(), "DeepSeek".to_owned()),
            ("deepseek-account".to_owned(), "DeepSeek Account".to_owned()),
            ("deepseek-official".to_owned(), "DeepSeek API".to_owned()),
        ]
    );
}

#[test]
fn shipped_models_match_the_oracle_catalog() {
    let catalog = ModelCatalog::shipped();
    let models = catalog.models("deepseek-official").expect("shipped route");

    assert_eq!(
        model_ids(&models),
        vec!["deepseek-flash", "deepseek-v4-pro"]
    );

    assert_eq!(models[0].provider, "deepseek-official");
    assert_eq!(models[0].name, "DeepSeek-V4.1-Flash");
    assert_eq!(models[0].description, None);
    assert_eq!(
        models[0].input_modalities.as_deref(),
        Some(&[ModelModality::Text, ModelModality::Image][..])
    );
    assert_eq!(models[0].badge, None);

    assert_eq!(models[1].name, "DeepSeek-V4-Pro");
    assert_eq!(
        models[1].description.as_deref(),
        Some(
            "Stronger agentic coding, knowledge, and difficult reasoning; suited to complex or \
             quality-critical tasks at higher cost."
        )
    );
    assert_eq!(
        models[1].input_modalities.as_deref(),
        Some(&[ModelModality::Text][..])
    );

    // The account route layers over the same built-in floor.
    let account = catalog.models("deepseek-account").expect("account route");
    assert_eq!(
        model_ids(&account),
        vec!["deepseek-flash", "deepseek-v4-pro"]
    );
}

#[test]
fn resolve_shipped_flash_carries_every_oracle_capability() {
    let catalog = ModelCatalog::shipped();
    let info = catalog
        .resolve_model_info("deepseek-official", "deepseek-flash")
        .expect("catalogued model");

    assert_eq!(info.provider, "deepseek-official");
    assert_eq!(info.id, "deepseek-flash");
    assert_eq!(info.name, "DeepSeek-V4.1-Flash");
    assert_eq!(info.description, None);
    assert_eq!(
        info.input_modalities.as_deref(),
        Some(&[ModelModality::Text, ModelModality::Image][..])
    );
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(1_048_576)
    );
    assert_eq!(info.default_max_tokens, Some(256_000));
    assert_eq!(
        info.system_prompt_update,
        Some(SystemPromptUpdate::InHistory)
    );
    assert_eq!(info.tool_update, Some(ToolUpdate::AdditionOnly));

    let reasoning = info.reasoning.expect("DeepSeek exposes reasoning");
    assert_eq!(effort_ids(&reasoning), vec!["off", "low", "high", "max"]);
    assert_eq!(reasoning.default_effort.as_deref(), Some("high"));
    assert_eq!(reasoning.efforts[0].name, "Off");
    assert_eq!(
        reasoning.efforts[0].description.as_deref(),
        Some("Use for simple tasks that do not need reasoning.")
    );
    assert_eq!(reasoning.efforts[1].name, "Low");
    assert_eq!(
        reasoning.efforts[1].description.as_deref(),
        Some("Prefer for routine or latency-sensitive tasks.")
    );
    assert_eq!(reasoning.efforts[2].name, "High");
    assert_eq!(
        reasoning.efforts[2].description.as_deref(),
        Some("The default balance for most tasks.")
    );
    assert_eq!(reasoning.efforts[3].name, "Max");
    assert_eq!(
        reasoning.efforts[3].description.as_deref(),
        Some("Reserve for the hardest quality-first tasks.")
    );
}

#[test]
fn resolve_shipped_pro_is_text_only_without_update_capabilities() {
    let catalog = ModelCatalog::shipped();
    let info = catalog
        .resolve_model_info("deepseek-official", "deepseek-v4-pro")
        .expect("catalogued model");

    assert_eq!(info.name, "DeepSeek-V4-Pro");
    assert_eq!(
        info.description.as_deref(),
        Some(
            "Stronger agentic coding, knowledge, and difficult reasoning; suited to complex or \
             quality-critical tasks at higher cost."
        )
    );
    assert_eq!(
        info.input_modalities.as_deref(),
        Some(&[ModelModality::Text][..])
    );
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(1_048_576)
    );
    assert_eq!(info.default_max_tokens, Some(256_000));
    assert_eq!(info.system_prompt_update, None);
    assert_eq!(info.tool_update, None);
    assert_eq!(
        info.reasoning
            .expect("route reasoning policy applies")
            .default_effort
            .as_deref(),
        Some("high")
    );
}

#[test]
fn an_uncatalogued_model_is_text_only_with_route_capacities() {
    let catalog = ModelCatalog::shipped();
    let info = catalog
        .resolve_model_info("deepseek-official", "custom-model")
        .expect("an uncatalogued model still resolves");

    assert_eq!(info.id, "custom-model");
    assert_eq!(info.name, "custom-model");
    assert_eq!(info.description, None);
    assert_eq!(
        info.input_modalities.as_deref(),
        Some(&[ModelModality::Text][..])
    );
    // `defaultContextWindow` and `maxTokens`, not the official 1,048,576.
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(1_000_000)
    );
    assert_eq!(info.default_max_tokens, Some(256_000));
    assert_eq!(
        info.reasoning
            .expect("route reasoning policy applies")
            .default_effort
            .as_deref(),
        Some("high")
    );
}

#[test]
fn an_unknown_provider_reports_no_adapter() {
    let catalog = ModelCatalog::shipped();
    let error = catalog
        .resolve_model_info("acme", "anything")
        .expect_err("unknown route");
    assert_eq!(error.code(), codes::NO_ADAPTER);
    assert_eq!(
        error.message(),
        "no adapter registered for provider \"acme\""
    );
    assert_eq!(
        error,
        CatalogError::NoRoute {
            provider: "acme".to_owned()
        }
    );

    let list_error = catalog.models("acme").expect_err("unknown route");
    assert_eq!(
        list_error.message(),
        "no adapter registered for provider \"acme\""
    );
}

#[test]
fn context_window_lookup_resolves_exact_model_and_route_default() {
    let catalog = ModelCatalog::shipped();
    assert_eq!(
        catalog.context_window("deepseek-official", "deepseek-flash"),
        Some(1_048_576)
    );
    assert_eq!(
        catalog.context_window("deepseek-official", "deepseek-v4-pro"),
        Some(1_048_576)
    );
    assert_eq!(
        catalog.context_window("deepseek-official", "custom-model"),
        Some(1_000_000)
    );
    assert_eq!(catalog.context_window("acme", "custom-model"), None);
    assert_eq!(
        catalog.default_max_tokens("deepseek-official", "deepseek-flash"),
        Some(256_000)
    );
    assert_eq!(catalog.default_max_tokens("acme", "custom-model"), None);
}

#[test]
fn model_availability_is_catalog_membership() {
    let catalog = ModelCatalog::shipped();
    assert!(catalog.model_available("deepseek-official", "deepseek-flash"));
    assert!(!catalog.model_available("deepseek-official", "custom-model"));
    assert!(!catalog.model_available("acme", "deepseek-flash"));
}

#[test]
fn browser_view_groups_every_routable_provider() {
    let catalog = ModelCatalog::shipped();
    let view = catalog.view();

    assert_eq!(
        view.default,
        ModelSelection::new("deepseek-official", "deepseek-flash")
    );
    assert_eq!(
        view.routable_providers,
        vec!["deepseek", "deepseek-account", "deepseek-official"]
    );
    assert_eq!(view.groups.len(), 3);
    assert!(view.failures.is_empty());
    assert_eq!(view.groups[2].id, "deepseek-official");
    assert_eq!(view.groups[2].name, "DeepSeek API");
    assert_eq!(
        model_ids(&view.groups[2].models),
        vec!["deepseek-flash", "deepseek-v4-pro"]
    );

    let json = serde_json::to_value(&view).expect("view serializes");
    assert!(json.get("routableProviders").is_some());
    assert!(json.get("routable_providers").is_none());
    assert_eq!(json["default"]["provider"], "deepseek-official");
    assert_eq!(json["default"]["model"], "deepseek-flash");
    assert_eq!(json["groups"][2]["models"][0]["id"], "deepseek-flash");
}

#[test]
fn view_isolates_a_route_the_catalog_does_not_describe() {
    let catalog = ModelCatalog::shipped();
    let view = catalog.view_for(&["deepseek-official", "acme", "deepseek-account"]);

    assert_eq!(
        view.routable_providers,
        vec!["deepseek-official", "deepseek-account"]
    );
    assert_eq!(view.failures.len(), 1);
    assert_eq!(view.failures[0].id, "acme");
    assert_eq!(view.failures[0].name, "acme");
    assert_eq!(
        view.failures[0].message,
        "no adapter registered for provider \"acme\""
    );
}

#[test]
fn resolved_model_info_serializes_the_camel_case_wire_fields() {
    let catalog = ModelCatalog::shipped();
    let info = catalog
        .resolve_model_info("deepseek-official", "deepseek-flash")
        .expect("catalogued model");
    let json = serde_json::to_value(&info).expect("info serializes");

    assert_eq!(json["provider"], "deepseek-official");
    assert_eq!(json["id"], "deepseek-flash");
    assert_eq!(json["inputModalities"][0], "text");
    assert_eq!(json["inputModalities"][1], "image");
    assert_eq!(json["context"]["contextWindow"], 1_048_576);
    assert_eq!(json["defaultMaxTokens"], 256_000);
    assert_eq!(json["reasoning"]["defaultEffort"], "high");
    assert_eq!(json["systemPromptUpdate"], "in-history");
    assert_eq!(json["toolUpdate"], "addition-only");
    assert!(json.get("description").is_none());
    assert!(json.get("badge").is_none());
}

#[test]
fn a_disabled_thinking_route_exposes_only_off() {
    let extension = serde_json::json!({
        "version": 1,
        "routes": [{
            "id": "acme",
            "name": "Acme",
            "thinking": "disabled",
            "defaultContextWindow": 200_000,
            "maxTokens": 8_192,
            "models": [{ "id": "acme-large", "name": "Acme Large" }]
        }]
    });
    let catalog =
        ModelCatalog::from_json(&extension.to_string()).expect("extension document loads");

    let info = catalog
        .resolve_model_info("acme", "acme-large")
        .expect("extension route");
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(200_000)
    );
    assert_eq!(info.default_max_tokens, Some(8_192));
    let reasoning = info
        .reasoning
        .expect("disabled thinking still declares off");
    assert_eq!(effort_ids(&reasoning), vec!["off"]);
    assert_eq!(reasoning.default_effort.as_deref(), Some("off"));
    assert_eq!(catalog.context_window("acme", "unlisted"), Some(200_000));
}

#[test]
fn shipped_route_metadata_names_its_endpoint_and_credential() {
    let catalog = ModelCatalog::shipped();
    let official = catalog.route("deepseek-official").expect("shipped route");
    assert_eq!(
        official.default_base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic")
    );
    assert_eq!(official.api_key_env, vec!["DEEPSEEK_API_KEY".to_owned()]);
    assert_eq!(official.base_url_env, vec!["DEEPSEEK_BASE_URL".to_owned()]);
    assert_eq!(official.default_context_window, 1_000_000);
    assert_eq!(official.max_tokens, 256_000);
    assert_eq!(official.thinking, ThinkingPolicy::Enabled);
    assert_eq!(official.reasoning_effort, ReasoningEffortLevel::High);

    // The account route authenticates through the account service.
    let account = catalog.route("deepseek-account").expect("account route");
    assert!(account.api_key_env.is_empty());

    // The OpenAI-compatible twin uses the public base URL, not the Messages path.
    let compatible = catalog.route("deepseek").expect("compatible route");
    assert_eq!(
        compatible.default_base_url.as_deref(),
        Some("https://api.deepseek.com")
    );
}
