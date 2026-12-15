//! DSH compatibility preflight: evaluate a plugin's declared DSH requirements
//! against the running harness version without importing plugin code.
//!
//! This mirrors `@deepseek-ai/dsh-app-boot`'s `plugin-compatibility.ts` and
//! `profile-compatibility.ts`:
//!
//! - an own `engines.dsh` range decides alone, and `peerDependencies` are then
//!   ignored; otherwise every `@deepseek-ai/dsh` or `@deepseek-ai/dsh-*` peer
//!   must match;
//! - prereleases participate in ranges (`includePrerelease: true`);
//! - `workspace:^`, `workspace:~`, and `workspace:*` peers refer to the running
//!   runtime, and any `workspace:` `engines.dsh` is unmet;
//! - only an exact `package@version` exemption recording the exact running
//!   harness version suppresses a refusal.
//!
//! The refusal text and the profile compatibility-file validation texts are
//! the oracle's; the semantic-version range subset implements npm's grammar
//! (caret, tilde, comparators, `||`, x-ranges, and hyphen ranges) because the
//! Rust `semver` crate's `VersionReq` uses Cargo semantics for prereleases and
//! has no `||` operator.

use indexmap::IndexMap;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use semver::{BuildMetadata, Prerelease, Version};
use serde::Serialize;
use serde_json::ser::PrettyFormatter;
use serde_json::{Map, Value, ser::Serializer as JsonSerializer};

/// Profile-local compatibility permissions; neither package manifests nor
/// Cordis patches carry grants.
pub const COMPATIBILITY_FILENAME: &str = "compatibility.json";

/// Exact plugin identity keys mapped to the exact DSH versions they may run on.
pub type Exemptions = BTreeMap<String, Vec<String>>;

/// A malformed manifest or compatibility file; `message` has the oracle's wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightError {
    /// What is malformed.
    pub message: String,
}

impl PreflightError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The diagnostic a compatibility preflight reports for a manifest whose
    /// requirements cannot be validated.
    #[must_use]
    pub fn validation_text(&self) -> String {
        format!(
            "its declared dsh requirements cannot be validated: {}",
            self.message
        )
    }
}

impl fmt::Display for PreflightError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PreflightError {}

/// One unmet-requirements result, including the exact-version exemption state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityIssue {
    /// Plugin package name.
    pub name: String,
    /// Plugin package version.
    pub version: String,
    /// Running DSH version, as the caller spelled it.
    pub runtime_version: String,
    /// Only the requirements the running version does not satisfy, keyed
    /// `engines.dsh` or by DSH peer package name.
    pub requirements: IndexMap<String, String>,
    /// Whether the profile grants this exact package and runtime version.
    pub exempted: bool,
}

impl CompatibilityIssue {
    /// The exact plugin identity an exemption names: `name@version`.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }

    /// The oracle's refusal text for logs, stderr, and install rejections.
    #[must_use]
    pub fn warning(&self) -> String {
        let key = self.key();
        let requirements =
            serde_json::to_string(&self.requirements).unwrap_or_else(|_| "{}".to_owned());
        format!(
            "Plugin {key} is incompatible with dsh {runtime}: requirements {requirements}. \
Running it may cause crashes or data loss. \
Update the plugin or install a plugin version compatible with this dsh runtime. \
To accept this risk explicitly, grant the exact-version exemption for {key} on dsh {runtime} with \
`dsh plugin allow-version` or the plugin manager, then retry the installation or restart dsh. \
Exact-version exemption: {exemption}.",
            runtime = self.runtime_version,
            exemption = if self.exempted {
                "active"
            } else {
                "not active"
            },
        )
    }

    /// JSON-safe projection used by the market compatibility contract.
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// The outcome of one compatibility preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompatibilityVerdict {
    /// Every declared requirement is satisfied (or none was declared).
    Compatible,
    /// At least one requirement is unmet.
    Incompatible(CompatibilityIssue),
}

impl CompatibilityVerdict {
    /// Whether the plugin may run on this harness version.
    #[must_use]
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// The unmet requirements, when the verdict is incompatible.
    #[must_use]
    pub fn issue(&self) -> Option<&CompatibilityIssue> {
        match self {
            Self::Compatible => None,
            Self::Incompatible(issue) => Some(issue),
        }
    }

    /// The oracle's refusal text, when the verdict is incompatible.
    #[must_use]
    pub fn warning(&self) -> Option<String> {
        self.issue().map(CompatibilityIssue::warning)
    }
}

// ---------------------------------------------------------------------------
// Semantic-version ranges (npm `semver.satisfies(..., {includePrerelease:true})`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Gt,
    Gte,
    Lt,
    Lte,
    Caret,
    Tilde,
}

#[derive(Debug, Clone)]
struct Comparator {
    op: Op,
    version: Version,
}

impl Comparator {
    fn matches(&self, candidate: &Version) -> bool {
        // npm compares precedence only: build metadata never participates.
        match self.op {
            Op::Eq => candidate.cmp_precedence(&self.version) == Ordering::Equal,
            Op::Gt => candidate.cmp_precedence(&self.version) == Ordering::Greater,
            Op::Gte => candidate.cmp_precedence(&self.version) != Ordering::Less,
            Op::Lt => candidate.cmp_precedence(&self.version) == Ordering::Less,
            Op::Lte => candidate.cmp_precedence(&self.version) != Ordering::Greater,
            Op::Caret | Op::Tilde => false,
        }
    }
}

/// One version as a range token writes it; `None` parts are wildcards.
#[derive(Debug, Clone, Copy)]
struct Partial {
    major: Option<u64>,
    minor: Option<u64>,
    patch: Option<u64>,
}

fn semver_with_pre(major: u64, minor: u64, patch: u64, pre: Option<&Prerelease>) -> Version {
    let mut version = Version::new(major, minor, patch);
    if let Some(pre) = pre {
        version.pre = pre.clone();
    }
    version
}

/// The `-0` prerelease npm appends to an exclusive upper bound, so a prerelease
/// of the next version does not satisfy the range.
fn zero_pre_version(major: u64, minor: u64, patch: u64) -> Version {
    Version {
        major,
        minor,
        patch,
        pre: Prerelease::new("0").expect("\"0\" is a valid prerelease"),
        build: BuildMetadata::EMPTY,
    }
}

/// Parse one range token's version part: a full or partial semantic version,
/// with `x`/`X`/`*` segments as wildcards.
fn parse_partial(text: &str) -> Option<(Partial, Option<Prerelease>)> {
    let text = text.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    if text == "*" {
        return Some((
            Partial {
                major: None,
                minor: None,
                patch: None,
            },
            None,
        ));
    }
    let text = text.split_once('+').map_or(text, |(core, _build)| core);
    let (core, prerelease) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(Prerelease::new(pre).ok()?)),
        None => (text, None),
    };
    let mut parts = core.split('.');
    let next = |part: &str| -> Option<Option<u64>> {
        if part.is_empty() {
            return None;
        }
        if part.eq_ignore_ascii_case("x") || part == "*" {
            return Some(None);
        }
        part.parse::<u64>().ok().map(Some)
    };
    let major = next(parts.next()?)?;
    let minor = match parts.next() {
        Some(part) => next(part)?,
        None => None,
    };
    let patch = match parts.next() {
        Some(part) => next(part)?,
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    if prerelease.is_some() && (major.is_none() || minor.is_none() || patch.is_none()) {
        return None;
    }
    Some((
        (Partial {
            major,
            minor,
            patch,
        }),
        prerelease,
    ))
}

fn full_version(partial: &Partial, prerelease: Option<&Prerelease>) -> Option<Version> {
    Some(semver_with_pre(
        partial.major?,
        partial.minor.unwrap_or(0),
        partial.patch.unwrap_or(0),
        prerelease,
    ))
}

fn x_range(partial: &Partial, prerelease: Option<&Prerelease>) -> Option<Vec<Comparator>> {
    match (partial.major, partial.minor, partial.patch) {
        (None, ..) => Some(Vec::new()),
        (Some(major), None, _) => Some(vec![
            Comparator {
                op: Op::Gte,
                version: semver_with_pre(major, 0, 0, prerelease),
            },
            Comparator {
                op: Op::Lt,
                version: zero_pre_version(major + 1, 0, 0),
            },
        ]),
        (Some(major), Some(minor), None) => Some(vec![
            Comparator {
                op: Op::Gte,
                version: semver_with_pre(major, minor, 0, prerelease),
            },
            Comparator {
                op: Op::Lt,
                version: zero_pre_version(major, minor + 1, 0),
            },
        ]),
        (Some(_), Some(_), Some(_)) => Some(vec![Comparator {
            op: Op::Eq,
            version: full_version(partial, prerelease)?,
        }]),
    }
}

fn caret_range(partial: &Partial, prerelease: Option<&Prerelease>) -> Option<Vec<Comparator>> {
    let Some(major) = partial.major else {
        return Some(Vec::new());
    };
    let Some(minor) = partial.minor else {
        return Some(vec![
            Comparator {
                op: Op::Gte,
                version: semver_with_pre(major, 0, 0, prerelease),
            },
            Comparator {
                op: Op::Lt,
                version: zero_pre_version(major + 1, 0, 0),
            },
        ]);
    };
    let Some(patch) = partial.patch else {
        let (lower, upper) = if major == 0 {
            (
                semver_with_pre(0, minor, 0, prerelease),
                zero_pre_version(0, minor + 1, 0),
            )
        } else {
            (
                semver_with_pre(major, minor, 0, prerelease),
                zero_pre_version(major + 1, 0, 0),
            )
        };
        return Some(vec![
            Comparator {
                op: Op::Gte,
                version: lower,
            },
            Comparator {
                op: Op::Lt,
                version: upper,
            },
        ]);
    };
    let lower = semver_with_pre(major, minor, patch, prerelease);
    let upper = if major > 0 {
        zero_pre_version(major + 1, 0, 0)
    } else if minor > 0 {
        zero_pre_version(0, minor + 1, 0)
    } else {
        zero_pre_version(0, 0, patch + 1)
    };
    Some(vec![
        Comparator {
            op: Op::Gte,
            version: lower,
        },
        Comparator {
            op: Op::Lt,
            version: upper,
        },
    ])
}

fn tilde_range(partial: &Partial, prerelease: Option<&Prerelease>) -> Option<Vec<Comparator>> {
    let Some(major) = partial.major else {
        return Some(Vec::new());
    };
    let Some(minor) = partial.minor else {
        return Some(vec![
            Comparator {
                op: Op::Gte,
                version: semver_with_pre(major, 0, 0, prerelease),
            },
            Comparator {
                op: Op::Lt,
                version: zero_pre_version(major + 1, 0, 0),
            },
        ]);
    };
    Some(vec![
        Comparator {
            op: Op::Gte,
            version: semver_with_pre(major, minor, partial.patch.unwrap_or(0), prerelease),
        },
        Comparator {
            op: Op::Lt,
            version: zero_pre_version(major, minor + 1, 0),
        },
    ])
}

/// Expand one comparator token into one or two plain comparators.
fn expand_comparator(
    op: Op,
    partial: &Partial,
    prerelease: Option<&Prerelease>,
) -> Option<Vec<Comparator>> {
    match op {
        Op::Caret => caret_range(partial, prerelease),
        Op::Tilde => tilde_range(partial, prerelease),
        Op::Eq => x_range(partial, prerelease),
        Op::Gt => match (partial.major, partial.minor, partial.patch) {
            (None, ..) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(0, 0, 0),
            }]),
            (Some(major), None, _) => Some(vec![Comparator {
                op: Op::Gte,
                version: Version::new(major + 1, 0, 0),
            }]),
            (Some(major), Some(minor), None) => Some(vec![Comparator {
                op: Op::Gte,
                version: Version::new(major, minor + 1, 0),
            }]),
            (Some(_), Some(_), Some(_)) => Some(vec![Comparator {
                op: Op::Gt,
                version: full_version(partial, prerelease)?,
            }]),
        },
        Op::Gte => match partial.major {
            None => Some(Vec::new()),
            Some(_) => Some(vec![Comparator {
                op: Op::Gte,
                version: full_version(partial, prerelease)?,
            }]),
        },
        Op::Lt => match (partial.major, partial.minor, partial.patch) {
            (None, ..) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(0, 0, 0),
            }]),
            (Some(major), None, _) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(major, 0, 0),
            }]),
            (Some(major), Some(minor), None) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(major, minor, 0),
            }]),
            (Some(_), Some(_), Some(_)) => Some(vec![Comparator {
                op: Op::Lt,
                version: full_version(partial, prerelease)?,
            }]),
        },
        Op::Lte => match (partial.major, partial.minor, partial.patch) {
            (None, ..) => Some(Vec::new()),
            (Some(major), None, _) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(major + 1, 0, 0),
            }]),
            (Some(major), Some(minor), None) => Some(vec![Comparator {
                op: Op::Lt,
                version: zero_pre_version(major, minor + 1, 0),
            }]),
            (Some(_), Some(_), Some(_)) => Some(vec![Comparator {
                op: Op::Lte,
                version: full_version(partial, prerelease)?,
            }]),
        },
    }
}

/// Expand one whitespace-separated comparator token.
fn parse_comparator(token: &str) -> Option<Vec<Comparator>> {
    let (op, rest) = if let Some(rest) = token.strip_prefix(">=") {
        (Op::Gte, rest)
    } else if let Some(rest) = token.strip_prefix("<=") {
        (Op::Lte, rest)
    } else if let Some(rest) = token.strip_prefix('>') {
        (Op::Gt, rest)
    } else if let Some(rest) = token.strip_prefix('<') {
        (Op::Lt, rest)
    } else if let Some(rest) = token.strip_prefix('=') {
        (Op::Eq, rest)
    } else if let Some(rest) = token.strip_prefix('^') {
        (Op::Caret, rest)
    } else if let Some(rest) = token.strip_prefix('~') {
        (Op::Tilde, rest)
    } else {
        (Op::Eq, token)
    };
    let (partial, prerelease) = parse_partial(rest)?;
    expand_comparator(op, &partial, prerelease.as_ref())
}

/// Expand one hyphen range (`1.2.3 - 2.3.4`).
fn parse_hyphen(left: &str, right: &str) -> Option<Vec<Comparator>> {
    let (left, left_pre) = parse_partial(left)?;
    let (right, right_pre) = parse_partial(right)?;
    let mut comparators = Vec::new();
    if left.major.is_some() {
        comparators.push(Comparator {
            op: Op::Gte,
            version: full_version(&left, left_pre.as_ref())?,
        });
    }
    match (right.major, right.minor, right.patch) {
        (None, ..) => {}
        (Some(major), None, _) => comparators.push(Comparator {
            op: Op::Lt,
            version: zero_pre_version(major + 1, 0, 0),
        }),
        (Some(major), Some(minor), None) => comparators.push(Comparator {
            op: Op::Lt,
            version: zero_pre_version(major, minor + 1, 0),
        }),
        (Some(_), Some(_), Some(_)) => comparators.push(Comparator {
            op: Op::Lte,
            version: full_version(&right, right_pre.as_ref())?,
        }),
    }
    Some(comparators)
}

/// Parse one npm range into OR-ed sets of AND-ed comparators.
fn parse_range(range: &str) -> Option<Vec<Vec<Comparator>>> {
    let range = range.trim();
    if range.is_empty() || range == "*" {
        return Some(vec![Vec::new()]);
    }
    let mut sets = Vec::new();
    for set in range.split("||") {
        let set = set.trim();
        if set.is_empty() {
            return None;
        }
        let comparators = if let Some((left, right)) = set.split_once(" - ") {
            parse_hyphen(left.trim(), right.trim())?
        } else {
            let mut comparators = Vec::new();
            for token in set.split_whitespace() {
                comparators.extend(parse_comparator(token)?);
            }
            comparators
        };
        sets.push(comparators);
    }
    Some(sets)
}

/// Whether `range` admits `version` with npm's `includePrerelease: true`.
fn satisfies(version: &Version, range: &str) -> bool {
    if range.trim().is_empty() {
        return false;
    }
    let Some(sets) = parse_range(range) else {
        return false;
    };
    sets.iter()
        .any(|set| set.iter().all(|comparator| comparator.matches(version)))
}

/// Parse the running version in the spelling npm's `semver` accepts.
fn comparison_version(runtime_version: &str) -> Result<Version, PreflightError> {
    let trimmed = runtime_version.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .or_else(|| trimmed.strip_prefix('='))
        .unwrap_or(trimmed);
    Version::parse(trimmed).map_err(|_| {
        PreflightError::new(format!(
            "Invalid dsh runtime version: {}; expected a semantic version",
            json_string(runtime_version)
        ))
    })
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

fn object_of<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>, PreflightError> {
    value
        .as_object()
        .ok_or_else(|| PreflightError::new(format!("{field} must be an object")))
}

fn unmet_requirements(
    fields: &Map<String, Value>,
    runtime: &Version,
    runtime_version: &str,
) -> Result<IndexMap<String, String>, PreflightError> {
    let mut unmet = IndexMap::new();
    if let Some(engines) = fields.get("engines") {
        let engines = object_of(engines, "Plugin manifest engines")?;
        if let Some(range) = engines.get("dsh") {
            let range = range.as_str().ok_or_else(|| {
                PreflightError::new("Plugin manifest engines.dsh must be a string")
            })?;
            if !satisfies(runtime, range) {
                unmet.insert("engines.dsh".to_owned(), range.to_owned());
            }
            return Ok(unmet);
        }
    }
    let Some(peers) = fields.get("peerDependencies") else {
        return Ok(unmet);
    };
    let peers = object_of(peers, "Plugin manifest peerDependencies")?;
    for (name, range) in peers {
        let range = range.as_str().ok_or_else(|| {
            PreflightError::new(format!(
                "Plugin manifest peerDependencies[{}] must be a string",
                json_string(name)
            ))
        })?;
        if name != "@deepseek-ai/dsh" && !name.starts_with("@deepseek-ai/dsh-") {
            continue;
        }
        let requirement = match range {
            "workspace:^" | "workspace:~" | "workspace:*" => runtime_version,
            _ => range,
        };
        if !satisfies(runtime, requirement) {
            unmet.insert(name.clone(), range.to_owned());
        }
    }
    Ok(unmet)
}

fn identity_field(fields: &Map<String, Value>, field: &str) -> Result<String, PreflightError> {
    match fields.get(field) {
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value.clone()),
        _ => Err(PreflightError::new(format!(
            "Plugin manifest {field} must be a non-empty string when dsh requirements are unmet"
        ))),
    }
}

/// Evaluate one parsed plugin manifest against a running DSH version.
///
/// @param manifest Parsed plugin `package.json`; inherited fields are ignored.
/// @param exemptions Exact `name@version` keys mapped to allowed DSH versions.
/// @param runtime_version Running DSH version.
/// @returns The unmet requirements and exemption state, or `None` when every
/// requirement is met.
/// @throws {PreflightError} For malformed `engines` or peer fields, invalid
/// runtime versions, or missing identity on a mismatch.
pub fn evaluate(
    manifest: &Value,
    exemptions: &Exemptions,
    runtime_version: &str,
) -> Result<Option<CompatibilityIssue>, PreflightError> {
    let runtime = comparison_version(runtime_version)?;
    let fields = object_of(manifest, "Plugin manifest")?;
    let requirements = unmet_requirements(fields, &runtime, runtime_version)?;
    if requirements.is_empty() {
        return Ok(None);
    }
    let name = identity_field(fields, "name")?;
    let version = identity_field(fields, "version")?;
    let key = format!("{name}@{version}");
    let exempted = exemptions
        .get(&key)
        .is_some_and(|versions| versions.iter().any(|allowed| allowed == runtime_version));
    Ok(Some(CompatibilityIssue {
        name,
        version,
        runtime_version: runtime_version.to_owned(),
        requirements,
        exempted,
    }))
}

/// Evaluate one parsed manifest into a verdict.
///
/// # Errors
/// See [`evaluate`].
pub fn verdict(
    manifest: &Value,
    exemptions: &Exemptions,
    runtime_version: &str,
) -> Result<CompatibilityVerdict, PreflightError> {
    Ok(match evaluate(manifest, exemptions, runtime_version)? {
        None => CompatibilityVerdict::Compatible,
        Some(issue) => CompatibilityVerdict::Incompatible(issue),
    })
}

// ---------------------------------------------------------------------------
// Profile compatibility file
// ---------------------------------------------------------------------------

/// What one profile's compatibility file authorizes, and what is wrong with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileCompatibility {
    /// Accepted exact `name@version` keys mapped to their allowed DSH versions.
    pub exemptions: Exemptions,
    /// Human-readable problems; empty when every record was accepted.
    pub warnings: Vec<String>,
    /// Whether the file holds nothing the reader rejected, so a grant or
    /// revocation may rewrite it.
    pub rewritable: bool,
}

fn exact_version(value: &str) -> bool {
    Version::parse(value).is_ok_and(|parsed| parsed.to_string() == value)
}

/// Whether `name` is a published or scoped npm package name.
fn package_name(name: &str) -> bool {
    let segment_ok = |segment: &str, first: bool| -> bool {
        let mut characters = segment.chars();
        let Some(initial) = characters.next() else {
            return false;
        };
        let allowed = |character: char| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || character == '.'
                || character == '_'
                || character == '-'
        };
        let initial_ok = if first {
            initial.is_ascii_lowercase() || initial.is_ascii_digit()
        } else {
            allowed(initial)
        };
        initial_ok && characters.all(allowed)
    };
    let (scope, bare) = match name.strip_prefix('@') {
        Some(rest) => {
            let Some((scope, bare)) = rest.split_once('/') else {
                return false;
            };
            (Some(scope), bare)
        }
        None => (None, name),
    };
    scope.is_none_or(|scope| segment_ok(scope, true)) && segment_ok(bare, true)
}

fn compatibility_unreadable(filename: &Path, reason: &str) -> ProfileCompatibility {
    ProfileCompatibility {
        exemptions: Exemptions::new(),
        warnings: vec![format!(
            "{} {reason}; treating the profile as having no exemptions",
            filename.display()
        )],
        rewritable: false,
    }
}

/// Read the profile's independent compatibility file without loading plugins.
/// A missing file authorizes nothing. An unreadable or unparsable file
/// authorizes nothing and is reported instead of failing: rejected records are
/// skipped while the remaining valid ones still apply.
/// @param profile_dir Absolute profile directory.
/// @returns Accepted exemptions plus every problem found.
#[must_use]
pub fn read_profile_compatibility(profile_dir: &Path) -> ProfileCompatibility {
    let filename = profile_dir.join(COMPATIBILITY_FILENAME);
    let text = match fs::read_to_string(&filename) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ProfileCompatibility {
                exemptions: Exemptions::new(),
                warnings: Vec::new(),
                rewritable: true,
            };
        }
        Err(error) => {
            return compatibility_unreadable(&filename, &format!("cannot be read ({error})"));
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return compatibility_unreadable(&filename, &format!("is not valid JSON ({error})"));
        }
    };
    let Value::Object(records) = value else {
        return compatibility_unreadable(
            &filename,
            "must map exact package@version keys to DSH version lists",
        );
    };
    let mut exemptions = Exemptions::new();
    let mut warnings = Vec::new();
    for (key, versions) in records {
        let exact_key = key
            .rfind('@')
            .filter(|separator| *separator > 0)
            .is_some_and(|separator| {
                package_name(&key[..separator]) && exact_version(&key[separator + 1..])
            });
        if !exact_key {
            warnings.push(format!(
                "{}: {} is not an exact package-name@version key; the record is ignored",
                filename.display(),
                json_string(&key)
            ));
            continue;
        }
        let accepted = versions.as_array().is_some_and(|list| {
            list.iter()
                .all(|version| version.as_str().is_some_and(exact_version))
        });
        if !accepted {
            warnings.push(format!(
                "{}: {key} must contain a list of exact DSH versions; the record is ignored",
                filename.display()
            ));
            continue;
        }
        exemptions.insert(
            key,
            versions
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        );
    }
    let rewritable = warnings.is_empty();
    ProfileCompatibility {
        exemptions,
        warnings,
        rewritable,
    }
}

/// The accepted exemptions of one profile.
/// @param profile_dir Absolute profile directory.
/// @returns Exact `name@version` keys mapped to their allowed DSH versions.
#[must_use]
pub fn read_version_exemptions(profile_dir: &Path) -> Exemptions {
    read_profile_compatibility(profile_dir).exemptions
}

/// Validate one explicit exemption without granting it.
///
/// # Errors
/// When either identity is not canonical.
pub fn validate_version_exemption(
    package_version: &str,
    runtime_version: &str,
) -> Result<(), PreflightError> {
    let separator = package_version.rfind('@');
    let valid = separator.is_some_and(|separator| {
        separator > 0
            && package_name(&package_version[..separator])
            && exact_version(&package_version[separator + 1..])
    }) && exact_version(runtime_version);
    if !valid {
        return Err(PreflightError::new(
            "Version exemptions require an exact npm package-name@version and an exact DSH runtime version",
        ));
    }
    Ok(())
}

fn write_compatibility(profile_dir: &Path, exemptions: &Exemptions) -> Result<(), PreflightError> {
    fs::create_dir_all(profile_dir).map_err(|error| {
        PreflightError::new(format!("cannot create {}: {error}", profile_dir.display()))
    })?;
    let mut bytes = Vec::new();
    let formatter = PrettyFormatter::with_indent(b"  ");
    let mut serializer = JsonSerializer::with_formatter(&mut bytes, formatter);
    exemptions.serialize(&mut serializer).map_err(|error| {
        PreflightError::new(format!(
            "cannot serialize compatibility exemptions: {error}"
        ))
    })?;
    bytes.push(b'\n');
    let filename = profile_dir.join(COMPATIBILITY_FILENAME);
    let temporary = profile_dir.join(format!(
        ".{COMPATIBILITY_FILENAME}.{}.tmp",
        std::process::id()
    ));
    fs::write(&temporary, &bytes).map_err(|error| {
        PreflightError::new(format!("cannot write {}: {error}", temporary.display()))
    })?;
    fs::rename(&temporary, &filename).map_err(|error| {
        PreflightError::new(format!("cannot replace {}: {error}", filename.display()))
    })
}

/// Persist one informed grant or revocation under the compatibility file's own
/// lock: the file is written to a same-directory temporary file and renamed.
///
/// # Arguments
/// - `profile_dir`: profile directory; no package manifest is created.
/// - `package_version`: exact manifest `name@version`.
/// - `runtime_version`: exact DSH version the grant names.
/// - `current_runtime`: the running DSH version.
/// - `enabled`: whether to grant rather than revoke.
/// - `accept_risk`: required true for grants after explicit acknowledgement.
///
/// # Errors
/// For invalid identities, missing consent, a stale runtime, or a file the
/// reader rejected.
pub fn set_version_exemption(
    profile_dir: &Path,
    package_version: &str,
    runtime_version: &str,
    current_runtime: &str,
    enabled: bool,
    accept_risk: bool,
) -> Result<(), PreflightError> {
    validate_version_exemption(package_version, runtime_version)?;
    if enabled && !accept_risk {
        return Err(PreflightError::new(
            "Incompatible plugins may cause crashes or data loss. To grant this exact-version \
exemption, explicitly acknowledge the risk with --accept-risk (acceptRisk: true).",
        ));
    }
    if enabled && runtime_version != current_runtime {
        return Err(PreflightError::new(format!(
            "Cannot approve DSH {runtime_version}: this application runs DSH {current_runtime}. \
Use --dsh-version {current_runtime}."
        )));
    }
    let current = read_profile_compatibility(profile_dir);
    if !current.rewritable {
        return Err(PreflightError::new(format!(
            "{COMPATIBILITY_FILENAME} must be repaired before exemptions change:\n{}",
            current.warnings.join("\n")
        )));
    }
    let mut exemptions = current.exemptions;
    if enabled {
        let versions = exemptions.entry(package_version.to_owned()).or_default();
        if !versions.iter().any(|version| version == runtime_version) {
            versions.push(runtime_version.to_owned());
        }
    } else if let Some(versions) = exemptions.get_mut(package_version) {
        versions.retain(|version| version != runtime_version);
        if versions.is_empty() {
            exemptions.remove(package_version);
        }
    }
    write_compatibility(profile_dir, &exemptions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME: &str = "0.3.0-rc.2";

    fn manifest(engines: Option<Value>, peers: Option<Value>) -> Value {
        let mut value = serde_json::json!({"name": "sample-plugin", "version": "1.0.0"});
        if let Some(engines) = engines {
            value["engines"] = engines;
        }
        if let Some(peers) = peers {
            value["peerDependencies"] = peers;
        }
        value
    }

    #[test]
    fn a_matching_engine_is_compatible() {
        let value = manifest(Some(serde_json::json!({"dsh": "^0.3.0-rc.2"})), None);
        assert_eq!(evaluate(&value, &Exemptions::new(), RUNTIME), Ok(None));
        let value = manifest(
            Some(serde_json::json!({"dsh": ">=0.3.0-rc.2 <0.3.0"})),
            None,
        );
        assert!(
            evaluate(&value, &Exemptions::new(), RUNTIME)
                .unwrap()
                .is_none()
        );
        // A release floor above the running prerelease is unmet: npm's
        // `includePrerelease` still compares prereleases normally.
        let value = manifest(Some(serde_json::json!({"dsh": "^0.2.3"})), None);
        assert!(
            evaluate(&value, &Exemptions::new(), RUNTIME)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn prereleases_participate_in_ranges() {
        // 0.3.0-rc.2 is above the `-0` upper sentinel of the previous minor's
        // caret range, so it is outside `^0.2.0`.
        assert!(!satisfies(&Version::parse(RUNTIME).unwrap(), "^0.2.0"));
        assert!(satisfies(&Version::parse(RUNTIME).unwrap(), "^0.3.0-rc.2"));
        // A prerelease of the next minor is above the caret's `-0` sentinel.
        assert!(!satisfies(
            &Version::parse("0.3.0-alpha.1").unwrap(),
            "^0.2.0"
        ));
        // A bare comparator range compares prereleases normally.
        assert!(satisfies(
            &Version::parse("0.3.0-alpha.1").unwrap(),
            "<0.3.0"
        ));
        // Build metadata never participates in range matching.
        assert!(satisfies(
            &Version::parse("0.3.0-rc.2+build.1").unwrap(),
            ">=0.3.0-rc.2"
        ));
    }

    #[test]
    fn x_ranges_tilde_and_hyphen_ranges_follow_npm() {
        let stable = Version::parse("0.2.4").unwrap();
        assert!(satisfies(&stable, "0.2"));
        assert!(satisfies(&stable, "0.2.x"));
        assert!(satisfies(&stable, "~0.2.3"));
        assert!(satisfies(&stable, "0.2.0 - 0.2.4"));
        assert!(!satisfies(&stable, "0.2.0 - 0.2.2"));
        assert!(satisfies(&stable, "^0.2.3 || ^0.3.0"));
        assert!(!satisfies(&stable, "not a range"));
        assert!(!satisfies(&Version::parse(RUNTIME).unwrap(), "^0.2.0"));
        assert!(satisfies(&Version::parse(RUNTIME).unwrap(), "~0.3.0-rc.2"));
        assert!(!satisfies(&Version::parse(RUNTIME).unwrap(), "~0.2.3"));
    }

    #[test]
    fn a_requirement_for_a_newer_harness_is_refused() {
        let value = manifest(Some(serde_json::json!({"dsh": "^0.3.0"})), None);
        let issue = evaluate(&value, &Exemptions::new(), RUNTIME)
            .expect("evaluation succeeds")
            .expect("a mismatch");
        assert_eq!(issue.name, "sample-plugin");
        assert_eq!(issue.version, "1.0.0");
        assert_eq!(issue.runtime_version, RUNTIME);
        assert_eq!(
            issue.requirements,
            IndexMap::from([("engines.dsh".to_owned(), "^0.3.0".to_owned())])
        );
        assert!(!issue.exempted);
        assert_eq!(
            issue.warning(),
            "Plugin sample-plugin@1.0.0 is incompatible with dsh 0.3.0-rc.2: \
requirements {\"engines.dsh\":\"^0.3.0\"}. \
Running it may cause crashes or data loss. \
Update the plugin or install a plugin version compatible with this dsh runtime. \
To accept this risk explicitly, grant the exact-version exemption for sample-plugin@1.0.0 on \
dsh 0.3.0-rc.2 with `dsh plugin allow-version` or the plugin manager, then retry the \
installation or restart dsh. Exact-version exemption: not active."
        );
    }

    #[test]
    fn a_requirement_for_an_older_harness_is_refused() {
        let value = manifest(Some(serde_json::json!({"dsh": "<0.2.0"})), None);
        let issue = evaluate(&value, &Exemptions::new(), RUNTIME)
            .expect("evaluation succeeds")
            .expect("a mismatch");
        assert_eq!(
            issue.requirements,
            IndexMap::from([("engines.dsh".to_owned(), "<0.2.0".to_owned())])
        );
        assert!(
            issue
                .warning()
                .contains("requirements {\"engines.dsh\":\"<0.2.0\"}")
        );
    }

    #[test]
    fn an_exact_runtime_exemption_suppresses_the_refusal() {
        let value = manifest(Some(serde_json::json!({"dsh": "^0.3.0"})), None);
        let exemptions =
            Exemptions::from([("sample-plugin@1.0.0".to_owned(), vec![RUNTIME.to_owned()])]);
        let issue = evaluate(&value, &exemptions, RUNTIME)
            .expect("evaluation succeeds")
            .expect("a mismatch");
        assert!(issue.exempted);
        assert!(
            issue
                .warning()
                .ends_with("Exact-version exemption: active.")
        );
        // A grant for another runtime version does not apply.
        let other =
            Exemptions::from([("sample-plugin@1.0.0".to_owned(), vec!["0.3.0".to_owned()])]);
        let issue = evaluate(&value, &other, RUNTIME)
            .expect("evaluation succeeds")
            .expect("a mismatch");
        assert!(!issue.exempted);
    }

    #[test]
    fn peer_dependencies_decide_when_engines_dsh_is_absent() {
        let value = manifest(
            None,
            Some(
                serde_json::json!({"@deepseek-ai/dsh": "^0.3.0", "@deepseek-ai/dsh-tools": "workspace:*", "react": "^19"}),
            ),
        );
        let issue = evaluate(&value, &Exemptions::new(), RUNTIME)
            .expect("evaluation succeeds")
            .expect("a mismatch");
        assert_eq!(
            issue.requirements,
            IndexMap::from([("@deepseek-ai/dsh".to_owned(), "^0.3.0".to_owned())])
        );
        // An own engines.dsh range decides alone; peers are then ignored.
        let value = manifest(
            Some(serde_json::json!({"dsh": "^0.3.0-rc.2"})),
            Some(serde_json::json!({"@deepseek-ai/dsh": "^0.3.0"})),
        );
        assert_eq!(evaluate(&value, &Exemptions::new(), RUNTIME), Ok(None));
    }

    #[test]
    fn malformed_requirements_are_reported() {
        let engine_number = manifest(Some(serde_json::json!({"dsh": 3})), None);
        assert_eq!(
            evaluate(&engine_number, &Exemptions::new(), RUNTIME),
            Err(PreflightError::new(
                "Plugin manifest engines.dsh must be a string"
            ))
        );
        let no_identity = serde_json::json!({"engines": {"dsh": "^0.3.0"}});
        assert_eq!(
            evaluate(&no_identity, &Exemptions::new(), RUNTIME),
            Err(PreflightError::new(
                "Plugin manifest name must be a non-empty string when dsh requirements are unmet"
            ))
        );
        assert_eq!(
            evaluate(&serde_json::json!([]), &Exemptions::new(), RUNTIME),
            Err(PreflightError::new("Plugin manifest must be an object"))
        );
        assert_eq!(
            evaluate(&manifest(None, None), &Exemptions::new(), "not-a-version"),
            Err(PreflightError::new(
                "Invalid dsh runtime version: \"not-a-version\"; expected a semantic version"
            ))
        );
    }

    #[test]
    fn a_compatibility_file_grants_exact_versions_only() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(COMPATIBILITY_FILENAME);
        fs::write(
            &path,
            serde_json::json!({
                "sample-plugin@1.0.0": [RUNTIME],
                "ranged@^1.0.0": [RUNTIME],
                "bad list@1.0.0": ["^0.2.3"],
            })
            .to_string(),
        )
        .expect("write compatibility file");
        let read = read_profile_compatibility(directory.path());
        assert_eq!(
            read.exemptions,
            Exemptions::from([("sample-plugin@1.0.0".to_owned(), vec![RUNTIME.to_owned()])])
        );
        assert_eq!(read.warnings.len(), 2);
        assert!(!read.rewritable);
        assert!(
            read.warnings[0].contains("is not an exact package-name@version key"),
            "{:?}",
            read.warnings
        );
    }

    #[test]
    fn granting_and_revoking_writes_the_profile_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        set_version_exemption(
            directory.path(),
            "sample-plugin@1.0.0",
            RUNTIME,
            RUNTIME,
            true,
            true,
        )
        .expect("grant");
        assert_eq!(
            read_version_exemptions(directory.path()),
            Exemptions::from([("sample-plugin@1.0.0".to_owned(), vec![RUNTIME.to_owned()])])
        );
        let text = fs::read_to_string(directory.path().join(COMPATIBILITY_FILENAME))
            .expect("read compatibility file");
        assert!(text.contains("\n  \"sample-plugin@1.0.0\": ["));
        assert!(text.ends_with('\n'));
        set_version_exemption(
            directory.path(),
            "sample-plugin@1.0.0",
            RUNTIME,
            RUNTIME,
            false,
            false,
        )
        .expect("revoke");
        assert!(read_version_exemptions(directory.path()).is_empty());
        assert_eq!(
            set_version_exemption(
                directory.path(),
                "sample-plugin@1.0.0",
                RUNTIME,
                RUNTIME,
                true,
                false,
            ),
            Err(PreflightError::new(
                "Incompatible plugins may cause crashes or data loss. To grant this \
exact-version exemption, explicitly acknowledge the risk with --accept-risk (acceptRisk: true)."
            ))
        );
        assert_eq!(
            validate_version_exemption("sample-plugin", RUNTIME),
            Err(PreflightError::new(
                "Version exemptions require an exact npm package-name@version and an exact DSH runtime version"
            ))
        );
    }
}
