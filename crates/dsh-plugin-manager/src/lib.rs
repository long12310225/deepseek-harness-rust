//! Reading an install spec before pnpm sees it, and the repository directory a
//! pinned Git spec installs from.
//!
//! Ports `packages/boot/plugin-manager/src/install-spec.ts`.

#![forbid(unsafe_code)]

mod install_failure;
mod install_spec;

pub use install_failure::{
    InstallFailureFacts, PluginInstallFailureKind, classify_install_failure,
};
pub use install_spec::{
    InstallSpecError, ParsedInstallSpec, dependency_spec, parse_install_spec, pinned_git_origin,
};

#[cfg(test)]
mod tests;
