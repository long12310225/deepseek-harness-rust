//! The one definition of a well-formed API key, shared by every consumer that
//! puts a resolved key in an HTTP header.
//!
//! Port of `packages/credentials/credentials/src/api-key.ts`. A consumer words
//! its own diagnostic for a key that is not well formed; this module words none.

/// Characters an HTTP header value carries verbatim and every known provider
/// key uses: printable ASCII, space excluded.
fn is_legal_api_key_char(char: char) -> bool {
    ('\u{21}'..='\u{7e}').contains(&char)
}

/// Why a supplied API key cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiKeyRejection {
    /// Nothing but whitespace was supplied.
    Empty,
    /// The key carries a character no HTTP header value can transport.
    IllegalCharacters,
}

impl ApiKeyRejection {
    /// The oracle's tag for this rejection.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::IllegalCharacters => "illegalCharacters",
        }
    }
}

/// The verdict on one supplied API key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiKeyCheck {
    /// The trimmed, usable key.
    Ok(String),
    /// Why the key cannot be used.
    Rejected(ApiKeyRejection),
}

impl ApiKeyCheck {
    /// The trimmed key, when the check accepted it.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        match self {
            Self::Ok(value) => Some(value),
            Self::Rejected(_) => None,
        }
    }

    /// Why the check rejected the key.
    #[must_use]
    pub fn rejection(&self) -> Option<ApiKeyRejection> {
        match self {
            Self::Ok(_) => None,
            Self::Rejected(reason) => Some(*reason),
        }
    }
}

/// Judge one *supplied* API key, trimming surrounding whitespace first.
///
/// Trimming is silent because a padded key has one unambiguous reading; every
/// other defect is reported. Absence is a configuration state this function
/// never sees, so callers decide whether a value was supplied before asking.
#[must_use]
pub fn normalize_api_key(raw: &str) -> ApiKeyCheck {
    let value = raw.trim();
    if value.is_empty() {
        return ApiKeyCheck::Rejected(ApiKeyRejection::Empty);
    }
    if !value.chars().all(is_legal_api_key_char) {
        return ApiKeyCheck::Rejected(ApiKeyRejection::IllegalCharacters);
    }
    ApiKeyCheck::Ok(value.to_owned())
}
