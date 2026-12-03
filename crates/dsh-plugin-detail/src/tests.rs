use super::*;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[test]
fn joins_and_ranks_readme_names() {
    assert_eq!(join_path("", "README.md"), "README.md");
    assert_eq!(join_path("docs", "README.md"), "docs/README.md");
    let names = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        readme_name(&names(&["README.md", "readme.md", "Readme.md"])),
        Some("README.md".to_owned())
    );
    assert_eq!(
        readme_name(&names(&["README.markdown", "README.md"])),
        Some("README.md".to_owned())
    );
    assert_eq!(
        readme_name(&names(&["README", "docs"])),
        Some("README".to_owned())
    );
    assert_eq!(
        readme_name(&names(&["readme.MD", "other.md"])),
        Some("readme.MD".to_owned())
    );
    assert_eq!(readme_name(&names(&["other.md"])), None);
}

fn write(path: &std::path::Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, bytes).expect("write");
}

#[tokio::test]
async fn reads_local_files_inside_the_root_and_refuses_escapes_and_oversize() {
    let root = tempfile::tempdir().expect("root");
    write(&root.path().join("a/b.txt"), b"hello");
    write(&root.path().join("README.md"), b"# readme");
    write(&root.path().join("docs/README.markdown"), b"# docs");
    write(&root.path().join("big.txt"), b"12345");
    let files = local_files(root.path(), "1.0.0");
    assert_eq!(
        files.read("a/b.txt", 10, None).await.expect("read"),
        Some(b"hello".to_vec())
    );
    assert_eq!(
        files
            .read("a/../a/b.txt", 10, None)
            .await
            .expect("traversal"),
        None
    );
    assert_eq!(
        files.read("missing.txt", 10, None).await.expect("missing"),
        None
    );
    let error = files.read("big.txt", 4, None).await.expect_err("large");
    assert_eq!(error.reason, DetailFailureReason::TooLarge);
    assert!(error.message.contains("big.txt exceeds 4 bytes"));
    assert_eq!(
        files.readme("", 100, None).await.expect("readme"),
        Some(FoundFile {
            path: "README.md".to_owned(),
            bytes: b"# readme".to_vec(),
        })
    );
    assert_eq!(
        files.readme("docs", 100, None).await.expect("docs"),
        Some(FoundFile {
            path: "docs/README.markdown".to_owned(),
            bytes: b"# docs".to_vec(),
        })
    );
    assert_eq!(
        files.readme("absent", 100, None).await.expect("absent"),
        None
    );
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_a_symlink_that_leaves_the_root() {
    let root = tempfile::tempdir().expect("root");
    let outside = tempfile::tempdir().expect("outside");
    write(&outside.path().join("secret.txt"), b"secret");
    std::os::unix::fs::symlink(outside.path(), root.path().join("link")).expect("symlink");
    let files = local_files(root.path(), "1");
    assert_eq!(
        files
            .read("link/secret.txt", 100, None)
            .await
            .expect("escape"),
        None
    );
}

#[test]
fn orders_sources_and_encodes_each_path_segment() {
    let configured = [
        NpmFileSource::Npmmirror,
        NpmFileSource::Jsdelivr,
        NpmFileSource::Unpkg,
    ];
    assert_eq!(
        npm_file_source_order(
            &configured,
            &[NpmFileSource::Unpkg, NpmFileSource::Jsdelivr]
        ),
        vec![
            NpmFileSource::Unpkg,
            NpmFileSource::Jsdelivr,
            NpmFileSource::Npmmirror
        ]
    );
    assert_eq!(encode_path("a b/c#d"), "a%20b/c%23d");
    assert_eq!(encode_path("!~*'()"), "!~*'()");
    assert_eq!(encode_path("é/中"), "%C3%A9/%E4%B8%AD");
}

struct FakeFetcher {
    responses: Mutex<VecDeque<Result<Vec<u8>, DetailFetchError>>>,
    urls: Mutex<Vec<String>>,
}

impl FakeFetcher {
    fn new(responses: Vec<Result<Vec<u8>, DetailFetchError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            urls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl DetailFetcher for FakeFetcher {
    async fn get(
        &self,
        url: &str,
        _max_bytes: usize,
        _timeout_ms: u64,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, DetailFetchError> {
        self.urls.lock().expect("urls").push(url.to_owned());
        self.responses
            .lock()
            .expect("responses")
            .pop_front()
            .unwrap_or(Err(DetailFetchError::Network("unscripted".to_owned())))
    }
}

#[tokio::test]
async fn asks_npm_cdns_in_order_and_falls_through_on_failures() {
    let fetcher = FakeFetcher::new(vec![
        Err(DetailFetchError::Status(404)),
        Err(DetailFetchError::Network("cdn down".to_owned())),
        Ok(b"ok".to_vec()),
        Err(DetailFetchError::Network("one".to_owned())),
        Err(DetailFetchError::Network("two".to_owned())),
        Err(DetailFetchError::Network("three".to_owned())),
        Err(DetailFetchError::TooLarge),
    ]);
    let files = npm_files(
        "@scope/pkg",
        "1.0.0",
        default_npm_sources(),
        fetcher.clone(),
        500,
    );
    assert_eq!(files.read("a b.txt", 10, None).await.expect("404"), None);
    assert_eq!(
        files.read("a b.txt", 10, None).await.expect("fallback"),
        Some(b"ok".to_vec())
    );
    let error = files.read("a b.txt", 10, None).await.expect_err("network");
    assert_eq!(error.reason, DetailFailureReason::Network);
    assert!(error.message.contains("one") && error.message.contains("two"));
    let error = files.read("a b.txt", 10, None).await.expect_err("large");
    assert_eq!(error.reason, DetailFailureReason::TooLarge);
    let urls = fetcher.urls.lock().expect("urls").clone();
    assert_eq!(
        urls[0],
        "https://cdn.jsdelivr.net/npm/@scope/pkg@1.0.0/a%20b.txt"
    );
    assert_eq!(urls[2], "https://unpkg.com/@scope/pkg@1.0.0/a%20b.txt");
}

#[tokio::test]
async fn reads_the_first_readme_a_cdn_serves() {
    let fetcher = FakeFetcher::new(vec![
        Err(DetailFetchError::Status(404)),
        Ok(b"# readme".to_vec()),
    ]);
    let files = npm_files("pkg", "1.0.0", default_npm_sources(), fetcher.clone(), 500);
    assert_eq!(
        files.readme("", 100, None).await.expect("readme"),
        Some(FoundFile {
            path: "readme.md".to_owned(),
            bytes: b"# readme".to_vec(),
        })
    );
    assert!(fetcher.urls.lock().expect("urls")[0].ends_with("/README.md"));
    assert!(fetcher.urls.lock().expect("urls")[1].ends_with("/readme.md"));
}

use crate::document::{
    DetailImageOutcome, PackageDocument, PackageDocumentOrigin, ResolvedImage,
    detail_failure_status, detail_image, detail_image_response, language_chain, markdown_of,
    read_package_document,
};
use crate::files::{DetailFiles, FoundFile, readme_name};
use serde_json::json;
use std::collections::BTreeMap;

struct Memory {
    contents: BTreeMap<String, String>,
    reads: Mutex<Vec<String>>,
}

impl Memory {
    fn new(entries: &[(&str, &str)]) -> Self {
        Self {
            contents: entries
                .iter()
                .map(|(path, body)| ((*path).to_owned(), (*body).to_owned()))
                .collect(),
            reads: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl DetailFiles for Memory {
    fn key(&self) -> &str {
        "memory"
    }

    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        self.reads.lock().expect("reads").push(path.to_owned());
        let Some(value) = self.contents.get(path) else {
            return Ok(None);
        };
        if value.len() > max_bytes {
            return Err(DetailFailure::new(DetailFailureReason::TooLarge, path));
        }
        Ok(Some(value.as_bytes().to_vec()))
    }

    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let names: Vec<String> = self
            .contents
            .keys()
            .filter(|path| path.starts_with(&prefix))
            .map(|path| path[prefix.len()..].to_owned())
            .collect();
        let Some(name) = readme_name(&names) else {
            return Ok(None);
        };
        let path = format!("{prefix}{name}");
        Ok(self
            .read(&path, max_bytes, cancellation)
            .await?
            .map(|bytes| FoundFile { path, bytes }))
    }
}

fn readme(body: &str) -> Vec<u8> {
    body.as_bytes().to_vec()
}

#[test]
fn derives_language_chains_and_decodes_markdown() {
    assert_eq!(
        language_chain("zh-Hans-CN").expect("chain"),
        ["zh-hans-cn", "zh-hans", "zh", "en"]
    );
    assert_eq!(language_chain("en-US").expect("chain"), ["en-us", "en"]);
    assert_eq!(language_chain("en").expect("chain"), ["en"]);
    assert!(language_chain("../x").is_err());
    assert_eq!(
        markdown_of(&readme(
            "\u{FEFF}---\ntitle: x\n---\n# A\n\n---\nkept: rule\n---\n"
        )),
        "# A\n\n---\nkept: rule\n---\n"
    );
    assert_eq!(markdown_of(b"---\r\nk: v\r\n---"), "");
    assert_eq!(markdown_of(b"# B"), "# B");
}

#[tokio::test]
async fn reads_the_locale_document_first_and_falls_back_through_languages() {
    let files = Memory::new(&[
        ("locale/zh.json", r#"{"meta":{"title":"no detail"}}"#),
        ("locale/en.json", r#"{"meta":{"detail":"guide/DETAIL.md"}}"#),
        (
            "locale/zh-CN.json",
            r#"{"meta":{"detail":"guide/详情.md"}}"#,
        ),
        ("guide/DETAIL.md", "# Detail"),
        ("guide/详情.md", "# 详情"),
        ("README.md", "# Readme"),
    ]);
    assert_eq!(
        read_package_document(&files, "", &["zh".to_owned(), "en".to_owned()], 100, None)
            .await
            .expect("doc"),
        Some(PackageDocument {
            origin: PackageDocumentOrigin::Locale,
            path: "guide/DETAIL.md".to_owned(),
            markdown: "# Detail".to_owned(),
        })
    );
    assert_eq!(
        read_package_document(
            &files,
            "",
            &language_chain("zh-CN").expect("chain"),
            100,
            None
        )
        .await
        .expect("doc")
        .expect("present")
        .markdown,
        "# 详情"
    );
    assert!(
        files
            .reads
            .lock()
            .expect("reads")
            .iter()
            .any(|path| path == "locale/zh-cn.json")
    );
    let _ = read_package_document(
        &files,
        "",
        &language_chain("zh-Hant").expect("chain"),
        100,
        None,
    )
    .await;
    assert!(
        !files
            .reads
            .lock()
            .expect("reads")
            .iter()
            .any(|path| path == "locale/zh-HANT.json")
    );

    let missing = Memory::new(&[("locale/en.json", r#"{"meta":{"detail":"GONE.md"}}"#)]);
    let error = read_package_document(&missing, "", &["en".to_owned()], 100, None)
        .await
        .expect_err("missing");
    assert_eq!(error.reason, DetailFailureReason::Invalid);
    assert!(error.message.contains("GONE.md"));
}

#[tokio::test]
async fn reports_malformed_locales_and_invalid_detail_paths_and_falls_back_to_the_readme() {
    let read = |entries: &[(&str, &str)]| {
        let files = Memory::new(entries);
        async move { read_package_document(&files, "pkg", &["en".to_owned()], 100, None).await }
    };
    let error = read(&[("pkg/locale/en.json", "{")])
        .await
        .expect_err("json");
    assert_eq!(error.reason, DetailFailureReason::Invalid);
    assert!(error.message.contains("pkg/locale/en.json"));

    for (detail, rule) in [
        (
            json!(r#"/README.md"#),
            "must be a relative path inside the package",
        ),
        (
            json!(r#"../x.md"#),
            "must be a relative path inside the package",
        ),
        (
            json!(r#"guide/./x.md"#),
            "must be a relative path inside the package",
        ),
        (
            json!(r#"guide//x.md"#),
            "must be a relative path inside the package",
        ),
        (
            json!(r#"guide\x.md"#),
            "must be a relative path inside the package",
        ),
        (
            json!(r#"https://example.com/x.md"#),
            "must be a relative path inside the package",
        ),
        (json!(r#"README.txt"#), "must name a Markdown file"),
        (json!(" "), "must be a non-empty string"),
        (json!(7), "must be a non-empty string"),
    ] {
        let body = format!(r#"{{"meta":{{"detail":{detail}}}}}"#);
        let error = read(&[("pkg/locale/en.json", &body)])
            .await
            .expect_err("invalid");
        assert_eq!(error.reason, DetailFailureReason::Invalid);
        assert!(
            error.message.contains(&format!("meta.detail {rule}")),
            "{}",
            error.message
        );
    }

    assert_eq!(
        read(&[("pkg/locale/en.json", "null"), ("pkg/README", "plain")])
            .await
            .expect("readme"),
        Some(PackageDocument {
            origin: PackageDocumentOrigin::Readme,
            path: "pkg/README".to_owned(),
            markdown: "plain".to_owned(),
        })
    );
    assert_eq!(
        read(&[("pkg/locale/en.json", r#"{"meta":"x"}"#)])
            .await
            .expect("none"),
        None
    );
    assert_eq!(
        read(&[
            ("pkg/locale/en.json", r#"{"meta":{"detail":"D.markdown"}}"#),
            ("pkg/D.markdown", "# D"),
        ])
        .await
        .expect("markdown")
        .expect("present")
        .markdown,
        "# D"
    );
}

#[test]
fn resolves_image_destinations_beside_a_document() {
    assert_eq!(
        detail_image("guide/DETAIL.md", "img/a.png?raw=1#x"),
        Some(ResolvedImage {
            path: "guide/img/a.png".to_owned(),
            media_type: "image/png".to_owned(),
        })
    );
    assert_eq!(
        detail_image("guide/DETAIL.md", "/logo.SVG"),
        Some(ResolvedImage {
            path: "logo.SVG".to_owned(),
            media_type: "image/svg+xml".to_owned(),
        })
    );
    assert_eq!(
        detail_image("guide/DETAIL.md", "./a%20b.webp"),
        Some(ResolvedImage {
            path: "guide/a b.webp".to_owned(),
            media_type: "image/webp".to_owned(),
        })
    );
    assert_eq!(
        detail_image("README.md", "b.jpeg"),
        Some(ResolvedImage {
            path: "b.jpeg".to_owned(),
            media_type: "image/jpeg".to_owned(),
        })
    );
    for destination in [
        "../../etc/passwd.png",
        "..",
        "/",
        "//x.png",
        "notes.txt",
        "img\\a.png",
        "%E0%A4%A.png",
        "a\0.png",
    ] {
        assert_eq!(
            detail_image("guide/DETAIL.md", destination),
            None,
            "{destination}"
        );
    }
}

#[test]
fn maps_image_route_responses_and_statuses() {
    let image = detail_image_response(
        DetailImageOutcome::Image(&crate::DetailImage {
            bytes: b"x".to_vec(),
            media_type: "image/png".to_owned(),
        }),
        "public, max-age=60",
    );
    assert_eq!(image.status, 200);
    assert_eq!(image.body, b"x");
    assert_eq!(image.content_type, "image/png");
    assert_eq!(image.cache_control, "public, max-age=60");
    assert_eq!(image.x_content_type_options, "nosniff");
    assert_eq!(
        image.content_security_policy,
        "sandbox; default-src 'none'; style-src 'unsafe-inline'"
    );
    let missing = detail_image_response(DetailImageOutcome::Missing, "public");
    assert_eq!(
        (missing.status, missing.body.as_slice()),
        (404, b"not found".as_slice())
    );
    assert_eq!(missing.cache_control, "no-store");
    let failure = detail_image_response(
        DetailImageOutcome::Failure(DetailFailureReason::TooLarge),
        "public",
    );
    assert_eq!(failure.status, 413);
    assert_eq!(failure.body, b"too-large");
    for (reason, status) in [
        (DetailFailureReason::Network, 502),
        (DetailFailureReason::Denied, 403),
        (DetailFailureReason::GitUnavailable, 503),
        (DetailFailureReason::Invalid, 400),
    ] {
        assert_eq!(detail_failure_status(reason), status);
    }
}

use crate::http::HttpDetailFetcher;
use axum::{
    Router,
    http::{HeaderValue, StatusCode, header},
    routing::get,
};
use std::time::Duration;
use tokio::net::TcpListener;

fn found(location: &'static str) -> axum::response::Response {
    let mut response = axum::response::Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static(location));
    response
}

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    (format!("http://{address}"), handle)
}

fn fetcher() -> HttpDetailFetcher {
    HttpDetailFetcher::from_client(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("client"),
    )
}

#[tokio::test]
async fn reads_bodies_and_follows_same_origin_redirects() {
    let router = Router::new()
        .route("/ok", get(|| async { "hello" }))
        .route("/final", get(|| async { "done" }))
        .route("/redirect", get(|| async { found("/final") }))
        .route(
            "/cross",
            get(|| async { found("http://example.invalid/x") }),
        )
        .route("/loop", get(|| async { found("/loop") }))
        .route("/status", get(|| async { (StatusCode::NOT_FOUND, "no") }));
    let (base, server) = serve(router).await;
    let fetcher = fetcher();
    assert_eq!(
        fetcher
            .get(&format!("{base}/ok"), 100, 1_000, None)
            .await
            .expect("ok"),
        b"hello"
    );
    assert_eq!(
        fetcher
            .get(&format!("{base}/redirect"), 100, 1_000, None)
            .await
            .expect("redirect"),
        b"done"
    );
    assert_eq!(
        fetcher
            .get(&format!("{base}/cross"), 100, 1_000, None)
            .await,
        Err(crate::DetailFetchError::Status(302))
    );
    assert_eq!(
        fetcher.get(&format!("{base}/loop"), 100, 1_000, None).await,
        Err(crate::DetailFetchError::Status(302))
    );
    assert_eq!(
        fetcher
            .get(&format!("{base}/status"), 100, 1_000, None)
            .await,
        Err(crate::DetailFetchError::Status(404))
    );
    server.abort();
}

#[tokio::test]
async fn refuses_oversized_bodies_times_out_and_honors_cancellation() {
    let router = Router::new()
        .route("/big", get(|| async { "x".repeat(100) }))
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                "late"
            }),
        );
    let (base, server) = serve(router).await;
    let fetcher = fetcher();
    assert_eq!(
        fetcher.get(&format!("{base}/big"), 10, 1_000, None).await,
        Err(crate::DetailFetchError::TooLarge)
    );
    let timeout = fetcher
        .get(&format!("{base}/slow"), 100, 10, None)
        .await
        .expect_err("timeout");
    assert!(
        matches!(timeout, crate::DetailFetchError::Network(message) if message.contains("timed out"))
    );
    let token = CancellationToken::new();
    token.cancel();
    assert_eq!(
        fetcher
            .get(&format!("{base}/big"), 100, 1_000, Some(&token))
            .await,
        Err(crate::DetailFetchError::Cancelled)
    );
    server.abort();
}

#[tokio::test]
async fn reports_a_connection_failure_as_a_network_error() {
    let error = fetcher()
        .get("http://127.0.0.1:1/", 100, 1_000, None)
        .await
        .expect_err("network");
    assert!(
        matches!(error, crate::DetailFetchError::Network(message) if message.contains("Could not fetch"))
    );
}

use crate::repository::{RepositoryCache, RepositoryFileOptions, RepositoryRef, repository_files};

struct RouteFetcher {
    routes: BTreeMap<String, Result<Vec<u8>, crate::DetailFetchError>>,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl crate::DetailFetcher for RouteFetcher {
    async fn get(
        &self,
        url: &str,
        _max_bytes: usize,
        _timeout_ms: u64,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, crate::DetailFetchError> {
        self.calls.lock().expect("calls").push(url.to_owned());
        self.routes
            .get(url)
            .cloned()
            .unwrap_or(Err(crate::DetailFetchError::Network(format!(
                "unexpected fetch {url}"
            ))))
    }
}

struct FakeCache {
    public: Result<bool, DetailFailure>,
    read_body: Option<String>,
    readme_body: Option<String>,
    calls: Mutex<Vec<String>>,
}

impl FakeCache {
    fn new(
        public: Result<bool, DetailFailure>,
        read: Option<&str>,
        readme: Option<&str>,
    ) -> Arc<Self> {
        Arc::new(Self {
            public,
            read_body: read.map(str::to_owned),
            readme_body: readme.map(str::to_owned),
            calls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl RepositoryCache for FakeCache {
    async fn is_public(&self, url: &str) -> Result<bool, DetailFailure> {
        self.calls
            .lock()
            .expect("calls")
            .push(format!("public {url}"));
        self.public.clone()
    }

    async fn read(
        &self,
        url: &str,
        commit: Option<&str>,
        path: &str,
        _max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        self.calls
            .lock()
            .expect("calls")
            .push(format!("read {url} {commit:?} {path}"));
        Ok(self.read_body.as_ref().map(|body| body.as_bytes().to_vec()))
    }

    async fn readme(
        &self,
        url: &str,
        commit: Option<&str>,
        dir: &str,
        _max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        self.calls
            .lock()
            .expect("calls")
            .push(format!("readme {url} {commit:?} {dir}"));
        Ok(self.readme_body.as_ref().map(|body| FoundFile {
            path: format!("{dir}/README.md"),
            bytes: body.as_bytes().to_vec(),
        }))
    }
}

fn repository_options(fetcher: Arc<RouteFetcher>, cache: Arc<FakeCache>) -> RepositoryFileOptions {
    RepositoryFileOptions {
        gitlab_hosts: vec!["gitlab.example".to_owned()],
        fetcher,
        timeout_ms: 5_000,
        cache,
    }
}

fn github() -> RepositoryRef {
    RepositoryRef {
        host: "github.com".to_owned(),
        project: "o/r".to_owned(),
        url: "https://github.com/o/r.git".to_owned(),
    }
}

fn gitlab() -> RepositoryRef {
    RepositoryRef {
        host: "gitlab.example".to_owned(),
        project: "g/s/p".to_owned(),
        url: "https://gitlab.example/g/s/p.git".to_owned(),
    }
}

fn other() -> RepositoryRef {
    RepositoryRef {
        host: "git.example".to_owned(),
        project: "o/r".to_owned(),
        url: "https://git.example/o/r.git".to_owned(),
    }
}

#[tokio::test]
async fn reads_public_repositories_through_single_file_apis() {
    let commit = "a".repeat(40);
    let routes: Vec<(String, Result<Vec<u8>, crate::DetailFetchError>)> = vec![
        (
            format!("https://raw.githubusercontent.com/o/r/{commit}/p/README.md"),
            Ok(b"# gh".to_vec()),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/README.md".to_owned(),
            Err(crate::DetailFetchError::Status(404)),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/readme.md".to_owned(),
            Err(crate::DetailFetchError::Status(404)),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/Readme.md".to_owned(),
            Ok(b"# root".to_vec()),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/missing.png".to_owned(),
            Err(crate::DetailFetchError::Status(404)),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/down.md".to_owned(),
            Err(crate::DetailFetchError::Status(500)),
        ),
        (
            "https://gitlab.example/api/v4/projects/g%2Fs%2Fp/repository/files/guide%2Fa.md/raw?ref=HEAD".to_owned(),
            Ok(b"# gl".to_vec()),
        ),
    ];
    let fetcher = Arc::new(RouteFetcher {
        routes: routes.into_iter().collect(),
        calls: Mutex::new(Vec::new()),
    });
    let cache = FakeCache::new(Ok(true), None, None);
    let settings = repository_options(Arc::clone(&fetcher), Arc::clone(&cache));
    let pinned = repository_files(github(), Some(commit.clone()), settings);
    assert_eq!(
        pinned.key(),
        format!("git:https://github.com/o/r.git#{commit}")
    );
    assert_eq!(
        pinned.readme("p", 100, None).await.expect("readme"),
        Some(FoundFile {
            path: "p/README.md".to_owned(),
            bytes: b"# gh".to_vec(),
        })
    );
    let head = repository_files(
        github(),
        None,
        repository_options(Arc::clone(&fetcher), Arc::clone(&cache)),
    );
    assert_eq!(
        head.readme("", 100, None).await.expect("readme"),
        Some(FoundFile {
            path: "Readme.md".to_owned(),
            bytes: b"# root".to_vec(),
        })
    );
    assert_eq!(
        head.read("missing.png", 100, None).await.expect("missing"),
        None
    );
    let error = head.read("down.md", 100, None).await.expect_err("down");
    assert_eq!(error.reason, DetailFailureReason::Network);
    assert!(
        crate::repository::repository_files(
            gitlab(),
            None,
            repository_options(Arc::clone(&fetcher), Arc::clone(&cache)),
        )
        .read("guide/a.md", 100, None)
        .await
        .expect("gitlab")
        .is_some()
    );
    assert_eq!(
        cache.calls.lock().expect("calls").as_slice(),
        &[
            "public https://github.com/o/r.git".to_owned(),
            "public https://github.com/o/r.git".to_owned()
        ]
    );
}

#[tokio::test]
async fn falls_back_to_the_clone_for_private_repositories_and_hosts_without_an_api() {
    let routes = vec![
        (
            "https://raw.githubusercontent.com/o/r/HEAD/README.md".to_owned(),
            Err(crate::DetailFetchError::Status(404)),
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/a.png".to_owned(),
            Err(crate::DetailFetchError::Status(403)),
        ),
    ];
    let fetcher = Arc::new(RouteFetcher {
        routes: routes.into_iter().collect(),
        calls: Mutex::new(Vec::new()),
    });
    let cache = FakeCache::new(Ok(false), Some("png"), Some("# private"));
    let settings = repository_options(Arc::clone(&fetcher), Arc::clone(&cache));
    let files = repository_files(github(), None, settings);
    assert_eq!(
        files.readme("", 100, None).await.expect("readme"),
        Some(FoundFile {
            path: "/README.md".to_owned(),
            bytes: b"# private".to_vec(),
        })
    );
    assert_eq!(
        files.read("a.png", 100, None).await.expect("read"),
        Some(b"png".to_vec())
    );
    let other = repository_files(
        other(),
        None,
        repository_options(Arc::clone(&fetcher), Arc::clone(&cache)),
    );
    assert_eq!(
        other.read("b.png", 100, None).await.expect("read"),
        Some(b"png".to_vec())
    );
    assert_eq!(
        other
            .readme("d", 100, None)
            .await
            .expect("readme")
            .expect("found")
            .path,
        "d/README.md"
    );
    let cleartext = repository_files(
        RepositoryRef {
            host: "git.example".to_owned(),
            project: "o/r".to_owned(),
            url: "http://git.example/o/r.git".to_owned(),
        },
        None,
        repository_options(Arc::clone(&fetcher), Arc::clone(&cache)),
    );
    assert!(
        cleartext
            .read("c.png", 100, None)
            .await
            .expect("read")
            .is_some()
    );
    assert_eq!(
        cache.calls.lock().expect("calls").as_slice(),
        &[
            "public https://github.com/o/r.git".to_owned(),
            "readme https://github.com/o/r.git None ".to_owned(),
            "public https://github.com/o/r.git".to_owned(),
            "read https://github.com/o/r.git None a.png".to_owned(),
            "read https://git.example/o/r.git None b.png".to_owned(),
            "readme https://git.example/o/r.git None d".to_owned(),
            "read http://git.example/o/r.git None c.png".to_owned(),
        ]
    );
}

#[tokio::test]
async fn reports_a_failed_anonymity_check_as_the_read_failure() {
    let routes = vec![(
        "https://raw.githubusercontent.com/o/r/HEAD/a.md".to_owned(),
        Err(crate::DetailFetchError::Status(404)),
    )];
    let fetcher = Arc::new(RouteFetcher {
        routes: routes.into_iter().collect(),
        calls: Mutex::new(Vec::new()),
    });
    let cache = FakeCache::new(
        Err(DetailFailure::new(DetailFailureReason::Network, "offline")),
        None,
        None,
    );
    let settings = repository_options(fetcher, Arc::clone(&cache));
    let files = repository_files(github(), None, settings);
    for _ in 0..2 {
        let error = files.read("a.md", 100, None).await.expect_err("offline");
        assert_eq!(error.reason, DetailFailureReason::Network);
    }
    assert_eq!(
        cache.calls.lock().expect("calls").as_slice(),
        &[
            "public https://github.com/o/r.git".to_owned(),
            "public https://github.com/o/r.git".to_owned()
        ]
    );
}
