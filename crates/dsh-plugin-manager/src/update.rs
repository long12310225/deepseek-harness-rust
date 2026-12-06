//! Update eligibility, version ordering, and the plans that replace one
//! installed bundle.
//!
//! Ports the pure planning half of `updateBundle`/`updateRefusal` in
//! `packages/boot/plugin-manager/src/index.ts`. Registry and Git network checks
//! and the pnpm install/remove/restore execution stay with the host.

use semver::Version;

use crate::install_spec::{ParsedInstallSpec, parse_install_spec, pinned_git_origin};

/// Where an installed bundle lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleAvailability {
    /// The profile's own dependencies.
    Profile,
    /// Another availability, which updates never replace.
    Other,
}

/// Installed-bundle facts an update decision reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCandidate<'a> {
    /// Package name.
    pub name: &'a str,
    /// Whether the bundle is installed.
    pub installed: bool,
    /// Where it is installed.
    pub availability: BundleAvailability,
    /// Whether it ships plugin management.
    pub official: bool,
    /// Declared semver version.
    pub version: Option<&'a str>,
    /// Saved dependency spec.
    pub source: Option<&'a str>,
    /// Why it cannot be removed, when it cannot.
    pub read_only_reason: Option<&'a str>,
}

/// How an installed bundle is replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateTarget {
    /// A registry copy under its own name.
    Registry {
        /// Package name.
        name: String,
        /// Installed version.
        installed: String,
        /// Saved spec parsed into a registry form.
        parsed: ParsedInstallSpec,
    },
    /// A Git copy pinned to one commit.
    Git {
        /// Package name.
        name: String,
        /// Installed version.
        installed: String,
        /// Saved Git spec.
        source: String,
        /// Repository directory the spec pins.
        origin: String,
    },
}

/// What an update installs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePlan {
    /// Target spec.
    pub spec: String,
    /// Registry asked first, when one is named.
    pub registry: Option<String>,
    /// Whether the save records the exact version.
    pub save_exact: bool,
}

/// The eligible target, or the diagnostic refusing the update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEligibility {
    /// An update can replace the bundle.
    Target(UpdateTarget),
    /// The bundle cannot be updated, with the oracle's diagnostic.
    Refused(String),
}

/// Decide whether an installed bundle can be updated and how it is replaced.
#[must_use]
pub fn update_refusal(candidate: Option<&UpdateCandidate<'_>>, name: &str) -> UpdateEligibility {
    let Some(candidate) = candidate else {
        return UpdateEligibility::Refused(not_third_party(name));
    };
    if !candidate.installed
        || candidate.availability != BundleAvailability::Profile
        || candidate.official
        || candidate.source.is_none()
    {
        return UpdateEligibility::Refused(not_third_party(name));
    }
    if let Some(reason) = candidate.read_only_reason {
        let _ = reason;
        return UpdateEligibility::Refused(format!(
            "{} carries plugin management and cannot be removed",
            candidate.name
        ));
    }
    let Some(installed) = candidate.version else {
        return UpdateEligibility::Refused(format!(
            "{} declares no semver version",
            candidate.name
        ));
    };
    if parse_version(installed).is_none() {
        return UpdateEligibility::Refused(format!(
            "{} declares no semver version",
            candidate.name
        ));
    }
    let source = candidate.source.expect("checked above");
    if let Some(origin) = pinned_git_origin(source) {
        return UpdateEligibility::Target(UpdateTarget::Git {
            name: candidate.name.to_owned(),
            installed: installed.to_owned(),
            source: source.to_owned(),
            origin,
        });
    }
    if let Ok(parsed) = parse_install_spec(source)
        && let ParsedInstallSpec::Registry {
            name: parsed_name,
            range,
            ..
        } = &parsed
        && parsed_name == candidate.name
        && !range.as_deref().is_some_and(|range| range.contains(':'))
    {
        return UpdateEligibility::Target(UpdateTarget::Registry {
            name: candidate.name.to_owned(),
            installed: installed.to_owned(),
            parsed,
        });
    }
    UpdateEligibility::Refused(format!(
        "{} is installed neither from a registry under its own name nor from a Git commit",
        candidate.name
    ))
}

/// Refuse a target version unless it is a valid semver newer than `from`.
#[must_use]
pub fn update_version_refusal(from: &str, to: &str) -> Option<String> {
    let Some(from) = parse_version(from) else {
        return Some(format!(
            "{to} is not a version newer than the installed {from}"
        ));
    };
    match parse_version(to) {
        Some(to) if to > from => None,
        _ => Some(format!(
            "{to} is not a version newer than the installed {from}"
        )),
    }
}

/// Plan a Git copy's update from a pinned spec in the same repository
/// directory.
///
/// # Errors
///
/// A missing or unpinned spec, or a pinned spec in another repository
/// directory, with the oracle's diagnostic.
pub fn plan_git_update(name: &str, origin: &str, spec: Option<&str>) -> Result<UpdatePlan, String> {
    let Some(spec) = spec else {
        return Err(git_requires_pin(name));
    };
    let Some(pinned) = pinned_git_origin(spec) else {
        return Err(git_requires_pin(name));
    };
    if pinned != origin {
        return Err(format!(
            "{spec} is not in the repository directory {name} is installed from, {origin}"
        ));
    }
    Ok(UpdatePlan {
        spec: spec.to_owned(),
        registry: None,
        save_exact: false,
    })
}

/// Plan a registry copy's update to one exact version.
///
/// The remote existence, bundle, and compatibility checks happen after this
/// local refusal.
///
/// # Errors
///
/// A caller-provided Git spec, with the oracle's diagnostic.
pub fn plan_registry_update(
    name: &str,
    version: &str,
    spec: Option<&str>,
) -> Result<UpdatePlan, String> {
    if spec.is_some() {
        return Err(format!(
            "{name} is installed from a registry and updates only to {name}@{version}"
        ));
    }
    Ok(UpdatePlan {
        spec: format!("{name}@{version}"),
        registry: None,
        save_exact: true,
    })
}

fn not_third_party(name: &str) -> String {
    format!("{name} is not a third-party package installed in this profile")
}

fn git_requires_pin(name: &str) -> String {
    format!("{name} is installed from Git and updates only to a Git spec pinned to a full commit")
}

fn parse_version(value: &str) -> Option<Version> {
    let value = value.trim();
    let value = value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value);
    Version::parse(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate<'a>(source: Option<&'a str>, version: Option<&'a str>) -> UpdateCandidate<'a> {
        UpdateCandidate {
            name: "extra",
            installed: true,
            availability: BundleAvailability::Profile,
            official: false,
            version,
            source,
            read_only_reason: None,
        }
    }

    #[test]
    fn refuses_bundles_that_are_not_third_party_profile_dependencies() {
        assert_eq!(
            update_refusal(None, "core"),
            UpdateEligibility::Refused(
                "core is not a third-party package installed in this profile".to_owned()
            )
        );
        for candidate in [
            UpdateCandidate {
                installed: false,
                ..candidate(Some("extra"), Some("1.0.0"))
            },
            UpdateCandidate {
                availability: BundleAvailability::Other,
                ..candidate(Some("extra"), Some("1.0.0"))
            },
            UpdateCandidate {
                official: true,
                ..candidate(Some("extra"), Some("1.0.0"))
            },
            candidate(None, Some("1.0.0")),
        ] {
            assert_eq!(
                update_refusal(Some(&candidate), "extra"),
                UpdateEligibility::Refused(
                    "extra is not a third-party package installed in this profile".to_owned()
                )
            );
        }
        let read_only = UpdateCandidate {
            read_only_reason: Some("management"),
            ..candidate(Some("extra"), Some("1.0.0"))
        };
        assert_eq!(
            update_refusal(Some(&read_only), "extra"),
            UpdateEligibility::Refused(
                "extra carries plugin management and cannot be removed".to_owned()
            )
        );
        for version in [None, Some("next")] {
            let no_version = candidate(Some("extra"), version);
            assert_eq!(
                update_refusal(Some(&no_version), "extra"),
                UpdateEligibility::Refused("extra declares no semver version".to_owned())
            );
        }
    }

    #[test]
    fn classifies_registry_and_pinned_git_sources() {
        let registry = candidate(Some("extra"), Some("1.0.0"));
        let UpdateEligibility::Target(UpdateTarget::Registry {
            parsed, installed, ..
        }) = update_refusal(Some(&registry), "extra")
        else {
            panic!("registry target");
        };
        assert_eq!(installed, "1.0.0");
        assert_eq!(
            parsed,
            ParsedInstallSpec::Registry {
                spec: "extra".to_owned(),
                name: "extra".to_owned(),
                range: None,
            }
        );

        let alias = candidate(Some("npm:other@1.0.0"), Some("1.0.0"));
        assert_eq!(
            update_refusal(Some(&alias), "extra"),
            UpdateEligibility::Refused(
                "extra is installed neither from a registry under its own name nor from a Git commit"
                    .to_owned()
            )
        );
        let unpinned = candidate(Some("github:o/r"), Some("1.0.0"));
        assert_eq!(
            update_refusal(Some(&unpinned), "extra"),
            UpdateEligibility::Refused(
                "extra is installed neither from a registry under its own name nor from a Git commit"
                    .to_owned()
            )
        );

        let source = "git+https://github.com/o/r.git#0123456789abcdef0123456789abcdef01234567";
        let git = candidate(Some(source), Some("1.0.0"));
        let UpdateEligibility::Target(UpdateTarget::Git {
            source: saved,
            origin,
            ..
        }) = update_refusal(Some(&git), "extra")
        else {
            panic!("git target");
        };
        assert_eq!(saved, source);
        assert_eq!(origin, pinned_git_origin(source).expect("pinned"));
    }

    #[test]
    fn requires_a_newer_valid_version() {
        assert_eq!(update_version_refusal("1.0.0", "1.2.0"), None);
        assert_eq!(update_version_refusal("1.0.0", "v1.2.0"), None);
        assert_eq!(
            update_version_refusal("1.0.0", "1.0.0").as_deref(),
            Some("1.0.0 is not a version newer than the installed 1.0.0")
        );
        assert_eq!(
            update_version_refusal("1.0.0", "0.9.0").as_deref(),
            Some("0.9.0 is not a version newer than the installed 1.0.0")
        );
        assert_eq!(
            update_version_refusal("1.0.0", "next").as_deref(),
            Some("next is not a version newer than the installed 1.0.0")
        );
    }

    #[test]
    fn plans_git_and_registry_updates_with_the_oracle_diagnostics() {
        let spec = "git+https://github.com/o/r.git#0123456789abcdef0123456789abcdef01234567";
        let origin = pinned_git_origin(spec).expect("origin");
        assert_eq!(
            plan_git_update("extra", &origin, Some(spec)),
            Ok(UpdatePlan {
                spec: spec.to_owned(),
                registry: None,
                save_exact: false,
            })
        );
        assert_eq!(
            plan_git_update("extra", &origin, None),
            Err("extra is installed from Git and updates only to a Git spec pinned to a full commit".to_owned())
        );
        assert_eq!(
            plan_git_update("extra", &origin, Some("github:o/r")),
            Err("extra is installed from Git and updates only to a Git spec pinned to a full commit".to_owned())
        );
        let other = "git+https://github.com/o/r.git#path:packages/other&0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            plan_git_update("extra", &origin, Some(other)),
            Err(format!(
                "{other} is not in the repository directory extra is installed from, {origin}"
            ))
        );
        assert_eq!(
            plan_registry_update("extra", "1.2.0", None),
            Ok(UpdatePlan {
                spec: "extra@1.2.0".to_owned(),
                registry: None,
                save_exact: true,
            })
        );
        assert_eq!(
            plan_registry_update("extra", "1.2.0", Some(spec)),
            Err("extra is installed from a registry and updates only to extra@1.2.0".to_owned())
        )
    }
}
