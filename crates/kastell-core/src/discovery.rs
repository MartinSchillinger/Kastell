//! Finds the JMAP server and the sign-in methods for an email address.
//!
//! Candidates are tried in this order:
//!
//! 1. DNS SRV record `_jmap._tcp.<domain>` (RFC 8620, section 2.2)
//! 2. The host from the domain's mail autoconfig file
//!    (`https://autoconfig.<domain>/mail/config-v1.1.xml`, which Stalwart serves)
//! 3. `https://<domain>/.well-known/jmap`
//! 4. `https://mail.<domain>/.well-known/jmap`
//!
//! The first candidate that answers like a JMAP server wins. Then the
//! server's OAuth metadata (RFC 8414) decides whether OAuth is offered.
//!
//! Without JMAP, [`Discoverer::find`] looks for IMAP and SMTP instead
//! (see [`crate::mail_settings`]): the table of large providers first
//! (they have no JMAP), then the domain's autoconfig file, Thunderbird's
//! provider database (which learns only the domain) and SRV records.

use std::future::Future;

use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::{RData, RecordType};
use url::Url;

use crate::account::EmailAddress;
use crate::jmap::{Session, capability};
use crate::mail_settings::{self, ImapSettings};
use crate::oauth::{self, ServerMetadata};
use crate::{Error, Result};

/// One target of an SRV record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvTarget {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub host: String,
}

/// Looks up SRV records. Abstracted so tests do not need real DNS.
pub trait SrvResolver: Send + Sync {
    fn lookup_srv(&self, name: &str) -> impl Future<Output = Vec<SrvTarget>> + Send;
}

/// Uses the operating system's DNS configuration.
pub struct SystemResolver(TokioResolver);

impl SystemResolver {
    pub fn new() -> Result<Self> {
        let resolver = TokioResolver::builder_tokio()
            .and_then(|builder| builder.build())
            .map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
        Ok(Self(resolver))
    }
}

impl SrvResolver for SystemResolver {
    async fn lookup_srv(&self, name: &str) -> Vec<SrvTarget> {
        let Ok(lookup) = self.0.lookup(name, RecordType::SRV).await else {
            return Vec::new();
        };
        lookup
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                RData::SRV(srv) => Some(SrvTarget {
                    priority: srv.priority,
                    weight: srv.weight,
                    port: srv.port,
                    host: srv.target.to_utf8().trim_end_matches('.').to_owned(),
                }),
                _ => None,
            })
            .collect()
    }
}

/// A resolver that never finds anything. Useful for tests and offline use.
pub struct NoSrv;

impl SrvResolver for NoSrv {
    async fn lookup_srv(&self, _name: &str) -> Vec<SrvTarget> {
        Vec::new()
    }
}

/// How the user can sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// OAuth in the browser. Preferred when available.
    OAuth(Box<ServerMetadata>),
    /// Password or app password.
    Password,
}

/// The result of a successful discovery.
#[derive(Debug, Clone, PartialEq)]
pub struct Discovery {
    pub session_url: Url,
    /// Capabilities announced before sign-in (empty if the server hides them).
    pub capabilities: Vec<String>,
    pub oauth: Option<ServerMetadata>,
}

impl Discovery {
    /// Sign-in methods in order of preference. Password always comes last
    /// as a fallback.
    pub fn sign_in_options(&self) -> Vec<SignIn> {
        let mut options = Vec::new();
        if let Some(metadata) = &self.oauth
            && metadata.supports_authorization_code()
        {
            options.push(SignIn::OAuth(Box::new(metadata.clone())));
        }
        options.push(SignIn::Password);
        options
    }

    pub fn prefers_oauth(&self) -> bool {
        matches!(self.sign_in_options().first(), Some(SignIn::OAuth(_)))
    }
}

/// What [`Discoverer::find`] found for an address.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "one value per dialog")]
pub enum Found {
    Jmap(Discovery),
    Imap(ImapSettings),
}

/// Orders SRV targets by priority, then by descending weight (a
/// deterministic simplification of RFC 2782's weighted choice).
fn sort_srv(mut targets: Vec<SrvTarget>) -> Vec<SrvTarget> {
    targets.retain(|t| !t.host.is_empty() && t.host != ".");
    targets.sort_by(|a, b| a.priority.cmp(&b.priority).then(b.weight.cmp(&a.weight)));
    targets
}

fn well_known(host: &str, port: u16) -> Option<Url> {
    let authority = if port == 443 { host.to_owned() } else { format!("{host}:{port}") };
    Url::parse(&format!("https://{authority}/.well-known/jmap")).ok()
}

/// Builds the ordered, de-duplicated list of session URL candidates.
pub fn candidate_urls(domain: &str, srv: Vec<SrvTarget>, autoconfig_host: Option<&str>) -> Vec<Url> {
    let mut urls: Vec<Url> = Vec::new();
    let srv_urls = sort_srv(srv).into_iter().filter_map(|t| well_known(&t.host, t.port));
    let others = [autoconfig_host.map(str::to_owned), Some(domain.to_owned()), Some(format!("mail.{domain}"))]
        .into_iter()
        .flatten()
        .filter_map(|host| well_known(&host, 443));
    for url in srv_urls.chain(others) {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

/// Extracts the first incoming server host name from a Thunderbird-style
/// autoconfig file. A full XML parser is not needed for this one value.
pub fn autoconfig_host(xml: &str) -> Option<String> {
    let start = xml.find("<incomingServer")?;
    let rest = &xml[start..];
    let open = rest.find("<hostname>")? + "<hostname>".len();
    let close = rest[open..].find("</hostname>")?;
    let host = rest[open..open + close].trim();
    (!host.is_empty() && !host.contains('%')).then(|| host.to_owned())
}

/// Discovers servers. Generic over the DNS resolver so tests can fake it.
pub struct Discoverer<R> {
    http: reqwest::Client,
    resolver: R,
}

impl<R: SrvResolver> Discoverer<R> {
    pub fn new(http: reqwest::Client, resolver: R) -> Self {
        Self { http, resolver }
    }

    /// Finds the server for an email address.
    pub async fn discover(&self, email: &EmailAddress) -> Result<Discovery> {
        let domain = email.domain();
        let srv = self.resolver.lookup_srv(&format!("_jmap._tcp.{domain}")).await;
        let autoconfig = self.autoconfig_host(email).await;
        for candidate in candidate_urls(domain, srv, autoconfig.as_deref()) {
            tracing::debug!(%candidate, "probing JMAP candidate");
            if let Ok(discovery) = self.probe(&candidate).await {
                return Ok(discovery);
            }
        }
        Err(Error::ServerNotFound(email.to_string()))
    }

    /// Finds the account's server: JMAP where there is one, IMAP and
    /// SMTP otherwise.
    pub async fn find(&self, email: &EmailAddress) -> Result<Found> {
        if let Some(settings) = mail_settings::known_provider(email) {
            return Ok(Found::Imap(settings));
        }
        match self.discover(email).await {
            Ok(discovery) => Ok(Found::Jmap(discovery)),
            Err(Error::ServerNotFound(_)) => {
                self.imap_settings(email).await.map(Found::Imap).ok_or_else(|| Error::ServerNotFound(email.to_string()))
            }
            Err(error) => Err(error),
        }
    }

    /// IMAP and SMTP settings from the domain's autoconfig file,
    /// Thunderbird's provider database or SRV records, in that order.
    pub async fn imap_settings(&self, email: &EmailAddress) -> Option<ImapSettings> {
        let domain = email.domain();
        let address = url::form_urlencoded::byte_serialize(email.to_string().as_bytes()).collect::<String>();
        let sources = [
            format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={address}"),
            format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
            format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
        ];
        for url in sources {
            if let Some(xml) = self.fetch_text(&url).await
                && let Some(settings) = mail_settings::from_autoconfig(&xml, email)
            {
                return Some(settings);
            }
        }
        let names = ["imaps", "imap", "submissions", "submission"].map(|service| format!("_{service}._tcp.{domain}"));
        let (imaps, imap, submissions, submission) = futures_util::join!(
            self.resolver.lookup_srv(&names[0]),
            self.resolver.lookup_srv(&names[1]),
            self.resolver.lookup_srv(&names[2]),
            self.resolver.lookup_srv(&names[3])
        );
        mail_settings::from_srv(email, &imaps, &imap, &submissions, &submission)
    }

    async fn fetch_text(&self, url: &str) -> Option<String> {
        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.text().await.ok()
    }

    /// Checks a session URL entered by hand or found by [`Self::discover`].
    ///
    /// A host name or a bare origin is accepted too and completed with
    /// `/.well-known/jmap`.
    pub async fn probe(&self, session_url: &Url) -> Result<Discovery> {
        let session_url =
            if session_url.path() == "/" { session_url.join("/.well-known/jmap")? } else { session_url.clone() };
        let response = self.http.get(session_url.clone()).header("Accept", "application/json").send().await?;
        let status = response.status();
        let capabilities = if status.is_success() {
            let session: Session = response.json().await?;
            if !session.has_capability(capability::CORE) {
                return Err(Error::ServerNotFound(session_url.to_string()));
            }
            session.capabilities.into_keys().collect()
        } else if status == reqwest::StatusCode::UNAUTHORIZED {
            // A JMAP server that requires authentication for the session.
            Vec::new()
        } else {
            return Err(Error::HttpStatus { status: status.as_u16(), url: session_url.to_string() });
        };
        let origin = Url::parse(&session_url.origin().ascii_serialization())?;
        let oauth = oauth::fetch_metadata(&self.http, &origin).await?;
        Ok(Discovery { session_url, capabilities, oauth })
    }

    async fn autoconfig_host(&self, email: &EmailAddress) -> Option<String> {
        let url = format!(
            "https://autoconfig.{}/mail/config-v1.1.xml?emailaddress={}",
            email.domain(),
            url::form_urlencoded::byte_serialize(email.to_string().as_bytes()).collect::<String>()
        );
        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        autoconfig_host(&response.text().await.ok()?)
    }
}

/// Parses user input for the manual server field: a full URL or a host name.
pub fn parse_server_input(input: &str) -> Result<Url> {
    let input = input.trim();
    if input.contains("://") { Ok(Url::parse(input)?) } else { Ok(Url::parse(&format!("https://{input}"))?) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn srv(priority: u16, weight: u16, port: u16, host: &str) -> SrvTarget {
        SrvTarget { priority, weight, port, host: host.into() }
    }

    #[test]
    fn candidates_follow_srv_then_autoconfig_then_domain() {
        let urls = candidate_urls(
            "example.org",
            vec![srv(10, 0, 443, "backup.example.org"), srv(0, 5, 8443, "jmap.example.org")],
            Some("mail.example.org"),
        );
        let urls: Vec<_> = urls.iter().map(Url::as_str).collect();
        assert_eq!(
            urls,
            [
                "https://jmap.example.org:8443/.well-known/jmap",
                "https://backup.example.org/.well-known/jmap",
                "https://mail.example.org/.well-known/jmap",
                "https://example.org/.well-known/jmap",
            ]
        );
    }

    #[test]
    fn srv_with_root_target_means_no_service() {
        let urls = candidate_urls("example.org", vec![srv(0, 0, 0, ".")], None);
        assert_eq!(urls.len(), 2);
    }

    #[test]
    fn reads_host_from_autoconfig() {
        let xml = r#"<?xml version="1.0"?>
            <clientConfig version="1.1"><emailProvider id="example.org">
              <domain>example.org</domain>
              <incomingServer type="imap"><hostname>mail.example.org</hostname><port>993</port></incomingServer>
              <outgoingServer type="smtp"><hostname>smtp.example.org</hostname></outgoingServer>
            </emailProvider></clientConfig>"#;
        assert_eq!(autoconfig_host(xml).as_deref(), Some("mail.example.org"));
        assert_eq!(autoconfig_host("<incomingServer><hostname>%EMAILDOMAIN%</hostname>"), None);
        assert_eq!(autoconfig_host("<html>nope</html>"), None);
    }

    #[test]
    fn parses_manual_server_input() {
        assert_eq!(parse_server_input("mail.example.org").unwrap().as_str(), "https://mail.example.org/");
        assert_eq!(parse_server_input(" https://x.org/jmap/session ").unwrap().as_str(), "https://x.org/jmap/session");
    }

    fn session_json(authenticated: bool) -> serde_json::Value {
        serde_json::json!({
            "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
            "accounts": if authenticated { serde_json::json!({"b": {"name": "m"}}) } else { serde_json::json!({}) },
            "primaryAccounts": {},
            "username": "",
            "apiUrl": "/jmap/",
            "state": "0"
        })
    }

    #[tokio::test]
    async fn probe_detects_stalwart_style_session_and_oauth() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/.well-known/jmap"))
            .respond_with(ResponseTemplate::new(200).set_body_json(session_json(false)))
            .mount(&server)
            .await;
        let base = server.uri();
        Mock::given(method("GET"))
            .and(path("/.well-known/oauth-authorization-server"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "authorization_endpoint": format!("{base}/login"),
                "token_endpoint": format!("{base}/auth/token"),
                "code_challenge_methods_supported": ["S256"]
            })))
            .mount(&server)
            .await;

        let discoverer = Discoverer::new(reqwest::Client::new(), NoSrv);
        // A bare origin is completed with /.well-known/jmap.
        let found = discoverer.probe(&Url::parse(&base).unwrap()).await.unwrap();
        assert_eq!(found.session_url.path(), "/.well-known/jmap");
        assert!(found.capabilities.contains(&capability::MAIL.to_owned()));
        assert!(found.prefers_oauth());
        assert!(matches!(found.sign_in_options().last(), Some(SignIn::Password)));
    }

    #[tokio::test]
    async fn probe_accepts_401_and_falls_back_to_password() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/.well-known/jmap"))
            .respond_with(ResponseTemplate::new(401).insert_header("WWW-Authenticate", "Basic realm=\"jmap\""))
            .mount(&server)
            .await;
        let discoverer = Discoverer::new(reqwest::Client::new(), NoSrv);
        let found = discoverer.probe(&Url::parse(&server.uri()).unwrap()).await.unwrap();
        assert!(found.capabilities.is_empty());
        assert!(!found.prefers_oauth());
        assert_eq!(found.sign_in_options(), [SignIn::Password]);
    }

    #[tokio::test]
    async fn probe_rejects_non_jmap_servers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/.well-known/jmap"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let discoverer = Discoverer::new(reqwest::Client::new(), NoSrv);
        assert!(discoverer.probe(&Url::parse(&server.uri()).unwrap()).await.is_err());
    }

    #[tokio::test]
    async fn discover_reports_not_found_for_unreachable_domain() {
        let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(2)).build().unwrap();
        let discoverer = Discoverer::new(http, NoSrv);
        let email = EmailAddress::parse("someone@kastell.invalid").unwrap();
        assert!(matches!(discoverer.discover(&email).await, Err(Error::ServerNotFound(_))));
    }
}
