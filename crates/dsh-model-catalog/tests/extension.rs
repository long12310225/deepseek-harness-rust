//! Extension-source loading, merging, and exact validation messages.
//!
//! The entry refusals are the oracle's `resolveModels` texts from
//! `packages/llm/llm-deepseek/src/config.ts`; the route and source-document
//! refusals are port-only because the oracle models routes in Cordis
//! configuration rather than in a catalog document.

use dsh_model_catalog::{
    CatalogError, CatalogExtension, ModelCatalog, ModelModality, ModelSelection, ProviderRoute,
    codes,
};

fn load(text: &str) -> Result<ModelCatalog, CatalogError> {
    ModelCatalog::from_json(text)
}

fn error_message(text: &str) -> String {
    load(text).expect_err("document must be rejected").message()
}

#[test]
fn extension_adds_a_route_and_keeps_the_shipped_default() {
    let catalog = load(
        r#"{
          "version": 1,
          "routes": [{
            "id": "openai",
            "name": "OpenAI",
            "defaultBaseUrl": "https://api.openai.com/v1",
            "apiKeyEnv": ["OPENAI_API_KEY"],
            "defaultContextWindow": 400000,
            "maxTokens": 128000,
            "models": [{
              "id": "gpt-plan",
              "name": "GPT Plan",
              "description": "Planning model",
              "contextWindow": 1000000,
              "inputModalities": ["text", "image"],
              "badge": { "text": { "en": "New" }, "tone": "info" }
            }]
          }]
        }"#,
    )
    .expect("extension loads");

    assert_eq!(
        catalog.default_selection(),
        &ModelSelection::new("deepseek-official", "deepseek-flash")
    );
    let models = catalog.models("openai").expect("added route");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gpt-plan");
    assert_eq!(models[0].name, "GPT Plan");
    assert_eq!(models[0].description.as_deref(), Some("Planning model"));
    assert_eq!(
        models[0].input_modalities.as_deref(),
        Some(&[ModelModality::Text, ModelModality::Image][..])
    );
    let badge = models[0].badge.as_ref().expect("badge rides");
    assert_eq!(badge.tone, dsh_model_catalog::ModelBadgeTone::Info);
    assert_eq!(badge.text.resolve("en"), Some("New"));
    assert_eq!(badge.text.resolve("zh"), Some("New"));

    let info = catalog
        .resolve_model_info("openai", "gpt-plan")
        .expect("added route resolves");
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(1_000_000)
    );
    assert_eq!(info.default_max_tokens, Some(128_000));
    // The badge is discovery data only; exact-route resolution omits it.
    assert_eq!(info.badge, None);
    assert_eq!(catalog.context_window("openai", "unlisted"), Some(400_000));
}

#[test]
fn extension_replaces_a_shipped_route_completely() {
    let catalog = load(
        r#"{
          "version": 1,
          "routes": [{
            "id": "deepseek-official",
            "name": "DeepSeek Custom",
            "defaultContextWindow": 64000,
            "maxTokens": 4096,
            "models": [{ "id": "only-model", "name": "Only Model" }]
          }]
        }"#,
    )
    .expect("extension loads");

    let route = catalog.route("deepseek-official").expect("route stays");
    assert_eq!(route.name, "DeepSeek Custom");
    assert_eq!(catalog.models("deepseek-official").expect("route").len(), 1);
    // The replaced catalog no longer advertises the shipped models, and an
    // uncatalogued model falls back to the replacement route's capacities.
    assert!(!catalog.model_available("deepseek-official", "deepseek-flash"));
    let info = catalog
        .resolve_model_info("deepseek-official", "deepseek-v4-pro")
        .expect("uncatalogued model resolves");
    assert_eq!(
        info.context.map(|context| context.context_window),
        Some(64_000)
    );
    assert_eq!(info.default_max_tokens, Some(4_096));
}

#[test]
fn extension_replaces_the_default_selection() {
    let catalog = load(
        r#"{
          "version": 1,
          "defaultSelection": { "provider": "openai", "model": "gpt-plan", "reasoningEffort": "low" },
          "routes": [{
            "id": "openai",
            "name": "OpenAI",
            "models": [{ "id": "gpt-plan", "name": "GPT Plan" }]
          }]
        }"#,
    )
    .expect("extension loads");
    assert_eq!(
        catalog.default_selection(),
        &ModelSelection {
            provider: "openai".to_owned(),
            model: "gpt-plan".to_owned(),
            reasoning_effort: Some("low".to_owned()),
        }
    );
}

#[test]
fn load_from_path_reads_the_extension_document() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("catalog.json");
    std::fs::write(
        &path,
        r#"{"version":1,"routes":[{"id":"acme","name":"Acme","models":[{"id":"acme-1"}]}]}"#,
    )
    .expect("write document");

    let catalog = ModelCatalog::load_from_path(&path).expect("path loads");
    assert!(catalog.model_available("acme", "acme-1"));

    let missing = directory.path().join("missing.json");
    let error = ModelCatalog::load_from_path(&missing).expect_err("missing file");
    assert!(error.message().contains("DSH_MODEL_CATALOG"));
}

#[test]
fn unsupported_source_version_is_refused() {
    let error = load(r#"{"version":2,"routes":[]}"#).expect_err("version refusal");
    assert_eq!(error.code(), codes::SOURCE_VERSION);
    assert_eq!(
        error.message(),
        "model-catalog: unsupported catalog source version 2; expected 1"
    );
}

#[test]
fn malformed_documents_are_refused() {
    let error = load("not json").expect_err("parse refusal");
    assert_eq!(error.code(), codes::INVALID_CATALOG);
    assert!(
        error
            .message()
            .starts_with("model-catalog: cannot parse catalog source:")
    );

    let blank_selection =
        load(r#"{"version":1,"defaultSelection":{"provider":"","model":"m"},"routes":[]}"#)
            .expect_err("blank selection refusal");
    assert_eq!(
        blank_selection.message(),
        "model-catalog: defaultSelection provider and model must be non-empty"
    );
}

#[test]
fn entry_refusals_match_the_oracle_text() {
    fn route(model: &str) -> String {
        format!(
            r#"{{"version":1,"routes":[
                {{"id":"acme","name":"Acme","defaultContextWindow":1,"maxTokens":1,"models":[{model}]}}
            ]}}"#
        )
    }

    assert_eq!(
        error_message(&route(r#"{"id":""}"#)),
        "llm-deepseek: catalog model ids must be non-empty"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m","name":""}"#)),
        "llm-deepseek: catalog model \"m\" has an empty name"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m","contextWindow":0}"#)),
        "llm-deepseek: catalog model \"m\" contextWindow must be a positive integer"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m","maxTokens":0}"#)),
        "llm-deepseek: catalog model \"m\" maxTokens must be a positive integer"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m","inputModalities":[]}"#)),
        "llm-deepseek: catalog model \"m\" inputModalities must not be empty"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m","inputModalities":["text","text"]}"#)),
        "llm-deepseek: catalog model \"m\" inputModalities must not contain duplicates"
    );
    assert_eq!(
        error_message(&route(r#"{"id":"m"},{"id":"m"}"#)),
        "llm-deepseek: duplicate catalog model \"m\""
    );
    // Serde rejects an unknown modality spelling before the catalog sees it.
    let unknown_modality =
        load(&route(r#"{"id":"m","inputModalities":["audio"]}"#)).expect_err("unknown modality");
    assert_eq!(unknown_modality.code(), codes::INVALID_CATALOG);
}

#[test]
fn route_and_badge_refusals_are_explicit() {
    assert_eq!(
        error_message(r#"{"version":1,"routes":[{"id":"","name":"Acme","models":[{"id":"m"}]}]}"#),
        "model-catalog: provider route ids must be non-empty"
    );
    assert_eq!(
        error_message(r#"{"version":1,"routes":[{"id":"acme","name":"","models":[{"id":"m"}]}]}"#),
        "model-catalog: provider route \"acme\" has an empty name"
    );
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","defaultContextWindow":0,"models":[{"id":"m"}]}]}"#
        ),
        "model-catalog: provider route \"acme\" defaultContextWindow must be a positive integer"
    );
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","maxTokens":0,"models":[{"id":"m"}]}]}"#
        ),
        "model-catalog: provider route \"acme\" maxTokens must be a positive integer"
    );
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","models":[
                {"id":"m","badge":{"text":{"zh":"新"},"tone":"info"}}
            ]}]}"#
        ),
        "model-catalog: catalog model \"m\" badge text requires an English entry"
    );
}

#[test]
fn reasoning_declarations_are_validated_like_resolved_model_info() {
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","models":[
                {"id":"m","reasoning":{"efforts":[]}}
            ]}]}"#
        ),
        "adapter returned invalid reasoning metadata for provider \"acme\" model \"m\""
    );
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","models":[
                {"id":"m","reasoning":{"efforts":[{"id":"high","name":"High"},{"id":"high","name":"High"}]}}
            ]}]}"#
        ),
        "adapter returned invalid or duplicate reasoning effort metadata for provider \"acme\" model \"m\""
    );
    assert_eq!(
        error_message(
            r#"{"version":1,"routes":[{"id":"acme","name":"Acme","models":[
                {"id":"m","reasoning":{"efforts":[{"id":"high","name":"High"}],"defaultEffort":"max"}}
            ]}]}"#
        ),
        "adapter returned an unknown default reasoning effort for provider \"acme\" model \"m\""
    );
}

#[test]
fn extend_is_incremental_and_idempotent_for_the_same_document() {
    let mut catalog = ModelCatalog::shipped();
    let extension: CatalogExtension = serde_json::from_value(serde_json::json!({
        "version": 1,
        "routes": [{
            "id": "acme",
            "name": "Acme",
            "models": [{ "id": "acme-1" }]
        }]
    }))
    .expect("extension parses");
    catalog.extend(extension.clone()).expect("first extension");
    catalog.extend(extension).expect("second extension");
    assert!(catalog.model_available("acme", "acme-1"));
}

#[test]
fn extension_document_is_serializable_back() {
    let route = ProviderRoute {
        models: vec![dsh_model_catalog::CatalogModel::new("acme-1")],
        ..ProviderRoute::new("acme", "Acme")
    };
    let extension = CatalogExtension {
        version: 1,
        default_selection: Some(ModelSelection::new("acme", "acme-1")),
        routes: vec![route],
    };
    let text = serde_json::to_string(&extension).expect("extension serializes");
    assert!(text.contains("\"defaultSelection\""));
    let back: CatalogExtension = serde_json::from_str(&text).expect("extension reads back");
    assert_eq!(back, extension);
}
