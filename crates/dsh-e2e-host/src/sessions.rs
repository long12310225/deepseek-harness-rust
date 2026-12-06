//! Fixture Session source over the shared live source and its turn runner.

pub use dsh_host::sessions::LiveSessions;

use std::sync::Arc;

use crate::args::Args;
use crate::live::TurnRunner;

/// Open the source described by one invocation.
///
/// # Errors
///
/// Returns the seeded-Session diagnostic.
pub fn open(args: &Args) -> Result<Arc<LiveSessions>, String> {
    let runner =
        TurnRunner::new(args)?.map(|runner| Arc::new(runner) as Arc<dyn dsh_host::TurnRunner>);
    Ok(Arc::new(LiveSessions::new(
        runner,
        args.seed_session.as_deref(),
    )?))
}
