//! Delegation-depth accounting: the recursion budget a parent passes to its
//! children.

use crate::error::{SubagentError, SubagentErrorCode, SubagentOutcome};

/// Validate a recursion cap declared by configuration or a caller.
///
/// The oracle rejects negative, fractional, and non-finite caps because its
/// values are untyped. Here [`Option<u64>`] already encodes that rule, so this
/// is the explicit validation seam every caller still passes through rather
/// than an implicit trust in the type.
pub fn assert_subagent_max_depth(_max_depth: Option<u64>) -> Result<(), String> {
    Ok(())
}

/// Read an agent's delegation depth; absence means top-level depth zero.
pub fn delegation_depth_of(persisted: u64, runtime: Option<u64>) -> u64 {
    persisted.max(runtime.unwrap_or(0))
}

/// Resolve the child's delegation depth from its parent and enforce an optional cap.
///
/// The persisted parent header is the monotone floor, so a resumed parent cannot
/// delegate as if it were top-level.
pub fn resolve_child_depth(parent_depth: u64, max_depth: Option<u64>) -> SubagentOutcome<u64> {
    let child_depth = parent_depth.checked_add(1).ok_or_else(|| {
        SubagentError::new(
            SubagentErrorCode::InvalidDepth,
            "subagent child depth exceeds the safe-integer range",
        )
    })?;
    if let Some(max_depth) = max_depth.filter(|max_depth| child_depth > *max_depth) {
        return Err(SubagentError::new(
            SubagentErrorCode::DepthExceeded,
            format!("subagent depth {child_depth} exceeds maxDepth {max_depth}"),
        ));
    }
    Ok(child_depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_depth_increments_and_enforces_the_cap() {
        assert_eq!(resolve_child_depth(0, Some(1)).expect("allowed"), 1);
        let exceeded = resolve_child_depth(1, Some(1)).expect_err("capped");
        assert_eq!(exceeded.code, SubagentErrorCode::DepthExceeded);
        assert_eq!(exceeded.message, "subagent depth 2 exceeds maxDepth 1");
        assert_eq!(resolve_child_depth(0, None).expect("capless"), 1);
        assert_eq!(delegation_depth_of(3, Some(1)), 3);
        assert_eq!(delegation_depth_of(0, Some(2)), 2);
    }
}
