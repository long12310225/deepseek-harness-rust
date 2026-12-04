//! Pull-request descriptions through GraphQL, with the image addresses a
//! browser can load without a GitHub session.
//!
//! Ports `packages/experimental/forge-github/src/description.ts`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use base64::Engine as _;
use dsh_forge::{ChangeRequestDescription, ChangeRequestLabel, ChangeRequestRef};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::{GitHubUrlError, checked_repository};

/// Most labels one read lists, GitHub's connection maximum.
pub const LABELS: u64 = 100;

/// One pull request's description, rendered form, and labels.
pub const DESCRIPTION_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { body bodyHTML createdAt labels(first: 100) { totalCount nodes { name color } } }
  }
}";

static ATTACHMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)https://[^\s"'()<>]+/user-attachments/assets/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})"#,
    )
    .expect("attachment")
});
static SIGNED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)<img\b[^>]*\bsrc="(https://[^"]+-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.[a-z0-9]+\?[^"]*\bjwt=([^"&]+)[^"]*)""#,
    )
    .expect("signed")
});
static HEX_COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{6}$").expect("color"));

/// Why a description was not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DescriptionReadError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// GitHub did not provide the description.
    #[error("{0}")]
    Failure(String),
}

/// Read a pull request's description.
///
/// On a private repository an uploaded image's Markdown address answers only
/// with the user's session, while the rendered description names a short-lived
/// signed address for the same upload; each upload the Markdown names is mapped
/// to its signed address.
///
/// # Errors
///
/// A refused address, or a coded failure from GitHub.
pub async fn read_description(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> Result<ChangeRequestDescription, DescriptionReadError> {
    let repository = checked_repository(reference)?;
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!("query={DESCRIPTION_QUERY}"),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
    ];
    let output = read
        .read(&args, cancellation)
        .await
        .map_err(|failure| DescriptionReadError::Failure(failure.message))?;
    let pull = pull_of(&output).ok_or_else(|| {
        DescriptionReadError::Failure(
            "unexpected GitHub response to the description read".to_owned(),
        )
    })?;
    let Some(pull) = pull else {
        return Err(DescriptionReadError::Failure(format!(
            "pull request {} was not found",
            reference.number
        )));
    };
    let (images, expires_at) = signed_images(&pull.body, &pull.body_html);
    Ok(ChangeRequestDescription {
        body: pull.body,
        labels: pull
            .labels
            .into_iter()
            .map(|(name, color)| ChangeRequestLabel {
                name,
                color: HEX_COLOR
                    .is_match(&color)
                    .then(|| color.to_ascii_lowercase()),
            })
            .collect(),
        labels_truncated: pull.total_labels > pull.label_count,
        images,
        images_expire_at: expires_at,
        created_at: pull.created_at,
    })
}

struct Pull {
    body: String,
    body_html: String,
    created_at: String,
    total_labels: u64,
    label_count: u64,
    labels: Vec<(String, String)>,
}

fn pull_of(body: &Value) -> Option<Option<Pull>> {
    let data = body.get("data")?;
    let repository = data.get("repository")?;
    if repository.is_null() {
        return Some(None);
    }
    let pull = repository.get("pullRequest")?;
    if pull.is_null() {
        return Some(None);
    }
    let labels = pull.get("labels")?;
    let total_labels = labels.get("totalCount")?.as_u64()?;
    let nodes = labels.get("nodes")?.as_array()?;
    let mut mapped = Vec::with_capacity(nodes.len());
    for node in nodes {
        mapped.push((
            node.get("name")?.as_str()?.to_owned(),
            node.get("color")?.as_str()?.to_owned(),
        ));
    }
    Some(Some(Pull {
        body: pull.get("body")?.as_str()?.to_owned(),
        body_html: pull.get("bodyHTML")?.as_str()?.to_owned(),
        created_at: pull.get("createdAt")?.as_str()?.to_owned(),
        total_labels,
        label_count: mapped.len() as u64,
        labels: mapped,
    }))
}

fn signed_images(body: &str, html: &str) -> (BTreeMap<String, String>, Option<String>) {
    let mut signed: BTreeMap<String, (String, Option<i64>)> = BTreeMap::new();
    for captures in SIGNED.captures_iter(html) {
        let source = captures.get(1).map_or("", |part| part.as_str());
        let uuid = captures.get(2).map_or("", |part| part.as_str());
        let token = captures.get(3).map_or("", |part| part.as_str());
        signed.insert(
            uuid.to_ascii_lowercase(),
            (source.replace("&amp;", "&"), expiry_of(token)),
        );
    }
    let mut images = BTreeMap::new();
    let mut earliest: Option<i64> = None;
    for captures in ATTACHMENT.captures_iter(body) {
        let address = captures.get(0).map_or("", |part| part.as_str());
        let uuid = captures.get(1).map_or("", |part| part.as_str());
        let Some((url, expires)) = signed.get(&uuid.to_ascii_lowercase()) else {
            continue;
        };
        images.insert(address.to_owned(), url.clone());
        if let Some(expires) = expires {
            earliest = Some(earliest.map_or(*expires, |current| current.min(*expires)));
        }
    }
    (images, earliest.map(iso8601))
}

fn expiry_of(token: &str) -> Option<i64> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    claims.get("exp")?.as_f64().map(|exp| exp as i64)
}

/// Format epoch seconds as `YYYY-MM-DDTHH:MM:SS.000Z`.
fn iso8601(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rest / 3_600;
    let minute = rest % 3_600 / 60;
    let second = rest % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}
