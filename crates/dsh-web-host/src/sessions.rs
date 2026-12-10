//! Fixture Session source over the shared live source and its turn runner.

pub use dsh_host::sessions::LiveSessions;

use std::sync::Arc;

use crate::args::Args;
/// Open the source described by one invocation.
///
/// # Errors
///
/// Returns the seeded-Session diagnostic.
pub fn open(
    args: &Args,
    runner: Option<Arc<dyn dsh_host::TurnRunner>>,
) -> Result<Arc<LiveSessions>, String> {
    Ok(Arc::new(LiveSessions::persistent(
        runner,
        args.seed_session.as_deref(),
        &args.sessions_dir,
    )?))
}
