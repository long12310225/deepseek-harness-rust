//! Host operating-system admission for optional bundle layers: Node platform
//! names, WSL detection, and `dsh.bundle.platforms` validation.
//!
//! Ports `packages/boot/app-boot/src/bundle-platform.ts` and
//! `packages/util/native-command/src/host-environment.ts` as pure functions over
//! injected host facts.

#![forbid(unsafe_code)]

use serde_json::Value;
use std::collections::BTreeMap;

/// Node's platform names, plus `wsl` as the one virtual platform a bundle may
/// declare.
pub const NODE_PLATFORMS: [&str; 11] = [
    "aix", "android", "darwin", "freebsd", "haiku", "linux", "openbsd", "sunos", "win32", "cygwin",
    "netbsd",
];

/// Facts used to distinguish a WSL Linux process from an ordinary Linux host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostFacts {
    /// Node platform name; omitted uses the current process.
    pub platform: Option<String>,
    /// Process environment.
    pub env: BTreeMap<String, String>,
    /// Kernel release string (`uname -r` / `/proc/sys/kernel/osrelease`).
    pub os_release: Option<String>,
}

impl HostFacts {
    /// Facts of this process: the current platform, environment, and kernel
    /// release when it can be read.
    #[must_use]
    pub fn current() -> Self {
        Self {
            platform: Some(platform_name().to_owned()),
            env: std::env::vars_os()
                .map(|(key, value)| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
                .collect(),
            os_release: current_os_release(),
        }
    }
}

/// The Node platform name of the running process.
#[must_use]
pub fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// Identify a Linux process running under Windows Subsystem for Linux.
#[must_use]
pub fn is_wsl(facts: &HostFacts) -> bool {
    let platform = facts.platform.as_deref().unwrap_or(platform_name());
    if platform != "linux" {
        return false;
    }
    facts
        .env
        .get("WSL_DISTRO_NAME")
        .is_some_and(|value| !value.is_empty())
        || facts
            .env
            .get("WSL_INTEROP")
            .is_some_and(|value| !value.is_empty())
        || facts
            .os_release
            .as_deref()
            .is_some_and(|release| release.to_ascii_lowercase().contains("microsoft"))
}

/// A bundle platform declaration that is malformed or excludes the Host.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    /// `dsh.bundle.platforms` is not a nonempty list of Node platform names or
    /// `wsl`.
    #[error("dsh.bundle.platforms must be a nonempty list of Node platform names or wsl")]
    Malformed,
    /// The declaration is well formed but excludes the running Host.
    #[error("Bundle supports Host platforms {}; the DSH Host is running {platform}", platforms.join(", "))]
    Unsupported {
        /// Declared platforms.
        platforms: Vec<String>,
        /// Running Host platform.
        platform: String,
    },
}

/// Validate `dsh.bundle.platforms` against the Host before selecting a bundle.
///
/// # Errors
///
/// [`PlatformError::Malformed`] for invalid metadata, and
/// [`PlatformError::Unsupported`] when the Host is not admitted; omission allows
/// every platform.
pub fn assert_bundle_platform(
    platforms: Option<&Value>,
    platform: &str,
    facts: &HostFacts,
) -> Result<(), PlatformError> {
    let Some(platforms) = platforms else {
        return Ok(());
    };
    let Some(values) = platforms.as_array() else {
        return Err(PlatformError::Malformed);
    };
    if values.is_empty() {
        return Err(PlatformError::Malformed);
    }
    let mut declared = Vec::with_capacity(values.len());
    for value in values {
        let Some(name) = value.as_str() else {
            return Err(PlatformError::Malformed);
        };
        if name != "wsl" && !NODE_PLATFORMS.contains(&name) {
            return Err(PlatformError::Malformed);
        }
        declared.push(name.to_owned());
    }
    if declared.iter().any(|name| name == platform)
        || (declared.iter().any(|name| name == "wsl")
            && is_wsl(&HostFacts {
                platform: Some(platform.to_owned()),
                ..facts.clone()
            }))
    {
        Ok(())
    } else {
        Err(PlatformError::Unsupported {
            platforms: declared,
            platform: platform.to_owned(),
        })
    }
}

fn current_os_release() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .map(|release| release.trim().to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn facts(platform: &str, env: &[(&str, &str)], release: &str) -> HostFacts {
        HostFacts {
            platform: Some(platform.to_owned()),
            env: env
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            os_release: Some(release.to_owned()),
        }
    }

    #[test]
    fn admits_wsl_independently_of_ordinary_linux_and_native_windows() {
        let wsl = facts("linux", &[], "6.6.87.2-microsoft-standard-WSL2");
        let linux = facts("linux", &[], "6.8.0-generic");
        let declared = json!(["win32", "wsl"]);
        assert!(assert_bundle_platform(Some(&declared), "linux", &wsl).is_ok());
        assert!(matches!(
            assert_bundle_platform(Some(&declared), "linux", &linux),
            Err(PlatformError::Unsupported { .. })
        ));
        assert!(assert_bundle_platform(Some(&json!(["wsl"])), "win32", &wsl).is_err());
        assert!(assert_bundle_platform(Some(&json!(["linux"])), "linux", &wsl).is_ok());
        assert!(assert_bundle_platform(Some(&json!(["win32"])), "linux", &wsl).is_err());
    }

    #[test]
    fn allows_undeclared_and_explicit_hosts() {
        let facts = HostFacts::default();
        for platform in ["darwin", "win32", "linux"] {
            assert!(assert_bundle_platform(None, platform, &facts).is_ok());
            assert!(assert_bundle_platform(Some(&json!([platform])), platform, &facts).is_ok());
            assert!(
                assert_bundle_platform(
                    Some(&json!(["darwin", "win32", "linux"])),
                    platform,
                    &facts
                )
                .is_ok()
            );
        }
    }

    #[test]
    fn rejects_macos_only_bundles_elsewhere_with_the_oracle_message() {
        for platform in ["win32", "linux"] {
            let error =
                assert_bundle_platform(Some(&json!(["darwin"])), platform, &HostFacts::default())
                    .expect_err("unsupported");
            assert_eq!(
                error.to_string(),
                format!(
                    "Bundle supports Host platforms darwin; the DSH Host is running {platform}"
                )
            );
            match assert_bundle_platform(
                Some(&json!(["darwin", "wsl"])),
                platform,
                &HostFacts::default(),
            ) {
                Err(PlatformError::Unsupported { platforms, .. }) => {
                    assert_eq!(platforms, vec!["darwin", "wsl"]);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_malformed_platform_metadata() {
        for platforms in [
            json!(null),
            json!(true),
            json!("darwin"),
            json!([]),
            json!([1]),
            json!([""]),
            json!(["Darwin"]),
            json!([" darwin"]),
            json!(["macos"]),
            json!(["darwin", "linxu"]),
            json!(["darwin", false]),
        ] {
            assert_eq!(
                assert_bundle_platform(Some(&platforms), "darwin", &HostFacts::default()),
                Err(PlatformError::Malformed),
                "{platforms}"
            );
        }
    }

    #[test]
    fn classifies_wsl_markers_and_ignores_non_linux_hosts() {
        for (platform, env, release, expected) in [
            (
                "win32",
                vec![("WSL_DISTRO_NAME", "Ubuntu")],
                "microsoft",
                false,
            ),
            (
                "darwin",
                vec![("WSL_INTEROP", "/run/WSL/1_interop")],
                "Darwin",
                false,
            ),
            (
                "linux",
                vec![("WSL_DISTRO_NAME", "Ubuntu")],
                "generic",
                true,
            ),
            (
                "linux",
                vec![("WSL_INTEROP", "/run/WSL/1_interop")],
                "generic",
                true,
            ),
            ("linux", vec![], "5.15.153.1-microsoft-standard-WSL2", true),
            ("linux", vec![], "4.4.0-19041-Microsoft", true),
            (
                "linux",
                vec![("WSL_DISTRO_NAME", ""), ("WSL_INTEROP", "")],
                "6.8.0-generic",
                false,
            ),
        ] {
            assert_eq!(
                is_wsl(&facts(platform, &env, release)),
                expected,
                "{platform} {env:?} {release}"
            );
        }
    }
}
