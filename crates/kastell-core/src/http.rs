//! Shared HTTP client configuration.

use std::time::Duration;

use reqwest::redirect::{Attempt, Policy};
use url::Url;

use crate::Result;
use crate::jmap::require_secure;

/// Options for the HTTP client used by discovery, OAuth and JMAP.
#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    /// Accept self-signed or otherwise invalid TLS certificates.
    ///
    /// Only meant for local test servers. The desktop app never sets this.
    pub accept_invalid_certs: bool,
}

/// Builds the HTTP client with Kastell's defaults.
pub fn client(options: &HttpOptions) -> Result<reqwest::Client> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Kastell/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirect(Policy::custom(follow))
        .tls_danger_accept_invalid_certs(options.accept_invalid_certs)
        .build()?;
    Ok(client)
}

/// How many redirects one request follows.
const MAX_REDIRECTS: usize = 10;

/// Follows redirects like reqwest does by default, but never from an
/// encrypted connection to an open one: a redirected request can carry
/// tokens in its body.
fn follow(attempt: Attempt) -> reqwest::redirect::Action {
    if attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.error("too many redirects");
    }
    match attempt.previous().last().map_or(Ok(()), |from| stays_encrypted(from, attempt.url())) {
        Ok(()) => attempt.follow(),
        Err(error) => attempt.error(error),
    }
}

fn stays_encrypted(from: &Url, to: &Url) -> Result<()> {
    if from.scheme() == "https" { require_secure(to) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::Error;

    #[test]
    fn redirects_never_leave_encryption() {
        let check = |from: &str, to: &str| stays_encrypted(&Url::parse(from).unwrap(), &Url::parse(to).unwrap());
        assert!(check("https://a.example/x", "https://b.example/y").is_ok());
        assert!(check("http://a.example/x", "http://b.example/y").is_ok());
        assert!(check("https://a.example/x", "http://127.0.0.1/y").is_ok());
        assert!(
            matches!(check("https://a.example/x", "http://a.example/x"), Err(Error::Insecure(host)) if host == "a.example")
        );
    }

    #[tokio::test]
    async fn follows_redirects_but_not_forever() {
        let server = MockServer::start().await;
        let to = |target: &str| ResponseTemplate::new(302).insert_header("Location", target);
        Mock::given(path("/start")).respond_with(to("/end")).mount(&server).await;
        Mock::given(path("/end")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(path("/loop")).respond_with(to("/loop")).mount(&server).await;
        let http = client(&HttpOptions::default()).unwrap();
        assert_eq!(http.get(format!("{}/start", server.uri())).send().await.unwrap().status(), 200);
        assert!(http.get(format!("{}/loop", server.uri())).send().await.unwrap_err().is_redirect());
    }
}
