//! The provider's own description of its servers, as the IETF draft
//! "Auto-Config of Email Server Settings" (draft-ietf-mailmaint-pacc)
//! defines it: one JSON file at
//! `https://ua-auto-config.<domain>/.well-known/user-agent-configuration.json`
//! that lists JMAP, IMAP, SMTP submission, CalDAV, CardDAV and ManageSieve
//! at once, and whether OAuth works. Stalwart serves it.
//!
//! A TXT record at `_ua-auto-config.<domain>` may carry a SHA-256 digest
//! of the file. Kastell checks it when there is one and drops a file that
//! does not match. Pure functions; the lookups live in
//! [`crate::discovery::Discoverer`].

use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::account::{Endpoint, Security};

/// The URL of the configuration file of a domain.
pub fn config_url(domain: &str) -> String {
    format!("https://ua-auto-config.{domain}/.well-known/user-agent-configuration.json")
}

/// The DNS name of the TXT record with the file's digest.
pub fn digest_name(domain: &str) -> String {
    format!("_ua-auto-config.{domain}")
}

#[derive(Debug, Default, Deserialize)]
struct Document {
    #[serde(default)]
    protocols: Protocols,
    #[serde(default)]
    authentication: Option<Authentication>,
    #[serde(default)]
    info: Option<Info>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Protocols {
    jmap: Option<HttpService>,
    imap: Option<TextService>,
    pop3: Option<TextService>,
    /// Stalwart names it `smtp`.
    #[serde(alias = "smtp")]
    submit: Option<TextService>,
    caldav: Option<HttpService>,
    carddav: Option<HttpService>,
    /// Stalwart writes it in lower case.
    #[serde(alias = "managesieve")]
    manage_sieve: Option<TextService>,
}

#[derive(Debug, Deserialize)]
struct HttpService {
    url: Url,
}

#[derive(Debug, Deserialize)]
struct TextService {
    host: String,
    /// Not in the draft, which fixes the default ports; accepted anyway.
    #[serde(default)]
    port: Option<u16>,
}

#[derive(Debug, Deserialize)]
struct Authentication {
    #[serde(default)]
    password: bool,
    #[serde(rename = "oauth-public", default)]
    oauth_public: Option<OAuthPublic>,
}

#[derive(Debug, Deserialize)]
struct OAuthPublic {
    issuer: Url,
}

#[derive(Debug, Deserialize)]
struct Info {
    provider: Option<Provider>,
}

#[derive(Debug, Deserialize)]
struct Provider {
    name: Option<String>,
}

/// What a configuration file says, reduced to what Kastell uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub jmap: Option<Url>,
    pub imap: Option<Endpoint>,
    pub submission: Option<Endpoint>,
    /// POP3 is listed but Kastell does not speak it.
    pub pop3: bool,
    pub caldav: Option<Url>,
    pub carddav: Option<Url>,
    pub sieve: Option<Endpoint>,
    /// Passwords are accepted (the draft's default when the object is missing).
    pub password: bool,
    /// The OAuth issuer, when OAuth is offered.
    pub oauth_issuer: Option<Url>,
    /// The provider's name, for display only (the file is not signed).
    pub provider_name: Option<String>,
}

fn https(url: Url) -> Option<Url> {
    (url.scheme() == "https" && url.host_str().is_some()).then_some(url)
}

fn text_endpoint(service: Option<TextService>, default_port: u16, security: Security) -> Option<Endpoint> {
    let service = service?;
    let host = service.host.trim().trim_end_matches('.').to_owned();
    let valid = !host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'));
    valid.then(|| Endpoint { host, port: service.port.unwrap_or(default_port), security })
}

/// Reads a configuration file. Returns `None` for anything that is not one.
pub fn parse(json: &[u8]) -> Option<Config> {
    let document: Document = serde_json::from_slice(json).ok()?;
    let protocols = document.protocols;
    let (password, oauth_issuer) = match document.authentication {
        Some(auth) => (auth.password, auth.oauth_public.and_then(|oauth| https(oauth.issuer))),
        None => (true, None),
    };
    Some(Config {
        jmap: protocols.jmap.and_then(|s| https(s.url)),
        imap: text_endpoint(protocols.imap, 993, Security::Tls),
        submission: text_endpoint(protocols.submit, 465, Security::Tls),
        pop3: protocols.pop3.is_some(),
        caldav: protocols.caldav.and_then(|s| https(s.url)),
        carddav: protocols.carddav.and_then(|s| https(s.url)),
        // ManageSieve has no port with TLS from the start; 4190 upgrades
        // with STARTTLS (RFC 5804).
        sieve: text_endpoint(protocols.manage_sieve, 4190, Security::StartTls),
        password,
        oauth_issuer,
        provider_name: document.info.and_then(|i| i.provider).and_then(|p| p.name).filter(|n| !n.trim().is_empty()),
    })
}

/// The digests in TXT records such as `v=UAAC1; a=sha256; d=<base64>`.
/// Records without all three tags, or for another version or algorithm,
/// are skipped.
pub fn digests(records: &[String]) -> Vec<Vec<u8>> {
    records
        .iter()
        .filter_map(|record| {
            let mut version = None;
            let mut algorithm = None;
            let mut digest = None;
            for tag in record.split(';') {
                let Some((name, value)) = tag.split_once('=') else { continue };
                match name.trim() {
                    "v" => version = Some(value.trim()),
                    "a" => algorithm = Some(value.trim()),
                    "d" => digest = Some(value.trim()),
                    _ => {}
                }
            }
            if version? != "UAAC1" || algorithm? != "sha256" {
                return None;
            }
            base64::engine::general_purpose::STANDARD.decode(digest?).ok()
        })
        .collect()
}

/// Whether the file may be used: yes when no digest is published, or when
/// one of the published digests matches its bytes.
pub fn digest_matches(json: &[u8], records: &[String]) -> bool {
    let digests = digests(records);
    if digests.is_empty() {
        return true;
    }
    let actual = Sha256::digest(json);
    digests.iter().any(|digest| digest.as_slice() == actual.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STALWART: &str = r#"{
        "protocols": {
            "jmap": {"url": "https://mail.example.org/.well-known/jmap"},
            "imap": {"host": "mail.example.org"},
            "pop3": {"host": "mail.example.org"},
            "submit": {"host": "mail.example.org"},
            "caldav": {"url": "https://mail.example.org/dav/cal"},
            "carddav": {"url": "https://mail.example.org/dav/card"},
            "manageSieve": {"host": "mail.example.org"}
        },
        "authentication": {
            "password": true,
            "oauth-public": {"issuer": "https://mail.example.org", "usernameEndpoint": "https://mail.example.org/u"}
        },
        "info": {"provider": {"name": "Example Mail"}}
    }"#;

    #[test]
    fn reads_every_service() {
        let config = parse(STALWART.as_bytes()).unwrap();
        assert_eq!(config.jmap.unwrap().as_str(), "https://mail.example.org/.well-known/jmap");
        let imap = config.imap.unwrap();
        assert_eq!((imap.host.as_str(), imap.port, imap.security), ("mail.example.org", 993, Security::Tls));
        assert_eq!(config.submission.unwrap().port, 465);
        assert!(config.pop3);
        assert_eq!(config.caldav.unwrap().path(), "/dav/cal");
        assert_eq!(config.carddav.unwrap().path(), "/dav/card");
        let sieve = config.sieve.unwrap();
        assert_eq!((sieve.port, sieve.security), (4190, Security::StartTls));
        assert!(config.password);
        assert_eq!(config.oauth_issuer.unwrap().as_str(), "https://mail.example.org/");
        assert_eq!(config.provider_name.as_deref(), Some("Example Mail"));
    }

    #[test]
    fn reads_stalwarts_names() {
        // As Stalwart 1.x serves it.
        let json = r#"{"protocols":{"jmap":{"url":"https://mail.example.org/jmap/session"},
            "imap":{"host":"mail.example.org"},"smtp":{"host":"mail.example.org"},
            "managesieve":{"host":"mail.example.org"}},
            "authentication":{"oauth-public":{"issuer":"https://mail.example.org"},"password":true}}"#;
        let config = parse(json.as_bytes()).unwrap();
        assert_eq!(config.submission.unwrap().port, 465);
        assert_eq!(config.sieve.unwrap().host, "mail.example.org");
    }

    #[test]
    fn rejects_plain_http_and_bad_hosts() {
        let json = r#"{"protocols": {"jmap": {"url": "http://mail.example.org/jmap"},
            "imap": {"host": "mail example"}}, "authentication": {"password": false}}"#;
        let config = parse(json.as_bytes()).unwrap();
        assert!(config.jmap.is_none());
        assert!(config.imap.is_none());
        assert!(!config.password);
        assert!(parse(b"<html>nope</html>").is_none());
    }

    #[test]
    fn checks_the_digest() {
        let json = STALWART.as_bytes();
        let digest = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(json));
        let good = format!("v=UAAC1; a=sha256; d={digest}");
        assert!(digest_matches(json, std::slice::from_ref(&good)));
        assert!(digest_matches(json, &["v=spf1 -all".into()]), "no digest published");
        let bad = "v=UAAC1; a=sha256; d=K7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/Unols=".to_owned();
        assert!(!digest_matches(json, std::slice::from_ref(&bad)));
        assert!(digest_matches(json, &[bad, good]), "one matching record is enough");
        assert!(digests(&["a=sha256; d=AAAA".into()]).is_empty(), "version is required");
    }
}
