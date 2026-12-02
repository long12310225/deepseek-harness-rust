//! The browser replies of the loopback `/oauth/callback` route and the failed
//! sign-in page.
//!
//! Port of the `webserver/request` listener and `finishFailedCallback` of
//! `packages/account/deepseek-account/src/index.ts`: a callback with a missing or
//! repeated `state`/`code`, or a non-GET method, is `400`; a callback that
//! arrives after the attempt ended is `410`; a committed grant redirects to the
//! Platform completion page with `login_source` set; a failed sign-in answers
//! `204` for a native client and one self-closing localized page for the browser.
//! Every reply is `cache-control: no-store`.

use std::collections::BTreeMap;

use crate::pkce::random_token;
use crate::types::WireLocale;

/// A callback the service does not own: another host, another path, or a
/// malformed URL. The caller falls through to its own routing.
pub const NOT_HANDLED: u16 = 0;

/// One reply the callback route writes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackReply {
    /// HTTP status; [`NOT_HANDLED`] means this service did not consume the request.
    pub status: u16,
    /// Response headers.
    pub headers: BTreeMap<String, String>,
    /// Response body.
    pub body: String,
}

impl CallbackReply {
    fn with_cache_control(status: u16) -> Self {
        let mut headers = BTreeMap::new();
        headers.insert("cache-control".to_owned(), "no-store".to_owned());
        Self {
            status,
            headers,
            body: String::new(),
        }
    }

    /// The request belongs to another route.
    #[must_use]
    pub fn not_handled() -> Self {
        Self::with_cache_control(NOT_HANDLED)
    }

    /// `400` with no body.
    #[must_use]
    pub fn bad_request() -> Self {
        Self::with_cache_control(400)
    }

    /// `410` with no body: the attempt ended before this callback arrived.
    #[must_use]
    pub fn gone() -> Self {
        Self::with_cache_control(410)
    }

    /// `204` with no body: a native client focuses its own login surface.
    #[must_use]
    pub fn no_content() -> Self {
        Self::with_cache_control(204)
    }

    /// `302` to the Platform completion page.
    #[must_use]
    pub fn redirect(location: &str) -> Self {
        let mut reply = Self::with_cache_control(302);
        reply
            .headers
            .insert("location".to_owned(), location.to_owned());
        reply
    }

    /// `200` with the localized failed-sign-in page that closes its own tab.
    #[must_use]
    pub fn failed_page(locale: WireLocale) -> Self {
        let nonce = random_token::<16>();
        let message = match locale {
            WireLocale::ZhCn => "登录失败，请关闭此标签页并在原页面重试。",
            WireLocale::EnUs => "Sign-in failed. Close this tab and try again in the original tab.",
        };
        let mut reply = Self::with_cache_control(200);
        reply.headers.insert(
            "content-type".to_owned(),
            "text/html; charset=utf-8".to_owned(),
        );
        reply.headers.insert(
            "content-security-policy".to_owned(),
            format!("default-src 'none'; script-src 'nonce-{nonce}'; frame-ancestors 'none'"),
        );
        reply
            .headers
            .insert("referrer-policy".to_owned(), "no-referrer".to_owned());
        reply.body = format!(
            "<!doctype html><html lang=\"{}\"><meta charset=\"utf-8\"><title>{message}</title>\
             <body><p>{message}</p><script nonce=\"{nonce}\">window.close()</script></body></html>",
            locale.html_lang()
        );
        reply
    }
}
