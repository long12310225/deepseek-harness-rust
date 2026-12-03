//! Reading an install spec before pnpm sees it, and the repository directory a
//! pinned Git spec installs from.
//!
//! Ports `packages/boot/plugin-manager/src/install-spec.ts`.

#![forbid(unsafe_code)]

mod install_spec;

pub use install_spec::{
    InstallSpecError, ParsedInstallSpec, parse_install_spec, pinned_git_origin,
};

#[cfg(test)]
mod tests;
