//! The trusted `DSH_*` snapshot injected into every model shell call.
//!
//! Ports the built-in facts of `packages/shell/shell-env`. The namespace is
//! rebuilt for every call: the executor's subprocess seam discards ambient
//! `DSH_*` entries, then merges this snapshot last, so an unavailable current
//! fact can never inherit a stale value from the harness process.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dsh_subprocess::DshEnvironment;
use dsh_tools::ToolContext;

/// `DSH_HOME`: the DeepSeek Harness home directory.
pub const DSH_HOME_KEY: &str = "DSH_HOME";
/// `DSH_SHELL`: marks a harness-managed shell call.
pub const DSH_SHELL_KEY: &str = "DSH_SHELL";
/// `DSH_SESSION_ID`: the calling agent's session id.
pub const DSH_SESSION_ID_KEY: &str = "DSH_SESSION_ID";
/// `DSH_NODE_EXECUTABLE`: the runnable harness executable.
pub const DSH_NODE_EXECUTABLE_KEY: &str = "DSH_NODE_EXECUTABLE";
/// `DSH_PROFILE`: the launcher-provided profile name.
pub const DSH_PROFILE_KEY: &str = "DSH_PROFILE";
/// `DSH_PROFILE_DIR`: the launcher-provided profile directory.
pub const DSH_PROFILE_DIR_KEY: &str = "DSH_PROFILE_DIR";
/// `DSH_INSTALL_DIR`: the directory holding the running installation.
pub const DSH_INSTALL_DIR_KEY: &str = "DSH_INSTALL_DIR";

/// The launcher-provided profile facts a composition may expose.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileFacts {
    /// Profile name.
    pub name: String,
    /// Profile directory.
    pub dir: String,
    /// Layout anchor whose parent is the install directory.
    pub install_anchor: String,
}

/// Configuration for the built-in facts.
#[derive(Clone, Debug, Default)]
pub struct DshEnvConfig {
    /// DeepSeek Harness home directory; defaults to `$DSH_HOME`, then `~/.dsh`.
    pub dsh_home: Option<PathBuf>,
    /// Executable reported as `DSH_NODE_EXECUTABLE`; defaults to this process.
    pub node_executable: Option<String>,
    /// Profile facts, absent when the harness was not launched from a profile.
    pub profile: Option<ProfileFacts>,
}

/// Resolve the harness home directory with the oracle's precedence: the
/// configured path, then a non-blank `$DSH_HOME`, then `~/.dsh`, then the
/// current directory when no home is known.
#[must_use]
pub fn resolve_dsh_home(configured: Option<&Path>) -> PathBuf {
    if let Some(configured) = configured {
        return absolute(expand_home(configured)).unwrap_or_else(|| configured.to_path_buf());
    }
    if let Some(from_env) = std::env::var_os(DSH_HOME_KEY) {
        let value = PathBuf::from(from_env);
        let text = value.to_string_lossy();
        if !text.trim().is_empty() {
            return absolute(expand_home(&value)).unwrap_or(value);
        }
    }
    match home_dir() {
        Some(home) => home.join(".dsh"),
        None => PathBuf::from("."),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn expand_home(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if let Some(home) = home_dir() {
                return home.join(rest);
            }
        }
    }
    path.to_path_buf()
}

fn absolute(path: PathBuf) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path);
    }
    std::env::current_dir().ok().map(|cwd| cwd.join(path))
}

/// Build the trusted `DSH_*` snapshot for one shell tool execution.
///
/// Keys are inserted in name order, matching the oracle's frozen snapshot.
#[must_use]
pub fn collect_dsh_env(context: &ToolContext, config: &DshEnvConfig) -> DshEnvironment {
    let mut env = BTreeMap::new();
    env.insert(
        DSH_HOME_KEY.to_owned(),
        resolve_dsh_home(config.dsh_home.as_deref())
            .to_string_lossy()
            .into_owned(),
    );
    env.insert(DSH_SHELL_KEY.to_owned(), "1".to_owned());
    if let Some(session) = &context.session_id {
        env.insert(DSH_SESSION_ID_KEY.to_owned(), session.clone());
    }
    let executable = config.node_executable.clone().or_else(|| {
        std::env::current_exe()
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    });
    if let Some(executable) = executable {
        env.insert(DSH_NODE_EXECUTABLE_KEY.to_owned(), executable);
    }
    if let Some(profile) = &config.profile {
        env.insert(DSH_PROFILE_KEY.to_owned(), profile.name.clone());
        env.insert(DSH_PROFILE_DIR_KEY.to_owned(), profile.dir.clone());
        env.insert(
            DSH_INSTALL_DIR_KEY.to_owned(),
            std::path::Path::new(&profile.install_anchor)
                .parent()
                .map_or_else(
                    || profile.install_anchor.clone(),
                    |parent| parent.to_string_lossy().into_owned(),
                ),
        );
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_home_wins_and_tilde_expands() {
        let configured = std::env::temp_dir().join("configured-dsh-home");
        assert_eq!(resolve_dsh_home(Some(&configured)), configured);
        let expanded = resolve_dsh_home(Some(Path::new("~/.dsh-test")));
        if let Some(home) = home_dir() {
            assert_eq!(expanded, home.join(".dsh-test"));
        }
    }

    #[test]
    fn snapshot_carries_the_oracle_built_ins() {
        let mut context = ToolContext::new("call", ".");
        context.session_id = Some("session-1".to_owned());
        let home = std::env::temp_dir().join("dsh-home-snapshot");
        let config = DshEnvConfig {
            dsh_home: Some(home.clone()),
            node_executable: Some("/bin/harness".to_owned()),
            profile: None,
        };
        let env = collect_dsh_env(&context, &config);
        assert_eq!(
            env.get(DSH_HOME_KEY).map(String::as_str),
            Some(home.to_string_lossy().as_ref())
        );
        assert_eq!(env.get(DSH_SHELL_KEY).map(String::as_str), Some("1"));
        assert_eq!(
            env.get(DSH_SESSION_ID_KEY).map(String::as_str),
            Some("session-1")
        );
        assert_eq!(
            env.get(DSH_NODE_EXECUTABLE_KEY).map(String::as_str),
            Some("/bin/harness")
        );
        // Keys are sorted, as the registry freezes them.
        let keys: Vec<&String> = env.keys().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    #[test]
    fn no_session_means_no_session_variable() {
        let context = ToolContext::new("call", ".");
        let env = collect_dsh_env(&context, &DshEnvConfig::default());
        assert!(!env.contains_key(DSH_SESSION_ID_KEY));
    }

    #[test]
    fn profile_facts_are_exposed_only_when_present() {
        let context = ToolContext::new("call", ".");
        let config = DshEnvConfig {
            profile: Some(ProfileFacts {
                name: "headless".to_owned(),
                dir: "/profiles/headless".to_owned(),
                install_anchor: "/install/package.json".to_owned(),
            }),
            ..DshEnvConfig::default()
        };
        let env = collect_dsh_env(&context, &config);
        assert_eq!(
            env.get(DSH_PROFILE_KEY).map(String::as_str),
            Some("headless")
        );
        assert_eq!(
            env.get(DSH_PROFILE_DIR_KEY).map(String::as_str),
            Some("/profiles/headless")
        );
        assert_eq!(
            env.get(DSH_INSTALL_DIR_KEY).map(String::as_str),
            Some("/install")
        );
    }
}
