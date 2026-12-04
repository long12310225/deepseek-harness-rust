//! Bounded concurrency for independent GitLab reads.
//!
//! Ports `packages/experimental/forge-gitlab/src/pool.ts`.

use futures::{StreamExt, stream};

/// Run `task` on every item, at most `limit` at a time, settling every task
/// before returning the first failure.
///
/// # Errors
///
/// The first task failure.
pub async fn pool<T, E, F, Fut>(items: Vec<T>, limit: usize, task: F) -> Result<(), E>
where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<(), E>> + Send + 'static,
{
    let results: Vec<Result<(), E>> = stream::iter(items)
        .map(task)
        .buffer_unordered(limit.max(1))
        .collect()
        .await;
    for result in results {
        result?;
    }
    Ok(())
}
