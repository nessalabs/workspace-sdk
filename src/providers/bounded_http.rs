//! What the HTTP APIs of Agent37, Fly and EC2 are called with: an address a
//! credential may be sent to, a client that follows no redirect, and answers
//! read only up to a limit.
use reqwest::StatusCode;
use std::time::Duration;

/// The most that is read of an answer about one thing, or one page.
pub(super) const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// A client for the API at `base`, whose requests take at most `limit`. One
/// on this machine is spoken to in clear text, so no proxy is given it.
pub(super) fn client(base: &str, limit: Duration) -> reqwest::Result<reqwest::Client> {
    // Nothing else installs one for a library caller.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(limit)
        .redirect(reqwest::redirect::Policy::none());
    match base.starts_with("https://") {
        true => client.build(),
        false => client.no_proxy().build(),
    }
}

/// The whole answer to `request`, or `None` when there was none, or one of
/// more than `most` bytes: the request may have taken effect.
pub(super) async fn answer(
    request: reqwest::RequestBuilder,
    most: usize,
) -> Option<(StatusCode, Vec<u8>)> {
    let mut response = request.send().await.ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > most {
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

#[cfg(test)]
#[path = "bounded_http_tests.rs"]
mod tests;
