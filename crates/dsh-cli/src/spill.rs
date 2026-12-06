//! Optional tool-result spill policy mounted on the shared pipeline.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsh_spill::{LocalSpillStore, SpillPolicyConfig, SpillToolPolicy};
use dsh_tools::{AsyncPostToolPolicy, PtcDispatchPolicy, ToolPipeline};

/// Environment variable enabling spill with a maximum inline token budget.
pub const SPILL_MAX_INLINE_TOKENS_ENV: &str = "DSH_SPILL_MAX_INLINE_TOKENS";
/// Environment variable selecting the spill root; omission uses the default root.
pub const SPILL_ROOT_ENV: &str = "DSH_SPILL_ROOT";

/// Append the spill policy when `DSH_SPILL_MAX_INLINE_TOKENS` is set.
///
/// # Errors
///
/// A non-integer token budget, an unusable store root, or an invalid budget.
pub fn mount_from_env(pipeline: &mut ToolPipeline) -> Result<(), String> {
    let Some(value) = std::env::var_os(SPILL_MAX_INLINE_TOKENS_ENV) else {
        return Ok(());
    };
    let cap = value
        .to_string_lossy()
        .trim()
        .parse::<u64>()
        .map_err(|error| format!("{SPILL_MAX_INLINE_TOKENS_ENV}: {error}"))?;
    let root = std::env::var_os(SPILL_ROOT_ENV).map(PathBuf::from);
    mount(pipeline, cap, root.as_deref())
}

/// Append one spill policy over an optional root.
///
/// # Errors
///
/// The store cannot be opened, or the budget is invalid.
pub fn mount(
    pipeline: &mut ToolPipeline,
    max_inline_tokens: u64,
    root: Option<&Path>,
) -> Result<(), String> {
    let store = LocalSpillStore::new(root, None).map_err(|error| error.to_string())?;
    let policy = SpillToolPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(max_inline_tokens),
        },
        Arc::new(store),
        Arc::new(|warning| eprintln!("[spill] {warning}")),
    )
    .map_err(|error| error.to_string())?;
    let policy = Arc::new(policy);
    pipeline
        .async_post
        .push(Arc::clone(&policy) as Arc<dyn AsyncPostToolPolicy>);
    pipeline
        .ptc_dispatch
        .push(policy as Arc<dyn PtcDispatchPolicy>);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_one_async_policy() {
        let directory = tempfile::tempdir().expect("temp");
        let mut pipeline = ToolPipeline::default();
        mount(&mut pipeline, 1000, Some(directory.path())).expect("mount");
        assert_eq!(pipeline.async_post.len(), 1);
        assert_eq!(pipeline.ptc_dispatch.len(), 1);
        assert!(pipeline.post.is_empty());
    }
}
