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
//!
//! [`Discoverer::survey`] asks all sources at once instead and reports
//! everything: JMAP and IMAP side by side, the provider's own
//! configuration file ([`crate::pacc`]), calendar, contacts and filter
//! servers from DNS, and whether Google or Microsoft hosts the domain.

use std::future::Future;

use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::{RData, RecordType};
use url::Url;

use crate::account::{EmailAddress, Endpoint};
use crate::http::{HttpClient, SMALL, read_within};
use crate::jmap::{Session, capability};
use crate::mail_settings::{self, ImapSettings};
use crate::oauth::{self, ServerMetadata};
use crate::pacc;
use crate::provider::Provider;
use crate::{Error, Result};

/// One target of an SRV record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvTarget {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub host: String,
}

/// Looks up DNS records. Abstracted so tests do not need real DNS.
pub trait SrvResolver: Send + Sync {
    fn lookup_srv(&self, name: &str) -> impl Future<Output = Vec<SrvTarget>> + Send;

    /// The mail exchangers of a domain, without the trailing dot.
    fn lookup_mx(&self, _name: &str) -> impl Future<Output = Vec<String>> + Send {
        async { Vec::new() }
    }

    /// The TXT records of a name, each one's strings joined.
    fn lookup_txt(&self, _name: &str) -> impl Future<Output = Vec<String>> + Send {
        async { Vec::new() }
    }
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

    async fn lookup_mx(&self, name: &str) -> Vec<String> {
        let Ok(lookup) = self.0.lookup(name, RecordType::MX).await else {
            return Vec::new();
        };
        lookup
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                RData::MX(mx) => Some(mx.exchange.to_utf8().trim_end_matches('.').to_ascii_lowercase()),
                _ => None,
            })
            .collect()
    }

    async fn lookup_txt(&self, name: &str) -> Vec<String> {
        let Ok(lookup) = self.0.lookup(name, RecordType::TXT).await else {
            return Vec::new();
        };
        lookup
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                RData::TXT(txt) => {
                    Some(txt.txt_data.iter().map(|part| String::from_utf8_lossy(part)).collect::<String>())
                }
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
    http: HttpClient,
    resolver: R,
}

impl<R: SrvResolver> Discoverer<R> {
    pub fn new(http: impl Into<HttpClient>, resolver: R) -> Self {
        Self { http: http.into(), resolver }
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
        read_within(response, SMALL).await.ok()?.text().await.ok()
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
            let session: Session = read_within(response, SMALL).await?.json().await?;
            if !session.has_capability(capability::CORE) {
                return Err(Error::ServerNotFound(session_url.to_string()));
            }
            session.capabilities.into_keys().collect()
        } else if status == reqwest::StatusCode::UNAUTHORIZED {
            // A JMAP server that requires authentication for the session.
            Vec::new()
        } else {
            return Err(Error::from_status(status.as_u16(), session_url.to_string()));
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
        autoconfig_host(&read_within(response, SMALL).await.ok()?.text().await.ok()?)
    }
}

/// How long one source of [`Discoverer::survey`] may take.
const SOURCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// The sources [`Discoverer::survey`] asks, for showing progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Probe {
    /// The provider's configuration file (draft-ietf-mailmaint-pacc).
    ProviderConfig,
    /// A JMAP server (SRV, `/.well-known/jmap`).
    Jmap,
    /// IMAP and SMTP (autoconfig, Thunderbird's database, SRV).
    Imap,
    /// DNS: mail exchangers, calendar, contacts and filter servers.
    Dns,
}

impl Probe {
    pub const ALL: [Probe; 4] = [Probe::ProviderConfig, Probe::Jmap, Probe::Imap, Probe::Dns];
}

/// Who runs the mail of a domain, where it matters for signing in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hosting {
    /// Gmail or Google Workspace.
    Google,
    /// Outlook.com or Microsoft 365: only Microsoft's own sign-in works.
    Microsoft,
}

/// Everything [`Discoverer::survey`] found for an address.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceReport {
    pub jmap: Option<Discovery>,
    pub imap: Option<ImapSettings>,
    /// POP3 is offered, which Kastell does not speak.
    pub pop3: bool,
    pub hosting: Option<Hosting>,
    pub caldav: Option<Url>,
    pub carddav: Option<Url>,
    pub sieve: Option<Endpoint>,
    /// The provider's own name, from its configuration file.
    pub provider_name: Option<String>,
}

/// One way to connect an account, as the dialog shows it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a handful per dialog")]
pub enum Offer {
    Jmap(Discovery),
    Imap(ImapSettings),
    /// Microsoft Graph, with Microsoft's own sign-in.
    Microsoft,
    /// POP3. Not supported.
    Pop3,
}

/// What an offer brings, for the ticks on its card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    pub mail: bool,
    /// Changes arrive as they happen (JMAP push; IMAP IDLE only for the inbox).
    pub push: bool,
    pub calendars: bool,
    pub contacts: bool,
    pub filters: bool,
    /// Sending can be undone even when Kastell is closed.
    pub server_undo_send: bool,
    pub oauth: bool,
}

impl Offer {
    /// Whether Kastell can set up an account with it today.
    pub fn is_available(&self) -> bool {
        matches!(self, Offer::Jmap(_) | Offer::Imap(_) | Offer::Microsoft)
    }

    /// The host shown on the card.
    pub fn host(&self) -> Option<&str> {
        match self {
            Offer::Jmap(discovery) => discovery.session_url.host_str(),
            Offer::Imap(settings) => Some(settings.host()),
            Offer::Microsoft | Offer::Pop3 => None,
        }
    }

    /// The offer as the server the password or OAuth sign-in needs.
    /// Microsoft signs in its own way (see [`crate::microsoft`]).
    pub fn found(&self) -> Option<Found> {
        match self {
            Offer::Jmap(discovery) => Some(Found::Jmap(discovery.clone())),
            Offer::Imap(settings) => Some(Found::Imap(settings.clone())),
            Offer::Microsoft | Offer::Pop3 => None,
        }
    }

    pub fn features(&self, report: &ServiceReport) -> Features {
        match self {
            Offer::Jmap(discovery) => {
                let has = |capability: &str| discovery.capabilities.iter().any(|c| c == capability);
                // A server that shows nothing before sign-in is taken at its
                // word for mail only.
                let known = !discovery.capabilities.is_empty();
                Features {
                    mail: true,
                    push: true,
                    calendars: has(capability::CALENDARS),
                    contacts: has(capability::CONTACTS),
                    filters: has(capability::SIEVE) || has(capability::VACATION),
                    server_undo_send: known && has(capability::SUBMISSION),
                    oauth: discovery.prefers_oauth(),
                }
            }
            Offer::Imap(_) => Features {
                mail: true,
                push: true,
                calendars: report.caldav.is_some(),
                contacts: report.carddav.is_some(),
                filters: report.sieve.is_some(),
                server_undo_send: false,
                oauth: false,
            },
            Offer::Microsoft => Features {
                mail: true,
                push: false,
                calendars: true,
                contacts: true,
                filters: false,
                server_undo_send: false,
                oauth: true,
            },
            Offer::Pop3 => Features { mail: true, ..Features::default() },
        }
    }
}

impl ServiceReport {
    /// The ways to connect, best first: JMAP, then IMAP or Microsoft
    /// Graph, then what Kastell cannot do.
    pub fn offers(&self) -> Vec<Offer> {
        let mut offers = Vec::new();
        if let Some(discovery) = &self.jmap {
            offers.push(Offer::Jmap(discovery.clone()));
        }
        if let Some(settings) = &self.imap
            && self.hosting != Some(Hosting::Microsoft)
        {
            offers.push(Offer::Imap(settings.clone()));
        }
        if self.hosting == Some(Hosting::Microsoft) {
            offers.push(Offer::Microsoft);
        }
        if self.pop3 && self.imap.is_none() {
            offers.push(Offer::Pop3);
        }
        offers
    }

    /// The offers Kastell can set up today.
    pub fn available(&self) -> Vec<Offer> {
        self.offers().into_iter().filter(Offer::is_available).collect()
    }
}

/// Who hosts a domain's mail, judged by its mail exchangers.
pub fn hosting_from_mx(exchangers: &[String]) -> Option<Hosting> {
    exchangers.iter().find_map(|host| {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.ends_with(".mail.protection.outlook.com") || host.ends_with(".outlook.com") {
            Some(Hosting::Microsoft)
        } else if host.ends_with(".google.com") || host.ends_with(".googlemail.com") {
            Some(Hosting::Google)
        } else {
            None
        }
    })
}

/// Runs a source of the survey within its time limit.
async fn within<T>(source: impl Future<Output = Option<T>>) -> Option<T> {
    tokio::time::timeout(SOURCE_TIMEOUT, source).await.ok().flatten()
}

/// The well-known address of a CalDAV or CardDAV server from its SRV
/// record (RFC 6764).
fn dav_url(targets: Vec<SrvTarget>, service: &str) -> Option<Url> {
    let target = sort_srv(targets).into_iter().next()?;
    let authority = if target.port == 443 { target.host } else { format!("{}:{}", target.host, target.port) };
    Url::parse(&format!("https://{authority}/.well-known/{service}")).ok()
}

impl<R: SrvResolver> Discoverer<R> {
    /// Asks every source at once and reports all that was found: JMAP and
    /// IMAP side by side, calendar, contacts and filter servers, and who
    /// hosts the domain. `progress` hears about each source as it ends,
    /// with whether it found something.
    pub async fn survey(&self, email: &EmailAddress, progress: impl Fn(Probe, bool) + Send + Sync) -> ServiceReport {
        let domain = email.domain();
        if let Some(settings) = mail_settings::known_provider(email) {
            let hosting = match Provider::of_imap_host(settings.host()) {
                Some(Provider::Google) => Some(Hosting::Google),
                Some(Provider::Microsoft) => Some(Hosting::Microsoft),
                _ => None,
            };
            for probe in Probe::ALL {
                progress(probe, probe == Probe::Imap);
            }
            return ServiceReport { imap: Some(settings), hosting, ..ServiceReport::default() };
        }
        if Provider::without_server(email).is_some() {
            for probe in Probe::ALL {
                progress(probe, false);
            }
            return ServiceReport::default();
        }
        let pacc = within(async {
            let found = self.provider_config(domain).await;
            progress(Probe::ProviderConfig, found.is_some());
            found
        });
        let jmap = within(async {
            let found = self.discover(email).await.ok();
            progress(Probe::Jmap, found.is_some());
            found
        });
        let imap = within(async {
            let found = self.imap_settings(email).await;
            progress(Probe::Imap, found.is_some());
            found
        });
        let dns = async {
            let names = ["caldavs", "carddavs", "sieve"].map(|service| format!("_{service}._tcp.{domain}"));
            let (mx, caldav, carddav, sieve) = futures_util::join!(
                self.resolver.lookup_mx(domain),
                self.resolver.lookup_srv(&names[0]),
                self.resolver.lookup_srv(&names[1]),
                self.resolver.lookup_srv(&names[2]),
            );
            let sieve = sort_srv(sieve).into_iter().next().map(|t| Endpoint {
                host: t.host,
                port: t.port,
                security: crate::account::Security::StartTls,
            });
            let found = (hosting_from_mx(&mx), dav_url(caldav, "caldav"), dav_url(carddav, "carddav"), sieve);
            progress(Probe::Dns, found.0.is_some() || found.1.is_some() || found.2.is_some() || found.3.is_some());
            found
        };
        let (pacc, jmap, imap, (hosting, caldav, carddav, sieve)) = futures_util::join!(pacc, jmap, imap, dns);
        let pacc = pacc.unwrap_or_default();
        // The provider's own file names a JMAP server the usual places missed.
        let jmap = match (jmap, &pacc.jmap) {
            (Some(found), _) => Some(found),
            (None, Some(url)) => tokio::time::timeout(SOURCE_TIMEOUT, self.probe(url)).await.ok().and_then(|r| r.ok()),
            (None, None) => None,
        };
        let imap = match (&pacc.imap, &pacc.submission) {
            (Some(imap), Some(smtp)) => Some(ImapSettings {
                server: crate::account::ImapServers { imap: imap.clone(), smtp: smtp.clone() },
                username: email.to_string(),
            }),
            _ => imap,
        };
        let imap = match (imap, hosting) {
            (None, Some(Hosting::Google)) => Some(mail_settings::google_hosted(email)),
            (imap, _) => imap,
        };
        ServiceReport {
            jmap,
            imap,
            pop3: pacc.pop3,
            hosting,
            caldav: pacc.caldav.or(caldav),
            carddav: pacc.carddav.or(carddav),
            sieve: pacc.sieve.or(sieve),
            provider_name: pacc.provider_name,
        }
    }

    /// The provider's configuration file, if it has one whose digest (if
    /// published) matches.
    pub async fn provider_config(&self, domain: &str) -> Option<pacc::Config> {
        let fetch = async {
            let response =
                self.http.get(pacc::config_url(domain)).header("Accept", "application/json").send().await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            read_within(response, SMALL).await.ok()?.bytes().await.ok()
        };
        let name = pacc::digest_name(domain);
        let (body, records) = futures_util::join!(fetch, self.resolver.lookup_txt(&name));
        let body = body?;
        if !pacc::digest_matches(&body, &records) {
            tracing::warn!(domain, "provider configuration does not match its DNS digest; ignored");
            return None;
        }
        pacc::parse(&body)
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

    /// Answers MX and SRV lookups from a fixed table.
    struct FakeDns {
        mx: Vec<String>,
        srv: Vec<(String, SrvTarget)>,
    }

    impl SrvResolver for FakeDns {
        async fn lookup_srv(&self, name: &str) -> Vec<SrvTarget> {
            self.srv.iter().filter(|(n, _)| n == name).map(|(_, t)| t.clone()).collect()
        }

        async fn lookup_mx(&self, _name: &str) -> Vec<String> {
            self.mx.clone()
        }
    }

    #[test]
    fn mail_exchangers_tell_the_host() {
        assert_eq!(hosting_from_mx(&["firma-de01e.mail.protection.outlook.com.".into()]), Some(Hosting::Microsoft));
        assert_eq!(hosting_from_mx(&["ASPMX.L.GOOGLE.COM".into()]), Some(Hosting::Google));
        assert_eq!(hosting_from_mx(&["mail.example.org".into()]), None);
    }

    fn jmap_discovery(capabilities: &[&str]) -> Discovery {
        Discovery {
            session_url: Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
            oauth: None,
        }
    }

    #[test]
    fn offers_put_jmap_first_and_list_what_cannot_be_used_yet() {
        let email = EmailAddress::parse("ada@example.org").unwrap();
        let imap = mail_settings::google_hosted(&email);
        let report = ServiceReport {
            jmap: Some(jmap_discovery(&[capability::CORE, capability::MAIL, capability::CALENDARS])),
            imap: Some(imap.clone()),
            caldav: Some(Url::parse("https://mail.example.org/.well-known/caldav").unwrap()),
            ..ServiceReport::default()
        };
        let offers = report.offers();
        assert!(matches!(offers.as_slice(), [Offer::Jmap(_), Offer::Imap(_)]));
        let jmap = offers[0].features(&report);
        assert!(jmap.calendars && !jmap.contacts && jmap.push);
        let imap_features = offers[1].features(&report);
        assert!(imap_features.calendars && !imap_features.contacts && !imap_features.filters);

        // Microsoft only signs in through its own sign-in: IMAP is no way in.
        let microsoft =
            ServiceReport { imap: Some(imap), hosting: Some(Hosting::Microsoft), ..ServiceReport::default() };
        assert_eq!(microsoft.offers(), [Offer::Microsoft]);
        assert_eq!(microsoft.available(), [Offer::Microsoft]);

        let pop3 = ServiceReport { pop3: true, ..ServiceReport::default() };
        assert_eq!(pop3.offers(), [Offer::Pop3]);
        assert!(!Offer::Pop3.is_available());
    }

    #[tokio::test]
    async fn survey_reports_known_providers_at_once() {
        let discoverer = Discoverer::new(reqwest::Client::new(), NoSrv);
        let probes = std::sync::Mutex::new(Vec::new());
        let email = EmailAddress::parse("ada@hotmail.de").unwrap();
        let report = discoverer.survey(&email, |probe, found| probes.lock().unwrap().push((probe, found))).await;
        assert_eq!(report.hosting, Some(Hosting::Microsoft));
        assert_eq!(report.offers(), [Offer::Microsoft]);
        assert_eq!(probes.lock().unwrap().len(), Probe::ALL.len(), "every source reports");

        let gmail = discoverer.survey(&EmailAddress::parse("ada@gmail.com").unwrap(), |_, _| {}).await;
        assert_eq!(gmail.hosting, Some(Hosting::Google));
        assert!(matches!(gmail.available().as_slice(), [Offer::Imap(_)]));

        // Nothing to find there, so nobody is asked.
        probes.lock().unwrap().clear();
        let proton = EmailAddress::parse("ada@proton.me").unwrap();
        let report = discoverer.survey(&proton, |probe, found| probes.lock().unwrap().push((probe, found))).await;
        assert_eq!(report, ServiceReport::default());
        assert_eq!(*probes.lock().unwrap(), Probe::ALL.map(|probe| (probe, false)));
    }

    #[tokio::test]
    async fn survey_uses_dns_for_hosted_domains_and_extra_servers() {
        let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(2)).build().unwrap();
        let dns = FakeDns {
            mx: vec!["aspmx.l.google.com".into()],
            srv: vec![
                ("_caldavs._tcp.kastell.invalid".into(), srv(0, 1, 443, "dav.kastell.invalid")),
                ("_carddavs._tcp.kastell.invalid".into(), srv(0, 1, 8443, "dav.kastell.invalid")),
                ("_sieve._tcp.kastell.invalid".into(), srv(0, 1, 4190, "mail.kastell.invalid")),
            ],
        };
        let discoverer = Discoverer::new(http, dns);
        let email = EmailAddress::parse("ada@kastell.invalid").unwrap();
        let found = std::sync::Mutex::new(Vec::new());
        let report = discoverer.survey(&email, |probe, hit| found.lock().unwrap().push((probe, hit))).await;
        assert_eq!(report.hosting, Some(Hosting::Google));
        assert_eq!(report.imap.as_ref().map(ImapSettings::host), Some("imap.gmail.com"));
        assert!(report.jmap.is_none());
        assert_eq!(report.caldav.unwrap().as_str(), "https://dav.kastell.invalid/.well-known/caldav");
        assert_eq!(report.carddav.unwrap().as_str(), "https://dav.kastell.invalid:8443/.well-known/carddav");
        assert_eq!(report.sieve.unwrap().port, 4190);
        let found = found.lock().unwrap();
        assert!(found.contains(&(Probe::Dns, true)));
        assert!(found.contains(&(Probe::Jmap, false)));
    }
}
