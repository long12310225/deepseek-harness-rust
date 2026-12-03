//! Generated worktree names that lead back to the Session that created them.
//!
//! Ports `packages/experimental/worktree/src/name.ts`: the prefix, the first
//! eight hexadecimal digits of the first UUID in the Session id, a hyphen, and
//! four random hexadecimal digits.

use regex::Regex;
use std::sync::LazyLock;

static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
        .expect("UUID pattern")
});

/// Generate a branch and checkout name for `session_id`.
#[must_use]
pub fn generated_worktree_name(prefix: &str, session_id: &str) -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    match UUID.find(session_id) {
        Some(found) => {
            let uuid = found.as_str().to_ascii_lowercase();
            format!("{prefix}{}-{}", &uuid[..8], &random[..4])
        }
        None => format!("{prefix}{}", &random[..8]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_first_uuid_prefix_and_four_random_digits() {
        let name = generated_worktree_name("dsh-", "session-6b1f02c4-1234-5678-9abc-def012345678");
        assert!(name.starts_with("dsh-6b1f02c4-"), "{name}");
        assert_eq!(name.len(), "dsh-6b1f02c4-".len() + 4);
        assert!(
            name["dsh-6b1f02c4-".len()..]
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
    }

    #[test]
    fn falls_back_to_eight_random_digits_without_a_uuid() {
        let name = generated_worktree_name("task-", "plain-session");
        assert_eq!(name.len(), "task-".len() + 8);
        assert!(name["task-".len()..].chars().all(|c| c.is_ascii_hexdigit()));
    }
}
