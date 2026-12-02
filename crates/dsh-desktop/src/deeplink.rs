//! Deep-link parsing and routing.
//!
//! Oracle: `apps/desktop/src/main.ts`
//!
//! ```text
//! if (app.isPackaged || process.env.DSH_DESKTOP_DEV_APP === '1') app.setAsDefaultProtocolClient('dsh')
//! app.on('open-url', (event, url) => {
//!   event.preventDefault()
//!   if (url === 'dsh://open' || url === 'dsh://open/') focusPrimaryWindow()
//! })
//! ```
//!
//! The oracle compares the two whole strings; there is no path grammar, no
//! query, and no host beyond `open`. Everything else is prevented and then
//! dropped, so an unrecognized link never navigates and never opens a second
//! window. The scheme is registered for packaged builds, or for a development
//! run that opts in with `DSH_DESKTOP_DEV_APP=1`.
//!
//! `--updated` is the Windows NSIS restart marker: the installed application
//! raises its first workspace window (`moveTop` + `focus`) only for that
//! argument on Windows.

/// URL scheme the shell registers and accepts.
pub const SCHEME: &str = "dsh";

/// The one link the shell routes.
pub const OPEN_URL: &str = "dsh://open";

/// The trailing-slash spelling of [`OPEN_URL`], accepted by the same branch.
pub const OPEN_URL_SLASH: &str = "dsh://open/";

/// Launch argument the Windows installer passes after an installation.
pub const UPDATED_ARGUMENT: &str = "--updated";

/// Environment variable that registers the protocol client for a development
/// run (`DSH_DESKTOP_DEV_APP=1`).
pub const DEV_APP_ENV: &str = "DSH_DESKTOP_DEV_APP";

/// What one received deep link asks the shell to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepLinkAction {
    /// Focus the primary window, recreating it when it was closed.
    FocusPrimary,
    /// Prevented and ignored: the link was a `dsh:` URL the shell does not
    /// route.
    Ignore,
}

/// Route one received `dsh:` URL.
///
/// The comparison is exact, matching the oracle: `dsh://open` and
/// `dsh://open/` focus the primary window and every other value is ignored.
#[must_use]
pub fn route(url: &str) -> DeepLinkAction {
    if url == OPEN_URL || url == OPEN_URL_SLASH {
        DeepLinkAction::FocusPrimary
    } else {
        DeepLinkAction::Ignore
    }
}

/// Whether the shell registers itself as the `dsh:` protocol client.
///
/// A packaged build always registers; a development run registers only when
/// `DSH_DESKTOP_DEV_APP=1`.
#[must_use]
pub fn registers_protocol_client(is_packaged: bool, dev_app: Option<&str>) -> bool {
    is_packaged || dev_app == Some("1")
}

/// One process launch, split into the facts the shell acts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArguments {
    /// The received deep link, when the launch carried one.
    pub deep_link: Option<String>,
    /// The Windows installer restart marker.
    pub updated: bool,
}

impl LaunchArguments {
    /// Split a process argument vector (without the executable) into the
    /// launch facts.
    ///
    /// The first `dsh:` argument is the deep link; a later one cannot replace
    /// it, because the oracle's `open-url` handler receives one URL per launch.
    #[must_use]
    pub fn parse<I, S>(arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut launch = Self::default();
        for argument in arguments {
            let argument = argument.as_ref();
            if argument == UPDATED_ARGUMENT {
                launch.updated = true;
            } else if launch.deep_link.is_none() && is_scheme_url(argument) {
                launch.deep_link = Some(argument.to_owned());
            }
        }
        launch
    }

    /// Whether this launch must raise its first workspace window: only the
    /// Windows installer restart does that.
    #[must_use]
    pub fn raises_first_window(&self, platform: Platform) -> bool {
        self.updated && platform == Platform::Windows
    }

    /// The action the launch's deep link asks for, if it carried one.
    #[must_use]
    pub fn action(&self) -> Option<DeepLinkAction> {
        self.deep_link.as_deref().map(route)
    }
}

/// Launch platform the shell distinguishes (the oracle reads
/// `process.platform`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// `win32`
    Windows,
    /// `darwin`
    MacOs,
    /// `linux`
    Linux,
    /// Anything else.
    Other,
}

impl Platform {
    /// Classify this build target the way the oracle classifies
    /// `process.platform`.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }

    /// The `process.platform` spelling the shell copy and paths use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "win32",
            Self::MacOs => "darwin",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

/// Whether one argument is a `dsh:` URL at all (scheme match only; routing
/// happens in [`route`]).
#[must_use]
fn is_scheme_url(argument: &str) -> bool {
    argument.get(..SCHEME.len() + 1).is_some_and(|prefix| {
        prefix.eq_ignore_ascii_case("dsh:") && argument.len() > SCHEME.len() + 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_the_two_accepted_spellings() {
        assert_eq!(route("dsh://open"), DeepLinkAction::FocusPrimary);
        assert_eq!(route("dsh://open/"), DeepLinkAction::FocusPrimary);
    }

    #[test]
    fn ignores_every_other_link() {
        for url in [
            "dsh://",
            "dsh://open?session=1",
            "dsh://open#top",
            "dsh://open//",
            "dsh://OPEN",
            "dsh://opened",
            "dsh://app/open",
            "https://open",
            "",
        ] {
            assert_eq!(route(url), DeepLinkAction::Ignore, "{url}");
        }
    }

    #[test]
    fn registers_the_protocol_client_only_for_packaged_or_opted_in_runs() {
        assert!(registers_protocol_client(true, None));
        assert!(registers_protocol_client(true, Some("0")));
        assert!(registers_protocol_client(false, Some("1")));
        assert!(!registers_protocol_client(false, None));
        assert!(!registers_protocol_client(false, Some("0")));
    }

    #[test]
    fn parses_the_deep_link_and_the_installer_marker() {
        let launch = LaunchArguments::parse(["dsh://open", "--updated"]);
        assert_eq!(launch.deep_link.as_deref(), Some("dsh://open"));
        assert!(launch.updated);
        assert_eq!(launch.action(), Some(DeepLinkAction::FocusPrimary));

        let plain = LaunchArguments::parse(["--inspect=127.0.0.1:9229", "dsh://other"]);
        assert_eq!(plain.deep_link.as_deref(), Some("dsh://other"));
        assert!(!plain.updated);
        assert_eq!(plain.action(), Some(DeepLinkAction::Ignore));

        let empty = LaunchArguments::parse(Vec::<String>::new());
        assert_eq!(empty, LaunchArguments::default());
        assert_eq!(empty.action(), None);
    }

    #[test]
    fn keeps_the_first_deep_link_of_a_launch() {
        let launch = LaunchArguments::parse(["dsh://other", "dsh://open"]);
        assert_eq!(launch.deep_link.as_deref(), Some("dsh://other"));
    }

    #[test]
    fn raises_the_first_workspace_only_for_the_windows_installer_restart() {
        let updated = LaunchArguments::parse(["--updated"]);
        assert!(updated.raises_first_window(Platform::Windows));
        assert!(!updated.raises_first_window(Platform::MacOs));
        assert!(!updated.raises_first_window(Platform::Linux));
        assert!(!LaunchArguments::default().raises_first_window(Platform::Windows));
    }

    #[test]
    fn classifies_this_build_target() {
        // The shell copy and the Windows-only branches read this classification.
        let platform = Platform::current();
        if cfg!(target_os = "windows") {
            assert_eq!(platform, Platform::Windows);
            assert_eq!(platform.as_str(), "win32");
        } else if cfg!(target_os = "macos") {
            assert_eq!(platform, Platform::MacOs);
        } else if cfg!(target_os = "linux") {
            assert_eq!(platform, Platform::Linux);
        }
    }
}
