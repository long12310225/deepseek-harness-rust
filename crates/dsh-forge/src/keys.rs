//! Canonical identities for change requests.
//!
//! Ports `keys.ts`.

use crate::types::ChangeRequestRef;

/// Build the canonical identity of a change request.
///
/// Host, owner, and name compare case-insensitively, as they do on the hosts
/// this vocabulary serves; the result is
/// `<forge>:<host>/<owner>/<name>#<number>` in lowercase.
#[must_use]
pub fn change_request_key(reference: &ChangeRequestRef) -> String {
    let repository = &reference.repository;
    let forge = match repository.forge {
        crate::types::Forge::GitHub => "github",
        crate::types::Forge::GitLab => "gitlab",
        crate::types::Forge::Gitea => "gitea",
    };
    format!(
        "{forge}:{}/{}/{}#{}",
        repository.host, repository.owner, repository.name, reference.number
    )
    .to_ascii_lowercase()
}
