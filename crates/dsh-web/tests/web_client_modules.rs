//! Client-module boot protocol contract tests.
//!
//! Each test starts the real axum server on an ephemeral loopback port with a
//! temp `dist/` and speaks to it as the vendored shell does: it reads the
//! injected `__DSH_BOOT__` graph and the `__ModuleLoader__` facade out of the
//! served index, then requests the advertised combo, map, chunk, and package
//! asset URLs.

use dsh_web::{
    ClientIsolation, ClientModuleInventory, ClientModuleRow, ClientModuleSource, ClientModuleTable,
    ClientModuleTable as Table, ManifestClientModules, PLUGIN_ROUTE, PluginResponse, WebAuth,
    WebBootBatchPhase, WebServerConfig, WebServerHandle, start_server,
};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const MODULES: &str = "@deepseek-ai/dsh-client-modules";
const CHAT: &str = "@deepseek-ai/dsh-client-ui-chat";
const LAYOUT: &str = "@deepseek-ai/dsh-client-ui-layout";

const MODULES_BUNDLE: &str = "window.__ModuleLoader__.load({ id: \"@deepseek-ai/dsh-client-modules\", factory: () => ({ apply() {} }) })\n//# sourceMappingURL=client.js.map\n";
const CHAT_BUNDLE: &str = "window.__ModuleLoader__.load({ id: \"@deepseek-ai/dsh-client-ui-chat\", factory: () => ({ apply() {} }) })\n";
const LAYOUT_BUNDLE: &str = "window.__ModuleLoader__.load({ id: \"@deepseek-ai/dsh-client-ui-layout\", factory: () => ({ apply() {} }) })\n";

const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const SVG_BYTES: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

/// Write one file under `root`, creating its parents.
fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let target = root.join(path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&target, bytes).expect("write");
}

/// The manifest the fixture serves.
fn manifest() -> String {
    json!({
        "rows": [
            { "id": MODULES, "bundle": "pkg/modules/client.js", "rev": "modules-rev", "immediately": true },
            {
                "id": CHAT,
                "bundle": "pkg/chat/client.js",
                "rev": "chat-rev",
                "inject": [MODULES],
                "assets": "pkg/chat/assets",
            },
            {
                "id": LAYOUT,
                "bundle": "pkg/layout/client.js",
                "rev": "layout-rev",
                "external": [format!("{CHAT}/client")],
            },
        ],
    })
    .to_string()
}

/// A server over a dist directory carrying the three fixture packages.
struct Fixture {
    _dir: tempfile::TempDir,
    server: WebServerHandle,
}

async fn fixture() -> Fixture {
    fixture_with_manifest(&manifest()).await
}

async fn fixture_with_manifest(manifest: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head><title>t</title></head><body><div id=\"root\"></div></body></html>",
    );
    write(dir.path(), "client-modules.json", manifest);
    write(dir.path(), "pkg/modules/client.js", MODULES_BUNDLE);
    write(dir.path(), "pkg/chat/client.js", CHAT_BUNDLE);
    write(dir.path(), "pkg/layout/client.js", LAYOUT_BUNDLE);
    write(dir.path(), "pkg/chat/client.extra.js", "/* chunk */\n");
    write(dir.path(), "pkg/chat/client.node.js", "/* node */\n");
    write(dir.path(), "pkg/chat/assets/icons/a-abc123.png", PNG_BYTES);
    write(dir.path(), "pkg/chat/assets/logo.svg", SVG_BYTES);
    write(dir.path(), "pkg/chat/assets/notes.txt", "notes");
    let server = start_server(WebServerConfig::loopback(dir.path(), WebAuth::Anonymous))
        .await
        .expect("server");
    Fixture { _dir: dir, server }
}

/// The boot graph the served index injects.
async fn boot(server: &WebServerHandle) -> Value {
    let html = client()
        .get(server.entry_url())
        .send()
        .await
        .expect("index")
        .text()
        .await
        .expect("html");
    graph_of(&html)
}

fn graph_of(html: &str) -> Value {
    let marker = "globalThis[\"__DSH_BOOT__\"] = ";
    let start = html.find(marker).expect("boot global") + marker.len();
    let rest = &html[start..];
    let end = rest.find("</script>").expect("script end");
    serde_json::from_str(&rest[..end]).expect("boot graph is JSON")
}

fn text_of(value: &Value) -> String {
    value.as_str().expect("string").to_owned()
}

fn entries(graph: &Value) -> &Vec<Value> {
    graph["entries"].as_array().expect("entries")
}

fn batches(graph: &Value) -> &Vec<Value> {
    graph["batches"].as_array().expect("batches")
}

#[tokio::test]
async fn the_index_carries_the_facade_the_batches_and_the_graph() {
    let fixture = fixture().await;
    let html = client()
        .get(fixture.server.entry_url())
        .send()
        .await
        .expect("index")
        .text()
        .await
        .expect("html");

    // The facade is the oracle's queue text, byte for byte where it matters.
    assert!(html.contains("window.__ModuleLoader__={"));
    assert!(html.contains("mode:\"queue\""));
    assert!(html.contains(
        "throw new Error(\"client-modules: HTML did not preload @deepseek-ai/dsh-client-modules/client.js\")"
    ));
    assert!(html.contains(
        "throw new Error(\"client-modules: window.__ModuleLoader__.create called after module-system boot\")"
    ));

    let graph = graph_of(&html);
    let bootstrap_url = text_of(&batches(&graph)[0]["url"]).replace('&', "&amp;");
    let application_url = text_of(&batches(&graph)[1]["url"]).replace('&', "&amp;");

    // Rows are ordered: queue script, application preload, bootstrap script,
    // graph global, then the owner access baseline.
    let queue = html.find("window.__ModuleLoader__={").expect("queue");
    let preload = html
        .find("<link rel=\"preload\" as=\"script\" href=\"plugins/??")
        .expect("preload");
    let bootstrap = html
        .find(&format!("<script src=\"{bootstrap_url}\"></script>"))
        .expect("bootstrap script");
    let graph = html.find("globalThis[\"__DSH_BOOT__\"]").expect("graph");
    let access = html
        .find("globalThis[\"__DSH_REMOTE_ACCESS__\"]")
        .expect("access");
    assert!(queue < preload && preload < bootstrap && bootstrap < graph && graph < access);

    // The application batch preload names both application rows and their revs.
    assert!(html.contains(&format!(
        "<link rel=\"preload\" as=\"script\" href=\"{application_url}\">"
    )));

    // The boot-readiness tail still settles the deferred last.
    assert!(html.contains("globalThis.__DSH_BOOT_READY__ ??= Promise.withResolvers()"));
}

#[tokio::test]
async fn the_boot_graph_carries_ordered_entries_and_phase_batches() {
    let fixture = fixture().await;
    let graph = boot(&fixture.server).await;
    let mut keys = graph
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, vec!["batches", "entries", "release", "rev"]);
    assert_eq!(
        text_of(&graph["release"]["version"]),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(text_of(&graph["rev"]).len(), 12);

    let ids = entries(&graph)
        .iter()
        .map(|row| text_of(&row["id"]))
        .collect::<Vec<_>>();
    assert_eq!(ids, vec![MODULES, CHAT, LAYOUT]);

    let bootstrap = &entries(&graph)[0];
    assert_eq!(text_of(&bootstrap["rev"]), "modules-rev");
    assert_eq!(bootstrap["immediately"], json!(true));
    assert_eq!(
        text_of(&bootstrap["url"]),
        format!("plugins/??{MODULES}/client.js&rev=modules-rev")
    );
    // `inject` is carried on the chat row; `external` on layout.
    assert_eq!(entries(&graph)[1]["inject"], json!([MODULES]));
    assert_eq!(
        entries(&graph)[2]["external"],
        json!([format!("{CHAT}/client")])
    );

    let batches = batches(&graph);
    assert_eq!(batches.len(), 2);
    assert_eq!(text_of(&batches[0]["phase"]), "bootstrap");
    assert_eq!(batches[0]["entries"], json!([MODULES]));
    assert_eq!(
        text_of(&batches[0]["url"]),
        format!(
            "plugins/??{MODULES}/client.js&rev={}",
            text_of(&batches[0]["rev"])
        )
    );
    assert_eq!(text_of(&batches[1]["phase"]), "application");
    assert_eq!(batches[1]["entries"], json!([CHAT, LAYOUT]));
}

#[tokio::test]
async fn the_bundle_route_serves_the_combo_with_immutable_headers() {
    let fixture = fixture().await;
    let graph = boot(&fixture.server).await;
    let url = format!(
        "{}/{}",
        fixture.server.url(),
        text_of(&batches(&graph)[1]["url"])
    );
    let response = client().get(&url).send().await.expect("bundle");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    let body = response.text().await.expect("body");
    // Both factories, in graph order, each followed by the combo separator.
    assert!(body.contains("id: \"@deepseek-ai/dsh-client-ui-chat\""));
    assert!(body.contains("id: \"@deepseek-ai/dsh-client-ui-layout\""));
    assert!(body.find(CHAT).expect("chat") < body.find(LAYOUT).expect("layout"));
    assert!(body.contains(";\n"));
    // The map reference is the document-relative combo query of the map route.
    assert!(body.contains("//# sourceMappingURL=??"));
    assert!(body.contains("client.js.map&rev="));
    // The bundle's own source-map trailer was stripped before composing.
    assert_eq!(body.matches("sourceMappingURL").count(), 1);
}

#[tokio::test]
async fn head_answers_headers_without_a_body_and_other_methods_are_405() {
    let fixture = fixture().await;
    let graph = boot(&fixture.server).await;
    let url = format!(
        "{}/{}",
        fixture.server.url(),
        text_of(&batches(&graph)[0]["url"])
    );
    let response = client().head(&url).send().await.expect("head");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/javascript; charset=utf-8")
    );
    assert!(response.bytes().await.expect("body").is_empty());

    let response = client().post(&url).send().await.expect("post");
    assert_eq!(response.status(), 405);
    assert_eq!(
        response
            .headers()
            .get("allow")
            .and_then(|value| value.to_str().ok()),
        Some("GET, HEAD")
    );
    assert!(response.bytes().await.expect("body").is_empty());
}

#[tokio::test]
async fn an_unadvertised_revision_is_404_instead_of_newer_bytes() {
    let fixture = fixture().await;
    let graph = boot(&fixture.server).await;
    let batch = &batches(&graph)[0];
    let url = format!("{}/{}", fixture.server.url(), text_of(&batch["url"]));
    let rev = text_of(&batch["rev"]);
    let stale = url.replace(&format!("rev={rev}"), "rev=stale000000");
    assert_ne!(stale, url);
    assert_eq!(
        client().get(&stale).send().await.expect("stale").status(),
        404
    );
    // An unknown path under the prefix is 404 too, and never the index.
    let unknown = format!(
        "{}/plugins/??@scope/pkg/client.js&rev=abc",
        fixture.server.url()
    );
    assert_eq!(
        client()
            .get(&unknown)
            .send()
            .await
            .expect("unknown")
            .status(),
        404
    );
    let bare = format!("{}{PLUGIN_ROUTE}/", fixture.server.url());
    assert_eq!(
        client().get(&bare).send().await.expect("bare").status(),
        404
    );
}

#[tokio::test]
async fn the_combo_map_is_an_identity_indexed_source_map() {
    let fixture = fixture().await;
    let graph = boot(&fixture.server).await;
    let batch = &batches(&graph)[1];
    // The map route is the same ordered combo list with every entry's map name.
    let maps = batch["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|id| format!("{}/client.js.map", text_of(id)))
        .collect::<Vec<_>>()
        .join(",");
    let map_url = format!(
        "{}{PLUGIN_ROUTE}/??{maps}&rev={}",
        fixture.server.url(),
        text_of(&batch["rev"])
    );
    let response = client().get(&map_url).send().await.expect("map");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json; charset=utf-8")
    );
    let map: Value = response.json().await.expect("map json");
    assert_eq!(map["version"], json!(3));
    assert_eq!(map["file"], json!("client.js"));
    let sections = map["sections"].as_array().expect("sections");
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0]["offset"]["line"], json!(0));
    assert_eq!(sections[1]["offset"]["line"], json!(2));
    assert_eq!(
        sections[0]["map"]["sources"][0],
        json!(format!("/plugins/{CHAT}/client.js"))
    );
}

#[tokio::test]
async fn package_local_chunks_serve_only_their_exact_current_revision() {
    let fixture = fixture().await;
    let chat_rev = "chat-rev";
    let chunk = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/client.extra.js?rev={chat_rev}",
        fixture.server.url()
    );
    let response = client().get(&chunk).send().await.expect("chunk");
    assert_eq!(response.status(), 200);
    let body = response.text().await.expect("chunk body");
    assert_eq!(
        body,
        "/* chunk */\n;\n//# sourceMappingURL=client.extra.js.map?rev=chat-rev\n"
    );

    let map = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/client.extra.js.map?rev={chat_rev}",
        fixture.server.url()
    );
    let response = client().get(&map).send().await.expect("chunk map");
    assert_eq!(response.status(), 200);
    let value: Value = response.json().await.expect("chunk map json");
    assert_eq!(value["file"], json!("client.extra.js"));

    let stale = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/client.extra.js?rev=stale000000",
        fixture.server.url()
    );
    assert_eq!(
        client().get(&stale).send().await.expect("stale").status(),
        404
    );
    // The Node Client entry is never served as a browser factory script.
    let node = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/client.node.js?rev={chat_rev}",
        fixture.server.url()
    );
    assert_eq!(
        client().get(&node).send().await.expect("node").status(),
        404
    );
}

#[tokio::test]
async fn package_assets_carry_the_path_etag_and_media_type() {
    let fixture = fixture().await;
    let png = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/assets/icons/a-abc123.png",
        fixture.server.url()
    );
    let response = client().get(&png).send().await.expect("png");
    assert_eq!(response.status(), 200);
    let headers = response.headers().clone();
    assert_eq!(
        headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        headers
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(
        headers.get("etag").and_then(|value| value.to_str().ok()),
        Some("\"icons/a-abc123.png\"")
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(response.bytes().await.expect("bytes").as_ref(), PNG_BYTES);

    // A matching entity tag answers 304 without body; HEAD carries headers only.
    let response = client()
        .get(&png)
        .header("if-none-match", "\"icons/a-abc123.png\"")
        .send()
        .await
        .expect("304");
    assert_eq!(response.status(), 304);
    assert!(response.bytes().await.expect("body").is_empty());

    // SVG carries the script-none policy so a directly opened document runs no script.
    let svg = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/assets/logo.svg",
        fixture.server.url()
    );
    let response = client().get(&svg).send().await.expect("svg");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some("script-src 'none'")
    );

    // A percent-encoded path resolves to the same file, while the entity tag
    // stays the request path.
    let encoded = format!(
        "{}{PLUGIN_ROUTE}/{CHAT}/assets/icons/a-abc123%2Epng",
        fixture.server.url()
    );
    let response = client().get(&encoded).send().await.expect("encoded");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok()),
        Some("\"icons/a-abc123%2Epng\"")
    );

    // An unsupported media type, a missing file, and a traversal answer 404.
    for path in [
        format!("{PLUGIN_ROUTE}/{CHAT}/assets/notes.txt"),
        format!("{PLUGIN_ROUTE}/{CHAT}/assets/icons/missing.png"),
        format!("{PLUGIN_ROUTE}/{CHAT}/assets/../client.js"),
        format!("{PLUGIN_ROUTE}/{CHAT}/assets/icons/a-abc123.png%23x"),
        format!("{PLUGIN_ROUTE}/{CHAT}/assets/"),
        format!("{PLUGIN_ROUTE}/unknown-package/assets/a.png"),
    ] {
        let response = client()
            .get(format!("{}{path}", fixture.server.url()))
            .send()
            .await
            .expect("asset");
        assert_eq!(response.status(), 404, "{path}");
    }
    // A package without an assets root answers 404 for its asset paths.
    let layout = format!(
        "{}{PLUGIN_ROUTE}/{LAYOUT}/assets/a.png",
        fixture.server.url()
    );
    assert_eq!(
        client().get(&layout).send().await.expect("layout").status(),
        404
    );
    // Other methods are refused before matching.
    let response = client().post(&png).send().await.expect("post asset");
    assert_eq!(response.status(), 405);
    assert_eq!(
        response
            .headers()
            .get("allow")
            .and_then(|value| value.to_str().ok()),
        Some("GET, HEAD")
    );
}

#[tokio::test]
async fn the_plugin_route_is_anonymous_while_the_document_is_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head></head><body>app</body></html>",
    );
    write(dir.path(), "pkg/modules/client.js", MODULES_BUNDLE);
    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [
            { "id": MODULES, "bundle": "pkg/modules/client.js", "rev": "modules-rev", "immediately": true },
        ]})
        .to_string(),
    );
    let server = start_server(WebServerConfig::loopback(
        dir.path(),
        WebAuth::LaunchToken("launch".to_owned()),
    ))
    .await
    .expect("server");
    // The document needs the launch token.
    assert_eq!(
        client()
            .get(format!("{}/", server.url()))
            .send()
            .await
            .expect("document")
            .status(),
        401
    );
    // The advertised bundle does not.
    let bundle = format!(
        "{}{PLUGIN_ROUTE}/??{MODULES}/client.js&rev=modules-rev",
        server.url()
    );
    assert_eq!(
        client().get(&bundle).send().await.expect("bundle").status(),
        200
    );
}

#[tokio::test]
async fn a_host_without_rows_still_serves_the_facade_over_the_empty_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head></head><body>app</body></html>",
    );
    let server = start_server(WebServerConfig::loopback(dir.path(), WebAuth::Anonymous))
        .await
        .expect("server");
    let html = client()
        .get(server.url())
        .send()
        .await
        .expect("index")
        .text()
        .await
        .expect("html");
    assert!(html.contains("window.__ModuleLoader__={"));
    let graph = graph_of(&html);
    assert_eq!(graph["entries"], json!([]));
    assert_eq!(graph["batches"], json!([]));
    assert!(graph["release"]["version"].is_string());
    assert_eq!(
        client()
            .get(format!(
                "{}{PLUGIN_ROUTE}/??@scope/pkg/client.js&rev=abc",
                server.url()
            ))
            .send()
            .await
            .expect("unknown")
            .status(),
        404
    );
}

#[tokio::test]
async fn rows_without_a_pinned_revision_get_a_twelve_hex_artifact_revision() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head></head><body>app</body></html>",
    );
    write(dir.path(), "pkg/chat/client.js", CHAT_BUNDLE);
    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [{ "id": CHAT, "bundle": "pkg/chat/client.js" }]}).to_string(),
    );
    let server = start_server(WebServerConfig::loopback(dir.path(), WebAuth::Anonymous))
        .await
        .expect("server");
    let graph = boot(&server).await;
    let rev = text_of(&entries(&graph)[0]["rev"]);
    assert_eq!(rev.len(), 12);
    assert!(rev.chars().all(|character| character.is_ascii_hexdigit()));
    // The advertised combo answers at exactly that revision.
    let bundle = format!(
        "{}{PLUGIN_ROUTE}/??{CHAT}/client.js&rev={rev}",
        server.url()
    );
    assert_eq!(
        client().get(&bundle).send().await.expect("bundle").status(),
        200
    );
}

#[tokio::test]
async fn a_missing_bundle_fails_the_host_loud() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head></head><body>app</body></html>",
    );
    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [{ "id": CHAT, "bundle": "pkg/chat/client.js", "rev": "chat-rev" }]})
            .to_string(),
    );
    let error = match start_server(WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)).await
    {
        Ok(server) => {
            server.shutdown().await;
            panic!("a missing client bundle must fail the host");
        }
        Err(error) => error,
    };
    assert_eq!(
        error,
        format!(
            "client-modules: client bundle not found; run `pnpm run build` before launch:\n  package: {CHAT}\n  path: {}",
            dir.path().join("pkg/chat/client.js").display()
        )
    );
}

#[tokio::test]
async fn the_configuration_source_overrides_the_manifest() {
    struct Inventory(Vec<ClientModuleRow>);

    impl ClientModuleSource for Inventory {
        fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
            Ok(self.0.clone())
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "index.html",
        "<html><head></head><body>app</body></html>",
    );
    write(dir.path(), "pkg/modules/client.js", MODULES_BUNDLE);
    // A manifest beside the document is ignored when a source is configured.
    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [{ "id": "ignored", "bundle": "missing.js", "rev": "x" }]}).to_string(),
    );
    // This is the shape the plugin-bridge inventory feeds: id/inject/external/
    // immediately, with the built artifact and revision attached.
    let rows = vec![ClientModuleRow::from_inventory(
        ClientModuleInventory {
            id: MODULES.to_owned(),
            inject: Vec::new(),
            external: Vec::new(),
            immediately: true,
        },
        dir.path().join("pkg/modules/client.js"),
        "modules-rev",
        None,
    )];
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_client_modules(Arc::new(Inventory(rows))),
    )
    .await
    .expect("server");
    let graph = boot(&server).await;
    assert_eq!(entries(&graph).len(), 1);
    assert_eq!(text_of(&entries(&graph)[0]["id"]), MODULES);
    assert_eq!(text_of(&batches(&graph)[0]["phase"]), "bootstrap");
}

#[test]
fn the_table_rejects_duplicate_rows_self_requests_and_cycles() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.js", "a");
    let bundle = dir.path().join("a.js");
    let row = |id: &str, external: Vec<&str>| ClientModuleRow {
        id: id.to_owned(),
        bundle: bundle.clone(),
        rev: "rev".to_owned(),
        inject: Vec::new(),
        external: external.into_iter().map(str::to_owned).collect(),
        immediately: false,
        isolation: None,
        assets: None,
    };
    let error = ClientModuleTable::build(None, vec![row("a", Vec::new()), row("a", Vec::new())])
        .expect_err("duplicate");
    assert_eq!(error, "client-modules: duplicate client-module row \"a\"");
    let error = ClientModuleTable::build(None, vec![row("a", vec!["a/client"])]).expect_err("self");
    assert!(
        error.starts_with(
            "client-modules: \"a\" requests module \"a/client\" that it answers itself"
        )
    );
    let error = ClientModuleTable::build(None, vec![row("a", vec!["b"]), row("b", vec!["a"])])
        .expect_err("cycle");
    assert!(error.starts_with("client-modules: module graph cycle a -> b -> a"));
    // A stage-one row cannot isolate its scripts.
    let mut isolated = row(MODULES, Vec::new());
    isolated.immediately = true;
    isolated.isolation = Some(ClientIsolation::Script);
    let error = ClientModuleTable::build(None, vec![isolated]).expect_err("isolation");
    assert_eq!(
        error,
        format!(
            "client-modules: {MODULES} is a stage-one (immediately) row and cannot isolate its scripts"
        )
    );
}

#[test]
fn the_manifest_source_reports_malformed_documents() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "client-modules.json", "{ not json");
    let error = ManifestClientModules::new(dir.path().join("client-modules.json"))
        .rows()
        .expect_err("malformed");
    assert!(error.starts_with("client-modules: "));
    assert!(error.contains("client-modules.json"));

    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [{ "id": "", "bundle": "a.js" }]}).to_string(),
    );
    let error = ManifestClientModules::new(dir.path().join("client-modules.json"))
        .rows()
        .expect_err("empty id");
    assert!(error.ends_with("a row must carry a non-empty id"));

    // An unknown member is a malformed declaration, not a silent drop.
    write(
        dir.path(),
        "client-modules.json",
        json!({"rows": [{ "id": "a", "bundle": "a.js", "unknown": 1 }]}).to_string(),
    );
    assert!(
        ManifestClientModules::new(dir.path().join("client-modules.json"))
            .rows()
            .is_err()
    );
}

#[test]
fn empty_tables_and_plugin_responses_are_constructible() {
    let table = Table::empty(None);
    assert!(table.graph().entries.is_empty());
    assert!(table.entry_url(MODULES).is_none());
    let answer = PluginResponse::not_found();
    assert_eq!(answer.status, 404);
    assert_eq!(PluginResponse::method_not_allowed().status, 405);
    assert_eq!(WebBootBatchPhase::Bootstrap.as_str(), "bootstrap");
}
