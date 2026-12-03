//! Downloading, publishing, and pruning one registration's pinned files.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use dsh_upstream_skills::{
    DownloadError, InstallConfig, InstallError, LocationRequest, StartConfig, UpstreamRegistration,
    UpstreamSkillSelection, UpstreamSkillSet, digest_files, resolve_location,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use tar::{Builder, Header};
use tokio_util::sync::CancellationToken;

const ROOT: &str = "acme-skills-0123456789abcdef";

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
    status: u16,
    delay_ms: u64,
    hits: Arc<AtomicUsize>,
}

async fn handle(State(state): State<Arc<Serve>>, _request: Request<Body>) -> Response<Body> {
    state.hits.fetch_add(1, Ordering::SeqCst);
    if state.delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(state.delay_ms)).await;
    }
    Response::builder()
        .status(StatusCode::from_u16(state.status).expect("status"))
        .header("content-type", "application/gzip")
        .body(Body::from(state.body.clone()))
        .expect("response")
}

async fn server(status: u16) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    server_with_delay(status, 0).await
}

async fn server_with_delay(
    status: u16,
    delay_ms: u64,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new().fallback(handle).with_state(Arc::new(Serve {
        body: if status == 200 {
            tarball()
        } else {
            b"missing".to_vec()
        },
        status,
        delay_ms,
        hits: Arc::clone(&hits),
    }));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), hits, task)
}

fn entry(directory: &std::path::Path) -> std::path::PathBuf {
    let path = directory.join("SKILL.md");
    std::fs::write(
        &path,
        "---\nname: my-skill\ndescription: Use the tool\n---\nBody.\n",
    )
    .expect("entry");
    path
}

fn request<'a>(pins: &'a std::path::Path, cache: &'a std::path::Path) -> LocationRequest<'a> {
    LocationRequest {
        name: "upstream",
        sha256: "0123456789abcdef",
        repository_directory: "skills",
        skills_dir: None,
        profile_pins: Some(pins),
        cache_root: cache,
    }
}

#[tokio::test]
async fn install_downloads_publishes_and_prunes_once() {
    let (base, hits, task) = server(200).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    std::fs::create_dir(&pins).expect("pins");
    std::fs::create_dir_all(pins.join("skills-old")).expect("old pin");
    std::fs::write(pins.join("skills-old/old.txt"), b"old").expect("old file");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration =
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration");
    assert!(!registration.installed());
    assert!(registration.candidate().is_none());
    let urls = vec![base];
    let token = CancellationToken::new();
    let mut download_warnings = Vec::new();
    registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &token,
            &mut |message, error| download_warnings.push((message.to_owned(), error.clone())),
            &mut |path, error| panic!("unexpected prune failure at {path:?}: {error}"),
        )
        .await
        .expect("install");
    assert!(registration.installed());
    assert_eq!(
        std::fs::read(registration.directory().join("skills/a/SKILL.md")).expect("skill file"),
        b"# a\n"
    );
    assert!(pins.join("skills-0123456789abcdef").is_dir());
    assert!(!pins.join("skills-old").exists());
    assert!(download_warnings.is_empty());
    let candidate = registration.candidate().expect("candidate");
    assert_eq!(candidate.name, "my-skill");
    assert_eq!(
        registration.definition().expect("definition").content,
        "Body."
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &token,
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect("already installed");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn install_refuses_a_missing_configured_skills_dir() {
    let directory = tempfile::tempdir().expect("tempdir");
    let skills = directory.path().join("skills-dir");
    std::fs::create_dir(&skills).expect("skills dir");
    let entry = entry(directory.path());
    let cache = directory.path().join("cache");
    let location = resolve_location(&LocationRequest {
        name: "upstream",
        sha256: "0123456789abcdef",
        repository_directory: "skills",
        skills_dir: Some(&skills),
        profile_pins: None,
        cache_root: &cache,
    })
    .expect("location");
    std::fs::remove_dir(&skills).expect("remove");
    let registration =
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration");
    let urls = vec!["http://127.0.0.1:1".to_owned()];
    let error = registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 100,
            },
            &CancellationToken::new(),
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect_err("missing");
    assert!(matches!(error, InstallError::MissingSkillsDir(_)));
}

#[tokio::test]
async fn install_honours_pre_send_cancellation() {
    let (base, hits, task) = server(200).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration =
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration");
    let urls = vec![base];
    let token = CancellationToken::new();
    token.cancel();
    let error = registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &token,
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect_err("cancelled");
    assert_eq!(error, InstallError::Cancelled);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn install_reports_every_source_failing() {
    let (base, hits, task) = server(404).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration =
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration");
    let urls = vec![base];
    let mut warnings = Vec::new();
    let error = registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &CancellationToken::new(),
            &mut |message, error| warnings.push((message.to_owned(), error.clone())),
            &mut |_, _| {},
        )
        .await
        .expect_err("all sources fail");
    assert!(matches!(
        error,
        InstallError::Download(DownloadError::AllSources { .. })
    ));
    assert_eq!(warnings.len(), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    task.abort();
}

async fn wait_for_hits(hits: &Arc<AtomicUsize>, count: usize) {
    for _ in 0..100 {
        if hits.load(Ordering::SeqCst) >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("fixture never saw {count} requests");
}

#[tokio::test]
async fn start_downloads_in_the_background_and_install_joins_it() {
    let (base, hits, task) = server_with_delay(200, 80).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration = Arc::new(
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration"),
    );
    let urls = vec![base];
    registration.start(
        reqwest::Client::new(),
        StartConfig {
            urls: urls.clone(),
            timeout_ms: 5_000,
        },
    );
    wait_for_hits(&hits, 1).await;
    registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &CancellationToken::new(),
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect("joined install");
    assert!(registration.installed());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn start_is_idempotent_while_a_download_runs() {
    let (base, hits, task) = server_with_delay(200, 80).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration = Arc::new(
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration"),
    );
    let urls = vec![base];
    let config = StartConfig {
        urls: urls.clone(),
        timeout_ms: 5_000,
    };
    registration.start(reqwest::Client::new(), config.clone());
    registration.start(reqwest::Client::new(), config);
    registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &CancellationToken::new(),
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect("install");
    assert!(registration.installed());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn dispose_cancels_a_stalled_background_download() {
    let (base, hits, task) = server_with_delay(200, 3_600_000).await;
    let directory = tempfile::tempdir().expect("tempdir");
    let pins = directory.path().join("pins");
    let cache = directory.path().join("cache");
    let entry = entry(directory.path());
    let location = resolve_location(&request(&pins, &cache)).expect("location");
    let registration = Arc::new(
        UpstreamRegistration::new("upstream", &entry, pinned(), location).expect("registration"),
    );
    let urls = vec![base];
    registration.start(
        reqwest::Client::new(),
        StartConfig {
            urls: urls.clone(),
            timeout_ms: 5_000,
        },
    );
    wait_for_hits(&hits, 1).await;
    registration.dispose().await;
    assert!(!registration.installed());
    let error = registration
        .install(
            &reqwest::Client::new(),
            InstallConfig {
                urls: &urls,
                timeout_ms: 5_000,
            },
            &CancellationToken::new(),
            &mut |_, _| {},
            &mut |_, _| {},
        )
        .await
        .expect_err("disposed");
    assert_eq!(error, InstallError::Cancelled);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    task.abort();
}
