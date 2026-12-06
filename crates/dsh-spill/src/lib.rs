//! Output spill: a storage seam that keeps oversized text retrievable, a local
//! filesystem backend, and the tool-result policy that replaces an over-budget
//! result with a preview, a gap, and a locator.
//!
//! The family mirrors the oracle's `spill/` package group: `spill` (the service
//! contract), `spill-local` (the backend), and `spill-policy` (the consumer
//! policy) live in this one crate.
//!
//! # Ported contract
//!
//! - `save_text` persists the complete text under a private session directory
//!   (`session-<sha256[..12]>`), with an injective single-segment encoded name
//!   derived from — never equal to — the caller's suggestion, owner-only file
//!   and directory modes, exact byte count, and the pinned local retrieval hint.
//! - The spill notice formatting and recognition (`format_spill_notice`,
//!   `has_spill_notice`) including the historical spelling, image counts, and
//!   malformed-notice rejection.
//! - Ordered head/tail text retention with indivisible images and UTF-16
//!   surrogate-safe cuts, plus the tool-result policy that keeps the result
//!   within the token cap or keeps the inline content and reports why.
//! - The best-effort startup sweep (expired regular files only, no symlink
//!   following, empty session-directory pruning, discovered-root pruning).
//!
//! # Not ported here
//!
//! - Route image token pricing: request images need the routed adapter's
//!   calculator, so an image-bearing result keeps its inline content here.
//! - Tool-registry integration: the `read` skip, PTC text-only nested-call
//!   skip, and PTC dispatch-log content retention live in [`SpillToolPolicy`]
//!   and `dsh-tools`; canonical values stay intact. Image `additionalContexts`
//!   are not ported because request images have no token calculator here.
//! - POSIX ownership and ancestor-mode checks in the startup sweep (the Rust
//!   sweep relies on the private root's own permissions and never follows
//!   symlinks).

#![forbid(unsafe_code)]

pub mod local;
pub mod notice;
pub mod policy;
pub mod retention;
pub mod types;

pub use local::{
    DEFAULT_ROOT_PREFIX, LocalSpillStore, RETRIEVAL_HINT, SavedText, SweepRoot,
    discover_default_roots, encode_segment, private_root, save_text_file, session_dir,
    sweep_spill_roots,
};
pub use notice::{Omitted, describe_omitted, format_spill_notice, has_spill_notice};
pub use policy::{BoundContent, SpillPolicy, SpillPolicyConfig, SpillToolPolicy};
pub use retention::{GAP_TEXT, RetainedContent, retain_content};
pub use types::{
    SaveTextSpill, SpillError, SpillLocator, SpillOwner, SpillRef, SpillSource, SpillStore,
};
