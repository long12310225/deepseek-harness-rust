//! The upstream registration as a skill provider.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use dsh_skill::{SkillLookupOptions, SkillRegistry, SkillResourceBase};
use dsh_upstream_skills::{
    LocationRequest, StartConfig, UpstreamRegistration, UpstreamSkillSelection, UpstreamSkillSet,
    digest_files, register_upstream, resolve_location,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use tar::{Builder, Header};
use tokio_util::sync::CancellationToken;

const ROOT: &str = "acme-skills-0123456789abcdef";
const ENTRY: &str =
    "---\nname: vendor\ndescription: Vendor plugin guides.\n---\n\n# Vendor\n\nBody.\n";
const BODY: &str = "# Vendor\n\nBody.";

fn selection() -> UpstreamSkillSelection {
    UpstreamSkillSelection {
        repository: "acme/skills".to_owned(),
        commit: "0123456789abcdef".to_owned(),
        directory: "skills".to_owned(),
        exclude: Vec::new(),
        license: "LICENSE".to_owned(),
    }
}

fn kept() -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        ("LICENSE".to_owned(), b"MIT\n".to_vec()),
        ("skills/a/SKILL.md".to_owned(), b"# a\n".to_vec()),
    ])
}

fn tarball() -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    for (path, content) in [
        (format!("{ROOT}/LICENSE"), b"MIT\n".as_slice()),
        (format!("{ROOT}/skills/a/SKILL.md"), b"# a\n".as_slice()),
    ] {
        let mut header = Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, content)
            .expect("append");
    }
    let encoder = builder.into_inner().expect("finish");
    encoder.finish().expect("gzip")
}

fn pinned() -> UpstreamSkillSet {
    let files = kept();
    UpstreamSkillSet {
        selection: selection(),
        bytes: files.values().map(|content| content.len() as u64).sum(),
        sha256: digest_files(&files),
    }
}

struct Serve {
    body: Vec<u8>,
    delay_ms: u64,
    hits: Arc<AtomicUsize>,
}

async fn handle(State(state): State<Arc<Serve>>, _request: Request<Body>) -> Response<Body> {
    state.hits.fetch_add(1, Ordering::SeqCst);
    if state.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(state.delay_ms)).await;
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/gzip")
        .body(Body::from(state.body.clone()))
        .expect("response")
}

async fn server(delay_ms: u64) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().fallback(handle).with_state(Arc::new(Serve {
        body: tarball(),
        delay_ms,
        hits: Arc::new(AtomicUsize::new(0)),
    }));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), task)
}

fn entry(directory: &Path) -> std::path::PathBuf {
    let path = directory.join("SKILL.md");
    std::fs::write(&path, ENTRY).expect("entry");
    path
}

fn location<'a>(
    skills_dir: Option<&'a Path>,
    pins: &'a Path,
    cache: &'a Path,
) -> LocationRequest<'a> {
    LocationRequest {
        name: "vendor",
        sha256: "0123456789abcdef",
        repository_directory: "skills",
        skills_dir,
        profile_pins: Some(pins),
        cache_root: cache,
    }
}

fn options() -> SkillLookupOptions {
    SkillLookupOptions::default()
}

async fn wait_for_installed(registration: &UpstreamRegistration) -> bool {
    for _ in 0..200 {
        if registration.installed() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn configured_directory_lists_loads_and_withdraws() {
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let skills_dir = directory.path().join("skills");
    std::fs::create_dir_all(&skills_dir).expect("skills dir");
    let entry = entry(directory.path());
    let location = resolve_location(&location(Some(&skills_dir), &pins, &cache)).expect("location");
    let registration = Arc::new(
        UpstreamRegistration::new("vendor", &entry, pinned(), location).expect("registration"),
    );
    let registry = SkillRegistry::new();
    let handle = register_upstream(
        &registry,
        Arc::clone(&registration),
        reqwest::Client::new(),
        StartConfig {
            urls: Vec::new(),
            timeout_ms: 1_000,
        },
    )
    .expect("registered");

    let listed = registry.list(&options()).await.expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "vendor");
    assert_eq!(listed[0].description, "Vendor plugin guides.");
    assert_eq!(listed[0].provider, "vendor");
    assert_eq!(
        listed[0].resource_base,
        Some(SkillResourceBase::Directory(skills_dir.clone()))
    );
    let loaded = registry
        .get("vendor", &options())
        .await
        .expect("get")
        .expect("loaded");
    assert_eq!(loaded.content, BODY);
    assert_eq!(loaded.name, "vendor");
    handle
        .install(&CancellationToken::new())
        .await
        .expect("already installed");

    std::fs::remove_dir_all(&skills_dir).expect("remove");
    assert!(
        registry
            .get("vendor", &options())
            .await
            .expect("get after removal")
            .is_none()
    );
    let listed = registry.list(&options()).await.expect("list after removal");
    assert!(listed.is_empty(), "{listed:?}");
    assert!(handle.install(&CancellationToken::new()).await.is_err());

    handle.dispose();
    assert!(registry.list(&options()).await.expect("list").is_empty());
}

#[tokio::test]
async fn background_download_lists_after_publish() {
    let (base, task) = server(40).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&location(None, &pins, &cache)).expect("location");
    let expected = location.directory.clone();
    let registration = Arc::new(
        UpstreamRegistration::new("vendor", &entry, pinned(), location).expect("registration"),
    );
    let registry = SkillRegistry::new();
    let handle = register_upstream(
        &registry,
        Arc::clone(&registration),
        reqwest::Client::new(),
        StartConfig {
            urls: vec![base],
            timeout_ms: 5_000,
        },
    )
    .expect("registered");

    assert!(registry.list(&options()).await.expect("list").is_empty());
    handle
        .install(&CancellationToken::new())
        .await
        .expect("install");
    let listed = registry.list(&options()).await.expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].resource_base,
        Some(SkillResourceBase::Directory(expected))
    );
    assert_eq!(
        registry
            .get("vendor", &options())
            .await
            .expect("get")
            .expect("loaded")
            .content,
        BODY
    );
    handle.dispose();
    task.abort();
}

#[tokio::test]
async fn background_settlement_invalidates_the_catalog() {
    let (base, task) = server(20).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&location(None, &pins, &cache)).expect("location");
    let registration = Arc::new(
        UpstreamRegistration::new("vendor", &entry, pinned(), location).expect("registration"),
    );
    let registry = SkillRegistry::new();
    let handle = register_upstream(
        &registry,
        Arc::clone(&registration),
        reqwest::Client::new(),
        StartConfig {
            urls: vec![base],
            timeout_ms: 5_000,
        },
    )
    .expect("registered");

    let first = registry.list(&options()).await.expect("first list");
    assert!(first.is_empty());
    assert!(wait_for_installed(&registration).await, "download finished");
    let mut listed = false;
    for _ in 0..200 {
        if !registry.list(&options()).await.expect("list").is_empty() {
            listed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(listed, "the settled download invalidated the catalog");
    handle.dispose();
    task.abort();
}

#[tokio::test]
async fn provider_name_conflicts_are_refused() {
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let skills_dir = directory.path().join("skills");
    std::fs::create_dir_all(&skills_dir).expect("skills dir");
    let entry = entry(directory.path());
    let location = resolve_location(&location(Some(&skills_dir), &pins, &cache)).expect("location");
    let first = Arc::new(
        UpstreamRegistration::new("vendor", &entry, pinned(), location.clone())
            .expect("registration"),
    );
    let second = Arc::new(
        UpstreamRegistration::new("vendor", &entry, pinned(), location).expect("registration"),
    );
    let registry = SkillRegistry::new();
    let handle = register_upstream(
        &registry,
        first,
        reqwest::Client::new(),
        StartConfig {
            urls: Vec::new(),
            timeout_ms: 1_000,
        },
    )
    .expect("first");
    let error = register_upstream(
        &registry,
        second,
        reqwest::Client::new(),
        StartConfig {
            urls: Vec::new(),
            timeout_ms: 1_000,
        },
    )
    .expect_err("duplicate");
    assert!(error.message.contains("already registered"), "{error}");
    handle.dispose();
}
