//! Fetching a pinned archive from ordered prefixes and verifying its digest.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use dsh_upstream_skills::{
    ArchiveFetchError, DownloadError, UpstreamSkillSelection, UpstreamSkillSet, digest_files,
    download_skill_set, fetch_archive,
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

fn tarball(license: &str) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    for (path, content) in [
        (format!("{ROOT}/LICENSE"), license.as_bytes()),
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

fn pinned(sha256: String, bytes: u64) -> UpstreamSkillSet {
    UpstreamSkillSet {
        selection: selection(),
        bytes,
        sha256,
    }
}

struct Serve {
    good: Vec<u8>,
    bad: Vec<u8>,
    text: Vec<u8>,
    hits: Arc<AtomicUsize>,
}

async fn handle(State(state): State<Arc<Serve>>, request: Request<Body>) -> Response<Body> {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let path = request.uri().path();
    if path.contains("/good/") {
        return reply(StatusCode::OK, state.good.clone());
    }
    if path.contains("/bad/") {
        return reply(StatusCode::OK, state.bad.clone());
    }
    if path.contains("/text/") {
        return reply(StatusCode::OK, state.text.clone());
    }
    if path.contains("/stall/") {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        return reply(StatusCode::OK, Vec::new());
    }
    reply(StatusCode::NOT_FOUND, b"missing".to_vec())
}

fn reply(status: StatusCode, body: Vec<u8>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/gzip")
        .body(Body::from(body))
        .expect("response")
}

async fn server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let state = Arc::new(Serve {
        good: tarball("MIT\n"),
        bad: tarball("OTHER\n"),
        text: b"not a gzip archive".repeat(40),
        hits: Arc::clone(&hits),
    });
    let app = Router::new().fallback(handle).with_state(state);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), hits, task)
}

#[tokio::test]
async fn downloads_from_the_first_prefix_whose_digest_matches() {
    let (base, hits, task) = server().await;
    let client = reqwest::Client::new();
    let set = pinned(digest_files(&kept()), 16);
    let mut warnings = Vec::new();
    let files = download_skill_set(
        &client,
        &set,
        &[format!("{base}/bad"), format!("{base}/good")],
        5_000,
        &CancellationToken::new(),
        &mut |message, error| warnings.push((message.to_owned(), error.clone())),
    )
    .await
    .expect("download");
    assert_eq!(files, kept());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].0,
        format!("downloading the upstream skills from {base}/bad failed")
    );
    assert!(
        matches!(warnings[0].1, ArchiveFetchError::Digest { .. }),
        "{:?}",
        warnings[0].1
    );
    task.abort();
}

#[tokio::test]
async fn names_the_set_when_every_prefix_fails() {
    let (base, hits, task) = server().await;
    let client = reqwest::Client::new();
    let set = pinned(digest_files(&kept()), 16);
    let mut warnings = Vec::new();
    let error = download_skill_set(
        &client,
        &set,
        &[format!("{base}/bad"), format!("{base}/bad")],
        5_000,
        &CancellationToken::new(),
        &mut |message, error| warnings.push((message.to_owned(), error.clone())),
    )
    .await
    .expect_err("all fail");
    assert_eq!(warnings.len(), 2);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        error.to_string(),
        "could not download the upstream skills of acme/skills at 0123456789abcdef from any skills URL"
    );
    let DownloadError::AllSources {
        repository,
        commit,
        last,
    } = error
    else {
        panic!("all sources");
    };
    assert_eq!(repository, "acme/skills");
    assert_eq!(commit, "0123456789abcdef");
    assert!(
        matches!(last, Some(ArchiveFetchError::Digest { .. })),
        "{last:?}"
    );
    task.abort();
}

#[tokio::test]
async fn tries_the_next_prefix_after_a_timeout() {
    let (base, hits, task) = server().await;
    let client = reqwest::Client::new();
    let set = pinned(digest_files(&kept()), 16);
    let mut warnings = Vec::new();
    let files = download_skill_set(
        &client,
        &set,
        &[format!("{base}/stall"), format!("{base}/good")],
        40,
        &CancellationToken::new(),
        &mut |message, error| warnings.push((message.to_owned(), error.clone())),
    )
    .await
    .expect("download");
    assert_eq!(files, kept());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].1, ArchiveFetchError::Timeout);
    task.abort();
}

#[tokio::test]
async fn stops_without_a_request_when_the_caller_cancels() {
    let (base, hits, task) = server().await;
    let client = reqwest::Client::new();
    let set = pinned(digest_files(&kept()), 16);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let mut warnings = Vec::new();
    let error = download_skill_set(
        &client,
        &set,
        &[format!("{base}/good")],
        5_000,
        &cancellation,
        &mut |message, error| warnings.push((message.to_owned(), error.clone())),
    )
    .await
    .expect_err("cancelled");
    assert_eq!(error, DownloadError::Cancelled);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(warnings.is_empty());
    task.abort();
}

#[tokio::test]
async fn refuses_an_unsuccessful_status_and_malformed_bytes() {
    let (base, _hits, task) = server().await;
    let client = reqwest::Client::new();
    let url = format!("{base}/missing/acme/skills/tar.gz/0123456789abcdef");
    let error = fetch_archive(
        &client,
        &url,
        &selection(),
        1_000,
        &CancellationToken::new(),
    )
    .await
    .expect_err("404");
    assert_eq!(error, ArchiveFetchError::Http { url, status: 404 });

    let url = format!("{base}/text/acme/skills/tar.gz/0123456789abcdef");
    let error = fetch_archive(
        &client,
        &url,
        &selection(),
        1_000,
        &CancellationToken::new(),
    )
    .await
    .expect_err("malformed");
    assert!(matches!(error, ArchiveFetchError::Archive(_)));
    task.abort();
}
