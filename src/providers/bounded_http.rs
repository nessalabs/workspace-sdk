//! What every HTTP API this SDK calls directly has in common: an address a
//! credential may be sent to, a client that follows no redirect, and answers
//! read only up to a limit.
use reqwest::StatusCode;
use std::time::Duration;

/// The most of one answer that is read.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// A client whose requests take at most `limit`.
pub(super) fn client(limit: Duration) -> reqwest::Result<reqwest::Client> {
    // Nothing else installs one for a library caller.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(limit)
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// The whole answer to `request`, or `None` when there was none, or one too
/// long to read: the request may have taken effect.
pub(super) async fn answer(request: reqwest::RequestBuilder) -> Option<(StatusCode, Vec<u8>)> {
    let mut response = request.send().await.ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_ANSWER {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some((response.status(), body))
}

/// Whether a credential may be sent to `url`: it has `scheme`, or `plain` and
/// a loopback address as its host.
pub(super) fn private(url: &str, scheme: &str, plain: &str) -> bool {
    url.starts_with(scheme) || loopback(url, plain)
}
/// Whether `url` has `scheme` and names a loopback address as its host.
fn loopback(url: &str, scheme: &str) -> bool {
    url.starts_with(scheme)
        && reqwest::Url::parse(url).is_ok_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|host| {
                    host == "localhost"
                        || host
                            .trim_start_matches('[')
                            .trim_end_matches(']')
                            .parse::<std::net::IpAddr>()
                            .is_ok_and(|address| address.is_loopback())
                })
        })
}
