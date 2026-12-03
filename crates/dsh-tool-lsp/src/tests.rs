use super::*;
use dsh_lsp::{LspLocation, LspPosition, LspRange};

const WS_URI: &str = "file:///home/u/proj";

fn location(uri: &str, line: i64, character: i64) -> LspLocation {
    LspLocation {
        uri: uri.to_owned(),
        range: LspRange {
            start: LspPosition { line, character },
            end: LspPosition {
                line,
                character: character + 1,
            },
        },
    }
}

fn args(operation: &str, file_path: &str, line: f64, character: f64) -> LspToolArgs {
    LspToolArgs {
        operation: operation.to_owned(),
        file_path: file_path.to_owned(),
        line,
        character,
    }
}

#[test]
fn parses_the_four_operations_and_converts_to_zero_based() {
    for operation in LSP_OPERATIONS {
        let input = parse_lsp_args(&args(operation.as_str(), "a.ts", 3.0, 5.0)).expect("parse");
        assert_eq!(input.operation, operation);
        assert_eq!(
            input.position,
            LspPosition {
                line: 2,
                character: 4
            }
        );
    }
}

#[test]
fn rejects_unknown_operations_blank_paths_and_non_positive_coordinates() {
    let unknown = parse_lsp_args(&args("rename", "a.ts", 1.0, 1.0)).expect_err("operation");
    assert_eq!(unknown.code(), "INVALID_ARGS");
    assert!(unknown.to_string().contains("operation must be one of"));
    let blank = parse_lsp_args(&args("hover", "   ", 1.0, 1.0)).expect_err("blank");
    assert_eq!(
        blank.to_string(),
        "invalid arguments: file_path must be a non-empty string"
    );
    for (line, character, name) in [
        (0.0, 1.0, "line"),
        (1.0, 0.0, "character"),
        (1.5, 1.0, "line"),
    ] {
        let error = parse_lsp_args(&args("hover", "a.ts", line, character)).expect_err("coord");
        assert!(
            error
                .to_string()
                .contains(&format!("{name} must be a positive integer")),
            "{error}"
        );
    }
}

#[test]
fn relativizes_and_absolutizes_file_uris() {
    assert_eq!(
        render_uri("file:///home/u/proj/src/a.ts", WS_URI),
        "src/a.ts"
    );
    assert_eq!(
        render_uri("file:///home/u/other/lib/b.ts", WS_URI),
        "/home/u/other/lib/b.ts"
    );
    assert_eq!(render_uri(WS_URI, WS_URI), ".");
    assert_eq!(
        render_uri("file:///home/u/proj/..generated/a.ts", WS_URI),
        "..generated/a.ts"
    );
}

#[test]
fn renders_windows_and_unc_worlds_on_any_host() {
    assert_eq!(
        render_uri("file:///C:/WORKSPACE/src/a.ts", "file:///c:/workspace"),
        "src/a.ts"
    );
    assert_eq!(
        render_uri("file:///D:/lib/b.ts", "file:///C:/workspace"),
        "D:/lib/b.ts"
    );
    assert_eq!(
        render_uri(
            "file://server/share/workspace/a.ts",
            "file://server/share/workspace"
        ),
        "a.ts"
    );
    assert_eq!(
        render_uri(
            "file://SERVER/share/workspace/src/A.ts",
            "file://server/Share/Workspace"
        ),
        "src/A.ts"
    );
    assert_eq!(
        render_uri("file://other/share/b.ts", "file://server/share/workspace"),
        "//other/share/b.ts"
    );
    assert_eq!(
        render_uri("file:///D:/lib/a.ts", "file://server/share/workspace"),
        "D:/lib/a.ts"
    );
    assert_eq!(render_uri("file:///a.ts", "file://server/"), "/a.ts");
    assert_eq!(render_uri("file:///a.ts", "file:///"), "a.ts");
}

#[test]
fn keeps_backslashes_as_posix_filename_characters() {
    assert_eq!(
        render_uri("file:///home/u/proj/dir%5Cname/a.ts", WS_URI),
        "dir\\name/a.ts"
    );
}

#[test]
fn keeps_malformed_or_mismatched_uris_verbatim() {
    for (uri, workspace) in [
        ("file://[", WS_URI),
        ("file:///a.ts", "https://example.com/workspace"),
        ("file:///a.ts", "file:///bad%ZZ"),
        ("file:///C:/workspace/bad%5Cpath", "file:///C:/workspace"),
        ("file:///bad%2Fpath", WS_URI),
        ("file:///bad%00path", WS_URI),
    ] {
        assert_eq!(render_uri(uri, workspace), uri, "{uri} {workspace}");
    }
    assert_eq!(
        render_uri("file:///short", "file:///short/deeper"),
        "/short"
    );
    assert_eq!(render_uri("file:///", "file:///C:/workspace"), "/");
    assert_eq!(
        render_uri("untitled:Untitled-1", WS_URI),
        "untitled:Untitled-1"
    );
    assert_eq!(
        render_uri("jdt://contents/Foo.class", WS_URI),
        "jdt://contents/Foo.class"
    );
}

#[test]
fn formats_locations_grouped_and_capped() {
    assert_eq!(
        format_locations(&[], WS_URI, DEFAULT_MAX_LOCATIONS, DEFAULT_MAX_RESULT_CHARS),
        "No results."
    );
    let text = format_locations(
        &[
            location("file:///home/u/proj/a.ts", 0, 0),
            location("file:///home/u/proj/a.ts", 4, 2),
        ],
        WS_URI,
        DEFAULT_MAX_LOCATIONS,
        DEFAULT_MAX_RESULT_CHARS,
    );
    assert_eq!(text, "a.ts:1:1\na.ts:5:3");
    let many: Vec<LspLocation> = (0..5)
        .map(|line| location("file:///home/u/proj/a.ts", line, 0))
        .collect();
    let text = format_locations(&many, WS_URI, 2, DEFAULT_MAX_RESULT_CHARS);
    assert!(text.contains("a.ts:1:1"));
    assert!(text.contains("3 more locations omitted (limit 2)."));
    let text = format_locations(
        &[
            location("file:///home/u/proj/a.ts", 0, 0),
            location("file:///home/u/proj/a.ts", 1, 0),
        ],
        WS_URI,
        1,
        DEFAULT_MAX_RESULT_CHARS,
    );
    assert!(text.contains("1 more location omitted (limit 1)."));
    let huge = location(&format!("custom:{}", "x".repeat(1_000_000)), 0, 0);
    let text = format_locations(&[huge], WS_URI, 1, 80);
    assert_eq!(text.encode_utf16().count(), 80);
    assert!(text.contains("locations truncated"));
}

#[test]
fn formats_hovers_and_caps_the_complete_result() {
    assert_eq!(
        format_hover_result(None, DEFAULT_MAX_RESULT_CHARS),
        "No hover information."
    );
    assert_eq!(
        format_hover("```ts\nx: number\n```".to_owned(), DEFAULT_MAX_RESULT_CHARS),
        "```ts\nx: number\n```"
    );
    let text = format_hover("a".repeat(100), 60);
    assert_eq!(text.encode_utf16().count(), 60);
    assert!(text.contains("hover truncated (limit 60 characters)."));
    assert_eq!(format_hover("a".repeat(100), 10).encode_utf16().count(), 10);
}

#[test]
fn presents_a_generic_search_card() {
    assert_eq!(
        present_lsp_call(&args("findReferences", "a.ts", 3.0, 7.0)),
        GenericCallView {
            card: "generic",
            kind: "search",
            title: "LSP findReferences a.ts:3:7".to_owned(),
            locations: vec![PresentLocation {
                path: "a.ts".to_owned(),
                line: 3.0,
            }],
        }
    );
}

mod tool_tests {
    use crate::tool::{LSP_PROMPT_TEXT, LspTool, LspToolConfig};
    use async_trait::async_trait;
    use dsh_lsp::{
        LspError, LspHover, LspLocation, LspPosition, LspProvider, LspProviderQuery,
        LspQueryResult, LspRange, LspRegistry,
    };
    use dsh_tools::{Tool, ToolContext, ToolRegistry};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    struct Scripted {
        result: Result<LspQueryResult, LspError>,
    }

    #[async_trait]
    impl LspProvider for Scripted {
        fn id(&self) -> &str {
            "scripted"
        }

        fn extension_to_language(&self) -> &BTreeMap<String, String> {
            static EXTENSIONS: std::sync::LazyLock<BTreeMap<String, String>> =
                std::sync::LazyLock::new(|| {
                    BTreeMap::from([(".ts".to_owned(), "typescript".to_owned())])
                });
            &EXTENSIONS
        }

        async fn query(
            &self,
            _request: &LspProviderQuery,
            _cancellation: Option<&CancellationToken>,
        ) -> Result<LspQueryResult, LspError> {
            self.result.clone()
        }
    }

    fn locations() -> LspQueryResult {
        LspQueryResult::Locations {
            locations: vec![LspLocation {
                uri: "file:///ws/src/a.ts".to_owned(),
                range: LspRange {
                    start: LspPosition {
                        line: 4,
                        character: 2,
                    },
                    end: LspPosition {
                        line: 4,
                        character: 5,
                    },
                },
            }],
            resolved_workspace_uri: "file:///ws".to_owned(),
        }
    }

    fn make_tool(result: Result<LspQueryResult, LspError>) -> (LspTool, dsh_lsp::LspRegistration) {
        let registry = Arc::new(LspRegistry::new());
        let registration = registry
            .register_provider(Arc::new(Scripted { result }))
            .expect("register");
        (
            LspTool::new(registry, LspToolConfig::default()).expect("tool"),
            registration,
        )
    }

    fn args() -> serde_json::Value {
        json!({
            "operation": "goToDefinition",
            "file_path": "src/a.ts",
            "line": 5,
            "character": 3,
        })
    }

    #[tokio::test]
    async fn executes_a_locations_query() {
        let (tool, _registration) = make_tool(Ok(locations()));
        let output = tool
            .execute(&args(), &ToolContext::new("call", "/ws"))
            .await
            .expect("execute");
        assert_eq!(output.value["kind"], json!("locations"));
        assert_eq!(
            output.value["locations"][0]["uri"],
            json!("file:///ws/src/a.ts")
        );
        assert_eq!(
            output.value["locations"][0]["range"]["start"]["line"],
            json!(4)
        );
        assert_eq!(output.value["resolvedWorkspaceUri"], json!("file:///ws"));
        assert_eq!(output.content[0]["text"], json!("src/a.ts:5:3"));
    }

    #[tokio::test]
    async fn executes_a_hover_query() {
        let (tool, _registration) = make_tool(Ok(LspQueryResult::Hover {
            hover: Some(LspHover {
                contents: "# H".to_owned(),
                range: Some(LspRange {
                    start: LspPosition {
                        line: 0,
                        character: 0,
                    },
                    end: LspPosition {
                        line: 0,
                        character: 1,
                    },
                }),
            }),
        }));
        let output = tool
            .execute(
                &json!({"operation": "hover", "file_path": "a.ts", "line": 1, "character": 1}),
                &ToolContext::new("call", "/ws"),
            )
            .await
            .expect("execute");
        assert_eq!(output.value["kind"], json!("hover"));
        assert_eq!(output.value["hover"]["contents"], json!("# H"));
        assert_eq!(output.value["hover"]["range"]["end"]["character"], json!(1));
        assert_eq!(output.content[0]["text"], json!("# H"));
    }

    #[tokio::test]
    async fn rejects_invalid_arguments_and_provider_failures() {
        let (tool, _registration) = make_tool(Ok(locations()));
        let error = tool
            .execute(
                &json!({"operation": "rename", "file_path": "a.ts", "line": 1, "character": 1}),
                &ToolContext::new("call", "/ws"),
            )
            .await
            .expect_err("args");
        assert_eq!(error.code, "INVALID_ARGS");
        assert!(error.message.contains("operation must be one of"));

        let (tool, _registration) = make_tool(Err(LspError::unavailable("no provider")));
        let error = tool
            .execute(&args(), &ToolContext::new("call", "/ws"))
            .await
            .expect_err("provider");
        assert_eq!(error.code, "LSP_UNAVAILABLE");
        assert_eq!(error.message, "no provider");
    }

    #[test]
    fn validates_configuration_and_registers_with_its_schema() {
        let registry = Arc::new(LspRegistry::new());
        let invalid = LspToolConfig {
            max_locations: 0,
            ..LspToolConfig::default()
        };
        assert_eq!(
            LspTool::new(Arc::clone(&registry), invalid)
                .expect_err("cap")
                .code,
            "LSP_INVALID_CONFIG"
        );
        let invalid = LspToolConfig {
            timeout_ms: 0,
            ..LspToolConfig::default()
        };
        assert!(
            LspTool::new(Arc::clone(&registry), invalid)
                .expect_err("timer")
                .message
                .contains("timeoutMs")
        );
        let tool = LspTool::new(registry, LspToolConfig::default()).expect("tool");
        assert_eq!(tool.timeout_ms(), Some(60_000));
        assert!(!LSP_PROMPT_TEXT.is_empty());
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(tool)).expect("schema");
        assert_eq!(tools.names(), vec!["lsp".to_owned()]);
    }
}
