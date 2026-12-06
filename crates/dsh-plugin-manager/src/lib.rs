//! Reading an install spec before pnpm sees it, and the repository directory a
//! pinned Git spec installs from.
//!
//! Ports `packages/boot/plugin-manager/src/install-spec.ts`.

#![forbid(unsafe_code)]

mod install_failure;
mod install_spec;
mod listing;
pub mod official;
mod update;

pub use install_failure::{
    InstallFailureFacts, PluginInstallFailureKind, classify_install_failure,
};
pub use install_spec::{
    InstallSpecError, ParsedInstallSpec, dependency_spec, parse_install_spec, pinned_git_origin,
};
pub use listing::{
    BundleInfo, BundleInstallTarget, BundleMeta, BundleRowInfo, InstalledPackage, ListingContext,
    ProfileSnapshot, list_bundles, with_official_install_targets,
};
pub use update::{
    BundleAvailability, UpdateCandidate, UpdateEligibility, UpdatePlan, UpdateTarget,
    plan_git_update, plan_registry_update, update_refusal, update_version_refusal,
};

#[cfg(test)]
mod tests;
