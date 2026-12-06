//! Client-module boot protocol: the `__ModuleLoader__` registration facade, the
//! `__DSH_BOOT__` entry graph, and the `/plugins` bundle, source-map, chunk, and
//! package-asset routes.
//!
//! Ported from the oracle's `@deepseek-ai/dsh-client-modules` node half. The
//! contract, in the order the client reads it:
//!
//! * The served index carries the queue script that installs
//!   `window.__ModuleLoader__` in `queue` mode, then the application batches as
//!   advisory `<link rel="preload" as="script">` rows, then the parser-blocking
//!   bootstrap batch script(s), then `__DSH_BOOT__`. The bootstrap script's
//!   registration for [`CLIENT_MODULES_ID`] is what `create()` materializes;
//!   without it the shell fails with the oracle's own missing-preload text.
//! * Entry and batch URLs are document-relative combo references
//!   (`plugins/??<id>/client.js&rev=<rev>`). The route answers them under
//!   `/plugins` because `??…` becomes the request's query string.
//! * Every advertised combo and its `.map` answer `200` with
//!   [`IMMUTABLE_CACHE`]. A revision that is not advertised answers `404`
//!   instead of serving newer bytes.
//! * Package assets answer `200`/`304` with the entity tag equal to their
//!   request path, `nosniff`, and `script-src 'none'` for SVG. `HEAD` answers
//!   the same status and headers without a body; any other method answers `405`
//!   with `allow: GET, HEAD` before URL matching.
//!
//! Deliberate deviations, each owned here:
//!
//! * Rows come from a [`ClientModuleSource`] instead of a Cordis Loader scan.
//!   [`ManifestClientModules`] reads a `client-modules.json` document; the
//!   plugin-bridge inventory plugs in through
//!   [`ClientModuleRow::from_inventory`].
//! * The table is composed once at startup, so HMR (`rebuilt`, `onRebuilt`, and
//!   the previous-batch-generation fallback) has no counterpart.
//! * Authored `.map` relocation is not ported. Every combo map is the oracle's
//!   identity-section fallback, so DevTools still resolves the served lines.
//! * A revision derived from filesystem metadata uses modification time and
//!   size (plus change time on unix) instead of the oracle's two Node
//!   timestamps. The value is opaque on the wire: it only has to change when
//!   the artifact does.

use crate::boot::{BOOT_GLOBAL, BootRelease, IndexInjection, IndexInjectionPlacement};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Bootstrap package whose ordinary client bundle supplies the module-system
/// implementation; its batch is the parser-blocking stage.
pub const CLIENT_MODULES_ID: &str = "@deepseek-ai/dsh-client-modules";

/// Absolute route prefix serving every plugin resource.
pub const PLUGIN_ROUTE: &str = "/plugins";

/// Route segment between a package name and its asset path.
pub const PACKAGE_ASSET_SEGMENT: &str = "assets";

/// Versioned code is immutable; mismatched revisions are rejected instead of
/// serving newer bytes.
pub const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

/// Generated request URLs stay below conservative browser and intermediary
/// request-target limits.
pub const MAX_COMBO_URL_BYTES: usize = 3 * 1024;

/// Hex digits kept from a revision digest.
pub const HASH_REVISION_LENGTH: usize = 12;

/// Manifest file name advertised beside the served document.
pub const CLIENT_MODULE_MANIFEST: &str = "client-modules.json";

/// Methods the plugin route answers; any other method receives 405.
pub const RESOURCE_METHODS: &str = "GET, HEAD";

/// Revision placeholder used to project the longest combo URL of a partition.
const COMBO_REVISION_PLACEHOLDER: &str = "000000000000";

/// Media type served for each supported package-asset extension.
const PACKAGE_ASSET_MEDIA_TYPES: [(&str, &str); 9] = [
    (".svg", "image/svg+xml"),
    (".png", "image/png"),
    (".webp", "image/webp"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".woff2", "font/woff2"),
    (".woff", "font/woff"),
    (".ttf", "font/ttf"),
    (".otf", "font/otf"),
];

/// Recovery instruction shared by bundle diagnostics.
const CLIENT_BUNDLE_BUILD_INSTRUCTION: &str = "run `pnpm run build` before launch";

/// Unstable per-package test modes: a dedicated Script Realm, scoped
/// stylesheets, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientIsolation {
    /// A dedicated Script Realm.
    Script,
    /// Scoped stylesheets.
    Style,
    /// Both.
    #[serde(rename = "scriptandstyle")]
    ScriptAndStyle,
}

impl ClientIsolation {
    /// Wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Script => "script",
            Self::Style => "style",
            Self::ScriptAndStyle => "scriptandstyle",
        }
    }
}

/// Initial scheduling phase for one revisioned combo script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebBootBatchPhase {
    /// Parser-blocking bootstrap.
    Bootstrap,
    /// Preloaded application batch.
    Application,
}

impl WebBootBatchPhase {
    /// Wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::Application => "application",
        }
    }
}

/// One composed client entry: a `__DSH_BOOT__.entries` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebBootEntry {
    /// Entry name == package name.
    pub id: String,
    /// Revisioned single-resource combo reference, relative to the document.
    pub url: String,
    /// Opaque plugin-artifact revision used for cache busting.
    pub rev: String,
    /// Package-name dependency edges used for factory arrival; an empty list is
    /// emitted as absent, which the client normalizes to `[]`.
    pub inject: Vec<String>,
    /// Stage-one prefetch mark.
    pub immediately: bool,
    /// Non-baseline module specifiers this row requests.
    pub external: Vec<String>,
    /// Isolation switch copied from the row's declaration.
    pub isolation: Option<ClientIsolation>,
}

impl WebBootEntry {
    /// Wire form, with optional members omitted exactly as the oracle omits
    /// them.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        let mut row = Map::new();
        row.insert("id".to_owned(), Value::String(self.id.clone()));
        row.insert("url".to_owned(), Value::String(self.url.clone()));
        row.insert("rev".to_owned(), Value::String(self.rev.clone()));
        if !self.inject.is_empty() {
            row.insert("inject".to_owned(), json!(self.inject));
        }
        if self.immediately {
            row.insert("immediately".to_owned(), Value::Bool(true));
        }
        if !self.external.is_empty() {
            row.insert("external".to_owned(), json!(self.external));
        }
        if let Some(isolation) = self.isolation {
            row.insert(
                "isolation".to_owned(),
                Value::String(isolation.as_str().to_owned()),
            );
        }
        Value::Object(row)
    }
}

/// One initial combo script: a `__DSH_BOOT__.batches` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebBootBatch {
    /// Parser-blocking bootstrap or preloaded application scheduling.
    pub phase: WebBootBatchPhase,
    /// Content-addressed combo script reference, document-relative.
    pub url: String,
    /// Revision derived from the ordered entry revisions.
    pub rev: String,
    /// Graph entry ids whose factories the script registers.
    pub entries: Vec<String>,
}

impl WebBootBatch {
    /// Wire form.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        let mut row = Map::new();
        row.insert(
            "phase".to_owned(),
            Value::String(self.phase.as_str().to_owned()),
        );
        row.insert("url".to_owned(), Value::String(self.url.clone()));
        row.insert("rev".to_owned(), Value::String(self.rev.clone()));
        row.insert("entries".to_owned(), json!(self.entries));
        Value::Object(row)
    }
}

/// The composed client entry graph the host injects as `window.__DSH_BOOT__`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebBootGraph {
    /// Consistency anchor over the entry and batch descriptors.
    pub rev: String,
    /// Host release identity; absent when the host publishes none.
    pub release: Option<BootRelease>,
    /// Composed entries in module-graph order.
    pub entries: Vec<WebBootEntry>,
    /// Initial combo descriptors.
    pub batches: Vec<WebBootBatch>,
}

impl WebBootGraph {
    /// Compose a graph and its consistency anchor.
    #[must_use]
    pub fn compose(
        release: Option<BootRelease>,
        entries: Vec<WebBootEntry>,
        batches: Vec<WebBootBatch>,
    ) -> Self {
        let rows = entries
            .iter()
            .map(WebBootEntry::to_wire)
            .collect::<Vec<_>>();
        let batch_rows = batches
            .iter()
            .map(WebBootBatch::to_wire)
            .collect::<Vec<_>>();
        let mut anchor = Map::new();
        anchor.insert("entries".to_owned(), Value::Array(rows));
        anchor.insert("batches".to_owned(), Value::Array(batch_rows));
        let rev = short_hash(&Value::Object(anchor).to_string());
        Self {
            rev,
            release,
            entries,
            batches,
        }
    }

    /// JSON form of the graph.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        let mut value = Map::new();
        value.insert("rev".to_owned(), Value::String(self.rev.clone()));
        if let Some(release) = &self.release {
            let mut row = Map::new();
            row.insert("version".to_owned(), Value::String(release.version.clone()));
            if let Some(commit) = &release.commit {
                row.insert("commit".to_owned(), Value::String(commit.clone()));
            }
            value.insert("release".to_owned(), Value::Object(row));
        }
        let entries = self.entries.iter().map(WebBootEntry::to_wire).collect();
        let batches = self.batches.iter().map(WebBootBatch::to_wire).collect();
        value.insert("entries".to_owned(), Value::Array(entries));
        value.insert("batches".to_owned(), Value::Array(batches));
        Value::Object(value)
    }
}

/// The `dsh.client` declaration fields one inventory row carries: everything
/// the boot graph needs except the built artifact's location and revision.
///
/// This is the shape the plugin bridge's `clientModules` inventory already
/// reports (`id`, `inject`, `external`, `immediately`); feeding it into
/// [`ClientModuleRow::from_inventory`] is the whole adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientModuleInventory {
    /// Package name.
    pub id: String,
    /// Package rows whose factories must arrive first.
    pub inject: Vec<String>,
    /// Exact non-inject module requests.
    pub external: Vec<String>,
    /// Stage-one prefetch mark.
    pub immediately: bool,
}

/// One row a [`ClientModuleSource`] publishes: the inventory fields plus the
/// built bundle the route serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientModuleRow {
    /// Entry name == package name.
    pub id: String,
    /// Built browser artifact (the package's `exports["./client"]` target).
    pub bundle: PathBuf,
    /// Opaque revision; derived from the artifact when the row does not pin one.
    pub rev: String,
    /// Package-name dependency edges.
    pub inject: Vec<String>,
    /// Exact non-inject module requests.
    pub external: Vec<String>,
    /// Stage-one prefetch mark.
    pub immediately: bool,
    /// Isolation switch; `None` requests neither mode.
    pub isolation: Option<ClientIsolation>,
    /// Directory the package's `assets/*` exports resolve under.
    pub assets: Option<PathBuf>,
}

impl ClientModuleRow {
    /// Attach the built artifact to one inventory row.
    #[must_use]
    pub fn from_inventory(
        inventory: ClientModuleInventory,
        bundle: impl Into<PathBuf>,
        rev: impl Into<String>,
        assets: Option<PathBuf>,
    ) -> Self {
        Self {
            id: inventory.id,
            bundle: bundle.into(),
            rev: rev.into(),
            inject: inventory.inject,
            external: inventory.external,
            immediately: inventory.immediately,
            isolation: None,
            assets,
        }
    }
}

/// Where the boot graph's rows come from.
///
/// A source is asked once at server start; a failure there fails the host loud,
/// like the oracle's activation throw.
pub trait ClientModuleSource: Send + Sync {
    /// The rows this host serves.
    ///
    /// # Errors
    ///
    /// Returns the diagnostic for a malformed declaration or a missing bundle.
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String>;
}

/// A source with no rows: the graph still carries the release identity, and the
/// queue-script facade still precedes it.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyClientModules;

impl ClientModuleSource for EmptyClientModules {
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
        Ok(Vec::new())
    }
}

/// `client-modules.json` reader: one row per browser package.
///
/// ```json
/// {"rows": [{"id": "@deepseek-ai/dsh-client-modules",
///            "bundle": "node_modules/@deepseek-ai/dsh-client-modules/lib/client.js",
///            "immediately": true}]}
/// ```
///
/// `bundle` and `assets` resolve relative to the manifest. `rev` may pin the
/// revision; otherwise it is derived from the artifact metadata.
#[derive(Clone, Debug)]
pub struct ManifestClientModules {
    path: PathBuf,
}

impl ManifestClientModules {
    /// Read rows from one manifest file.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The manifest path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManifestDocument {
    #[serde(default)]
    rows: Vec<ManifestRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManifestRow {
    id: String,
    bundle: PathBuf,
    #[serde(default)]
    rev: Option<String>,
    #[serde(default)]
    inject: Vec<String>,
    #[serde(default)]
    external: Vec<String>,
    #[serde(default)]
    immediately: bool,
    #[serde(default)]
    isolation: Option<ClientIsolation>,
    #[serde(default)]
    assets: Option<PathBuf>,
}

impl ClientModuleSource for ManifestClientModules {
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
        let text = std::fs::read_to_string(&self.path).map_err(|error| {
            format!(
                "client-modules: cannot read {}: {error}",
                self.path.display()
            )
        })?;
        let document: ManifestDocument = serde_json::from_str(&text)
            .map_err(|error| format!("client-modules: {}: {error}", self.path.display()))?;
        let root = self.path.parent().unwrap_or_else(|| Path::new("."));
        let mut rows = Vec::with_capacity(document.rows.len());
        for row in document.rows {
            if row.id.trim().is_empty() {
                return Err(format!(
                    "client-modules: {}: a row must carry a non-empty id",
                    self.path.display()
                ));
            }
            let bundle = resolve_relative(root, &row.bundle);
            let rev = match row.rev {
                Some(rev) if rev.is_empty() => {
                    return Err(format!(
                        "client-modules: {} rev must be a non-empty string",
                        row.id
                    ));
                }
                Some(rev) => rev,
                None => artifact_revision(&bundle)?,
            };
            rows.push(ClientModuleRow {
                id: row.id,
                bundle,
                rev,
                inject: row.inject,
                external: row.external,
                immediately: row.immediately,
                isolation: row.isolation,
                assets: row.assets.map(|assets| resolve_relative(root, &assets)),
            });
        }
        Ok(rows)
    }
}

fn resolve_relative(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// One answer from the plugin route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginResponse {
    /// HTTP status.
    pub status: u16,
    /// Response header pairs, in emission order.
    pub headers: Vec<(&'static str, String)>,
    /// Response body; `None` for `HEAD`, `304`, and the empty refusals.
    pub body: Option<Vec<u8>>,
}

impl PluginResponse {
    /// The route's unknown-resource answer.
    #[must_use]
    pub fn not_found() -> Self {
        Self {
            status: 404,
            headers: Vec::new(),
            body: None,
        }
    }

    /// The route's method answer, checked before URL matching.
    #[must_use]
    pub fn method_not_allowed() -> Self {
        Self {
            status: 405,
            headers: vec![("allow", RESOURCE_METHODS.to_owned())],
            body: None,
        }
    }
}

/// One composed bundle record: the wire entry plus the bytes the route serves.
#[derive(Clone, Debug)]
struct ClientModuleRecord {
    entry: WebBootEntry,
    bundle: Vec<u8>,
    client_path: PathBuf,
    assets: Option<PathBuf>,
}

/// One advertised combo URL and what a request for it answers.
#[derive(Clone, Debug)]
struct ComboRoute {
    ids: Vec<String>,
    rev: String,
    source_map: bool,
}

/// The composed client-module table: boot graph plus the route answers.
#[derive(Debug)]
pub struct ClientModuleTable {
    records: Vec<ClientModuleRecord>,
    by_id: HashMap<String, usize>,
    routes: HashMap<String, ComboRoute>,
    graph: WebBootGraph,
    built: Mutex<HashMap<String, Arc<Vec<u8>>>>,
}

/// One `/plugins` response produced by the official client-modules service.
#[derive(Debug)]
pub struct ClientAsset {
    /// HTTP status.
    pub status: u16,
    /// Response headers in emission order.
    pub headers: Vec<(String, String)>,
    /// Response body.
    pub body: Vec<u8>,
}

/// Async source for official client-module assets (batches, chunks, runtime).
#[async_trait::async_trait]
pub trait ClientAssetSource: Send + Sync + std::fmt::Debug {
    /// Fetch one `/plugins` URL; `Ok(None)` means the source does not know it.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the sidecar transport fails.
    async fn asset(
        &self,
        method: &str,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<Option<ClientAsset>, String>;
}

/// One bundle borrowed for combo composition.
#[derive(Clone, Copy)]
struct BundleResource<'a> {
    id: &'a str,
    rev: &'a str,
    file_name: &'a str,
    bundle: &'a [u8],
}

impl<'a> BundleResource<'a> {
    fn of(record: &'a ClientModuleRecord) -> Self {
        Self {
            id: &record.entry.id,
            rev: &record.entry.rev,
            file_name: "client.js",
            bundle: &record.bundle,
        }
    }
}

/// One generated initial-load combo: its route keys, revision, and phase.
#[derive(Clone, Debug)]
struct BatchArtifact {
    url: String,
    rev: String,
    entries: Vec<String>,
    source_map_url: String,
    phase: WebBootBatchPhase,
}

impl BatchArtifact {
    fn descriptor(&self) -> WebBootBatch {
        WebBootBatch {
            phase: self.phase,
            url: self.url.trim_start_matches('/').to_owned(),
            rev: self.rev.clone(),
            entries: self.entries.clone(),
        }
    }
}

fn advertise(routes: &mut HashMap<String, ComboRoute>, artifact: &BatchArtifact) {
    routes.entry(artifact.url.clone()).or_insert(ComboRoute {
        ids: artifact.entries.clone(),
        rev: artifact.rev.clone(),
        source_map: false,
    });
    routes
        .entry(artifact.source_map_url.clone())
        .or_insert(ComboRoute {
            ids: artifact.entries.clone(),
            rev: artifact.rev.clone(),
            source_map: true,
        });
}

fn build_combo(
    records: &[ClientModuleRecord],
    indices: &[usize],
    revision: Option<&str>,
) -> BatchArtifact {
    let resources = indices
        .iter()
        .map(|index| BundleResource::of(&records[*index]))
        .collect::<Vec<_>>();
    let rev = revision.map_or_else(|| combo_revision(&resources), ToOwned::to_owned);
    let entries = resources
        .iter()
        .map(|resource| resource.id.to_owned())
        .collect();
    build_artifact(entries, rev, WebBootBatchPhase::Application)
}

fn build_batch(
    records: &[ClientModuleRecord],
    indices: &[usize],
    phase: WebBootBatchPhase,
) -> BatchArtifact {
    let resources = indices
        .iter()
        .map(|index| BundleResource::of(&records[*index]))
        .collect::<Vec<_>>();
    let rev = combo_revision(&resources);
    let entries = resources
        .iter()
        .map(|resource| resource.id.to_owned())
        .collect();
    build_artifact(entries, rev, phase)
}

fn build_artifact(entries: Vec<String>, rev: String, phase: WebBootBatchPhase) -> BatchArtifact {
    BatchArtifact {
        url: combo_url(&entries, &rev, false),
        rev: rev.clone(),
        entries: entries.clone(),
        source_map_url: combo_url(&entries, &rev, true),
        phase,
    }
}

/// Order composed rows so every requested dynamic package precedes its
/// consumers.
///
/// # Errors
///
/// Returns the oracle's diagnostic when a row requests itself or the module
/// graph has a cycle.
pub fn order_by_module_graph(entries: &[WebBootEntry]) -> Result<Vec<WebBootEntry>, String> {
    let mut rows_by_id = HashMap::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        rows_by_id.insert(entry.id.as_str(), index);
    }
    let mut ordered = Vec::with_capacity(entries.len());
    let mut placed = vec![false; entries.len()];
    let mut open: Vec<usize> = Vec::new();
    for index in 0..entries.len() {
        visit_entry(
            index,
            entries,
            &rows_by_id,
            &mut placed,
            &mut open,
            &mut ordered,
        )?;
    }
    Ok(ordered)
}

fn visit_entry(
    index: usize,
    entries: &[WebBootEntry],
    rows_by_id: &HashMap<&str, usize>,
    placed: &mut [bool],
    open: &mut Vec<usize>,
    ordered: &mut Vec<WebBootEntry>,
) -> Result<(), String> {
    if placed[index] {
        return Ok(());
    }
    let entry = &entries[index];
    if let Some(position) = open.iter().position(|open| *open == index) {
        let mut cycle = open[position..]
            .iter()
            .map(|index| entries[*index].id.as_str())
            .collect::<Vec<_>>();
        cycle.push(entry.id.as_str());
        return Err(format!(
            "client-modules: module graph cycle {} — a requested package row must precede its consumers, and factory-form CJS cannot deliver partial exports",
            cycle.join(" -> ")
        ));
    }
    open.push(index);
    for name in &entry.external {
        let dependency = rows_by_id
            .get(name.as_str())
            .or_else(|| rows_by_id.get(strip_client_suffix(name)));
        let Some(dependency) = dependency else {
            continue;
        };
        if *dependency == index {
            return Err(format!(
                "client-modules: \"{}\" requests module \"{name}\" that it answers itself — a row must not declare its own package in dsh.client.external",
                entry.id
            ));
        }
        visit_entry(*dependency, entries, rows_by_id, placed, open, ordered)?;
    }
    open.pop();
    placed[index] = true;
    ordered.push(entry.clone());
    Ok(())
}

/// Normalize a module specifier onto the graph row that owns it: `<id>/client`
/// and the bare package name resolve to the same row.
#[must_use]
pub fn strip_client_suffix(specifier: &str) -> &str {
    specifier.strip_suffix("/client").unwrap_or(specifier)
}

/// Partition one phase in graph order without allowing a generated URL above
/// the protocol limit.
fn partition_combo_records(
    records: &[ClientModuleRecord],
    indices: &[usize],
) -> Result<Vec<Vec<usize>>, String> {
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for index in indices {
        let mut candidate = current.clone();
        candidate.push(*index);
        if projected_combo_url_bytes(records, &candidate) <= MAX_COMBO_URL_BYTES {
            current = candidate;
            continue;
        }
        if current.is_empty() {
            return Err(combo_limit_error(&records[*index].entry.id));
        }
        chunks.push(std::mem::take(&mut current));
        current.push(*index);
        if projected_combo_url_bytes(records, &current) > MAX_COMBO_URL_BYTES {
            return Err(combo_limit_error(&records[*index].entry.id));
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    Ok(chunks)
}

fn combo_limit_error(id: &str) -> String {
    format!("client-modules: {id} exceeds the {MAX_COMBO_URL_BYTES}-byte combo URL limit")
}

/// Measure the longest browser-facing combo URL used to partition a resource
/// list.
fn projected_combo_url_bytes(records: &[ClientModuleRecord], indices: &[usize]) -> usize {
    let ids = indices
        .iter()
        .map(|index| records[*index].entry.id.clone())
        .collect::<Vec<_>>();
    combo_reference(&ids, COMBO_REVISION_PLACEHOLDER, true).len()
}

/// Combo query addressing one ordered plugin-file list.
fn combo_search(ids: &[String], rev: &str, source_map: bool) -> String {
    let resources = ids
        .iter()
        .map(|id| format!("{id}/client.js{}", if source_map { ".map" } else { "" }))
        .collect::<Vec<_>>()
        .join(",");
    format!("??{resources}&rev={rev}")
}

/// Absolute route URL for one combo resource.
fn combo_url(ids: &[String], rev: &str, source_map: bool) -> String {
    format!("{PLUGIN_ROUTE}/{}", combo_search(ids, rev, source_map))
}

/// Document-relative reference to one combo resource.
fn combo_reference(ids: &[String], rev: &str, source_map: bool) -> String {
    combo_url(ids, rev, source_map)
        .trim_start_matches('/')
        .to_owned()
}

/// Absolute route URL for one package-local chunk.
fn chunk_url(id: &str, file_name: &str, rev: &str, source_map: bool) -> String {
    format!(
        "{PLUGIN_ROUTE}/{id}/{file_name}{}?rev={rev}",
        if source_map { ".map" } else { "" }
    )
}

/// Percent-decode a browser-normalized request URL so a `rev` colon (`%3A`)
/// still matches the graph's raw revision.
fn normalize_request_url(url: &str) -> String {
    if !url.contains('%') {
        return url.to_owned();
    }
    let bytes = url.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Source-map reference stamped into one chunk script: the bare map file name,
/// because a script's map reference resolves against its own directory.
fn chunk_map_reference(file_name: &str, rev: &str) -> String {
    format!("{file_name}.map?rev={rev}")
}

/// `client.<name>.js` — one package-local chunk emitted beside the client entry.
fn is_client_chunk_file(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("client.")
        .and_then(|rest| rest.strip_suffix(".js"))
    else {
        return false;
    };
    let mut characters = rest.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
}

/// Media type of one package-asset path: only the final extension counts,
/// case-insensitively.
#[must_use]
pub fn package_asset_media_type(asset_path: &str) -> Option<&'static str> {
    let name = asset_path.rsplit(['/', '\\']).next().unwrap_or(asset_path);
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    PACKAGE_ASSET_MEDIA_TYPES
        .iter()
        .find(|(extension, _)| name[dot..].eq_ignore_ascii_case(extension))
        .map(|(_, media_type)| *media_type)
}

/// `/plugins/<package>/assets/<path>`: a scoped name spans two segments, and an
/// unscoped name never starts with `@`, so `@scope/assets/…` stays a chunk
/// request of the package `@scope/assets`.
fn package_asset_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(PLUGIN_ROUTE)?.strip_prefix('/')?;
    let (package, after) = if rest.starts_with('@') {
        let scope = rest.find('/')?;
        let name_start = scope + 1;
        let name = rest[name_start..].find('/')?;
        (&rest[..name_start + name], &rest[name_start + name + 1..])
    } else {
        rest.split_once('/')?
    };
    if package.is_empty() {
        return None;
    }
    let asset_path = after
        .strip_prefix(PACKAGE_ASSET_SEGMENT)?
        .strip_prefix('/')?;
    Some((package, asset_path))
}

/// Prepare one bundle's executable source and the source URL its map uses.
fn prepare_source(resource: &BundleResource<'_>) -> PreparedSource {
    let mut source = String::from_utf8_lossy(resource.bundle).into_owned();
    let source_url = take_trailer(&mut source, "//# sourceURL=");
    let _ = take_trailer(&mut source, "//# sourceMappingURL=");
    if !source.ends_with('\n') {
        source.push('\n');
    }
    let fallback_source = match source_url {
        None => format!("{PLUGIN_ROUTE}/{}/{}", resource.id, resource.file_name),
        Some(url) if url.starts_with('/') || is_absolute_reference(&url) => url,
        Some(url) => format!("/{url}"),
    };
    PreparedSource {
        source,
        fallback_source,
    }
}

/// Executable source plus the generated-file name used when no authored map
/// exists.
struct PreparedSource {
    source: String,
    fallback_source: String,
}

fn is_absolute_reference(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-')
        })
}

/// Remove one trailing `//# <marker><value>` line and return its value.
fn take_trailer(source: &mut String, marker: &str) -> Option<String> {
    let text = source.as_str();
    let trailing = if text.ends_with("\r\n") {
        2
    } else if text.ends_with('\n') {
        1
    } else {
        0
    };
    let end = text.len() - trailing;
    let line_start = text[..end].rfind('\n').map_or(0, |index| index + 1);
    let value = text[line_start..end].strip_prefix(marker)?.to_owned();
    let prefix_end = if line_start == 0 {
        0
    } else if text[..line_start].ends_with("\r\n") {
        line_start - 2
    } else {
        line_start - 1
    };
    source.truncate(prefix_end);
    Some(value)
}

/// Concatenate one or more factory registrations.
fn build_combo_script(resources: &[BundleResource<'_>], source_map_url: &str) -> String {
    let mut source = String::new();
    for resource in resources {
        source.push_str(&prepare_source(resource).source);
        source.push_str(";\n");
    }
    format!("{source}//# sourceMappingURL={source_map_url}\n")
}

/// Compose one indexed map from identity sections, one per resource.
fn build_combo_source_map(resources: &[BundleResource<'_>], file_name: &str) -> String {
    let mut sections = Vec::with_capacity(resources.len());
    let mut line = 0_usize;
    for resource in resources {
        let prepared = prepare_source(resource);
        sections.push(json!({
            "offset": { "line": line, "column": 0 },
            "map": {
                "version": 3,
                "names": [],
                "sources": [prepared.fallback_source],
                "sourcesContent": [prepared.source],
                "mappings": identity_mappings(&prepared.source),
            },
        }));
        line += count_newlines(&prepared.source) + 1;
    }
    let document = json!({ "version": 3, "file": file_name, "sections": sections });
    format!("{document}\n")
}

/// Map each generated line to the same line in a bundled JavaScript source.
fn identity_mappings(source: &str) -> String {
    let lines = count_newlines(source);
    let mut mappings = String::new();
    for index in 0..lines {
        if index > 0 {
            mappings.push(';');
        }
        mappings.push_str(if index == 0 { "AAAA" } else { "AACA" });
    }
    mappings
}

fn count_newlines(value: &str) -> usize {
    value.matches('\n').count()
}

/// Derive one combo revision from the ordered immutable row revisions.
fn combo_revision(resources: &[BundleResource<'_>]) -> String {
    let mut parts = Vec::with_capacity(resources.len() * 2);
    for resource in resources {
        parts.push(resource.id.to_owned());
        parts.push(resource.rev.to_owned());
    }
    framed_hash("combo", &parts)
}

/// Derive an entry revision from filesystem metadata without hashing contents.
///
/// # Errors
///
/// Returns the diagnostic when the artifact cannot be stat-ed.
pub fn artifact_revision(path: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        format!(
            "client-modules: cannot read client bundle metadata {}: {error}",
            path.display()
        )
    })?;
    let size = metadata.len().to_string();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let modified = format!(
            "{}",
            metadata.mtime() as f64 * 1000.0 + metadata.mtime_nsec() as f64 / 1e6
        );
        let changed = format!(
            "{}",
            metadata.ctime() as f64 * 1000.0 + metadata.ctime_nsec() as f64 / 1e6
        );
        Ok(framed_hash("plugin-artifact", &[modified, changed, size]))
    }
    #[cfg(not(unix))]
    {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or_else(
                || "0".to_owned(),
                |duration| {
                    format!(
                        "{}",
                        duration.as_secs() as f64 * 1000.0
                            + f64::from(duration.subsec_nanos()) / 1e6
                    )
                },
            );
        Ok(framed_hash("plugin-artifact", &[modified, size]))
    }
}

/// sha1 metadata hash shortened to 12 hex chars.
#[must_use]
pub fn short_hash(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    encode(&hasher.finalize())
}

/// Hash several response fields without allowing bytes to move across field
/// boundaries.
#[must_use]
pub fn framed_hash(domain: &str, parts: &[String]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    for part in parts {
        hasher.update(format!("{}:", part.len()).as_bytes());
        hasher.update(part.as_bytes());
    }
    encode(&hasher.finalize())
}

fn encode(digest: &[u8]) -> String {
    let mut encoded = String::with_capacity(HASH_REVISION_LENGTH);
    for byte in digest {
        encoded.push_str(&format!("{byte:02x}"));
        if encoded.len() >= HASH_REVISION_LENGTH {
            break;
        }
    }
    encoded.truncate(HASH_REVISION_LENGTH);
    encoded
}

/// The inline registration queue that [`boot_injections`] puts first: the
/// oracle's own facade text, byte for byte.
pub const QUEUE_SCRIPT: &str = "(()=>{\nconst pendingQueue=[]\nwindow.__ModuleLoader__={\n  mode:\"queue\",\n  pendingQueue,\n  load(registration){pendingQueue.push(registration)},\n  create(options){\n    if(this.mode!==\"queue\")throw new Error(\"client-modules: window.__ModuleLoader__.create called after module-system boot\")\n    const index=pendingQueue.findIndex(registration=>registration.id===\"@deepseek-ai/dsh-client-modules\")\n    const registration=pendingQueue[index]\n    if(registration===undefined)throw new Error(\"client-modules: HTML did not preload @deepseek-ai/dsh-client-modules/client.js\")\n    pendingQueue.splice(index,1)\n    const exports=registration.factory(specifier=>{\n      throw new Error('client-modules: @deepseek-ai/dsh-client-modules/client.js requested external \"'+specifier+'\" before the module system existed')\n    })\n    if(typeof exports!==\"object\"||exports===null||typeof exports.createClientModuleSystem!==\"function\"||typeof exports.apply!==\"function\"){\n      throw new Error(\"client-modules: @deepseek-ai/dsh-client-modules/client.js did not export the bootstrap module face\")\n    }\n    return exports.createClientModuleSystem(this,{id:registration.id,exports},options)\n  }\n}\n})()";

/// The boot protocol as index injection rows: the inline registration queue,
/// the application-batch preloads, the blocking bootstrap scripts, then the
/// graph global.
#[must_use]
pub fn boot_injections(graph: &WebBootGraph) -> Vec<IndexInjection> {
    let mut rows = vec![IndexInjection::Script {
        placement: IndexInjectionPlacement::Head,
        text: QUEUE_SCRIPT.to_owned(),
    }];
    for batch in graph
        .batches
        .iter()
        .filter(|batch| batch.phase == WebBootBatchPhase::Application)
    {
        rows.push(IndexInjection::ScriptPreload {
            src: batch.url.clone(),
        });
    }
    for batch in graph
        .batches
        .iter()
        .filter(|batch| batch.phase == WebBootBatchPhase::Bootstrap)
    {
        rows.push(IndexInjection::ScriptSrc {
            placement: IndexInjectionPlacement::Head,
            src: batch.url.clone(),
        });
    }
    rows.push(IndexInjection::Global {
        name: BOOT_GLOBAL.to_owned(),
        value: graph.to_wire(),
    });
    rows
}

impl ClientModuleTable {
    /// A table with no rows.
    #[must_use]
    pub fn empty(release: Option<BootRelease>) -> Self {
        Self {
            records: Vec::new(),
            by_id: HashMap::new(),
            routes: HashMap::new(),
            graph: WebBootGraph::compose(release, Vec::new(), Vec::new()),
            built: Mutex::new(HashMap::new()),
        }
    }

    /// Compose one table from source rows: order the entries by the module
    /// graph, partition them into batch combos, and advertise every combo, its
    /// map, and every entry's own single-resource combo.
    ///
    /// # Errors
    ///
    /// Returns the oracle's diagnostic for a duplicate id, a stage-one row that
    /// isolates its scripts, a missing bundle, a self-requesting or cyclic
    /// module graph, and a row whose combo URL alone exceeds
    /// [`MAX_COMBO_URL_BYTES`].
    pub fn build(release: Option<BootRelease>, rows: Vec<ClientModuleRow>) -> Result<Self, String> {
        let mut records = Vec::with_capacity(rows.len());
        let mut by_id = HashMap::with_capacity(rows.len());
        for row in rows {
            if by_id.contains_key(&row.id) {
                return Err(format!(
                    "client-modules: duplicate client-module row \"{}\"",
                    row.id
                ));
            }
            if row.isolation == Some(ClientIsolation::Script) && row.immediately {
                return Err(format!(
                    "client-modules: {} is a stage-one (immediately) row and cannot isolate its scripts",
                    row.id
                ));
            }
            let bundle = std::fs::read(&row.bundle).map_err(|_| {
                format!(
                    "client-modules: client bundle not found; {CLIENT_BUNDLE_BUILD_INSTRUCTION}:\n  package: {}\n  path: {}",
                    row.id,
                    row.bundle.display()
                )
            })?;
            let url = combo_reference(std::slice::from_ref(&row.id), &row.rev, false);
            by_id.insert(row.id.clone(), records.len());
            records.push(ClientModuleRecord {
                entry: WebBootEntry {
                    id: row.id,
                    url,
                    rev: row.rev,
                    inject: row.inject,
                    immediately: row.immediately,
                    external: row.external,
                    isolation: row.isolation,
                },
                bundle,
                client_path: row.bundle,
                assets: row.assets,
            });
        }

        let entries = records
            .iter()
            .map(|record| record.entry.clone())
            .collect::<Vec<_>>();
        let ordered = order_by_module_graph(&entries)?;
        let bootstrap = ordered
            .iter()
            .filter(|entry| entry.id == CLIENT_MODULES_ID)
            .filter_map(|entry| by_id.get(&entry.id).copied())
            .collect::<Vec<_>>();
        let application = ordered
            .iter()
            .filter(|entry| entry.id != CLIENT_MODULES_ID)
            .filter(|entry| entry.isolation != Some(ClientIsolation::Script))
            .filter_map(|entry| by_id.get(&entry.id).copied())
            .collect::<Vec<_>>();

        let mut batches = Vec::new();
        let mut routes = HashMap::new();
        for indices in partition_combo_records(&records, &bootstrap)? {
            let artifact = build_batch(&records, &indices, WebBootBatchPhase::Bootstrap);
            advertise(&mut routes, &artifact);
            batches.push(artifact.descriptor());
        }
        for indices in partition_combo_records(&records, &application)? {
            let artifact = build_batch(&records, &indices, WebBootBatchPhase::Application);
            advertise(&mut routes, &artifact);
            batches.push(artifact.descriptor());
        }
        for index in 0..records.len() {
            let artifact = build_combo(&records, &[index], Some(&records[index].entry.rev));
            routes.entry(artifact.url.clone()).or_insert(ComboRoute {
                ids: artifact.entries.clone(),
                rev: artifact.rev.clone(),
                source_map: false,
            });
            routes
                .entry(artifact.source_map_url.clone())
                .or_insert(ComboRoute {
                    ids: artifact.entries,
                    rev: artifact.rev,
                    source_map: true,
                });
        }

        let graph = WebBootGraph::compose(release, ordered, batches);
        Ok(Self {
            records,
            by_id,
            routes,
            graph,
            built: Mutex::new(HashMap::new()),
        })
    }

    /// The composed boot graph.
    #[must_use]
    pub fn graph(&self) -> &WebBootGraph {
        &self.graph
    }

    /// The advertised URL of one entry's own combo, when the entry exists.
    #[must_use]
    pub fn entry_url(&self, id: &str) -> Option<&str> {
        self.by_id
            .get(id)
            .map(|index| self.records[*index].entry.url.as_str())
    }

    /// Answer one `/plugins` request: method check, then package assets, then
    /// an advertised combo, then a current-revision package-local chunk, then
    /// 404.
    #[must_use]
    pub fn respond(
        &self,
        method: &str,
        path: &str,
        query: Option<&str>,
        if_none_match: Option<&str>,
    ) -> PluginResponse {
        self.respond_with_stale_bootstrap(method, path, query, if_none_match, false)
    }

    /// Like [`Self::respond`], but allow the client-modules bootstrap combo
    /// when a live sidecar asset source owns the real revision.
    #[must_use]
    pub fn respond_with_stale_bootstrap(
        &self,
        method: &str,
        path: &str,
        query: Option<&str>,
        if_none_match: Option<&str>,
        allow_stale_bootstrap: bool,
    ) -> PluginResponse {
        if method != "GET" && method != "HEAD" {
            return PluginResponse::method_not_allowed();
        }
        if let Some((package, asset_path)) = package_asset_path(path) {
            return self.asset_response(method, package, asset_path, if_none_match);
        }
        let request_url = match query {
            Some(query) => format!("{path}?{query}"),
            None => path.to_owned(),
        };
        let Some(route) = self.routes.get(&request_url).or_else(|| {
            if !allow_stale_bootstrap {
                return None;
            }
            let base = request_url
                .split_once("&rev=")
                .or_else(|| request_url.split_once("?rev="))
                .map_or(request_url.as_str(), |(base, _)| base);
            self.routes.iter().find_map(|(url, route)| {
                let candidate = url
                    .split_once("&rev=")
                    .or_else(|| url.split_once("?rev="))
                    .map_or(url.as_str(), |(base, _)| base);
                (candidate == base).then_some(route)
            })
        }) else {
            return self
                .chunk_response(&request_url)
                .unwrap_or_else(PluginResponse::not_found);
        };
        let Some(bytes) = self.combo_body(&request_url, route) else {
            return PluginResponse::not_found();
        };
        let content_type = if route.source_map {
            "application/json; charset=utf-8"
        } else {
            "text/javascript; charset=utf-8"
        };
        PluginResponse {
            status: 200,
            headers: vec![
                ("content-type", content_type.to_owned()),
                ("cache-control", IMMUTABLE_CACHE.to_owned()),
            ],
            body: (method == "GET").then(|| bytes.as_ref().clone()),
        }
    }

    /// Materialize one combo body once per process.
    fn combo_body(&self, request_url: &str, route: &ComboRoute) -> Option<Arc<Vec<u8>>> {
        if let Ok(built) = self.built.lock()
            && let Some(bytes) = built.get(request_url)
        {
            return Some(Arc::clone(bytes));
        }
        let mut resources = Vec::with_capacity(route.ids.len());
        for id in &route.ids {
            let index = self.by_id.get(id)?;
            resources.push(BundleResource::of(&self.records[*index]));
        }
        let bytes = if route.source_map {
            build_combo_source_map(&resources, "client.js")
        } else {
            build_combo_script(&resources, &combo_search(&route.ids, &route.rev, true))
        };
        let bytes = Arc::new(bytes.into_bytes());
        if let Ok(mut built) = self.built.lock() {
            built.insert(request_url.to_owned(), Arc::clone(&bytes));
        }
        Some(bytes)
    }

    /// Answer one package-asset request; unexported, `.`/`..`, missing, and
    /// directory paths answer 404.
    fn asset_response(
        &self,
        method: &str,
        package: &str,
        asset_path: &str,
        if_none_match: Option<&str>,
    ) -> PluginResponse {
        let Some(index) = self.by_id.get(package) else {
            return PluginResponse::not_found();
        };
        let Some(root) = &self.records[*index].assets else {
            return PluginResponse::not_found();
        };
        if asset_path.is_empty() {
            return PluginResponse::not_found();
        }
        let decoded = crate::server::percent_decode(asset_path);
        // Node reads `#` and `?` in an exports subpath as URL syntax, so those
        // requests never name a file.
        if decoded.contains('#') || decoded.contains('?') {
            return PluginResponse::not_found();
        }
        let Some(media_type) = package_asset_media_type(&decoded) else {
            return PluginResponse::not_found();
        };
        // `resolve_under` decodes the request path once and refuses traversal,
        // absolute paths, and drive-qualified segments.
        let Some(file) = crate::server::resolve_under(root, asset_path) else {
            return PluginResponse::not_found();
        };
        if !file.is_file() {
            return PluginResponse::not_found();
        }
        let etag = format!("\"{asset_path}\"");
        let mut headers = vec![
            ("content-type", media_type.to_owned()),
            ("cache-control", IMMUTABLE_CACHE.to_owned()),
            ("etag", etag.clone()),
            ("x-content-type-options", "nosniff".to_owned()),
        ];
        if media_type == "image/svg+xml" {
            headers.push(("content-security-policy", "script-src 'none'".to_owned()));
        }
        if if_none_match == Some(etag.as_str()) {
            return PluginResponse {
                status: 304,
                headers,
                body: None,
            };
        }
        let Ok(body) = std::fs::read(&file) else {
            return PluginResponse::not_found();
        };
        PluginResponse {
            status: 200,
            headers,
            body: (method == "GET").then_some(body),
        }
    }

    /// Build one package-local chunk response for an exact current-revision URL.
    fn chunk_response(&self, request_url: &str) -> Option<PluginResponse> {
        let pathname = request_url.split('?').next().unwrap_or(request_url);
        for record in &self.records {
            let prefix = format!("{PLUGIN_ROUTE}/{}/", record.entry.id);
            let Some(requested) = pathname.strip_prefix(&prefix) else {
                continue;
            };
            let source_map = requested.ends_with(".map");
            let file_name = if source_map {
                requested.strip_suffix(".map")?
            } else {
                requested
            };
            // The Node Client entry and its split chunks share this directory
            // but must never be served as browser factory scripts.
            if !is_client_chunk_file(file_name)
                || file_name == "client.node.js"
                || file_name.starts_with("client.node.")
            {
                return None;
            }
            let client_path = record.client_path.parent()?.join(file_name);
            if !client_path.is_file() {
                continue;
            }
            let expected = chunk_url(&record.entry.id, file_name, &record.entry.rev, source_map);
            if normalize_request_url(request_url) != normalize_request_url(&expected) {
                continue;
            }
            let bundle = std::fs::read(&client_path).ok()?;
            let resource = BundleResource {
                id: &record.entry.id,
                rev: &record.entry.rev,
                file_name,
                bundle: &bundle,
            };
            let body = if source_map {
                build_combo_source_map(std::slice::from_ref(&resource), file_name)
            } else {
                build_combo_script(
                    std::slice::from_ref(&resource),
                    &chunk_map_reference(file_name, &record.entry.rev),
                )
            };
            let content_type = if source_map {
                "application/json; charset=utf-8"
            } else {
                "text/javascript; charset=utf-8"
            };
            return Some(PluginResponse {
                status: 200,
                headers: vec![
                    ("content-type", content_type.to_owned()),
                    ("cache-control", IMMUTABLE_CACHE.to_owned()),
                ],
                body: Some(body.into_bytes()),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framed_hash_frames_each_field() {
        let first = framed_hash("combo", &["a".to_owned(), "bc".to_owned()]);
        let second = framed_hash("combo", &["ab".to_owned(), "c".to_owned()]);
        assert_eq!(first.len(), HASH_REVISION_LENGTH);
        assert_ne!(first, second);
        assert_ne!(
            framed_hash("combo", &["a".to_owned()]),
            framed_hash("plugin-artifact", &["a".to_owned()])
        );
        assert_eq!(short_hash("x"), short_hash("x"));
    }

    #[test]
    fn identity_mappings_follow_generated_lines() {
        assert_eq!(identity_mappings("a\n"), "AAAA");
        assert_eq!(identity_mappings("a\nb\n"), "AAAA;AACA");
        assert_eq!(identity_mappings("a\nb\nc\n"), "AAAA;AACA;AACA");
    }

    #[test]
    fn trailers_are_stripped_with_their_newlines() {
        let mut source = "body();\n//# sourceMappingURL=client.js.map\n".to_owned();
        assert_eq!(
            take_trailer(&mut source, "//# sourceMappingURL="),
            Some("client.js.map".to_owned())
        );
        assert_eq!(source, "body();");

        let mut source = "//# sourceURL=webpack://x.js".to_owned();
        assert_eq!(
            take_trailer(&mut source, "//# sourceURL="),
            Some("webpack://x.js".to_owned())
        );
        assert_eq!(source, "");
        assert_eq!(take_trailer(&mut source, "//# sourceURL="), None);
    }

    #[test]
    fn combo_references_are_document_relative_and_query_shaped() {
        let ids = vec!["@scope/pkg".to_owned()];
        assert_eq!(
            combo_reference(&ids, "abc", false),
            "plugins/??@scope/pkg/client.js&rev=abc"
        );
        assert_eq!(
            combo_url(&ids, "abc", true),
            "/plugins/??@scope/pkg/client.js.map&rev=abc"
        );
        assert_eq!(
            chunk_url("@scope/pkg", "client.extra.js", "abc", true),
            "/plugins/@scope/pkg/client.extra.js.map?rev=abc"
        );
    }

    #[test]
    fn chunk_revision_accepts_browser_percent_encoding() {
        assert_eq!(
            normalize_request_url("/plugins/@scope/pkg/client.extra.js?rev=1%3A2"),
            "/plugins/@scope/pkg/client.extra.js?rev=1:2"
        );
        assert_eq!(
            normalize_request_url("/plugins/@scope/pkg/client.extra.js?rev=1:2"),
            "/plugins/@scope/pkg/client.extra.js?rev=1:2"
        );
    }

    #[test]
    fn chunk_file_names_match_the_shared_pattern() {
        assert!(is_client_chunk_file("client.extra.js"));
        assert!(is_client_chunk_file("client.a-b_c.1.js"));
        assert!(!is_client_chunk_file("client.js"));
        assert!(!is_client_chunk_file("client..js"));
        assert!(!is_client_chunk_file("main.js"));
        assert!(!is_client_chunk_file("client.extra.mjs"));
    }

    #[test]
    fn package_asset_media_types_are_extension_only() {
        assert_eq!(
            package_asset_media_type("icons/whale-abc123.png"),
            Some("image/png")
        );
        assert_eq!(package_asset_media_type("FONT.WOFF2"), Some("font/woff2"));
        assert_eq!(package_asset_media_type("no-extension"), None);
        assert_eq!(package_asset_media_type(".hidden"), None);
        assert_eq!(package_asset_media_type("x.gif"), None);
    }

    #[test]
    fn package_asset_paths_split_scoped_and_unscoped_names() {
        assert_eq!(
            package_asset_path("/plugins/@scope/pkg/assets/icons/a.png"),
            Some(("@scope/pkg", "icons/a.png"))
        );
        assert_eq!(
            package_asset_path("/plugins/plain/assets/a.png"),
            Some(("plain", "a.png"))
        );
        assert_eq!(
            package_asset_path("/plugins/plain/assets/"),
            Some(("plain", ""))
        );
        assert_eq!(package_asset_path("/plugins/@scope/assets/a.png"), None);
        assert_eq!(package_asset_path("/plugins/plain/chunks/a.png"), None);
        assert_eq!(package_asset_path("/plugins/"), None);
    }

    #[test]
    fn ordering_puts_a_requested_package_before_its_consumer() {
        let entries = vec![
            entry("consumer", vec!["provider/client"]),
            entry("provider", Vec::new()),
        ];
        let ordered = order_by_module_graph(&entries).expect("order");
        assert_eq!(
            ordered
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["provider", "consumer"]
        );
    }

    #[test]
    fn ordering_rejects_self_requests_and_cycles() {
        let error = order_by_module_graph(&[entry("a", vec!["a/client"])]).expect_err("self");
        assert_eq!(
            error,
            "client-modules: \"a\" requests module \"a/client\" that it answers itself — a row must not declare its own package in dsh.client.external"
        );
        let error = order_by_module_graph(&[entry("a", vec!["b"]), entry("b", vec!["a"])])
            .expect_err("cycle");
        assert_eq!(
            error,
            "client-modules: module graph cycle a -> b -> a — a requested package row must precede its consumers, and factory-form CJS cannot deliver partial exports"
        );
    }

    #[test]
    fn empty_graph_still_carries_the_release_and_the_facade() {
        let graph = WebBootGraph::compose(
            Some(BootRelease {
                version: "1.2.3".to_owned(),
                commit: None,
            }),
            Vec::new(),
            Vec::new(),
        );
        let rows = boot_injections(&graph);
        let rendered = crate::boot::render_index("<head></head><body></body>", &rows);
        assert!(rendered.contains("window.__ModuleLoader__"));
        assert!(rendered.contains("globalThis[\"__DSH_BOOT__\"] = "));
        assert!(rendered.contains("\"entries\":[]"));
        assert!(rendered.contains("\"batches\":[]"));
        assert!(rendered.contains("\"release\":{\"version\":\"1.2.3\"}"));
    }

    fn entry(id: &str, external: Vec<&str>) -> WebBootEntry {
        WebBootEntry {
            id: id.to_owned(),
            url: format!("plugins/??{id}/client.js&rev=0"),
            rev: "0".to_owned(),
            inject: Vec::new(),
            immediately: false,
            external: external.into_iter().map(str::to_owned).collect(),
            isolation: None,
        }
    }
}
