//! Model-facing tool naming.
//!
//! Every MCP tool has the stable identity `(serverName, rawName)`; its public
//! name is `mcp__<serverName>__<rawName>`, normalized to the DeepSeek
//! function-name contract. Lossy normalization appends a 12-hex-character
//! SHA-256 identity hash so distinct identities never collapse. The raw name is
//! the only wire name: `tools/call` always receives it and the public name is
//! never parsed to recover it.

use sha2::{Digest, Sha256};

/// DeepSeek function-name contract: at most 64 characters.
pub const MAX_PUBLIC_NAME_LENGTH: usize = 64;

/// Hex characters of the identity hash appended on lossy normalization.
const HASH_LENGTH: usize = 12;

/// Derive the model-facing public name for one MCP tool.
///
/// The clean case is returned verbatim. When character replacement or
/// truncation to the 64-character `[A-Za-z0-9_-]` contract changes the joined
/// name, a 12-hex-character SHA-256 hash of `serverName\0rawName` is appended,
/// keeping the result deterministic and collision-free across distinct
/// identities.
#[must_use]
pub fn public_tool_name(server_name: &str, raw_name: &str) -> String {
    let joined = format!("mcp__{server_name}__{raw_name}");
    let normalized: String = joined
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if normalized == joined && normalized.len() <= MAX_PUBLIC_NAME_LENGTH {
        return normalized;
    }
    let mut hasher = Sha256::new();
    hasher.update(server_name.as_bytes());
    hasher.update([0]);
    hasher.update(raw_name.as_bytes());
    let digest = hasher.finalize();
    let mut hash = String::with_capacity(HASH_LENGTH);
    for byte in &digest[..HASH_LENGTH / 2] {
        hash.push_str(&format!("{byte:02x}"));
    }
    let keep = (MAX_PUBLIC_NAME_LENGTH - HASH_LENGTH - 1).min(normalized.len());
    format!("{}_{}", &normalized[..keep], hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_clean_names_verbatim() {
        assert_eq!(
            public_tool_name("github", "create_issue"),
            "mcp__github__create_issue"
        );
        assert_eq!(
            public_tool_name("everything", "get-sum"),
            "mcp__everything__get-sum"
        );
    }

    #[test]
    fn replaces_invalid_characters_and_appends_an_identity_hash() {
        let name = public_tool_name("srv", "admin.reset");
        assert!(name.starts_with("mcp__srv__admin_reset_"));
        assert_eq!(name.len(), "mcp__srv__admin_reset_".len() + 12);
        assert!(name.len() <= MAX_PUBLIC_NAME_LENGTH);
        let hash = name.rsplit('_').next().expect("hash");
        assert!(hash.chars().all(|character| character.is_ascii_hexdigit()));
    }

    #[test]
    fn truncates_over_long_names_and_appends_an_identity_hash() {
        let name = public_tool_name("srv", &"a".repeat(80));
        assert_eq!(name.len(), MAX_PUBLIC_NAME_LENGTH);
        assert!(name.starts_with("mcp__srv__aaa"));
        assert_eq!(name.rsplit('_').next().expect("hash").len(), 12);
    }

    #[test]
    fn is_deterministic_and_collision_free() {
        let dotted = public_tool_name("srv", "admin.reset");
        let underscored = public_tool_name("srv", "admin_reset");
        assert_eq!(dotted, public_tool_name("srv", "admin.reset"));
        assert_ne!(dotted, underscored);
        assert_ne!(
            public_tool_name("github", "search"),
            public_tool_name("web", "search")
        );
    }
}
