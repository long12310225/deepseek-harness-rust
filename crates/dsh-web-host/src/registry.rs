//! A loopback fixture npm registry plus matching market indexes.
//!
//! The Playwright suite installs the unscoped `dsh-fixture-bundle` through the
//! sidecar's pnpm path. The desktop UI suite installs the scoped
//! `@dsh-fixture/bundle` without a `--registry` argument: its `.npmrc` points
//! that scope at this server, so pnpm can still resolve the full profile's
//! existing dependencies from their normal registry.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use base64::Engine as _;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::json;
use sha2::{Digest, Sha512};

const UNSCOPED: &str = "dsh-fixture-bundle";
const SCOPED: &str = "@dsh-fixture/bundle";

/// One running fixture registry.
pub struct FixtureRegistry {
    /// Absolute URL of the unscoped market index.
    pub index_url: String,
    /// Absolute URL of the scoped market index (no registry field).
    pub scoped_index_url: String,
    /// Registry base URL ending in `/`.
    pub registry_url: String,
    /// Kept alive for the host's lifetime.
    _handle: tokio::task::JoinHandle<()>,
}

struct State {
    unscoped_index: Vec<u8>,
    scoped_index: Vec<u8>,
    unscoped_packument: Vec<u8>,
    scoped_packument: Vec<u8>,
    unscoped_tarballs: BTreeMap<String, Vec<u8>>,
    scoped_tarballs: BTreeMap<String, Vec<u8>>,
}

impl State {
    fn serve(&self, path: &str) -> Response {
        if path == "/fixture/index.json" {
            return json_response(&self.unscoped_index);
        }
        if path == "/fixture/scoped/index.json" {
            return json_response(&self.scoped_index);
        }
        if path.starts_with("/fixture-scoped/bundle-") && path.ends_with(".tgz") {
            let version = path
                .trim_start_matches("/fixture-scoped/bundle-")
                .trim_end_matches(".tgz");
            return tarball_response(self.scoped_tarballs.get(version));
        }
        if path.starts_with("/dsh-fixture-bundle/-/") && path.ends_with(".tgz") {
            let name = path.trim_start_matches("/dsh-fixture-bundle/-/");
            let version = name
                .strip_prefix("dsh-fixture-bundle-")
                .and_then(|name| name.strip_suffix(".tgz"))
                .unwrap_or_default();
            return tarball_response(self.unscoped_tarballs.get(version));
        }
        if path.contains("@dsh-fixture") && !path.contains("/-/") && !path.ends_with(".tgz") {
            return json_response(&self.scoped_packument);
        }
        if path.ends_with("/dsh-fixture-bundle") || path == "/dsh-fixture-bundle" {
            return json_response(&self.unscoped_packument);
        }
        StatusCode::NOT_FOUND.into_response()
    }
}

fn json_response(bytes: &[u8]) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], bytes.to_vec()).into_response()
}

fn tarball_response(bytes: Option<&Vec<u8>>) -> Response {
    match bytes {
        Some(bytes) => (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            bytes.clone(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Bind and serve the registry on a loopback port.
///
/// # Errors
///
/// The loopback listener cannot be bound.
pub async fn start() -> Result<FixtureRegistry, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("fixture registry cannot bind: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("fixture registry has no address: {error}"))?;
    let base = format!("http://{address}");
    let mut unscoped_tarballs = BTreeMap::new();
    let mut scoped_tarballs = BTreeMap::new();
    for (version, greeting) in [("1.0.0", "hello"), ("1.1.0", "hola")] {
        unscoped_tarballs.insert(version.to_owned(), tarball(UNSCOPED, version, greeting));
        scoped_tarballs.insert(version.to_owned(), tarball(SCOPED, version, greeting));
    }
    let unscoped_packument = packument(UNSCOPED, &base, &unscoped_tarballs, true)?;
    let scoped_packument = packument(SCOPED, &base, &scoped_tarballs, false)?;
    let unscoped_index = index(UNSCOPED, "Fixture registry", true, &base)?;
    let scoped_index = index(SCOPED, "Fixture scoped registry", false, &base)?;
    let state = Arc::new(State {
        unscoped_index,
        scoped_index,
        unscoped_packument,
        scoped_packument,
        unscoped_tarballs,
        scoped_tarballs,
    });
    let app = Router::new().fallback(move |uri: Uri, _request: Request| {
        let state = state.clone();
        async move { state.serve(uri.path()) }
    });
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(FixtureRegistry {
        index_url: format!("{base}/fixture/index.json"),
        scoped_index_url: format!("{base}/fixture/scoped/index.json"),
        registry_url: format!("{base}/"),
        _handle: handle,
    })
}

fn packument(
    name: &str,
    base: &str,
    tarballs: &BTreeMap<String, Vec<u8>>,
    registry_in_dist: bool,
) -> Result<Vec<u8>, String> {
    let mut versions = serde_json::Map::new();
    for (version, bytes) in tarballs {
        let integrity = integrity(bytes);
        let tarball = if name.starts_with('@') {
            format!("{base}/fixture-scoped/bundle-{version}.tgz")
        } else {
            format!("{base}/dsh-fixture-bundle/-/dsh-fixture-bundle-{version}.tgz")
        };
        let mut manifest = json!({
            "name": name,
            "version": version,
            "type": "module",
            "exports": { "./client": "./client.js" },
            "dsh": {
                "bundle": { "patch": "./cordis.patch.yml" },
                "client": { "platform": "web", "immediately": true }
            },
            "dist": { "tarball": tarball, "integrity": integrity }
        });
        if registry_in_dist {
            manifest["dist"]["registry"] = json!(base);
        }
        versions.insert(version.clone(), manifest);
    }
    serde_json::to_vec(&json!({
        "name": name,
        "dist-tags": { "latest": "1.1.0" },
        "versions": versions
    }))
    .map_err(|error| format!("fixture packument: {error}"))
}

fn index(name: &str, title: &str, registry: bool, base: &str) -> Result<Vec<u8>, String> {
    let source = if registry {
        json!({ "type": "npm", "registry": base })
    } else {
        json!({ "type": "npm" })
    };
    serde_json::to_vec(&json!({
        "format": 1,
        "title": title,
        "plugins": [{
            "name": name,
            "title": { "en": "Fixture bundle" },
            "description": { "en": "A bundle installed from the loopback fixture registry." },
            "versions": [{
                "version": "1.0.0",
                "publishTimestamp": 1_699_000_000,
                "source": source,
                "engines": {}
            }, {
                "version": "1.1.0",
                "publishTimestamp": 1_700_000_000,
                "source": source,
                "engines": {}
            }]
        }]
    }))
    .map_err(|error| format!("fixture index: {error}"))
}

fn integrity(bytes: &[u8]) -> String {
    let sha512 = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes));
    format!("sha512-{sha512}")
}

fn tarball(name: &str, version: &str, greeting: &str) -> Vec<u8> {
    let plugin = format!(
        r#"export const name = "fixture-bundle-tool"
export const inject = ["tools"]
export function apply(ctx) {{
  ctx.tools.register({{
    name: "fixture_bundle_hello",
    description: "Greet the caller from the installed bundle.",
    parameters: {{
      type: "object",
      properties: {{ who: {{ type: "string" }} }},
      required: ["who"],
      additionalProperties: false
    }},
    execute: (args) => ({{ greeting: `{greeting} ${{args.who}}` }})
  }})
}}
"#
    );
    let manifest = format!(
        r#"{{
  "name": "{name}",
  "version": "{version}",
  "private": true,
  "type": "module",
  "exports": {{ "./client": "./client.js" }},
  "dsh": {{
    "bundle": {{ "patch": "./cordis.patch.yml" }},
    "client": {{ "platform": "web", "immediately": true }}
  }}
}}"#
    );
    let files = [
        ("package.json", manifest),
        (
            "cordis.patch.yml",
            "- insert:\n    - id: fixture-bundle-tool\n      name: ./plugin.js\n".to_owned(),
        ),
        ("plugin.js", plugin),
        (
            "client.js",
            "export const fixtureBundleClient = true\n".to_owned(),
        ),
    ];
    let mut tar = tar::Builder::new(Vec::new());
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        header.set_cksum();
        tar.append_data(&mut header, format!("package/{name}"), content.as_bytes())
            .expect("append tar entry");
    }
    let bytes = tar.into_inner().expect("tar bytes");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&bytes).expect("gzip");
    encoder.finish().expect("gzip finish")
}
