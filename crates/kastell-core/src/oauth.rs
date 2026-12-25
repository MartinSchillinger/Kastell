//! OAuth 2.0 for native apps.
//!
//! Kastell uses the authorization code flow with PKCE (RFC 7636) and a
//! loopback redirect on `127.0.0.1` (RFC 8252, section 7.3). If the server
//! offers dynamic client registration (RFC 7591), Kastell registers itself;
//! otherwise it uses the public client id [`DEFAULT_CLIENT_ID`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::http::{SMALL, read_within};
use crate::jmap::require_secure;
use crate::{Error, Result};

/// Client id used when the server does not offer dynamic registration.
pub const DEFAULT_CLIENT_ID: &str = "kastell";

/// Scopes Kastell asks for, if the server lists them as supported.
pub const WANTED_SCOPES: &[&str] = &[
    "offline_access",
    "urn:ietf:params:oauth:scope:mail",
    "urn:ietf:params:oauth:scope:calendars",
    "urn:ietf:params:oauth:scope:contacts",
];

/// Authorization server metadata (RFC 8414).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMetadata {
    #[serde(default)]
    pub issuer: Option<String>,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    #[serde(default)]
    pub registration_endpoint: Option<Url>,
    #[serde(default)]
    pub revocation_endpoint: Option<Url>,
    #[serde(default)]
    pub device_authorization_endpoint: Option<Url>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
    #[serde(default)]
    pub grant_types_supported: Vec<String>,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
}

impl ServerMetadata {
    /// Whether Kastell can use the authorization code flow with PKCE.
    pub fn supports_authorization_code(&self) -> bool {
        let grant_ok = self.grant_types_supported.is_empty()
            || self.grant_types_supported.iter().any(|g| g == "authorization_code");
        // Missing list: RFC 8414 says PKCE support is then unknown. We try anyway.
        let pkce_ok = self.code_challenge_methods_supported.is_empty()
            || self.code_challenge_methods_supported.iter().any(|m| m == "S256");
        grant_ok && pkce_ok
    }

    /// Checks that every address Kastell would send a code, a token or the
    /// user to is encrypted.
    pub(crate) fn require_secure(&self) -> Result<()> {
        let optional = [&self.registration_endpoint, &self.revocation_endpoint, &self.device_authorization_endpoint];
        [&self.authorization_endpoint, &self.token_endpoint]
            .into_iter()
            .chain(optional.into_iter().flatten())
            .try_for_each(require_secure)
    }

    /// The scopes to request: the wanted ones the server supports.
    pub fn scopes(&self) -> Vec<&str> {
        WANTED_SCOPES.iter().copied().filter(|s| self.scopes_supported.iter().any(|supported| supported == s)).collect()
    }
}

/// Fetches authorization server metadata for an origin, trying the OAuth
/// location first and the OpenID Connect location second.
pub async fn fetch_metadata(http: &reqwest::Client, origin: &Url) -> Result<Option<ServerMetadata>> {
    for path in ["/.well-known/oauth-authorization-server", "/.well-known/openid-configuration"] {
        let url = origin.join(path)?;
        let Ok(response) = http.get(url).header("Accept", "application/json").send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(response) = read_within(response, SMALL).await else { continue };
        if let Ok(metadata) = response.json::<ServerMetadata>().await {
            // Without the browser sign-in the password one stays possible.
            if let Err(error) = metadata.require_secure() {
                tracing::warn!(%origin, %error, "ignoring the browser sign-in of this server");
                continue;
            }
            return Ok(Some(metadata));
        }
    }
    Ok(None)
}

/// A PKCE code verifier and its S256 challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn generate() -> Self {
        Self::from_verifier(random_token())
    }

    fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self { verifier, challenge }
    }
}

/// 32 random bytes, base64url-encoded (43 characters).
fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Everything needed to finish an authorization after the browser redirect.
#[derive(Debug, Clone)]
pub struct AuthorizationRequest {
    /// Open this URL in the user's browser.
    pub url: Url,
    pub state: String,
    pub pkce: Pkce,
    pub redirect_uri: Url,
    pub client_id: String,
    /// Sent along with the code, for providers that want one even from a
    /// native app (Google). It is no secret there: it ships with the app.
    pub client_secret: Option<String>,
}

/// Builds the authorization URL.
pub fn authorization_request(
    metadata: &ServerMetadata,
    client_id: &str,
    redirect_uri: &Url,
    login_hint: Option<&str>,
) -> AuthorizationRequest {
    authorization_request_for(
        &metadata.authorization_endpoint,
        client_id,
        redirect_uri,
        &metadata.scopes(),
        &[],
        login_hint,
    )
}

/// Builds the authorization URL for given scopes, with extra parameters a
/// provider needs (Google: `access_type=offline` for a refresh token).
pub fn authorization_request_for(
    authorization_endpoint: &Url,
    client_id: &str,
    redirect_uri: &Url,
    scopes: &[&str],
    extra: &[(&str, &str)],
    login_hint: Option<&str>,
) -> AuthorizationRequest {
    let pkce = Pkce::generate();
    let state = random_token();
    let mut url = authorization_endpoint.clone();
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_param(redirect_uri))
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256");
        if !scopes.is_empty() {
            query.append_pair("scope", &scopes.join(" "));
        }
        for (name, value) in extra {
            query.append_pair(name, value);
        }
        if let Some(hint) = login_hint {
            query.append_pair("login_hint", hint);
        }
    }
    AuthorizationRequest {
        url,
        state,
        pkce,
        redirect_uri: redirect_uri.clone(),
        client_id: client_id.into(),
        client_secret: None,
    }
}

/// Registers Kastell as a public native client (RFC 7591).
///
/// The scopes must be part of the registration: Stalwart only grants a
/// dynamically registered client the scopes it registered with and
/// answers `invalid_scope` otherwise.
pub async fn register_client(
    http: &reqwest::Client,
    registration_endpoint: &Url,
    redirect_uri: &Url,
    scopes: &[&str],
) -> Result<String> {
    #[derive(Deserialize)]
    struct Registered {
        client_id: String,
    }
    require_secure(registration_endpoint)?;
    let mut body = serde_json::json!({
        "client_name": "Kastell",
        "application_type": "native",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if !scopes.is_empty() {
        body["scope"] = serde_json::json!(scopes.join(" "));
    }
    let response = http.post(registration_endpoint.clone()).json(&body).send().await?;
    if !response.status().is_success() {
        return Err(Error::OAuth(format!("client registration failed with HTTP {}", response.status())));
    }
    Ok(read_within(response, SMALL).await?.json::<Registered>().await?.client_id)
}

/// Access and refresh token of an account.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Expiry as seconds since the Unix epoch.
    #[serde(default)]
    pub expires_at: Option<u64>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Tokens {
    /// True if the access token expires within the next minute.
    pub fn needs_refresh(&self, now: SystemTime) -> bool {
        let Some(expires_at) = self.expires_at else { return false };
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        now + 60 >= expires_at
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
struct TokenError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

async fn token_request(http: &reqwest::Client, token_endpoint: &Url, form: &[(&str, &str)]) -> Result<Tokens> {
    require_secure(token_endpoint)?;
    let response = http.post(token_endpoint.clone()).form(form).send().await?;
    let status = response.status();
    let body = read_within(response, SMALL).await?.bytes().await?;
    if !status.is_success() {
        let message = serde_json::from_slice::<TokenError>(&body)
            .map(|e| format!("{}: {}", e.error, e.error_description.unwrap_or_default()))
            .unwrap_or_else(|_| format!("token endpoint returned HTTP {status}"));
        return Err(Error::OAuth(message));
    }
    let token: TokenResponse = serde_json::from_slice(&body)?;
    let expires_at = token.expires_in.map(|secs| {
        (SystemTime::now() + Duration::from_secs(secs)).duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
    });
    Ok(Tokens { access_token: token.access_token, refresh_token: token.refresh_token, expires_at })
}

/// Exchanges an authorization code for tokens.
pub async fn exchange_code(
    http: &reqwest::Client,
    token_endpoint: &Url,
    request: &AuthorizationRequest,
    code: &str,
) -> Result<Tokens> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_param(&request.redirect_uri)),
        ("client_id", &request.client_id),
        ("code_verifier", &request.pkce.verifier),
    ];
    if let Some(secret) = &request.client_secret {
        form.push(("client_secret", secret));
    }
    token_request(http, token_endpoint, &form).await
}

/// Gets a new access token. Keeps the old refresh token if the server does
/// not rotate it.
pub async fn refresh(
    http: &reqwest::Client,
    token_endpoint: &Url,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<Tokens> {
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("client_id", client_id)];
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret));
    }
    let mut tokens = token_request(http, token_endpoint, &form).await?;
    tokens.refresh_token.get_or_insert_with(|| refresh_token.to_owned());
    Ok(tokens)
}

/// The redirect URI as sent to the server. A bare `http://localhost:port/`
/// goes without the slash, as Microsoft's app registrations spell it
/// (`http://localhost`): there the path must match exactly.
fn redirect_param(url: &Url) -> &str {
    let text = url.as_str();
    if url.path() == "/" && url.query().is_none() { text.trim_end_matches('/') } else { text }
}

/// A local HTTP listener that receives the browser redirect.
pub struct LoopbackRedirect {
    listeners: Vec<TcpListener>,
    redirect_uri: Url,
}

impl LoopbackRedirect {
    /// Binds to a free port on 127.0.0.1.
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let redirect_uri = Url::parse(&format!("http://127.0.0.1:{port}/callback"))?;
        Ok(Self { listeners: vec![listener], redirect_uri })
    }

    /// Binds to a free port and redirects to `http://localhost:port`, for
    /// providers that only accept `localhost` (Microsoft). Browsers may
    /// try IPv6 first, so the same port is taken on `::1` too where it can.
    pub async fn bind_localhost() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let mut listeners = vec![listener];
        if let Ok(v6) = TcpListener::bind(("::1", port)).await {
            listeners.push(v6);
        }
        let redirect_uri = Url::parse(&format!("http://localhost:{port}/"))?;
        Ok(Self { listeners, redirect_uri })
    }

    pub fn redirect_uri(&self) -> &Url {
        &self.redirect_uri
    }

    /// The next connection on any of the listeners.
    async fn accept(&self) -> Result<tokio::net::TcpStream> {
        let accepts = self.listeners.iter().map(|l| Box::pin(l.accept()));
        let (accepted, _, _) = futures_util::future::select_all(accepts).await;
        Ok(accepted?.0)
    }

    /// Waits for the redirect and returns the authorization code.
    ///
    /// Requests to other paths (for example `/favicon.ico`) are answered
    /// with 404 and ignored.
    pub async fn wait_for_code(self, expected_state: &str) -> Result<String> {
        loop {
            let mut stream = self.accept().await?;
            let mut buffer = vec![0u8; 8192];
            let read = stream.read(&mut buffer).await?;
            let request = String::from_utf8_lossy(&buffer[..read]);
            let target = request.split_whitespace().nth(1).unwrap_or("/");
            let url = self.redirect_uri.join(target)?;
            if url.path() != self.redirect_uri.path() {
                stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
                continue;
            }
            let outcome = parse_redirect(&url, expected_state);
            let page = if outcome.is_ok() { SUCCESS_PAGE } else { FAILURE_PAGE };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            stream.write_all(response.as_bytes()).await?;
            stream.shutdown().await.ok();
            return outcome;
        }
    }
}

const SUCCESS_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Kastell</title>\
<body style=\"font-family:system-ui;text-align:center;margin-top:20vh\">\
<h1>Kastell</h1><p>Anmeldung erfolgreich. Du kannst dieses Fenster schließen.</p>\
<p lang=en>Signed in. You can close this window.</p></body>";

const FAILURE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Kastell</title>\
<body style=\"font-family:system-ui;text-align:center;margin-top:20vh\">\
<h1>Kastell</h1><p>Anmeldung fehlgeschlagen. Bitte versuche es in Kastell erneut.</p>\
<p lang=en>Sign-in failed. Please try again in Kastell.</p></body>";

/// Extracts the code from a redirect URL and checks the state.
fn parse_redirect(url: &Url, expected_state: &str) -> Result<String> {
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if let Some(error) = param("error") {
        let description = param("error_description").unwrap_or_default();
        return Err(Error::OAuth(format!("{error}: {description}")));
    }
    if param("state").as_deref() != Some(expected_state) {
        return Err(Error::OAuth("state mismatch in redirect".into()));
    }
    param("code").ok_or_else(|| Error::OAuth("redirect without code".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn stalwart_metadata() -> ServerMetadata {
        serde_json::from_str(
            r#"{
                "issuer": "https://mail.example.org",
                "token_endpoint": "https://mail.example.org/auth/token",
                "authorization_endpoint": "https://mail.example.org/login",
                "device_authorization_endpoint": "https://mail.example.org/auth/device",
                "registration_endpoint": "https://mail.example.org/auth/register",
                "revocation_endpoint": "https://mail.example.org/auth/revoke",
                "grant_types_supported": ["authorization_code", "refresh_token",
                                          "urn:ietf:params:oauth:grant-type:device_code"],
                "response_types_supported": ["code"],
                "scopes_supported": ["openid", "offline_access", "urn:ietf:params:oauth:scope:mail",
                                     "urn:ietf:params:oauth:scope:contacts",
                                     "urn:ietf:params:oauth:scope:calendars"],
                "code_challenge_methods_supported": ["S256"]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn pkce_matches_rfc7636_example() {
        // RFC 7636, appendix B.
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(pkce.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn generated_pkce_and_state_are_random_and_long_enough() {
        let a = Pkce::generate();
        let b = Pkce::generate();
        assert_ne!(a.verifier, b.verifier);
        assert!(a.verifier.len() >= 43, "RFC 7636 requires 43 to 128 characters");
    }

    #[test]
    fn stalwart_metadata_supports_code_flow_and_scopes() {
        let metadata = stalwart_metadata();
        assert!(metadata.supports_authorization_code());
        assert_eq!(metadata.scopes(), WANTED_SCOPES);
    }

    #[test]
    fn metadata_without_s256_is_rejected() {
        let mut metadata = stalwart_metadata();
        metadata.code_challenge_methods_supported = vec!["plain".into()];
        assert!(!metadata.supports_authorization_code());
        metadata.code_challenge_methods_supported.clear();
        metadata.grant_types_supported = vec!["client_credentials".into()];
        assert!(!metadata.supports_authorization_code());
    }

    #[test]
    fn authorization_url_contains_pkce_and_state() {
        let metadata = stalwart_metadata();
        let redirect = Url::parse("http://127.0.0.1:4567/callback").unwrap();
        let request = authorization_request(&metadata, "abc", &redirect, Some("martin@example.org"));
        let params: std::collections::HashMap<_, _> = request.url.query_pairs().into_owned().collect();
        assert_eq!(request.url.path(), "/login");
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["client_id"], "abc");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:4567/callback");
        assert_eq!(params["state"], request.state);
        assert_eq!(params["code_challenge"], request.pkce.challenge);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["login_hint"], "martin@example.org");
        assert!(params["scope"].contains("urn:ietf:params:oauth:scope:mail"));
    }

    #[test]
    fn parses_redirects() {
        let ok = Url::parse("http://127.0.0.1:1/callback?code=xyz&state=s1").unwrap();
        assert_eq!(parse_redirect(&ok, "s1").unwrap(), "xyz");
        assert!(parse_redirect(&ok, "other").is_err());
        let denied = Url::parse("http://127.0.0.1:1/callback?error=access_denied&state=s1").unwrap();
        assert!(matches!(parse_redirect(&denied, "s1"), Err(Error::OAuth(m)) if m.contains("access_denied")));
    }

    #[test]
    fn token_expiry_has_a_safety_margin() {
        let now = SystemTime::now();
        let secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let tokens = |expires_at| Tokens { access_token: "a".into(), refresh_token: None, expires_at };
        assert!(!tokens(None).needs_refresh(now));
        assert!(!tokens(Some(secs + 3600)).needs_refresh(now));
        assert!(tokens(Some(secs + 30)).needs_refresh(now));
        assert!(tokens(Some(secs - 10)).needs_refresh(now));
    }

    #[test]
    fn token_debug_output_hides_secrets() {
        let tokens =
            Tokens { access_token: "secret-a".into(), refresh_token: Some("secret-r".into()), expires_at: None };
        let printed = format!("{tokens:?}");
        assert!(!printed.contains("secret"));
    }

    #[tokio::test]
    async fn loopback_receives_code_and_ignores_other_paths() {
        let redirect = LoopbackRedirect::bind().await.unwrap();
        let uri = redirect.redirect_uri().clone();
        assert_eq!(uri.host_str(), Some("127.0.0.1"));
        let waiter = tokio::spawn(async move { redirect.wait_for_code("st").await });

        let http = reqwest::Client::new();
        let favicon = http.get(uri.join("/favicon.ico").unwrap()).send().await.unwrap();
        assert_eq!(favicon.status(), 404);
        let page = http.get(format!("{uri}?code=the-code&state=st")).send().await.unwrap();
        assert_eq!(page.status(), 200);
        assert!(page.text().await.unwrap().contains("erfolgreich"));

        assert_eq!(waiter.await.unwrap().unwrap(), "the-code");
    }

    #[tokio::test]
    async fn localhost_redirect_has_no_path_and_answers_on_ipv4() {
        let redirect = LoopbackRedirect::bind_localhost().await.unwrap();
        let uri = redirect.redirect_uri().clone();
        assert_eq!(uri.host_str(), Some("localhost"));
        let port = uri.port().unwrap();
        assert_eq!(redirect_param(&uri), format!("http://localhost:{port}"));
        let request = authorization_request_for(
            &Url::parse("https://login.example.org/authorize").unwrap(),
            "client",
            &uri,
            &["User.Read"],
            &[],
            None,
        );
        let sent = request.url.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
        assert_eq!(sent, format!("http://localhost:{port}"));

        let waiter = tokio::spawn(async move { redirect.wait_for_code("st").await });
        let page =
            reqwest::Client::new().get(format!("http://127.0.0.1:{port}/?code=c&state=st")).send().await.unwrap();
        assert_eq!(page.status(), 200);
        assert_eq!(waiter.await.unwrap().unwrap(), "c");
    }

    mod with_server {
        use super::*;
        use wiremock::matchers::{body_string_contains, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        #[tokio::test]
        async fn fetches_metadata_with_openid_fallback() {
            let server = MockServer::start().await;
            let origin = Url::parse(&server.uri()).unwrap();
            assert_eq!(fetch_metadata(&reqwest::Client::new(), &origin).await.unwrap(), None);

            let body = serde_json::to_value(stalwart_metadata()).unwrap();
            Mock::given(method("GET"))
                .and(path("/.well-known/openid-configuration"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
            let metadata = fetch_metadata(&reqwest::Client::new(), &origin).await.unwrap().unwrap();
            assert_eq!(metadata.token_endpoint.path(), "/auth/token");
        }

        #[tokio::test]
        async fn registers_client_exchanges_code_and_refreshes() {
            let server = MockServer::start().await;
            let base = Url::parse(&server.uri()).unwrap();
            Mock::given(method("POST"))
                .and(path("/auth/register"))
                .and(body_string_contains("\"token_endpoint_auth_method\":\"none\""))
                .and(body_string_contains("\"scope\":\"offline_access urn:ietf:params:oauth:scope:mail"))
                .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"client_id": "dyn-123"})))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/auth/token"))
                .and(body_string_contains("grant_type=authorization_code"))
                .and(body_string_contains("code_verifier="))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600, "token_type": "Bearer"
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/auth/token"))
                .and(body_string_contains("grant_type=refresh_token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-2", "expires_in": 3600
                })))
                .mount(&server)
                .await;

            let http = reqwest::Client::new();
            let redirect = Url::parse("http://127.0.0.1:9/callback").unwrap();
            let mut metadata = stalwart_metadata();
            let register = base.join("/auth/register").unwrap();
            let client_id = register_client(&http, &register, &redirect, &metadata.scopes()).await.unwrap();
            assert_eq!(client_id, "dyn-123");

            metadata.token_endpoint = base.join("/auth/token").unwrap();
            let request = authorization_request(&metadata, &client_id, &redirect, None);
            let tokens = exchange_code(&http, &metadata.token_endpoint, &request, "code-1").await.unwrap();
            assert_eq!(tokens.access_token, "at-1");
            assert_eq!(tokens.refresh_token.as_deref(), Some("rt-1"));
            assert!(!tokens.needs_refresh(SystemTime::now()));

            let refreshed = refresh(&http, &metadata.token_endpoint, &client_id, None, "rt-1").await.unwrap();
            assert_eq!(refreshed.access_token, "at-2");
            assert_eq!(refreshed.refresh_token.as_deref(), Some("rt-1"), "old refresh token is kept");
        }

        /// Metadata with one endpoint that is not encrypted.
        fn with_open(endpoint: &str) -> ServerMetadata {
            let mut metadata = serde_json::to_value(stalwart_metadata()).unwrap();
            metadata[endpoint] = "http://mail.example.org/open".into();
            serde_json::from_value(metadata).unwrap()
        }

        #[tokio::test]
        async fn sign_in_with_an_unencrypted_endpoint_is_not_offered() {
            for endpoint in [
                "authorization_endpoint",
                "token_endpoint",
                "registration_endpoint",
                "revocation_endpoint",
                "device_authorization_endpoint",
            ] {
                let server = MockServer::start().await;
                Mock::given(path("/.well-known/oauth-authorization-server"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(with_open(endpoint)))
                    .mount(&server)
                    .await;
                let origin = Url::parse(&server.uri()).unwrap();
                let found = fetch_metadata(&reqwest::Client::new(), &origin).await.unwrap();
                assert_eq!(found, None, "{endpoint}");
            }
        }

        #[tokio::test]
        async fn codes_and_tokens_never_go_over_an_open_connection() {
            let http = reqwest::Client::new();
            let open = with_open("token_endpoint").token_endpoint;
            assert_eq!(open.scheme(), "http");
            let redirect = Url::parse("http://127.0.0.1:9/callback").unwrap();
            let request = authorization_request(&stalwart_metadata(), "c", &redirect, None);
            assert!(matches!(register_client(&http, &open, &redirect, &[]).await, Err(Error::Insecure(_))));
            assert!(matches!(exchange_code(&http, &open, &request, "code").await, Err(Error::Insecure(_))));
            assert!(matches!(refresh(&http, &open, "c", None, "r").await, Err(Error::Insecure(_))));
        }

        #[tokio::test]
        async fn token_errors_are_reported() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/auth/token"))
                .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                    "error": "invalid_grant", "error_description": "expired"
                })))
                .mount(&server)
                .await;
            let endpoint = Url::parse(&server.uri()).unwrap().join("/auth/token").unwrap();
            let err = refresh(&reqwest::Client::new(), &endpoint, "c", None, "r").await.unwrap_err();
            assert!(matches!(err, Error::OAuth(m) if m.contains("invalid_grant")));
        }
    }
}
