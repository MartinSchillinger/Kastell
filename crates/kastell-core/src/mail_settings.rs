//! IMAP and SMTP settings for an email address, for servers without JMAP.
//!
//! Pure functions: the built-in table of large providers, the
//! Thunderbird autoconfig format and DNS SRV records (RFC 6186). The
//! network lookups live in [`crate::discovery::Discoverer`].

use crate::account::{EmailAddress, Endpoint, MailServer, Security};
use crate::discovery::SrvTarget;

/// What a provider needs beyond a password, shown when signing in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderHint {
    /// The normal password is refused; an app password from the
    /// provider's security settings works (Google, Apple, Yahoo).
    AppPassword,
    /// IMAP must be switched on in the provider's web mail first (GMX,
    /// WEB.DE).
    EnableImap,
    /// Only the provider's own sign-in works, which Kastell does not
    /// offer yet (Microsoft).
    OAuthOnly,
}

/// IMAP and SMTP settings found for an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapSettings {
    pub server: MailServer,
    /// The user name to sign in with, usually the address itself.
    pub username: String,
    pub hint: Option<ProviderHint>,
}

impl ImapSettings {
    /// The IMAP host, for showing where the account lives.
    pub fn host(&self) -> &str {
        let MailServer::Imap { imap, .. } = &self.server;
        &imap.host
    }
}

fn endpoint(host: &str, port: u16) -> Endpoint {
    Endpoint { host: host.to_owned(), port, security: security_for_port(port) }
}

/// Ports 143 and 587 start in plain text and upgrade with STARTTLS; every
/// other port is taken to be TLS from the start.
pub fn security_for_port(port: u16) -> Security {
    if matches!(port, 143 | 587 | 25) { Security::StartTls } else { Security::Tls }
}

/// Settings of large providers that are known without asking anyone.
pub fn known_provider(email: &EmailAddress) -> Option<ImapSettings> {
    use ProviderHint::*;
    let (imap, smtp, hint) = match email.domain() {
        "gmail.com" | "googlemail.com" => (("imap.gmail.com", 993), ("smtp.gmail.com", 465), Some(AppPassword)),
        "outlook.com" | "outlook.de" | "hotmail.com" | "hotmail.de" | "live.com" | "live.de" | "msn.com" => {
            (("outlook.office365.com", 993), ("smtp-mail.outlook.com", 587), Some(OAuthOnly))
        }
        "icloud.com" | "me.com" | "mac.com" => {
            (("imap.mail.me.com", 993), ("smtp.mail.me.com", 587), Some(AppPassword))
        }
        "yahoo.com" | "yahoo.de" => (("imap.mail.yahoo.com", 993), ("smtp.mail.yahoo.com", 465), Some(AppPassword)),
        "gmx.de" | "gmx.net" | "gmx.at" | "gmx.ch" => (("imap.gmx.net", 993), ("mail.gmx.net", 465), Some(EnableImap)),
        "web.de" => (("imap.web.de", 993), ("smtp.web.de", 587), Some(EnableImap)),
        "posteo.de" | "posteo.net" => (("posteo.de", 993), ("posteo.de", 465), None),
        "mailbox.org" => (("imap.mailbox.org", 993), ("smtp.mailbox.org", 465), None),
        "t-online.de" => (("secureimap.t-online.de", 993), ("securesmtp.t-online.de", 465), None),
        _ => return None,
    };
    Some(ImapSettings {
        server: MailServer::Imap { imap: endpoint(imap.0, imap.1), smtp: endpoint(smtp.0, smtp.1) },
        username: email.to_string(),
        hint,
    })
}

/// Google's servers, for addresses at a domain whose mail Google hosts
/// (Google Workspace). They take the same app passwords as Gmail.
pub fn google_hosted(email: &EmailAddress) -> ImapSettings {
    ImapSettings {
        server: MailServer::Imap { imap: endpoint("imap.gmail.com", 993), smtp: endpoint("smtp.gmail.com", 465) },
        username: email.to_string(),
        hint: Some(ProviderHint::AppPassword),
    }
}

/// One `<incomingServer>` or `<outgoingServer>` element.
struct ServerEntry {
    kind: String,
    host: String,
    port: u16,
    socket: String,
    username: String,
}

/// The value of `<name>…</name>` inside `block`.
fn element<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&format!("</{name}>"))?;
    Some(block[start..start + end].trim())
}

/// The server entries of one tag, such as `incomingServer`, in order.
fn entries(xml: &str, tag: &str) -> Vec<ServerEntry> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&format!("<{tag}")) {
        let after = &rest[start..];
        let Some(end) = after.find(&format!("</{tag}>")) else { break };
        let block = &after[..end];
        let kind = block
            .split_once("type=\"")
            .and_then(|(_, tail)| tail.split_once('"'))
            .map(|(kind, _)| kind.to_ascii_lowercase())
            .unwrap_or_default();
        if let (Some(host), Some(port)) = (element(block, "hostname"), element(block, "port")) {
            found.push(ServerEntry {
                kind,
                host: host.to_owned(),
                port: port.parse().unwrap_or_default(),
                socket: element(block, "socketType").unwrap_or_default().to_ascii_uppercase(),
                username: element(block, "username").unwrap_or("%EMAILADDRESS%").to_owned(),
            });
        }
        rest = &after[end..];
    }
    found
}

/// An entry as an endpoint. Plain connections are never used.
fn secure_endpoint(entry: &ServerEntry, email: &EmailAddress) -> Option<Endpoint> {
    let security = match entry.socket.as_str() {
        "SSL" | "TLS" => Security::Tls,
        "STARTTLS" => Security::StartTls,
        _ => return None,
    };
    let host = entry.host.replace("%EMAILDOMAIN%", email.domain());
    (entry.port != 0 && !host.is_empty() && !host.contains('%')).then_some(Endpoint {
        host,
        port: entry.port,
        security,
    })
}

/// IMAP and SMTP settings from a Thunderbird autoconfig file (the format
/// of `config-v1.1.xml`, also served by Thunderbird's ISPDB). The first
/// secure IMAP and SMTP entries win.
pub fn from_autoconfig(xml: &str, email: &EmailAddress) -> Option<ImapSettings> {
    let incoming = entries(xml, "incomingServer");
    let imap_entry = incoming.iter().find(|e| e.kind == "imap" && secure_endpoint(e, email).is_some())?;
    let imap = secure_endpoint(imap_entry, email)?;
    let smtp =
        entries(xml, "outgoingServer").iter().filter(|e| e.kind == "smtp").find_map(|e| secure_endpoint(e, email))?;
    let username = imap_entry
        .username
        .replace("%EMAILADDRESS%", &email.to_string())
        .replace("%EMAILLOCALPART%", email.local_part())
        .replace("%EMAILDOMAIN%", email.domain());
    Some(ImapSettings { server: MailServer::Imap { imap, smtp }, username, hint: None })
}

/// Settings from SRV records (RFC 6186): `_imaps._tcp` (or `_imap._tcp`
/// with STARTTLS) and `_submissions._tcp` (or `_submission._tcp`).
pub fn from_srv(
    email: &EmailAddress,
    imaps: &[SrvTarget],
    imap: &[SrvTarget],
    submissions: &[SrvTarget],
    submission: &[SrvTarget],
) -> Option<ImapSettings> {
    let best = |targets: &[SrvTarget], security| {
        let mut targets: Vec<_> =
            targets.iter().filter(|t| !t.host.is_empty() && t.host != "." && t.port != 0).collect();
        targets.sort_by(|a, b| a.priority.cmp(&b.priority).then(b.weight.cmp(&a.weight)));
        targets.first().map(|t| Endpoint { host: t.host.clone(), port: t.port, security })
    };
    let imap = best(imaps, Security::Tls).or_else(|| best(imap, Security::StartTls))?;
    let smtp = best(submissions, Security::Tls).or_else(|| best(submission, Security::StartTls))?;
    Some(ImapSettings { server: MailServer::Imap { imap, smtp }, username: email.to_string(), hint: None })
}

/// One server typed into separate fields. An empty port means the usual
/// one for the security: `tls_port` or `starttls_port`.
pub fn endpoint_from_fields(
    host: &str,
    port: &str,
    security: Security,
    tls_port: u16,
    starttls_port: u16,
) -> Option<Endpoint> {
    let host = host.trim().trim_end_matches('.');
    let valid = !host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'));
    let port = match port.trim() {
        "" => match security {
            Security::Tls => tls_port,
            Security::StartTls => starttls_port,
        },
        port => port.parse().ok().filter(|p| *p != 0)?,
    };
    valid.then(|| Endpoint { host: host.to_owned(), port, security })
}

/// Settings typed in by hand: `host` or `host:port` for each server. The
/// port defaults to 993 and 465; STARTTLS follows from ports 143 and 587.
pub fn from_input(imap: &str, smtp: &str) -> Option<MailServer> {
    let parse = |input: &str, default_port| {
        let input = input.trim().trim_start_matches("imaps://").trim_start_matches("smtps://");
        let (host, port) = match input.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (input, default_port),
        };
        let valid = !host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'));
        valid.then(|| endpoint(host, port))
    };
    Some(MailServer::Imap { imap: parse(imap, 993)?, smtp: parse(smtp, 465)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(address: &str) -> EmailAddress {
        EmailAddress::parse(address).unwrap()
    }

    #[test]
    fn large_providers_are_known() {
        let gmail = known_provider(&email("ada@gmail.com")).unwrap();
        assert_eq!(gmail.host(), "imap.gmail.com");
        assert_eq!(gmail.hint, Some(ProviderHint::AppPassword));
        let outlook = known_provider(&email("ada@hotmail.de")).unwrap();
        let MailServer::Imap { smtp, .. } = &outlook.server;
        assert_eq!((smtp.port, smtp.security), (587, Security::StartTls));
        assert_eq!(outlook.hint, Some(ProviderHint::OAuthOnly));
        assert!(known_provider(&email("ada@example.org")).is_none());
    }

    #[test]
    fn autoconfig_gives_the_first_secure_servers() {
        let xml = r#"<?xml version="1.0"?>
<clientConfig version="1.1"><emailProvider id="example.org">
  <incomingServer type="pop3"><hostname>pop.example.org</hostname><port>995</port>
    <socketType>SSL</socketType><username>%EMAILADDRESS%</username></incomingServer>
  <incomingServer type="imap"><hostname>plain.example.org</hostname><port>143</port>
    <socketType>plain</socketType></incomingServer>
  <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port>
    <socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
  <outgoingServer type="smtp"><hostname>smtp.example.org</hostname><port>587</port>
    <socketType>STARTTLS</socketType></outgoingServer>
</emailProvider></clientConfig>"#;
        let settings = from_autoconfig(xml, &email("ada@example.org")).unwrap();
        let MailServer::Imap { imap, smtp } = &settings.server;
        assert_eq!((imap.host.as_str(), imap.port, imap.security), ("imap.example.org", 993, Security::Tls));
        assert_eq!((smtp.host.as_str(), smtp.port, smtp.security), ("smtp.example.org", 587, Security::StartTls));
        assert_eq!(settings.username, "ada");
        assert!(from_autoconfig("<clientConfig/>", &email("ada@example.org")).is_none());
    }

    #[test]
    fn srv_records_prefer_tls_and_priority() {
        let target = |priority, port, host: &str| SrvTarget { priority, weight: 0, port, host: host.into() };
        let settings = from_srv(
            &email("ada@example.org"),
            &[target(20, 993, "b.example.org"), target(10, 993, "a.example.org")],
            &[target(0, 143, "plain.example.org")],
            &[],
            &[target(0, 587, "smtp.example.org")],
        )
        .unwrap();
        let MailServer::Imap { imap, smtp } = &settings.server;
        assert_eq!((imap.host.as_str(), imap.security), ("a.example.org", Security::Tls));
        assert_eq!((smtp.host.as_str(), smtp.security), ("smtp.example.org", Security::StartTls));
        assert!(from_srv(&email("ada@example.org"), &[], &[], &[], &[]).is_none());
    }

    #[test]
    fn fields_give_an_endpoint() {
        let e = endpoint_from_fields(" imap.example.org ", "", Security::StartTls, 993, 143).unwrap();
        assert_eq!((e.host.as_str(), e.port, e.security), ("imap.example.org", 143, Security::StartTls));
        assert_eq!(endpoint_from_fields("imap.example.org", "1993", Security::Tls, 993, 143).unwrap().port, 1993);
        assert!(endpoint_from_fields("imap.example.org", "0", Security::Tls, 993, 143).is_none());
        assert!(endpoint_from_fields("imap.example.org", "x", Security::Tls, 993, 143).is_none());
        assert!(endpoint_from_fields("", "993", Security::Tls, 993, 143).is_none());
    }

    #[test]
    fn typed_servers_get_default_ports() {
        let MailServer::Imap { imap, smtp } = from_input("imap.example.org", "smtp.example.org:587").unwrap();
        assert_eq!((imap.port, imap.security), (993, Security::Tls));
        assert_eq!((smtp.port, smtp.security), (587, Security::StartTls));
        assert!(from_input("", "smtp.example.org").is_none());
        assert!(from_input("imap.example.org", "smtp example").is_none());
        assert!(from_input("imap.example.org:x", "smtp.example.org").is_none());
    }
}
