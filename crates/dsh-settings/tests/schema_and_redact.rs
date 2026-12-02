//! Schema projection and secret redaction.
//!
//! Mirrors `packages/settings/settings/tests/schema.spec.ts` and
//! `redact.spec.ts`.

use dsh_settings::{
    Schema, SchemaKind, is_volatile_path, merge_layers, project_form, redact_secrets,
    resolve_config, validate_value, volatile_form,
};
use serde_json::{Value, json};

#[test]
fn the_form_keeps_nested_live_fields_and_omits_ordinary_ones() {
    let schema = Schema::object([
        ("ordinary", Schema::string()),
        (
            "nested",
            Schema::object([
                ("fixed", Schema::string()),
                ("live", Schema::number().volatile()),
            ]),
        ),
        ("enabled", Schema::boolean().volatile()),
    ]);
    let form = volatile_form(&schema).expect("a live form");
    let SchemaKind::Object(properties) = &form.kind else {
        panic!("an object form");
    };
    assert_eq!(
        properties.keys().cloned().collect::<Vec<_>>(),
        vec!["nested".to_owned(), "enabled".to_owned()]
    );
    assert_eq!(
        project_form(
            &form,
            &json!({"ordinary": "hidden", "nested": {"fixed": "hidden", "live": 3}, "enabled": true})
        ),
        json!({"nested": {"live": 3}, "enabled": true})
    );
    assert!(is_volatile_path(
        &schema,
        &["nested".to_owned(), "live".to_owned()]
    ));
    assert!(!is_volatile_path(
        &schema,
        &["nested".to_owned(), "fixed".to_owned()]
    ));
    assert!(!is_volatile_path(&schema, &[]));
    assert!(volatile_form(&Schema::object([("fixed", Schema::string())])).is_none());

    // A raw `!!js` expression is one node; projecting it field by field would
    // replace it with `{}` on the next write.
    assert_eq!(
        project_form(&form, &json!({"nested": {"__jsExpr": "ctx.live"}})),
        json!({"nested": {"__jsExpr": "ctx.live"}})
    );
}

#[test]
fn a_volatile_root_strips_secret_defaults_and_required_marks() {
    let secret_row = Schema::object([
        ("name", Schema::string()),
        ("token", Schema::string().secret()),
    ]);
    let schema = Schema::object([
        (
            "secret",
            Schema::string()
                .secret()
                .default(json!("hidden"))
                .required(),
        ),
        (
            "rows",
            Schema::array(secret_row).default(json!([{"name": "one", "token": "hidden"}])),
        ),
        (
            "mode",
            Schema::union(vec![
                Schema::literal(json!("one")),
                Schema::literal(json!("two")),
            ])
            .default(json!("one")),
        ),
    ])
    .volatile();
    let form = volatile_form(&schema).expect("a live root form");
    let rendered = serde_json::to_string(&form.to_json()).expect("serializes");
    assert!(
        !rendered.contains("hidden"),
        "secret defaults are stripped: {rendered}"
    );
    let SchemaKind::Object(properties) = &form.kind else {
        panic!("an object form");
    };
    let secret = properties.get("secret").expect("the secret field");
    assert!(!secret.meta.volatile);
    assert!(!secret.meta.required);
    assert_eq!(secret.meta.default, None);

    assert_eq!(
        resolve_config(
            &schema,
            &json!({"secret": "private", "rows": [{"name": "two", "token": "private"}]})
        ),
        json!({"secret": "private", "rows": [{"name": "two", "token": "private"}], "mode": "one"})
    );
    assert!(is_volatile_path(
        &schema,
        &["rows".to_owned(), "0".to_owned(), "token".to_owned()]
    ));
    assert_eq!(project_form(&form, &Value::Null), Value::Null);
    assert_eq!(project_form(&form, &json!({})), json!({}));
}

#[test]
fn an_object_schema_with_no_fields_has_no_form() {
    let schema = Schema::new(SchemaKind::Object(Default::default()));
    assert!(volatile_form(&schema).is_none());
    assert_eq!(
        project_form(&schema, &json!({"undeclared": true})),
        json!({})
    );
}

const ADAPTER_JSON: &str = "";

fn profile() -> Schema {
    Schema::object([
        ("apiKey", Schema::string().secret()),
        (
            "apiKeyEnv",
            Schema::string().role(dsh_settings::SchemaRole::CredentialRef),
        ),
        ("baseURL", Schema::string()),
    ])
}

fn adapter() -> Schema {
    Schema::object([
        ("apiKey", Schema::string().secret()),
        ("providers", Schema::dict(profile())),
        ("fallbacks", Schema::array(profile())),
        (
            "nested",
            Schema::object([("token", Schema::string().secret())]),
        ),
    ])
}

#[test]
fn redaction_strips_objects_dicts_and_arrays_and_records_each_position() {
    let redacted = redact_secrets(
        &adapter(),
        Some(&json!({
            "apiKey": "top-secret",
            "providers": {
                "openai": {"apiKey": "sk-live", "apiKeyEnv": "OPENAI_API_KEY", "baseURL": "https://x"},
                "anthropic": {"apiKeyEnv": "ANTHROPIC_API_KEY"}
            },
            "fallbacks": [{"apiKey": "fb", "baseURL": "https://y"}],
            "nested": {}
        })),
    );
    assert_eq!(
        redacted.value,
        Some(json!({
            "providers": {
                "openai": {"apiKeyEnv": "OPENAI_API_KEY", "baseURL": "https://x"},
                "anthropic": {"apiKeyEnv": "ANTHROPIC_API_KEY"}
            },
            "fallbacks": [{"baseURL": "https://y"}],
            "nested": {}
        }))
    );
    let paths: Vec<Vec<String>> = redacted
        .secrets
        .iter()
        .map(|secret| secret.path.clone())
        .collect();
    assert_eq!(
        paths,
        vec![
            vec!["apiKey".to_owned()],
            vec![
                "providers".to_owned(),
                "openai".to_owned(),
                "apiKey".to_owned()
            ],
            vec![
                "providers".to_owned(),
                "anthropic".to_owned(),
                "apiKey".to_owned()
            ],
            vec!["fallbacks".to_owned(), "0".to_owned(), "apiKey".to_owned()],
            vec!["nested".to_owned(), "token".to_owned()],
        ]
    );
    let sets: Vec<bool> = redacted.secrets.iter().map(|secret| secret.set).collect();
    assert_eq!(sets, vec![true, true, false, true, false]);
    assert_eq!(ADAPTER_JSON, "");
}

#[test]
fn unset_object_slots_are_enumerated_without_inventing_containers() {
    let redacted = redact_secrets(&adapter(), None);
    assert_eq!(redacted.value, None);
    assert_eq!(
        redacted.secrets,
        vec![
            dsh_settings::RedactedSecret {
                path: vec!["apiKey".to_owned()],
                set: false
            },
            dsh_settings::RedactedSecret {
                path: vec!["nested".to_owned(), "token".to_owned()],
                set: false
            },
        ]
    );
}

#[test]
fn redaction_never_mutates_the_input_and_preserves_undeclared_keys() {
    let input = json!({"apiKey": "frozen", "extra": {"keep": true}});
    let redacted = redact_secrets(&adapter(), Some(&input));
    assert_eq!(input["apiKey"], json!("frozen"));
    assert_eq!(redacted.value, Some(json!({"extra": {"keep": true}})));
}

#[test]
fn malformed_container_values_pass_through_untouched() {
    let redacted = redact_secrets(
        &adapter(),
        Some(&json!({"providers": "not-a-dict", "fallbacks": "not-an-array"})),
    );
    assert_eq!(
        redacted.value,
        Some(json!({"providers": "not-a-dict", "fallbacks": "not-an-array"}))
    );
    assert_eq!(
        redacted.secrets,
        vec![
            dsh_settings::RedactedSecret {
                path: vec!["apiKey".to_owned()],
                set: false
            },
            dsh_settings::RedactedSecret {
                path: vec!["nested".to_owned(), "token".to_owned()],
                set: false
            },
        ]
    );
}

#[test]
fn a_secret_role_container_is_one_opaque_leaf() {
    let schema = Schema::object([(
        "blob",
        Schema::object([("inner", Schema::string())]).secret(),
    )]);
    let redacted = redact_secrets(&schema, Some(&json!({"blob": {"inner": "x"}})));
    assert_eq!(redacted.value, Some(json!({})));
    assert_eq!(
        redacted.secrets,
        vec![dsh_settings::RedactedSecret {
            path: vec!["blob".to_owned()],
            set: true
        }]
    );
}

#[test]
fn a_dict_whose_entire_value_is_the_secret_loses_the_entries() {
    let tokens = Schema::object([("tokens", Schema::dict(Schema::string().secret()))]);
    let redacted = redact_secrets(&tokens, Some(&json!({"tokens": {"a": "x", "b": "y"}})));
    assert_eq!(redacted.value, Some(json!({"tokens": {}})));
    assert_eq!(
        redacted
            .secrets
            .iter()
            .map(|secret| secret.path.clone())
            .collect::<Vec<_>>(),
        vec![
            vec!["tokens".to_owned(), "a".to_owned()],
            vec!["tokens".to_owned(), "b".to_owned()],
        ]
    );
}

#[test]
fn structural_nodes_without_children_keep_the_value() {
    assert_eq!(
        redact_secrets(
            &Schema::new(SchemaKind::Dict(Box::new(Schema::any()))),
            Some(&json!({"k": "v"}))
        ),
        dsh_settings::RedactedValue {
            value: Some(json!({"k": "v"})),
            secrets: vec![]
        }
    );
    assert_eq!(
        redact_secrets(
            &Schema::new(SchemaKind::Object(Default::default())),
            Some(&json!({"k": "v"}))
        ),
        dsh_settings::RedactedValue {
            value: Some(json!({"k": "v"})),
            secrets: vec![]
        }
    );
    assert_eq!(
        redact_secrets(&Schema::array(Schema::any()), Some(&json!(["v"]))).value,
        Some(json!(["v"]))
    );
}

#[test]
fn union_intersection_and_transform_remove_secrets_from_any_branch() {
    let schema = Schema::object([
        (
            "union",
            Schema::union(vec![
                Schema::object([("token", Schema::string().secret())]),
                Schema::object([("token", Schema::string())]),
            ]),
        ),
        (
            "intersection",
            Schema::intersect(vec![
                Schema::object([("token", Schema::string().secret())]),
                Schema::object([("name", Schema::string())]),
            ]),
        ),
        (
            "transformed",
            Schema::transform(Schema::object([("token", Schema::string().secret())])),
        ),
    ]);
    let redacted = redact_secrets(
        &schema,
        Some(&json!({
            "union": {"token": "union-secret"},
            "intersection": {"token": "intersection-secret", "name": "visible"},
            "transformed": {"token": "transformed-secret"}
        })),
    );
    assert_eq!(
        redacted.value,
        Some(json!({"union": {}, "intersection": {"name": "visible"}, "transformed": {}}))
    );
    assert_eq!(
        redacted
            .secrets
            .iter()
            .map(|secret| secret.path.clone())
            .collect::<Vec<_>>(),
        vec![
            vec!["union".to_owned(), "token".to_owned()],
            vec!["intersection".to_owned(), "token".to_owned()],
            vec!["transformed".to_owned(), "token".to_owned()],
        ]
    );
}

#[test]
fn an_unspecified_union_preserves_the_value() {
    let schema = Schema::new(SchemaKind::Union(Vec::new()));
    assert_eq!(
        redact_secrets(&schema, Some(&json!("visible"))),
        dsh_settings::RedactedValue {
            value: Some(json!("visible")),
            secrets: vec![]
        }
    );
}

#[test]
fn defaults_layering_and_validation_follow_the_schema() {
    let schema = Schema::object([
        (
            "count",
            Schema::number()
                .bounds(Some(1.0), Some(9.0))
                .default(json!(2)),
        ),
        ("name", Schema::string().required()),
    ]);
    assert_eq!(resolve_config(&schema, &json!({})), json!({"count": 2}));
    assert!(validate_value(&schema, &json!({"count": 5, "name": "x"}), &[]).is_ok());
    let error = validate_value(&schema, &json!({"count": 0}), &[]).expect_err("min bound");
    assert_eq!(error.message, "Config field \"count\" must be >= 1");
    assert_eq!(error.code, dsh_settings::codes::INVALID_VALUE);
    let error = validate_value(&schema, &json!({"count": 5}), &[]).expect_err("required field");
    assert_eq!(error.message, "Config field \"name\" is required");
    let error =
        validate_value(&schema, &json!({"count": "5", "name": "x"}), &[]).expect_err("wrong type");
    assert_eq!(error.message, "Config field \"count\" must be a number");
}

#[test]
fn layers_merge_objects_and_replace_everything_else() {
    assert_eq!(
        merge_layers(
            &json!({"a": {"b": 1, "c": 2}}),
            &json!({"a": {"b": 3}, "d": 4})
        ),
        json!({"a": {"b": 3, "c": 2}, "d": 4})
    );
    assert_eq!(
        merge_layers(&json!({"list": [1, 2]}), &json!({"list": [3]})),
        json!({"list": [3]})
    );
}
