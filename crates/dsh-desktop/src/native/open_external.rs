//! Opening a link outside the application window.
//!
//! Oracle: `apps/desktop/src/main.ts`. Two call sites hand a URL to the OS:
//! the window's `setWindowOpenHandler` (`window.open(url, '_blank')` from the
//! client) and its `will-navigate` guard (a link the page tries to navigate
//! to). Both open `http:`/`https:` URLs externally and deny everything else,
//! including relative and `file:` destinations.

/// Schemes the shell hands to the operating system.
pub const EXTERNAL_SCHEMES: [&str; 2] = ["http", "https"];

/// Refusal for a destination the shell will not open.
pub const UNSUPPORTED_DESTINATION: &str = "Unsupported external destination";

/// One validated external link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalLink {
    /// The validated absolute URL.
    pub url: String,
}

impl ExternalLink {
    /// The platform command that opens this link.
    #[must_use]
    pub fn command(&self, platform: &str) -> ExternalCommand {
        match platform {
            "darwin" => ExternalCommand {
                program: "open",
                arguments: vec![self.url.clone()],
            },
            "win32" => ExternalCommand {
                // `rundll32 url.dll,FileProtocolHandler` is the documented
                // Windows shell handoff; it never reparses the string as a
                // shell command.
                program: "rundll32",
                arguments: vec!["url.dll,FileProtocolHandler".to_owned(), self.url.clone()],
            },
            _ => ExternalCommand {
                program: "xdg-open",
                arguments: vec![self.url.clone()],
            },
        }
    }
}

/// One external-open command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalCommand {
    /// Executable name.
    pub program: &'static str,
    /// Arguments, in order.
    pub arguments: Vec<String>,
}

/// Validate one destination the page asked the shell to open.
///
/// # Errors
///
/// [`UNSUPPORTED_DESTINATION`] for anything that is not an absolute
/// `http(s)` URL without credentials.
pub fn open_external(url: &str) -> Result<ExternalLink, String> {
    let parsed = url::Url::parse(url).map_err(|_| UNSUPPORTED_DESTINATION.to_owned())?;
    if !EXTERNAL_SCHEMES.contains(&parsed.scheme())
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host_str().is_none()
    {
        return Err(UNSUPPORTED_DESTINATION.to_owned());
    }
    Ok(ExternalLink {
        url: parsed.to_string(),
    })
}

/// Whether a navigation must be intercepted and handed to the OS instead of
/// replacing the application document.
///
/// The application's own HTTP origin and its own `dsh-app:` documents stay in
/// the window; every other navigation is prevented, and the `http(s)` ones are
/// opened externally.
#[must_use]
pub fn intercept_navigation(destination: &str, current_origin: &str) -> NavigationPolicy {
    let Ok(parsed) = url::Url::parse(destination) else {
        return NavigationPolicy::Prevent;
    };
    if parsed.scheme() == crate::native::APP_SCHEME {
        return NavigationPolicy::Keep;
    }
    if parsed.scheme() == "http"
        && url::Url::parse(current_origin)
            .ok()
            .is_some_and(|current| current.origin() == parsed.origin())
    {
        return NavigationPolicy::Keep;
    }
    if EXTERNAL_SCHEMES.contains(&parsed.scheme())
        && parsed.username().is_empty()
        && parsed.password().is_none()
    {
        return NavigationPolicy::PreventAndOpenExternally;
    }
    NavigationPolicy::Prevent
}

/// What the shell does with one attempted navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationPolicy {
    /// Let the window navigate.
    Keep,
    /// Prevent the navigation and open the destination with the OS.
    PreventAndOpenExternally,
    /// Prevent the navigation and do nothing else.
    Prevent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_absolute_http_links() {
        assert_eq!(
            open_external("https://example.test/document").unwrap().url,
            "https://example.test/document"
        );
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:someone@example.test",
            "/relative/path",
            "https://user@example.test/",
            "https://user:secret@example.test/",
            "not a url",
        ] {
            assert_eq!(
                open_external(url).unwrap_err(),
                "Unsupported external destination",
                "{url}"
            );
        }
    }

    #[test]
    fn names_the_platform_opener() {
        let link = open_external("https://example.test/").unwrap();
        assert_eq!(link.command("darwin").program, "open");
        assert_eq!(
            link.command("darwin").arguments,
            vec!["https://example.test/"]
        );
        assert_eq!(link.command("win32").program, "rundll32");
        assert_eq!(
            link.command("win32").arguments,
            vec!["url.dll,FileProtocolHandler", "https://example.test/"]
        );
        assert_eq!(link.command("linux").program, "xdg-open");
    }

    #[test]
    fn intercepts_every_navigation_away_from_the_application() {
        let origin = "http://127.0.0.1:3080";
        assert_eq!(
            intercept_navigation("http://127.0.0.1:3080/session/task-1", origin),
            NavigationPolicy::Keep
        );
        assert_eq!(
            intercept_navigation("dsh-app://app/session/task-1", origin),
            NavigationPolicy::Keep
        );
        assert_eq!(
            intercept_navigation("https://example.test/document", origin),
            NavigationPolicy::PreventAndOpenExternally
        );
        assert_eq!(
            intercept_navigation("http://127.0.0.1:3999/", origin),
            NavigationPolicy::PreventAndOpenExternally
        );
        assert_eq!(
            intercept_navigation("file:///etc/passwd", origin),
            NavigationPolicy::Prevent
        );
        assert_eq!(
            intercept_navigation("about:blank", origin),
            NavigationPolicy::Prevent
        );
        assert_eq!(
            intercept_navigation("https://user:secret@example.test/", origin),
            NavigationPolicy::Prevent
        );
        assert_eq!(
            intercept_navigation("not a url", origin),
            NavigationPolicy::Prevent
        );
    }
}
