//! Forge change-request identities and watch polling cadence.
//!
//! Ports `packages/experimental/forge/src/{keys,schedule}.ts`. The watch
//! service, provider bridge, briefs, and UI are later units.

#![forbid(unsafe_code)]

mod keys;
mod schedule;

pub use keys::change_request_key;
pub use schedule::{PollIntervals, backoff_delay, next_poll_delay};
pub use types::{
    ChangeRequestBrief, ChangeRequestRef, ChangeRequestState, ChecksRollup, Forge, Mergeability,
    RepositoryRef,
};

mod types;

#[cfg(test)]
mod tests;
