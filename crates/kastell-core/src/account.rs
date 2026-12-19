//! Configured mail accounts.
//!
//! An [`Account`] holds everything Kastell needs to reconnect to a server,
//! except secrets: passwords and tokens live in the keychain (see
//! [`crate::secrets`]).

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::{Error, Result};

/// Local identifier of an account. Independent of any server-side id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub Uuid);

impl AccountId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for AccountId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A validated email address, split into local part and domain.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmailAddress {
    local: String,
    domain: String,
}

impl EmailAddress {
    /// Parses and validates an address such as `martin@example.org`.
    ///
    /// The check is deliberately pragmatic: one `@`, a non-empty local part,
    /// a domain with at least one dot, and no whitespace. The domain is
    /// lower-cased.
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        let invalid = || Error::InvalidEmail(input.to_owned());
        let (local, domain) = input.rsplit_once('@').ok_or_else(invalid)?;
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        let valid_local = !local.is_empty() && !local.contains(['@', ' ', '\t']);
        let valid_domain = domain.contains('.')
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.chars().all(|c| c.is_alphanumeric() || c == '-')
            });
        if !valid_local || !valid_domain {
            return Err(invalid());
        }
        Ok(Self { local: local.to_owned(), domain })
    }

    pub fn local_part(&self) -> &str {
        &self.local
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }
}

impl fmt::Display for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.local, self.domain)
    }
}

/// How Kastell signs in to the server of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthMethod {
    /// HTTP Basic authentication with a password or app password.
    Password { username: String },
    /// OAuth 2.0. Access and refresh tokens are kept in the keychain.
    OAuth {
        client_id: String,
        token_endpoint: Url,
        #[serde(default)]
        revocation_endpoint: Option<Url>,
        /// Sent with token requests where the provider wants one (Google).
        /// Native apps ship it, so it is no secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_secret: Option<String>,
    },
}

/// How a connection to a mail server is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    /// TLS from the first byte (IMAP port 993, SMTP port 465).
    Tls,
    /// A plain connection upgraded with STARTTLS (ports 143 and 587).
    /// Kastell gives up if the upgrade fails; it never signs in in the clear.
    StartTls,
}

/// A server and port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// The servers of an account that does not speak JMAP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum MailServer {
    /// IMAP for reading, SMTP submission for sending.
    Imap { imap: Endpoint, smtp: Endpoint },
}

/// A configured account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub email: EmailAddress,
    /// Name shown in the sidebar. Defaults to the email address.
    pub display_name: String,
    /// The JMAP session resource (RFC 8620, section 2). For accounts with a
    /// [`MailServer`], the address of the mail server, for display.
    pub session_url: Url,
    pub auth: AuthMethod,
    /// Set for accounts that use other protocols than JMAP. Accounts saved
    /// before Kastell spoke IMAP have none, which means JMAP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_server: Option<MailServer>,
    /// The server id of the app password Kastell signs in with, if it made
    /// one for itself when two-factor sign-in was turned on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_password_id: Option<String>,
    /// Set for the folders another user shares with the owner of `parent`:
    /// Kastell shows them like an account of their own, signed in as the
    /// parent account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<SharedMail>,
    /// Calendars and contacts that need a sign-in of their own, such as
    /// Google's: there the app password only opens IMAP and SMTP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dav: Option<DavAccess>,
    /// How Kastell keeps the account up to date.
    #[serde(default)]
    pub sync: SyncSettings,
    /// Servers and sign-ins typed in by hand where they differ from what
    /// Kastell would use on its own.
    #[serde(default, skip_serializing_if = "ExtraServers::is_empty")]
    pub extra: ExtraServers,
}

/// The intervals the settings offer for checking all folders, in minutes.
/// 0 means only on request.
pub const POLL_CHOICES: [u16; 6] = [1, 2, 5, 15, 30, 0];

/// How Kastell keeps an account up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSettings {
    /// Changes arrive as they happen: JMAP push, IDLE on the IMAP inbox.
    #[serde(default = "default_push")]
    pub push: bool,
    /// Minutes between checks of every folder, beside push. 0 checks only
    /// on request.
    #[serde(default = "default_poll_minutes")]
    pub poll_minutes: u16,
}

fn default_push() -> bool {
    true
}

fn default_poll_minutes() -> u16 {
    15
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self { push: default_push(), poll_minutes: default_poll_minutes() }
    }
}

impl SyncSettings {
    /// The time between checks, if Kastell checks on its own.
    pub fn poll_every(&self) -> Option<std::time::Duration> {
        (self.poll_minutes > 0).then(|| std::time::Duration::from_secs(u64::from(self.poll_minutes) * 60))
    }
}

/// Servers and sign-ins that override what Kastell finds on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraServers {
    /// Signs in to SMTP under another name than to IMAP. Its password is
    /// [`crate::secrets::SecretKind::SmtpPassword`], or the IMAP one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smtp_username: Option<String>,
    /// The ManageSieve server, instead of port 4190 on the IMAP host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sieve: Option<Endpoint>,
    /// Where the calendars are, instead of looking at the mail domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caldav: Option<Url>,
    /// Where the address books are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carddav: Option<Url>,
}

impl ExtraServers {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Where the calendars and contacts of an account are and how Kastell signs
/// in to them, where that differs from the mail server. The tokens are in
/// the keychain as [`crate::secrets::SecretKind::DavOAuthTokens`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DavAccess {
    /// Where to look for the calendar home (a principal URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendars: Option<Url>,
    /// Where to look for the address book home (a principal URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contacts: Option<Url>,
    pub auth: AuthMethod,
}

/// Where the folders of a shared account come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedMail {
    /// The account that signs in and sees the shared folders.
    pub parent: AccountId,
    /// The JMAP account id of the user who shares them.
    pub account_id: String,
    /// That user's name, as the server gives it (usually the address).
    pub owner: String,
}

impl Account {
    pub fn new(email: EmailAddress, session_url: Url, auth: AuthMethod) -> Self {
        Self {
            id: AccountId::new(),
            display_name: email.to_string(),
            email,
            session_url,
            auth,
            mail_server: None,
            app_password_id: None,
            shared: None,
            dav: None,
            sync: SyncSettings::default(),
            extra: ExtraServers::default(),
        }
    }

    /// Whether the account speaks JMAP, so calendars, contacts, filters and
    /// push work the JMAP way.
    pub fn is_jmap(&self) -> bool {
        self.mail_server.is_none()
    }

    /// Whether these are folders another user shares (see [`SharedMail`]).
    pub fn is_shared(&self) -> bool {
        self.shared.is_some()
    }

    /// The account whose keychain entries and server sign-in this one uses.
    pub fn sign_in_account(&self) -> AccountId {
        self.shared.as_ref().map_or(self.id, |s| s.parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_addresses() {
        let email = EmailAddress::parse("  Martin@Example.ORG ").unwrap();
        assert_eq!(email.local_part(), "Martin");
        assert_eq!(email.domain(), "example.org");
        assert_eq!(email.to_string(), "Martin@example.org");

        let email = EmailAddress::parse("first.last+tag@mail.sub-domain.example.de").unwrap();
        assert_eq!(email.domain(), "mail.sub-domain.example.de");
    }

    #[test]
    fn accepts_internationalised_domains() {
        let email = EmailAddress::parse("post@bücher.de").unwrap();
        assert_eq!(email.domain(), "bücher.de");
    }

    #[test]
    fn rejects_invalid_addresses() {
        for input in [
            "",
            "martin",
            "@example.org",
            "martin@",
            "martin@localhost",
            "mar tin@example.org",
            "martin@exa mple.org",
            "martin@-example.org",
            "martin@example..org",
        ] {
            assert!(EmailAddress::parse(input).is_err(), "{input:?} should be rejected");
        }
    }

    #[test]
    fn account_roundtrips_through_json() {
        let account = Account::new(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            AuthMethod::OAuth {
                client_id: "kastell".into(),
                token_endpoint: Url::parse("https://mail.example.org/auth/token").unwrap(),
                revocation_endpoint: None,
                client_secret: None,
            },
        );
        let json = serde_json::to_string(&account).unwrap();
        let back: Account = serde_json::from_str(&json).unwrap();
        assert_eq!(account, back);
        assert_eq!(back.display_name, "martin@example.org");
    }

    #[test]
    fn account_ids_are_unique() {
        assert_ne!(AccountId::new(), AccountId::new());
    }
}
