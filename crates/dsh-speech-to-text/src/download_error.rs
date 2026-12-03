//! Download failures retain their cause locally and expose only safe,
//! structured diagnostics to clients.

use serde::Serialize;
use std::collections::{HashSet, VecDeque};

/// An actionable failure category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadFailureReason {
    /// Name resolution failed.
    Dns,
    /// A deadline expired.
    Timeout,
    /// TLS certificate validation failed.
    Certificate,
    /// The local filesystem refused the write.
    Storage,
    /// A connection failed or dropped.
    Network,
    /// The server returned an HTTP error.
    Http,
    /// The downloaded bytes did not match the pinned identity.
    Integrity,
    /// No recognized cause.
    Unknown,
}

/// A categorized failure plus the recognized diagnostic code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DownloadFailure {
    /// Actionable category.
    pub reason: DownloadFailureReason,
    /// Recognized native code, when one matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// The parts of a network/filesystem error tree the classifier inspects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadErrorInfo {
    /// Error name, such as `TypeError` or `TimeoutError`.
    pub name: Option<String>,
    /// Error message.
    pub message: String,
    /// Native diagnostic code.
    pub code: Option<String>,
    /// Whether the error represents an elapsed deadline.
    pub timeout: bool,
    /// The `cause` chain.
    pub cause: Option<Box<DownloadErrorInfo>>,
    /// The members of an aggregate error, such as connection attempts.
    pub aggregate: Vec<DownloadErrorInfo>,
}

impl DownloadErrorInfo {
    /// Build one error node.
    #[must_use]
    pub fn new(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            message: message.into(),
            ..Self::default()
        }
    }

    /// Add a native code.
    #[must_use]
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// Add a cause.
    #[must_use]
    pub fn with_cause(mut self, cause: DownloadErrorInfo) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// Add aggregate members.
    #[must_use]
    pub fn with_aggregate(mut self, aggregate: Vec<DownloadErrorInfo>) -> Self {
        self.aggregate = aggregate;
        self
    }
}

/// Inspect a cause tree, including aggregate connection attempts, without
/// publishing their messages.
#[must_use]
pub fn classify_download_failure(failure: &DownloadErrorInfo) -> DownloadFailure {
    let mut pending = VecDeque::from([failure]);
    let mut visited: HashSet<*const DownloadErrorInfo> = HashSet::new();
    let mut generic_network = false;
    while let Some(error) = pending.pop_front() {
        let pointer = std::ptr::from_ref(error);
        if !visited.insert(pointer) {
            continue;
        }
        if error.timeout || error.name.as_deref() == Some("TimeoutError") {
            return DownloadFailure {
                reason: DownloadFailureReason::Timeout,
                code: None,
            };
        }
        if let Some(code) = &error.code
            && let Some(reason) = code_reason(code)
        {
            return DownloadFailure {
                reason,
                code: Some(code.clone()),
            };
        }
        if error.name.as_deref() == Some("TypeError") && error.message == "fetch failed" {
            generic_network = true;
        }
        if let Some(cause) = &error.cause {
            pending.push_back(cause.as_ref());
        }
        for cause in &error.aggregate {
            pending.push_back(cause);
        }
    }
    DownloadFailure {
        reason: if generic_network {
            DownloadFailureReason::Network
        } else {
            DownloadFailureReason::Unknown
        },
        code: None,
    }
}

fn code_reason(code: &str) -> Option<DownloadFailureReason> {
    match code {
        "ENOTFOUND" | "EAI_AGAIN" => return Some(DownloadFailureReason::Dns),
        "ETIMEDOUT" | "ERR_SOCKET_CONNECTION_TIMEOUT" => {
            return Some(DownloadFailureReason::Timeout);
        }
        "ERR_TLS_CERT_ALTNAME_INVALID"
        | "DEPTH_ZERO_SELF_SIGNED_CERT"
        | "SELF_SIGNED_CERT_IN_CHAIN"
        | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => {
            return Some(DownloadFailureReason::Certificate);
        }
        "ENOSPC" | "EDQUOT" | "EACCES" | "EPERM" | "EROFS" => {
            return Some(DownloadFailureReason::Storage);
        }
        "ECONNREFUSED" | "ECONNRESET" | "ENETUNREACH" | "EHOSTUNREACH" | "EPIPE"
        | "UND_ERR_SOCKET" => return Some(DownloadFailureReason::Network),
        "UND_ERR_CONNECT_TIMEOUT" | "UND_ERR_HEADERS_TIMEOUT" | "UND_ERR_BODY_TIMEOUT" => {
            return Some(DownloadFailureReason::Timeout);
        }
        _ => {}
    }
    if let Some(rest) = code.strip_prefix("CERT_")
        && !rest.is_empty()
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
    {
        return Some(DownloadFailureReason::Certificate);
    }
    None
}

/// A preparation error whose public details exclude raw causes, credentials,
/// signed URLs, and local paths.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SpeechDownloadError {
    /// The structured failure.
    pub download: DownloadFailure,
    /// The rendered message.
    pub message: String,
}

/// Render the oracle's `Unable to prepare …` message.
#[must_use]
pub fn download_error_message(
    resource: &str,
    source: &str,
    failure: &DownloadFailure,
    status: Option<u16>,
) -> String {
    let reason = match failure.reason {
        DownloadFailureReason::Dns => "dns",
        DownloadFailureReason::Timeout => "timeout",
        DownloadFailureReason::Certificate => "certificate",
        DownloadFailureReason::Storage => "storage",
        DownloadFailureReason::Network => "network",
        DownloadFailureReason::Http => "http",
        DownloadFailureReason::Integrity => "integrity",
        DownloadFailureReason::Unknown => "unknown",
    };
    let code = failure
        .code
        .as_ref()
        .map_or_else(String::new, |code| format!(" ({code})"));
    let status = status.map_or_else(String::new, |status| format!(" (HTTP {status})"));
    format!("Unable to prepare {resource} from {source}: {reason}{code}{status}")
}

impl SpeechDownloadError {
    /// Build one error from its structured failure.
    #[must_use]
    pub fn new(
        resource: &str,
        source: &str,
        failure: DownloadFailure,
        status: Option<u16>,
    ) -> Self {
        let message = download_error_message(resource, source, &failure, status);
        Self {
            download: failure,
            message,
        }
    }
}
