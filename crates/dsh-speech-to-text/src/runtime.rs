//! Verified runtime assets: pinned model identities, path resolution, and cache
//! verification without downloading, writing files, or starting a worker.
//!
//! Ports the inspection half of `runtime.ts`. Downloading into a partial file
//! and publishing it atomically is a later unit.

use crate::config::{Precision, SpeechConfig};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Release-pinned downloadable file.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Asset {
    /// File name inside its cache directory.
    pub name: String,
    /// Revision-pinned upstream URL.
    pub url: String,
    /// Pinned SHA-256 (lowercase hex).
    pub sha256: String,
    /// Pinned byte length.
    pub bytes: u64,
}

/// The pinned asset manifest.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RuntimeLock {
    /// Model files by precision name (`int8`, `fp32`).
    pub models: BTreeMap<String, Asset>,
    /// Token vocabulary.
    pub tokens: Asset,
    /// Silero VAD model.
    pub vad: Asset,
}

impl RuntimeLock {
    /// The model asset for one precision.
    #[must_use]
    pub fn model(&self, precision: Precision) -> Option<&Asset> {
        self.models.get(match precision {
            Precision::Int8 => "int8",
            Precision::Fp32 => "fp32",
        })
    }
}

/// Prepared model paths, private to the local provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimePaths {
    /// Selected precision's ONNX model.
    pub model: PathBuf,
    /// Token vocabulary.
    pub tokens: PathBuf,
    /// Silero VAD model.
    pub vad: PathBuf,
}

/// A runtime path/verification failure.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    /// The platform has no bundled native runtime.
    #[error("Local speech is unavailable for {0}")]
    UnsupportedPlatform(String),
    /// The pinned manifest is malformed.
    #[error("invalid runtime asset manifest: {0}")]
    Manifest(String),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// An asset path exists but is not a regular file.
    #[error("Speech asset is not a regular file: {0}")]
    NotRegularFile(PathBuf),
}

/// The manifest bundled with this build.
///
/// # Errors
///
/// [`RuntimeError::Manifest`] when the embedded JSON is malformed.
pub fn asset_lock() -> Result<RuntimeLock, RuntimeError> {
    serde_json::from_str(include_str!("../assets.json"))
        .map_err(|error| RuntimeError::Manifest(error.to_string()))
}

/// The Node-style platform name of this process.
#[must_use]
pub fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// The Node-style architecture name of this process.
#[must_use]
pub fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// Resolve configured paths against the bundled manifest for this process.
///
/// # Errors
///
/// [`RuntimeError`] for an unsupported platform or a malformed manifest.
pub fn resolve_runtime(
    config: &SpeechConfig,
) -> Result<(RuntimeLock, PathBuf, RuntimePaths), RuntimeError> {
    resolve_runtime_for(config, platform_name(), arch_name())
}

/// Resolve paths for an explicit platform (test seam).
///
/// # Errors
///
/// [`RuntimeError`] for an unsupported platform or a malformed manifest.
pub fn resolve_runtime_for(
    config: &SpeechConfig,
    platform: &str,
    arch: &str,
) -> Result<(RuntimeLock, PathBuf, RuntimePaths), RuntimeError> {
    if ![
        ("darwin", "arm64"),
        ("darwin", "x64"),
        ("linux", "arm64"),
        ("linux", "x64"),
        ("win32", "x64"),
    ]
    .contains(&(platform, arch))
    {
        return Err(RuntimeError::UnsupportedPlatform(format!(
            "{platform}-{arch}"
        )));
    }
    let lock = asset_lock()?;
    let model_root = config.model_directory.as_ref().map_or_else(
        || PathBuf::from(&config.data_root).join("models/sensevoice-onnx"),
        PathBuf::from,
    );
    let model = lock
        .model(config.precision)
        .ok_or_else(|| RuntimeError::Manifest("selected precision has no asset".to_owned()))?;
    let paths = RuntimePaths {
        model: model_root.join(&model.name),
        tokens: model_root.join(&lock.tokens.name),
        vad: config.vad_model_path.as_ref().map_or_else(
            || {
                PathBuf::from(&config.data_root)
                    .join("models/silero")
                    .join(&lock.vad.name)
            },
            PathBuf::from,
        ),
    };
    Ok((lock, model_root, paths))
}

/// Whether a cached file matches an asset's pinned size and SHA-256.
///
/// # Errors
///
/// [`RuntimeError::NotRegularFile`] for a non-file, or an I/O failure other than
/// absence.
pub fn matches_asset(path: &Path, asset: &Asset) -> Result<bool, RuntimeError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(RuntimeError::Io(error)),
    };
    if !metadata.is_file() {
        return Err(RuntimeError::NotRegularFile(path.to_path_buf()));
    }
    if metadata.len() != asset.bytes {
        return Ok(false);
    }
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(digest == asset.sha256)
}

/// Verify the selected files, hashing only managed (not offline) assets.
///
/// # Errors
///
/// [`RuntimeError`] for an unreadable cache entry or a non-file asset.
pub fn verify_runtime(
    config: &SpeechConfig,
    paths: &RuntimePaths,
    lock: &RuntimeLock,
) -> Result<bool, RuntimeError> {
    for path in [&paths.model, &paths.tokens, &paths.vad] {
        match std::fs::metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(RuntimeError::Io(error)),
        }
    }
    let mut managed: Vec<(&Path, &Asset)> = Vec::new();
    if config.model_directory.is_none() {
        let Some(model) = lock.model(config.precision) else {
            return Err(RuntimeError::Manifest(
                "selected precision has no asset".to_owned(),
            ));
        };
        managed.push((&paths.model, model));
        managed.push((&paths.tokens, &lock.tokens));
    }
    if config.vad_model_path.is_none() {
        managed.push((&paths.vad, &lock.vad));
    }
    for (path, asset) in managed {
        if !matches_asset(path, asset)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Inspect an existing cache without downloading, writing, or starting a worker.
///
/// # Errors
///
/// [`RuntimeError`] for an unsupported platform, malformed manifest, or
/// unreadable cache entry.
pub fn inspect_runtime(config: &SpeechConfig) -> Result<Option<RuntimePaths>, RuntimeError> {
    let (lock, _root, paths) = resolve_runtime(config)?;
    if verify_runtime(config, &paths, &lock)? {
        Ok(Some(paths))
    } else {
        Ok(None)
    }
}

/// Inspect against a caller-supplied manifest (test/offline seam).
///
/// # Errors
///
/// The same failures as [`inspect_runtime`].
pub fn inspect_runtime_with_lock(
    config: &SpeechConfig,
    lock: &RuntimeLock,
) -> Result<Option<RuntimePaths>, RuntimeError> {
    let (_, _root, paths) = resolve_runtime(config)?;
    if verify_runtime(config, &paths, lock)? {
        Ok(Some(paths))
    } else {
        Ok(None)
    }
}

use crate::download_error::{
    DownloadErrorInfo, DownloadFailure, DownloadFailureReason, SpeechDownloadError,
    classify_download_failure,
};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

/// A sink refusal while streaming a download.
#[derive(Debug)]
pub enum SinkError {
    /// The body exceeded the pinned byte length.
    Integrity,
    /// The partial file could not be written.
    Storage(std::io::Error),
}

/// A download failure before or during the body.
#[derive(Clone, Debug)]
pub struct AssetFetchError {
    /// The caller cancelled the download.
    pub cancelled: bool,
    /// HTTP status, when the server refused the request.
    pub status: Option<u16>,
    /// Recognized category; `Unknown` lets `download_asset` classify `info`.
    pub reason: DownloadFailureReason,
    /// Recognized native code.
    pub code: Option<String>,
    /// Cause tree for classification.
    pub info: Option<DownloadErrorInfo>,
    /// Final URL after redirects, when known.
    pub final_url: Option<String>,
}

impl AssetFetchError {
    /// The caller cancelled.
    #[must_use]
    pub fn cancelled() -> Self {
        Self {
            cancelled: true,
            status: None,
            reason: DownloadFailureReason::Unknown,
            code: None,
            info: None,
            final_url: None,
        }
    }

    /// An HTTP error response.
    #[must_use]
    pub fn http(status: u16) -> Self {
        Self {
            cancelled: false,
            status: Some(status),
            reason: DownloadFailureReason::Http,
            code: None,
            info: None,
            final_url: None,
        }
    }

    /// A transport failure classified by its cause tree.
    #[must_use]
    pub fn transport(info: DownloadErrorInfo) -> Self {
        Self {
            cancelled: false,
            status: None,
            reason: DownloadFailureReason::Unknown,
            code: None,
            info: Some(info),
            final_url: None,
        }
    }

    /// A sink refusal.
    #[must_use]
    pub fn sink(error: SinkError) -> Self {
        match error {
            SinkError::Integrity => Self {
                cancelled: false,
                status: None,
                reason: DownloadFailureReason::Integrity,
                code: None,
                info: None,
                final_url: None,
            },
            SinkError::Storage(error) => Self {
                cancelled: false,
                status: None,
                reason: DownloadFailureReason::Storage,
                code: None,
                info: Some(DownloadErrorInfo::new("Error", error.to_string())),
                final_url: None,
            },
        }
    }
}

/// Streams one asset body into the caller's sink.
pub trait AssetDownloader: Send + Sync {
    /// Fetch `url` and pass body chunks to `sink`, returning the final URL.
    fn download<'a>(
        &'a self,
        url: &'a str,
        cancellation: Option<&'a CancellationToken>,
        sink: &'a mut (dyn FnMut(&[u8]) -> Result<(), SinkError> + Send),
    ) -> Pin<Box<dyn Future<Output = Result<String, AssetFetchError>> + Send + 'a>>;
}

/// A download failure: caller cancellation or a safe diagnostic.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// The caller cancelled.
    #[error("download cancelled")]
    Cancelled,
    /// A categorized failure.
    #[error("{0}")]
    Download(SpeechDownloadError),
}

/// Download into a unique partial file, verify size and SHA-256, then publish
/// atomically.
///
/// # Errors
///
/// [`DownloadError`] for cancellation or a categorized HTTP, transport,
/// storage, integrity, or timeout failure.
pub async fn download_asset(
    downloader: &dyn AssetDownloader,
    asset: &Asset,
    root: &Path,
    cancellation: Option<&CancellationToken>,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<PathBuf, DownloadError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(DownloadError::Cancelled);
    }
    let destination = root.join(&asset.name);
    match matches_asset(&destination, asset) {
        Ok(true) => return Ok(destination),
        Ok(false) => {}
        Err(_) => {
            return Err(DownloadError::Download(SpeechDownloadError::new(
                &asset.name,
                &origin(&asset.url),
                DownloadFailure {
                    reason: DownloadFailureReason::Storage,
                    code: None,
                },
                None,
            )));
        }
    }
    std::fs::create_dir_all(root).map_err(|error| storage_failure(asset, &error))?;
    let partial = root.join(format!("{}.{}.part", asset.name, uuid::Uuid::new_v4()));
    let mut file = open_partial(&partial).map_err(|error| storage_failure(asset, &error))?;
    let mut hasher = Sha256::new();
    let mut completed = 0u64;
    let total = asset.bytes;
    let mut sink = |chunk: &[u8]| -> Result<(), SinkError> {
        let length = chunk.len() as u64;
        if completed.saturating_add(length) > total {
            return Err(SinkError::Integrity);
        }
        file.write_all(chunk).map_err(SinkError::Storage)?;
        hasher.update(chunk);
        completed += length;
        on_progress(completed, total);
        Ok(())
    };
    let fetched = downloader
        .download(&asset.url, cancellation, &mut sink)
        .await;
    let result = match fetched {
        Err(error) => {
            if error.cancelled {
                Err(DownloadError::Cancelled)
            } else {
                let source = error
                    .final_url
                    .as_deref()
                    .map_or_else(|| origin(&asset.url), origin);
                let (failure, status) = failure_of(&error);
                Err(DownloadError::Download(SpeechDownloadError::new(
                    &asset.name,
                    &source,
                    failure,
                    status,
                )))
            }
        }
        Ok(final_url) => {
            drop(sink);
            let digest: String = hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            if completed != total || digest != asset.sha256 {
                Err(DownloadError::Download(SpeechDownloadError::new(
                    &asset.name,
                    &origin(&final_url),
                    DownloadFailure {
                        reason: DownloadFailureReason::Integrity,
                        code: None,
                    },
                    None,
                )))
            } else {
                drop(file);
                publish(&partial, &destination)
                    .map(|()| destination.clone())
                    .map_err(|error| storage_failure(asset, &error))
            }
        }
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

fn failure_of(error: &AssetFetchError) -> (DownloadFailure, Option<u16>) {
    if let Some(status) = error.status {
        return (
            DownloadFailure {
                reason: DownloadFailureReason::Http,
                code: error.code.clone(),
            },
            Some(status),
        );
    }
    if error.reason != DownloadFailureReason::Unknown {
        return (
            DownloadFailure {
                reason: error.reason,
                code: error.code.clone(),
            },
            None,
        );
    }
    let classified = error.info.as_ref().map_or_else(
        || DownloadFailure {
            reason: DownloadFailureReason::Unknown,
            code: None,
        },
        classify_download_failure,
    );
    (
        DownloadFailure {
            reason: classified.reason,
            code: error.code.clone().or(classified.code),
        },
        None,
    )
}

fn storage_failure(asset: &Asset, _error: &std::io::Error) -> DownloadError {
    DownloadError::Download(SpeechDownloadError::new(
        &asset.name,
        &origin(&asset.url),
        DownloadFailure {
            reason: DownloadFailureReason::Storage,
            code: None,
        },
        None,
    ))
}

fn origin(url: &str) -> String {
    url::Url::parse(url).map_or_else(
        |_| url.to_owned(),
        |url| {
            url.host_str().map_or_else(
                || url.to_string(),
                |host| format!("{}://{host}", url.scheme()),
            )
        },
    )
}

#[cfg(unix)]
fn open_partial(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_partial(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn publish(partial: &Path, destination: &Path) -> std::io::Result<()> {
    match std::fs::rename(partial, destination) {
        Ok(()) => Ok(()),
        Err(_) if destination.exists() => {
            std::fs::remove_file(destination)?;
            std::fs::rename(partial, destination)
        }
        Err(error) => Err(error),
    }
}

use crate::model_sources::{ModelProber, order_model_sources};
use serde::Serialize;

/// The preparation step a state belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PrepareStep {
    /// The selected model and tokens.
    Model,
    /// The Silero VAD model.
    Vad,
    /// Final size/hash verification.
    Verify,
}

/// The phase of one preparation step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PreparePhase {
    /// Files are being checked or downloaded.
    Checking,
    /// A body is streaming.
    Downloading,
}

/// Progress reported while preparing the runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparationState {
    /// Current phase.
    pub phase: PreparePhase,
    /// Current step.
    pub step: PrepareStep,
    /// Resource being downloaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Bytes received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_bytes: Option<u64>,
    /// Pinned total bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
}

impl PreparationState {
    fn checking(step: PrepareStep) -> Self {
        Self {
            phase: PreparePhase::Checking,
            step,
            resource: None,
            completed_bytes: None,
            total_bytes: None,
        }
    }

    fn downloading(step: PrepareStep, resource: &str, completed: u64, total: u64) -> Self {
        Self {
            phase: PreparePhase::Downloading,
            step,
            resource: Some(resource.to_owned()),
            completed_bytes: Some(completed),
            total_bytes: Some(total),
        }
    }
}

/// A runtime preparation failure.
#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    /// The caller cancelled.
    #[error("model preparation was cancelled")]
    Cancelled,
    /// Path or cache inspection failed.
    #[error("{0}")]
    Runtime(#[from] RuntimeError),
    /// A model source could not be ordered.
    #[error("{0}")]
    Sources(#[from] crate::model_sources::ModelSourceError),
    /// A download failed after every source.
    #[error("{0}")]
    Download(#[from] DownloadError),
    /// The final verification failed.
    #[error("Speech model verification failed: missing or corrupted model files")]
    Verification,
}

fn resolve_paths(
    config: &SpeechConfig,
    lock: &RuntimeLock,
) -> Result<(PathBuf, RuntimePaths), RuntimeError> {
    let model_root = config.model_directory.as_ref().map_or_else(
        || PathBuf::from(&config.data_root).join("models/sensevoice-onnx"),
        PathBuf::from,
    );
    let model = lock
        .model(config.precision)
        .ok_or_else(|| RuntimeError::Manifest("selected precision has no asset".to_owned()))?;
    Ok((
        model_root.clone(),
        RuntimePaths {
            model: model_root.join(&model.name),
            tokens: model_root.join(&lock.tokens.name),
            vad: config.vad_model_path.as_ref().map_or_else(
                || {
                    PathBuf::from(&config.data_root)
                        .join("models/silero")
                        .join(&lock.vad.name)
                },
                PathBuf::from,
            ),
        },
    ))
}

/// Prepare verified ONNX models on demand.
///
/// # Errors
///
/// [`PrepareError`] for cancellation, source ordering, downloads, or final
/// verification.
pub async fn prepare_runtime(
    config: &SpeechConfig,
    downloader: &dyn AssetDownloader,
    prober: &dyn ModelProber,
    cancellation: Option<&CancellationToken>,
    report: &mut (dyn FnMut(PreparationState) + Send),
) -> Result<RuntimePaths, PrepareError> {
    let lock = asset_lock()?;
    prepare_runtime_with_lock(config, &lock, downloader, prober, cancellation, report).await
}

/// Prepare against a caller-supplied manifest (test/offline seam).
///
/// # Errors
///
/// The same failures as [`prepare_runtime`].
pub async fn prepare_runtime_with_lock(
    config: &SpeechConfig,
    lock: &RuntimeLock,
    downloader: &dyn AssetDownloader,
    prober: &dyn ModelProber,
    cancellation: Option<&CancellationToken>,
    report: &mut (dyn FnMut(PreparationState) + Send),
) -> Result<RuntimePaths, PrepareError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(PrepareError::Cancelled);
    }
    let (model_root, paths) = resolve_paths(config, lock)?;
    if config.model_directory.is_none() {
        report(PreparationState::checking(PrepareStep::Model));
        let model = lock
            .model(config.precision)
            .ok_or_else(|| RuntimeError::Manifest("selected precision has no asset".to_owned()))?;
        ensure_asset(
            downloader,
            prober,
            config,
            model,
            &model_root,
            PrepareStep::Model,
            cancellation,
            report,
        )
        .await?;
        ensure_asset(
            downloader,
            prober,
            config,
            &lock.tokens,
            &model_root,
            PrepareStep::Model,
            cancellation,
            report,
        )
        .await?;
    }
    if config.vad_model_path.is_none() {
        report(PreparationState::checking(PrepareStep::Vad));
        let vad_root = PathBuf::from(&config.data_root).join("models/silero");
        ensure_asset(
            downloader,
            prober,
            config,
            &lock.vad,
            &vad_root,
            PrepareStep::Vad,
            cancellation,
            report,
        )
        .await?;
    }
    report(PreparationState::checking(PrepareStep::Verify));
    if !verify_runtime(config, &paths, lock)? {
        return Err(PrepareError::Verification);
    }
    Ok(paths)
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the oracle's ensureAsset arguments"
)]
async fn ensure_asset(
    downloader: &dyn AssetDownloader,
    prober: &dyn ModelProber,
    config: &SpeechConfig,
    asset: &Asset,
    root: &Path,
    step: PrepareStep,
    cancellation: Option<&CancellationToken>,
    report: &mut (dyn FnMut(PreparationState) + Send),
) -> Result<(), PrepareError> {
    if matches_asset(&root.join(&asset.name), asset)? {
        return Ok(());
    }
    let origins = config.model_origin.as_ref().map_or_else(
        || config.model_origins.clone(),
        |origin| vec![origin.clone()],
    );
    let urls = order_model_sources(
        prober,
        &asset.url,
        &origins,
        config.model_probe_timeout_ms,
        cancellation,
    )
    .await?;
    let mut last: Option<DownloadError> = None;
    for url in urls {
        let candidate = Asset {
            url: url.clone(),
            ..asset.clone()
        };
        let mut on_progress = |completed, total| {
            report(PreparationState::downloading(
                step,
                &asset.name,
                completed,
                total,
            ));
        };
        match download_asset(downloader, &candidate, root, cancellation, &mut on_progress).await {
            Ok(_) => return Ok(()),
            Err(DownloadError::Cancelled) => return Err(PrepareError::Cancelled),
            Err(error @ DownloadError::Download(_)) => {
                if cancellation.is_some_and(CancellationToken::is_cancelled) {
                    return Err(PrepareError::Cancelled);
                }
                let DownloadError::Download(download) = &error else {
                    return Err(PrepareError::Cancelled);
                };
                let reason = download.download.reason;
                if matches!(
                    reason,
                    DownloadFailureReason::Storage | DownloadFailureReason::Unknown
                ) {
                    return Err(PrepareError::Download(error));
                }
                last = Some(error);
            }
        }
    }
    Err(PrepareError::Download(
        last.unwrap_or(DownloadError::Cancelled),
    ))
}
