//! Where one registration keeps its pinned files, and the entry skill it lists.
//!
//! Ports the construction and `readEntry` half of
//! `UpstreamSkillProvider` in `packages/connector/upstream-skills/src/index.ts`.
//! The directory is chosen from a configured skills directory, a profile's own
//! pin directory, or the shared cache; downloads, publishes, and pruning are
//! separate steps.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::entry::{EntryError, EntrySkill};
use crate::{ArchiveFetchError, DownloadError, UpstreamSkillSet};

/// Prefix of the directory name a pin is published under.
pub const PIN_PREFIX: &str = "skills-";
/// Precedence rank of packaged skill providers and local bundled roots.
pub const BUNDLED_SKILL_RANK: i32 = 600;

/// Model and user invocation controls of one skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvocationPolicy {
    /// Whether model-facing catalogs include the skill.
    pub model_invocable: bool,
    /// Whether human-facing catalogs include the skill.
    pub user_invocable: bool,
}

/// Base used by loaded skill bodies to resolve relative resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceBase {
    /// Files under a directory.
    Directory(PathBuf),
    /// Files under a URL.
    Url(String),
    /// A provider-defined opaque base.
    Opaque(String),
}

/// One entry skill contribution before it is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamSkillCandidate {
    /// Entry file path.
    pub path: PathBuf,
    /// Kebab-case skill name.
    pub name: String,
    /// Routing description.
    pub description: String,
    /// Invocation controls.
    pub invocation: InvocationPolicy,
    /// Discovery source.
    pub source: String,
    /// Provider that owns the body.
    pub provider: String,
    /// Precedence rank.
    pub rank: i32,
    /// Provider-specific locator.
    pub locator: String,
    /// Base for relative resources.
    pub resource_base: ResourceBase,
}

/// The loaded entry skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamSkillDefinition {
    /// Entry file path.
    pub path: PathBuf,
    /// Kebab-case skill name.
    pub name: String,
    /// Routing description.
    pub description: String,
    /// Invocation controls.
    pub invocation: InvocationPolicy,
    /// Discovery source.
    pub source: String,
    /// Provider that owns the body.
    pub provider: String,
    /// Base for relative resources.
    pub resource_base: ResourceBase,
    /// Markdown body.
    pub content: String,
}

/// Inputs that choose one registration's directory.
#[derive(Clone, Copy, Debug)]
pub struct LocationRequest<'a> {
    /// Provider/plugin name.
    pub name: &'a str,
    /// The pinned set's digest, whose first 16 characters name the pin.
    pub sha256: &'a str,
    /// The selected upstream directory inside the repository, for the
    /// missing-`skillsDir` diagnostic.
    pub repository_directory: &'a str,
    /// A configured directory holding the files at their repository paths.
    pub skills_dir: Option<&'a Path>,
    /// The profile's own pin directory, if a profile owns the download.
    pub profile_pins: Option<&'a Path>,
    /// The shared cache root used without a profile.
    pub cache_root: &'a Path,
}

/// The directory one registration reads and publishes into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamLocation {
    /// The pin directory.
    pub directory: PathBuf,
    /// The profile's pin parent, from which other pins are pruned.
    pub pins: Option<PathBuf>,
    /// Whether a configured `skillsDir` supplied the directory.
    pub configured: bool,
}

/// Why a registration's directory could not be chosen.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LocationError(pub String);

/// The pin directory name for one digest: `skills-` and its first 16 digits.
#[must_use]
pub fn pin_name(sha256: &str) -> String {
    let prefix = sha256.get(..16).unwrap_or(sha256);
    format!("{PIN_PREFIX}{prefix}")
}

/// Choose the directory a registration reads.
///
/// A configured `skills_dir` must be a directory and is used as given. A
/// profile's pin parent takes precedence over the shared cache, and only a
/// profile has pins to prune.
///
/// # Errors
///
/// A configured `skills_dir` that is not a directory, with the oracle's
/// diagnostic naming the directory that should hold the files.
pub fn resolve_location(request: &LocationRequest<'_>) -> Result<UpstreamLocation, LocationError> {
    let pin = pin_name(request.sha256);
    if let Some(skills_dir) = request.skills_dir {
        let directory = absolute(skills_dir);
        if !directory.is_dir() {
            return Err(LocationError(format!(
                "{}: skillsDir {} is not a directory; set it to a directory holding the files of {} at their repository paths",
                request.name,
                skills_dir.display(),
                request.repository_directory
            )));
        }
        return Ok(UpstreamLocation {
            directory,
            pins: None,
            configured: true,
        });
    }
    match request.profile_pins {
        Some(pins) => {
            let pins = absolute(pins);
            Ok(UpstreamLocation {
                directory: pins.join(&pin),
                pins: Some(pins),
                configured: false,
            })
        }
        None => Ok(UpstreamLocation {
            directory: absolute(request.cache_root).join(request.name).join(pin),
            pins: None,
            configured: false,
        }),
    }
}

/// Build the entry-skill candidate and definition a registration lists.
#[must_use]
pub fn entry_skill(
    provider: &str,
    entry_path: &Path,
    entry: &EntrySkill,
    directory: &Path,
) -> (UpstreamSkillCandidate, UpstreamSkillDefinition) {
    let path = entry_path.to_path_buf();
    let invocation = InvocationPolicy {
        model_invocable: true,
        user_invocable: true,
    };
    let source = "bundled".to_owned();
    let resource_base = ResourceBase::Directory(directory.to_path_buf());
    let candidate = UpstreamSkillCandidate {
        path: path.clone(),
        name: entry.name.clone(),
        description: entry.description.clone(),
        invocation,
        source: source.clone(),
        provider: provider.to_owned(),
        rank: BUNDLED_SKILL_RANK,
        locator: path.to_string_lossy().into_owned(),
        resource_base: resource_base.clone(),
    };
    let definition = UpstreamSkillDefinition {
        path,
        name: entry.name.clone(),
        description: entry.description.clone(),
        invocation,
        source,
        provider: provider.to_owned(),
        resource_base,
        content: entry.content.clone(),
    };
    (candidate, definition)
}

/// Resolve a path against the current directory and normalize `.`/`..`.
fn absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    normalize_path(&joined)
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => output.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            Component::Normal(part) => output.push(part),
        }
    }
    output
}

/// A read entry that did not produce a registration directory.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RegistrationError {
    /// The entry skill was unreadable.
    #[error("{0}")]
    Entry(#[from] EntryError),
    /// The directory could not be chosen.
    #[error("{0}")]
    Location(#[from] LocationError),
}

/// Read one registration's entry and choose its directory.
///
/// # Errors
///
/// The entry has no valid frontmatter, or a configured `skillsDir` is not a
/// directory.
pub fn prepare_registration(
    provider: &str,
    entry_path: &Path,
    request: &LocationRequest<'_>,
) -> Result<
    (
        UpstreamLocation,
        UpstreamSkillCandidate,
        UpstreamSkillDefinition,
    ),
    RegistrationError,
> {
    let entry = crate::entry::read_entry(provider, entry_path)?;
    let location = resolve_location(request)?;
    let (candidate, definition) = entry_skill(provider, entry_path, &entry, &location.directory);
    Ok((location, candidate, definition))
}

/// Whether the pinned files are in place at `directory`.
#[must_use]
pub fn installed(directory: &Path) -> bool {
    directory.is_dir()
}

/// Publish the verified files by writing a sibling staging directory and
/// renaming it into place. A destination another process published first is
/// kept, and the staging directory is always removed.
///
/// # Errors
///
/// A staging or destination write fails, or the caller cancels before the
/// rename.
pub async fn publish(
    files: &std::collections::BTreeMap<String, Vec<u8>>,
    directory: &Path,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(), PublishError> {
    if cancellation.is_cancelled() {
        return Err(PublishError(
            "the upstream skills download was cancelled".to_owned(),
        ));
    }
    let staging = staging_path(directory);
    let written = async {
        std::fs::create_dir_all(&staging)?;
        crate::write_files(files, &staging)?;
        if cancellation.is_cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        match std::fs::rename(&staging, directory) {
            Ok(()) => Ok(()),
            Err(error) if installed(directory) => {
                let _ = error;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    .await;
    let _ = std::fs::remove_dir_all(&staging);
    match written {
        Ok(()) => Ok(()),
        Err(_error) if cancellation.is_cancelled() => Err(PublishError(
            "the upstream skills download was cancelled".to_owned(),
        )),
        Err(error) => Err(PublishError(error.to_string())),
    }
}

fn staging_path(directory: &Path) -> PathBuf {
    let name = directory.file_name().map_or_else(
        || "skills".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    directory
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{name}-{}", uuid::Uuid::new_v4()))
}

/// Delete every `skills-` pin under `pins` except `current`. Failures are
/// reported for each pin and do not stop the others, matching the oracle's
/// logged warning.
///
/// # Errors
///
/// The pin directory cannot be read.
pub fn prune_pins(
    pins: &Path,
    current: &Path,
    warn: &mut dyn FnMut(&Path, &std::io::Error),
) -> Result<(), std::io::Error> {
    for entry in std::fs::read_dir(pins)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(PIN_PREFIX) || path == current {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(&path) {
            warn(&path, &error);
        }
    }
    Ok(())
}

/// Why publishing the pinned files failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PublishError(pub String);

/// Download sources and bound for one install.
#[derive(Clone, Copy, Debug)]
pub struct InstallConfig<'a> {
    /// Archive prefixes tried in order.
    pub urls: &'a [String],
    /// Bound for one prefix.
    pub timeout_ms: u64,
}

/// Why an install did not publish the pinned files.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    /// The caller withdrew the install.
    #[error("download cancelled")]
    Cancelled,
    /// A configured `skillsDir` is no longer a directory.
    #[error("{0}")]
    MissingSkillsDir(String),
    /// Every archive prefix failed.
    #[error("{0}")]
    Download(#[from] DownloadError),
    /// The verified files could not be published.
    #[error("{0}")]
    Publish(#[from] PublishError),
    /// The pin directory could not be read for pruning.
    #[error("{0}")]
    Prune(String),
}

/// One registration's entry skill and pinned directory.
pub struct UpstreamRegistration {
    provider: String,
    location: UpstreamLocation,
    set: UpstreamSkillSet,
    candidate: UpstreamSkillCandidate,
    definition: UpstreamSkillDefinition,
    install_gate: tokio::sync::Mutex<()>,
    start_download: tokio::sync::Mutex<Option<tokio_util::sync::CancellationToken>>,
    disposed: AtomicBool,
}

impl std::fmt::Debug for UpstreamRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UpstreamRegistration")
            .field("provider", &self.provider)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

impl UpstreamRegistration {
    /// Read the entry and choose the pin directory.
    ///
    /// # Errors
    ///
    /// The entry has no valid frontmatter, or a configured `skillsDir` is not a
    /// directory.
    pub fn new(
        provider: &str,
        entry_path: &Path,
        set: UpstreamSkillSet,
        location: UpstreamLocation,
    ) -> Result<Self, RegistrationError> {
        let entry = crate::entry::read_entry(provider, entry_path)?;
        Ok(Self::from_entry(provider, entry_path, entry, set, location))
    }

    /// Build a registration from an entry already loaded from packaged text.
    #[must_use]
    pub fn from_entry(
        provider: &str,
        entry_path: &Path,
        entry: crate::entry::EntrySkill,
        set: UpstreamSkillSet,
        location: UpstreamLocation,
    ) -> Self {
        let (candidate, definition) =
            entry_skill(provider, entry_path, &entry, &location.directory);
        Self {
            provider: provider.to_owned(),
            location,
            set,
            candidate,
            definition,
            install_gate: tokio::sync::Mutex::new(()),
            start_download: tokio::sync::Mutex::new(None),
            disposed: AtomicBool::new(false),
        }
    }

    /// The provider name.
    #[must_use]
    pub fn provider_name(&self) -> &str {
        &self.provider
    }

    /// The pin directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.location.directory
    }

    /// Whether the pinned files are in place.
    #[must_use]
    pub fn installed(&self) -> bool {
        crate::provider::installed(&self.location.directory)
    }

    /// The entry candidate, only while the files are in place.
    #[must_use]
    pub fn candidate(&self) -> Option<&UpstreamSkillCandidate> {
        self.installed().then_some(&self.candidate)
    }

    /// The loaded entry skill, only while the files are in place.
    #[must_use]
    pub fn definition(&self) -> Option<&UpstreamSkillDefinition> {
        self.installed().then_some(&self.definition)
    }

    /// Download, verify, publish, and prune once; installs are serialized and
    /// a later one sees the files already in place.
    ///
    /// # Errors
    ///
    /// The caller's cancellation, a missing configured `skillsDir`, every
    /// download source failing, a publish failure, or a prune read failure.
    pub async fn install<DownloadWarn, PruneWarn>(
        &self,
        client: &reqwest::Client,
        config: InstallConfig<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        download_warn: &mut DownloadWarn,
        prune_warn: &mut PruneWarn,
    ) -> Result<(), InstallError>
    where
        DownloadWarn: FnMut(&str, &ArchiveFetchError) + Send,
        PruneWarn: FnMut(&Path, &std::io::Error) + Send,
    {
        if self.disposed.load(Ordering::Acquire) {
            return Err(InstallError::Cancelled);
        }
        if self.installed() {
            return Ok(());
        }
        if self.location.configured {
            return Err(InstallError::MissingSkillsDir(format!(
                "{}: skillsDir {} is not a directory; set it to a directory holding the files of {} at their repository paths",
                self.provider,
                self.location.directory.display(),
                self.set.selection.directory
            )));
        }
        let guard = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(InstallError::Cancelled),
            guard = self.install_gate.lock() => guard,
        };
        if self.installed() {
            drop(guard);
            return Ok(());
        }
        let files = match crate::download_skill_set(
            client,
            &self.set,
            config.urls,
            config.timeout_ms,
            cancellation,
            download_warn,
        )
        .await
        {
            Ok(files) => files,
            Err(DownloadError::Cancelled) => return Err(InstallError::Cancelled),
            Err(error) => return Err(InstallError::Download(error)),
        };
        crate::provider::publish(&files, &self.location.directory, cancellation).await?;
        if let Some(pins) = &self.location.pins {
            prune_pins(pins, &self.location.directory, prune_warn)
                .map_err(|error| InstallError::Prune(error.to_string()))?;
        }
        drop(guard);
        Ok(())
    }
}

/// Owned download sources for a background start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartConfig {
    /// Archive prefixes tried in order.
    pub urls: Vec<String>,
    /// Bound for one prefix.
    pub timeout_ms: u64,
}

impl UpstreamRegistration {
    /// Start the download in the background unless the files are already in
    /// place or a download is running. A failed background download is logged
    /// and cleared, so a later `install` tries again.
    pub fn start(self: &Arc<Self>, client: reqwest::Client, config: StartConfig) {
        self.start_with(
            client,
            config,
            tokio_util::sync::CancellationToken::new(),
            || {},
        );
    }

    /// Start the background download and report its settlement.
    ///
    /// `external` cancels a running download when the registration's provider
    /// or plugin lifetime ends. `settled` runs once after the download settles
    /// unless the registration was disposed; a skill provider uses it to
    /// invalidate its catalog after new files are published.
    pub fn start_with<Settled>(
        self: &Arc<Self>,
        client: reqwest::Client,
        config: StartConfig,
        external: tokio_util::sync::CancellationToken,
        settled: Settled,
    ) where
        Settled: FnOnce() + Send + 'static,
    {
        if self.disposed.load(Ordering::Acquire) || self.installed() {
            return;
        }
        let token = tokio_util::sync::CancellationToken::new();
        {
            let Ok(mut slot) = self.start_download.try_lock() else {
                return;
            };
            if slot.is_some() {
                return;
            }
            *slot = Some(token.clone());
        }
        let provider = self.provider.clone();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let bridge = tokio::spawn({
                let token = token.clone();
                async move {
                    external.cancelled().await;
                    token.cancel();
                }
            });
            let mut download_warn = |message: &str, error: &ArchiveFetchError| {
                eprintln!("[upstream-skills] {provider}: {message}: {error}");
            };
            let mut prune_warn = |path: &Path, error: &std::io::Error| {
                eprintln!(
                    "[upstream-skills] {provider}: could not delete {}: {error}",
                    path.display()
                );
            };
            let urls = config.urls;
            let _ = this
                .install(
                    &client,
                    InstallConfig {
                        urls: &urls,
                        timeout_ms: config.timeout_ms,
                    },
                    &token,
                    &mut download_warn,
                    &mut prune_warn,
                )
                .await;
            bridge.abort();
            let mut slot = this.start_download.lock().await;
            if slot.as_ref() == Some(&token) {
                *slot = None;
            }
            drop(slot);
            if !this.disposed.load(Ordering::Acquire) {
                settled();
            }
        });
    }

    /// Stop the registration: cancel any running download, wait for an install
    /// to settle, and refuse later work.
    pub async fn dispose(&self) {
        self.disposed.store(true, Ordering::Release);
        let token = self.start_download.lock().await.take();
        if let Some(token) = token {
            token.cancel();
        }
        let _guard = self.install_gate.lock().await;
    }
}
