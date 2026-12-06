//! Install-spec forms and the pinned Git origin used to decide whether a Git
//! installation can update to a market version.
//!
//! Ports `packages/boot/plugin-manager/src/install-spec.ts`.

use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use url::Url;

static GIT_SHORTHAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:github|gitlab|bitbucket|gist):").expect("shorthand"));
static GIT_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^git(?:\+[a-z]+)?://|^git@[^:]+:").expect("git url"));
static HOSTED_REPOSITORY_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://[^/]+/[^/]+/[^/#]+(?:\.git)?(?:#.*)?$").expect("hosted url")
});
static TARBALL_SPEC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:tgz|tar\.gz)(?:#.*)?$").expect("tarball"));
static PACKAGE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:@[a-z0-9][a-z0-9._~-]*/)?[a-z0-9][a-z0-9._~-]*$").expect("package name")
});
static RELATIVE_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\.{1,2}(?:[\\/]|$)").expect("relative"));
static FILE_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:file|link):").expect("file link"));
static SHORTHAND_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([a-z]+):").expect("shorthand key"));
static SCP_HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^git@([^:]+):").expect("scp host"));
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").expect("scheme"));
static USER_INFO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^@/]+@").expect("user info"));
static FULL_COMMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{40}$").expect("commit"));

const PACKAGE_NAME_MAX_LENGTH: usize = 214;

/// One spec read into its form and the parts an inspection needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedInstallSpec {
    /// A registry name with an optional range.
    Registry {
        /// The trimmed spec.
        spec: String,
        /// Package name.
        name: String,
        /// Version range, tag, or alias.
        range: Option<String>,
    },
    /// An absolute local directory.
    Path {
        /// The trimmed spec.
        spec: String,
        /// Absolute path without a `file:`/`link:` prefix.
        path: String,
    },
    /// A local or HTTP tarball.
    Tarball {
        /// The trimmed spec.
        spec: String,
        /// Absolute path for a local tarball.
        path: Option<String>,
        /// Host the tarball is fetched from.
        host: Option<String>,
    },
    /// A Git repository.
    Git {
        /// The trimmed spec.
        spec: String,
        /// Host pnpm fetches the repository from.
        host: String,
    },
}

/// A spec neither pnpm nor the registry would take.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("plugin-manager: {reason}: {spec}")]
pub struct InstallSpecError {
    /// The spec as typed, trimmed.
    pub spec: String,
    /// Why it is refused, as one sentence.
    pub reason: String,
}

impl InstallSpecError {
    fn new(spec: &str, reason: impl Into<String>) -> Self {
        Self {
            spec: spec.to_owned(),
            reason: reason.into(),
        }
    }
}

/// Read a spec into its form.
///
/// # Errors
///
/// An empty spec, a relative path, a name the registry refuses, or a URL that
/// is neither a Git host nor a tarball.
pub fn parse_install_spec(raw: &str) -> Result<ParsedInstallSpec, InstallSpecError> {
    let spec = raw.trim();
    if spec.is_empty() {
        return Err(InstallSpecError::new(
            spec,
            "the package spec must not be empty",
        ));
    }
    let path = FILE_LINK.replace(spec, "").into_owned();
    if path != spec || Path::new(&path).is_absolute() {
        if !Path::new(&path).is_absolute() {
            return Err(InstallSpecError::new(spec, "a local path must be absolute"));
        }
        return Ok(if TARBALL_SPEC.is_match(&path) {
            ParsedInstallSpec::Tarball {
                spec: spec.to_owned(),
                path: Some(path),
                host: None,
            }
        } else {
            ParsedInstallSpec::Path {
                spec: spec.to_owned(),
                path,
            }
        });
    }
    if RELATIVE_PATH.is_match(spec) {
        return Err(InstallSpecError::new(spec, "a local path must be absolute"));
    }
    let git = GIT_SHORTHAND.is_match(spec)
        || GIT_URL.is_match(spec)
        || HOSTED_REPOSITORY_URL.is_match(spec);
    if git && !TARBALL_SPEC.is_match(spec) {
        return Ok(ParsedInstallSpec::Git {
            spec: spec.to_owned(),
            host: git_host(spec),
        });
    }
    if spec.to_ascii_lowercase().starts_with("http://")
        || spec.to_ascii_lowercase().starts_with("https://")
    {
        if TARBALL_SPEC.is_match(spec) {
            return Ok(ParsedInstallSpec::Tarball {
                spec: spec.to_owned(),
                path: None,
                host: Url::parse(spec)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned)),
            });
        }
        return Err(InstallSpecError::new(
            spec,
            "a URL must point at a git repository or a tarball",
        ));
    }
    let at = spec
        .char_indices()
        .skip(1)
        .find(|(_, character)| *character == '@')
        .map(|(position, _)| position);
    let (name, range) = match at {
        Some(position) => (&spec[..position], Some(spec[position + 1..].to_owned())),
        None => (spec, None),
    };
    if name.len() > PACKAGE_NAME_MAX_LENGTH || !PACKAGE_NAME.is_match(name) {
        return Err(InstallSpecError::new(
            spec,
            "not a package name the registry accepts",
        ));
    }
    if range.as_deref() == Some("") {
        return Err(InstallSpecError::new(
            spec,
            "a version after @ must not be empty",
        ));
    }
    Ok(ParsedInstallSpec::Registry {
        spec: spec.to_owned(),
        name: name.to_owned(),
        range,
    })
}

/// Where a Git spec pinned to a full commit installs from: the lower-case host
/// and repository path, without transport, user, or `.git`, then `#` and the
/// `path:` directory.
#[must_use]
pub fn pinned_git_origin(spec: &str) -> Option<String> {
    let parsed = parse_install_spec(spec).ok()?;
    if !matches!(parsed, ParsedInstallSpec::Git { .. }) {
        return None;
    }
    let hash = spec.find('#')?;
    let parameters: Vec<&str> = spec[hash + 1..].split('&').collect();
    let paths: Vec<&str> = parameters
        .iter()
        .copied()
        .filter(|part| part.starts_with("path:"))
        .collect();
    let others: Vec<&str> = parameters
        .iter()
        .copied()
        .filter(|part| !part.starts_with("path:"))
        .collect();
    if paths.len() > 1 || others.len() != 1 || !FULL_COMMIT.is_match(others[0]) {
        return None;
    }
    let path = paths
        .first()
        .map(|path| path["path:".len()..].trim_matches('/'))
        .unwrap_or("");
    let mut location = shorthand_location(&spec[..hash]);
    if location.len() >= 4 && location[..4].eq_ignore_ascii_case("git+") {
        location = location[4..].to_owned();
    }
    location = SCHEME.replace(&location, "").into_owned();
    location = USER_INFO.replace(&location, "").into_owned();
    location = scp_to_path(&location);
    while location.ends_with('/') {
        location.pop();
    }
    if location.to_ascii_lowercase().ends_with(".git") {
        location.truncate(location.len() - 4);
    }
    if let Some(slash) = location.find('/') {
        location.replace_range(..slash, &location[..slash].to_ascii_lowercase());
    } else {
        location = location.to_ascii_lowercase();
    }
    Some(format!("{location}#{path}"))
}

fn git_host(spec: &str) -> String {
    if let Some(captures) = SHORTHAND_KEY.captures(spec) {
        let key = captures[1].to_ascii_lowercase();
        if let Some(host) = shorthand_host(&key) {
            return host.to_owned();
        }
    }
    if let Some(captures) = SCP_HOST.captures(spec) {
        return captures[1].to_ascii_lowercase();
    }
    let stripped = if spec.len() >= 4 && spec[..4].eq_ignore_ascii_case("git+") {
        &spec[4..]
    } else {
        spec
    };
    let Ok(url) = Url::parse(stripped) else {
        return String::new();
    };
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

fn shorthand_host(key: &str) -> Option<&'static str> {
    match key {
        "github" => Some("github.com"),
        "gitlab" => Some("gitlab.com"),
        "bitbucket" => Some("bitbucket.org"),
        "gist" => Some("gist.github.com"),
        _ => None,
    }
}

fn shorthand_location(location: &str) -> String {
    let lower = location.to_ascii_lowercase();
    for (prefix, host) in [
        ("github:", "github.com"),
        ("gitlab:", "gitlab.com"),
        ("bitbucket:", "bitbucket.org"),
        ("gist:", "gist.github.com"),
    ] {
        if lower.starts_with(prefix) {
            return format!("{host}/{}", &location[prefix.len()..]);
        }
    }
    location.to_owned()
}

/// Replace the first `host:path` colon with `/`, unless the colon introduces a
/// port number.
fn scp_to_path(location: &str) -> String {
    let Some(colon) = location.find(':') else {
        return location.to_owned();
    };
    if location[..colon].contains('/') {
        return location.to_owned();
    }
    let after = location[colon + 1..].chars().next();
    if after.is_some_and(|character| character.is_ascii_digit()) {
        return location.to_owned();
    }
    format!("{}/{}", &location[..colon], &location[colon + 1..])
}

static LOCAL_SPEC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^(file|link):(.*)$").expect("local spec"));
static NON_REGISTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:([a-z][a-z0-9+.-]*):|([^@/:\s]+@[^:/\s]+:))").expect("non-registry")
});
static HTTP_USER_INFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^((?:git\+)?https?://)[^/]*@").expect("http user info"));

/// Registry protocols that keep their recorded value behind the dependency name.
const REGISTRY_PROTOCOLS: [&str; 4] = ["npm", "jsr", "workspace", "catalog"];

/// The spec `pnpm add` accepts for a dependency the profile manifest records.
///
/// A git address, URL, or other non-registry protocol is the recorded value
/// without the user information of an http(s) URL, whose query string is kept;
/// a `file:` or `link:` path, which pnpm records relative to the profile or
/// with `~` for the home directory, becomes absolute. A registry range, tag, or
/// alias follows the dependency name after `@`, as does a non-registry value
/// installed under a name other than the package's own.
#[must_use]
pub fn dependency_spec(
    name: &str,
    recorded: &str,
    profile_dir: &Path,
    package_name: Option<&str>,
) -> String {
    let spec = match LOCAL_SPEC.captures(recorded) {
        Some(local) => {
            let protocol = local.get(1).map_or("", |part| part.as_str());
            let path = expand_home(local.get(2).map_or("", |part| part.as_str()));
            let resolved = resolve_path(profile_dir, &path);
            format!(
                "{protocol}:{}",
                resolved.display().to_string().replace('\\', "/")
            )
        }
        None => match NON_REGISTRY.captures(recorded) {
            Some(captures) if !is_registry_protocol(&captures) => {
                HTTP_USER_INFO.replace(recorded, "$1").into_owned()
            }
            _ => format!("{name}@{recorded}"),
        },
    };
    match package_name {
        Some(package_name) if package_name != name => format!("{name}@{spec}"),
        _ => spec,
    }
}

fn is_registry_protocol(captures: &regex::Captures<'_>) -> bool {
    let Some(scheme) = captures.get(1) else {
        // The scp-like git address is never a registry value.
        return false;
    };
    REGISTRY_PROTOCOLS
        .iter()
        .any(|protocol| scheme.as_str().eq_ignore_ascii_case(protocol))
}

fn expand_home(path: &str) -> String {
    let rest = if path == "~" {
        Some("")
    } else {
        path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
    };
    let Some(rest) = rest else {
        return path.to_owned();
    };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_else(|| "~".to_owned());
    if rest.is_empty() {
        home
    } else {
        format!("{home}{}{rest}", std::path::MAIN_SEPARATOR)
    }
}

fn resolve_path(profile_dir: &Path, path: &str) -> std::path::PathBuf {
    let candidate = Path::new(path);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        profile_dir.join(candidate)
    };
    normalize_path(&joined)
}

fn normalize_path(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut output = std::path::PathBuf::new();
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
