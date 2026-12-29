//! Configured mail accounts.
//!
//! An [`Account`] holds everything Kastell needs to reconnect to a server,
//! except secrets: passwords and tokens live in the keychain (see
//! [`crate::secrets`]).

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::receipt::ReceiptPolicy;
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

/// The IMAP and SMTP servers of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImapServers {
    /// IMAP for reading.
    pub imap: Endpoint,
    /// SMTP submission for sending.
    pub smtp: Endpoint,
}

/// The protocol an account speaks, with where its servers are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum Server {
    /// JMAP for mail, calendars, contacts and filters.
    Jmap {
        /// The JMAP session resource (RFC 8620, section 2).
        session_url: Url,
    },
    /// IMAP + SMTP for mail; calendars and contacts over CalDAV and
    /// CardDAV, filters over ManageSieve.
    Imap(ImapServers),
    /// No mail: only calendars over CalDAV and/or address books over
    /// CardDAV, such as Nextcloud's or a second calendar server.
    Dav(DavServers),
    /// Microsoft 365, Exchange Online and Outlook.com over Microsoft Graph:
    /// mail, calendars, contacts and the vacation reply with one sign-in.
    Graph {
        /// The Graph API root, `https://graph.microsoft.com/v1.0/`.
        api: Url,
    },
}

/// The servers of an account without mail. At least one is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DavServers {
    /// Where to look for the calendars: any URL on the CalDAV server, such
    /// as its origin, a `/.well-known/caldav` or a principal URL. `None`
    /// leaves calendars out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendars: Option<Url>,
    /// Where to look for the address books, the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contacts: Option<Url>,
}

impl Server {
    /// The host shown in the settings.
    pub fn host(&self) -> &str {
        match self {
            Self::Jmap { session_url } => session_url.host_str().unwrap_or_default(),
            Self::Imap(servers) => &servers.imap.host,
            Self::Dav(servers) => {
                servers.calendars.as_ref().or(servers.contacts.as_ref()).and_then(Url::host_str).unwrap_or_default()
            }
            Self::Graph { api } => api.host_str().unwrap_or_default(),
        }
    }

    /// The protocol's name as the settings show it.
    pub fn protocol_name(&self) -> &'static str {
        match self {
            Self::Jmap { .. } => "JMAP",
            Self::Imap(_) => "IMAP + SMTP",
            Self::Dav(_) => "CalDAV / CardDAV",
            Self::Graph { .. } => "Microsoft Graph",
        }
    }
}

/// What an account offers beyond reading and sending mail, as far as its
/// protocol and provider tell without asking the server. The app shows
/// pages and menu items by these, never by the protocol itself. What the
/// server then really supports is in
/// [`Capabilities`](crate::backend::Capabilities).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    /// Mail: folders, messages, sending. Accounts with only calendars and
    /// contacts have none.
    pub mail: bool,
    /// Calendars.
    pub calendars: bool,
    /// Address books.
    pub contacts: bool,
    /// Sender identities live on the server; otherwise Kastell keeps them
    /// on this device.
    pub server_identities: bool,
    /// Folders can be shared with other users of the server, and folders
    /// others share show up as accounts of their own.
    pub folder_sharing: bool,
    /// Filter rules can be kept on the server.
    pub filters: bool,
    /// Read receipts can be asked for and sent. Not in folders another user
    /// shares: their messages are not for the user of the account.
    pub receipts: bool,
    /// An automatic vacation reply can be set on the server.
    pub vacation: bool,
    /// App passwords and two-factor sign-in may be managed from Kastell
    /// (if the server says so too).
    pub account_security: bool,
    /// The server reads meeting invitations and answers them.
    pub invitations: bool,
    /// The server search reaches mail that is not cached, so Kastell needs
    /// no offline index of message texts.
    pub server_search: bool,
}

/// A configured account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "StoredAccount")]
pub struct Account {
    pub id: AccountId,
    pub email: EmailAddress,
    /// What the user calls the account, shown wherever Kastell lists
    /// accounts. Only for the user: it never goes into messages or keys.
    /// Starts as [`Account::default_name`].
    pub display_name: String,
    /// The protocol and its servers.
    pub server: Server,
    pub auth: AuthMethod,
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
    /// What Kastell does when a message asks for a read receipt.
    #[serde(default)]
    pub receipts: ReceiptPolicy,
    /// Servers and sign-ins typed in by hand where they differ from what
    /// Kastell would use on its own.
    #[serde(default, skip_serializing_if = "ExtraServers::is_empty")]
    pub extra: ExtraServers,
}

/// An account as saved, also by Kastell 0.7.7 and older: those kept the
/// JMAP session URL in `session_url` and the IMAP servers, if any, in
/// `mail_server`.
#[derive(Deserialize)]
struct StoredAccount {
    id: AccountId,
    email: EmailAddress,
    display_name: String,
    #[serde(default)]
    server: Option<Server>,
    #[serde(default)]
    session_url: Option<Url>,
    #[serde(default)]
    mail_server: Option<LegacyMailServer>,
    auth: AuthMethod,
    #[serde(default)]
    app_password_id: Option<String>,
    #[serde(default)]
    shared: Option<SharedMail>,
    #[serde(default)]
    dav: Option<DavAccess>,
    #[serde(default)]
    sync: SyncSettings,
    #[serde(default)]
    receipts: ReceiptPolicy,
    #[serde(default)]
    extra: ExtraServers,
}

/// `mail_server` of Kastell 0.7.7 and older.
#[derive(Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
enum LegacyMailServer {
    Imap(ImapServers),
}

impl TryFrom<StoredAccount> for Account {
    type Error = String;

    fn try_from(stored: StoredAccount) -> std::result::Result<Self, String> {
        let server = match (stored.server, stored.mail_server, stored.session_url) {
            (Some(server), _, _) => server,
            (None, Some(LegacyMailServer::Imap(servers)), _) => Server::Imap(servers),
            (None, None, Some(session_url)) => Server::Jmap { session_url },
            (None, None, None) => return Err("account without server".into()),
        };
        Ok(Self {
            id: stored.id,
            email: stored.email,
            display_name: stored.display_name,
            server,
            auth: stored.auth,
            app_password_id: stored.app_password_id,
            shared: stored.shared,
            dav: stored.dav,
            sync: stored.sync,
            receipts: stored.receipts,
            extra: stored.extra,
        })
    }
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
    pub fn new(email: EmailAddress, server: Server, auth: AuthMethod) -> Self {
        Self {
            id: AccountId::new(),
            display_name: email.to_string(),
            email,
            server,
            auth,
            app_password_id: None,
            shared: None,
            dav: None,
            sync: SyncSettings::default(),
            receipts: ReceiptPolicy::default(),
            extra: ExtraServers::default(),
        }
    }

    /// A JMAP account with the given session URL.
    pub fn jmap(email: EmailAddress, session_url: Url, auth: AuthMethod) -> Self {
        Self::new(email, Server::Jmap { session_url }, auth)
    }

    /// Whether the account speaks JMAP, so calendars, contacts, filters and
    /// push work the JMAP way.
    pub fn is_jmap(&self) -> bool {
        matches!(self.server, Server::Jmap { .. })
    }

    /// The JMAP session URL, for JMAP accounts.
    pub fn session_url(&self) -> Option<&Url> {
        match &self.server {
            Server::Jmap { session_url } => Some(session_url),
            _ => None,
        }
    }

    /// The IMAP and SMTP servers, for IMAP accounts.
    pub fn imap_servers(&self) -> Option<&ImapServers> {
        match &self.server {
            Server::Imap(servers) => Some(servers),
            _ => None,
        }
    }

    /// The CalDAV and CardDAV servers, for accounts without mail.
    pub fn dav_servers(&self) -> Option<&DavServers> {
        match &self.server {
            Server::Dav(servers) => Some(servers),
            _ => None,
        }
    }

    /// The Graph API root, for Microsoft accounts.
    pub fn graph_api(&self) -> Option<&Url> {
        match &self.server {
            Server::Graph { api } => Some(api),
            _ => None,
        }
    }

    /// Whether the account has mail (all but calendar and contact accounts).
    pub fn has_mail(&self) -> bool {
        !matches!(self.server, Server::Dav(_))
    }

    /// What the account offers, by its protocol and provider. Folders
    /// another user shares are read and written as the user and offer
    /// nothing of their own.
    pub fn features(&self) -> Features {
        if self.is_shared() {
            return Features { mail: true, server_search: self.is_jmap(), ..Features::default() };
        }
        match &self.server {
            Server::Jmap { .. } => Features {
                mail: true,
                calendars: true,
                contacts: true,
                server_identities: true,
                folder_sharing: true,
                filters: true,
                receipts: true,
                vacation: true,
                account_security: true,
                invitations: true,
                server_search: true,
            },
            // Filters and the vacation reply go over ManageSieve, which
            // Google does not offer.
            Server::Imap(_) => {
                let sieve = !crate::google::is_google(self);
                Features {
                    mail: true,
                    calendars: true,
                    contacts: true,
                    filters: sieve,
                    receipts: true,
                    vacation: sieve,
                    ..Features::default()
                }
            }
            Server::Dav(servers) => Features {
                calendars: servers.calendars.is_some(),
                contacts: servers.contacts.is_some(),
                ..Features::default()
            },
            // Graph searches the whole mailbox on the server; rules
            // (messageRules) come later.
            Server::Graph { .. } => Features {
                mail: true,
                calendars: true,
                contacts: true,
                receipts: true,
                vacation: true,
                server_search: true,
                ..Features::default()
            },
        }
    }

    /// Whether event descriptions may be HTML. JMAP and Microsoft 365 keep
    /// formatting; CalDAV stores plain text.
    pub fn html_event_descriptions(&self) -> bool {
        matches!(self.server, Server::Jmap { .. } | Server::Graph { .. })
    }

    /// Whether the vacation reply may be HTML. JMAP and Microsoft 365 keep
    /// formatting; a Sieve vacation reply is plain text.
    pub fn html_vacation(&self) -> bool {
        matches!(self.server, Server::Jmap { .. } | Server::Graph { .. })
    }

    /// The name of an account the user gave none: its email address, or for
    /// folders another user shares (they have the user's own address) whose
    /// they are.
    pub fn default_name(&self) -> String {
        self.shared.as_ref().map_or_else(|| self.email.to_string(), |shared| shared.owner.clone())
    }

    /// Calls the account `name`, or by its default name if that is blank.
    pub fn set_name(&mut self, name: &str) {
        let name = name.trim();
        self.display_name = if name.is_empty() { self.default_name() } else { name.to_owned() };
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
            Server::Jmap { session_url: Url::parse("https://mail.example.org/.well-known/jmap").unwrap() },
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
    fn reads_accounts_saved_by_older_versions() {
        let jmap: Account = serde_json::from_str(
            r#"{"id":"6f0d4b8e-1c35-4d6a-9a43-1c1b8f3c2a10","email":{"local":"martin","domain":"example.org"},
                "display_name":"Martin","session_url":"https://mail.example.org/.well-known/jmap",
                "auth":{"type":"password","username":"martin"}}"#,
        )
        .unwrap();
        assert_eq!(jmap.session_url().unwrap().as_str(), "https://mail.example.org/.well-known/jmap");
        assert!(jmap.is_jmap());

        let imap: Account = serde_json::from_str(
            r#"{"id":"6f0d4b8e-1c35-4d6a-9a43-1c1b8f3c2a11","email":{"local":"martin","domain":"example.org"},
                "display_name":"Martin","session_url":"imap://imap.example.org:993",
                "auth":{"type":"password","username":"martin"},
                "mail_server":{"protocol":"imap",
                  "imap":{"host":"imap.example.org","port":993,"security":"tls"},
                  "smtp":{"host":"smtp.example.org","port":465,"security":"tls"}}}"#,
        )
        .unwrap();
        assert!(!imap.is_jmap());
        assert_eq!(imap.imap_servers().unwrap().smtp.host, "smtp.example.org");
        assert_eq!(imap.server.host(), "imap.example.org");

        // Saved again, they come back the same.
        for account in [jmap, imap] {
            let back: Account = serde_json::from_str(&serde_json::to_string(&account).unwrap()).unwrap();
            assert_eq!(account, back);
        }
    }

    #[test]
    fn features_follow_protocol_and_provider() {
        let endpoint = |host: &str| Endpoint { host: host.into(), port: 993, security: Security::Tls };
        let imap = |email: &str, host: &str| {
            Account::new(
                EmailAddress::parse(email).unwrap(),
                Server::Imap(ImapServers { imap: endpoint(host), smtp: endpoint(host) }),
                AuthMethod::Password { username: email.into() },
            )
        };
        let jmap = Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        let all = jmap.features();
        assert!(all.server_identities && all.folder_sharing && all.filters && all.invitations && all.server_search);

        let mail = Features { mail: true, calendars: true, contacts: true, receipts: true, ..Features::default() };
        let plain = imap("martin@example.org", "imap.example.org").features();
        assert_eq!(plain, Features { filters: true, vacation: true, ..mail });
        assert!(jmap.html_event_descriptions() && jmap.html_vacation());
        let plain_account = imap("martin@example.org", "imap.example.org");
        assert!(!plain_account.html_event_descriptions() && !plain_account.html_vacation(), "CalDAV and Sieve");
        // Google has no ManageSieve.
        assert_eq!(imap("martin@gmail.com", "imap.gmail.com").features(), mail);

        let mut shared = jmap.clone();
        shared.shared = Some(SharedMail { parent: jmap.id, account_id: "b".into(), owner: "bea".into() });
        assert_eq!(shared.features(), Features { mail: true, server_search: true, ..Features::default() });

        let calendars = Account::new(
            EmailAddress::parse("martin@example.org").unwrap(),
            Server::Dav(DavServers {
                calendars: Some(Url::parse("https://cloud.example.org/remote.php/dav").unwrap()),
                contacts: None,
            }),
            AuthMethod::Password { username: "martin".into() },
        );
        assert!(!calendars.has_mail());
        assert_eq!(calendars.features(), Features { calendars: true, ..Features::default() });
        assert!(!calendars.html_event_descriptions());
        assert_eq!(calendars.server.host(), "cloud.example.org");
        let back: Account = serde_json::from_str(&serde_json::to_string(&calendars).unwrap()).unwrap();
        assert_eq!(back, calendars);

        let microsoft = Account::new(
            EmailAddress::parse("martin@outlook.com").unwrap(),
            Server::Graph { api: Url::parse("https://graph.microsoft.com/v1.0/").unwrap() },
            AuthMethod::OAuth {
                client_id: "id".into(),
                token_endpoint: Url::parse("https://login.microsoftonline.com/common/oauth2/v2.0/token").unwrap(),
                revocation_endpoint: None,
                client_secret: None,
            },
        );
        assert_eq!(
            microsoft.features(),
            Features { vacation: true, server_search: true, ..mail },
            "no filter rules over Graph yet"
        );
        assert!(microsoft.html_event_descriptions() && microsoft.html_vacation());
        assert_eq!(microsoft.server.host(), "graph.microsoft.com");
        assert_eq!(microsoft.server.protocol_name(), "Microsoft Graph");
        let back: Account = serde_json::from_str(&serde_json::to_string(&microsoft).unwrap()).unwrap();
        assert_eq!(back, microsoft);
    }

    #[test]
    fn a_blank_name_goes_back_to_the_default() {
        let mut account = Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        assert_eq!(account.display_name, "martin@example.org");
        account.set_name("  Arbeit ");
        assert_eq!(account.display_name, "Arbeit");
        account.set_name("  ");
        assert_eq!(account.display_name, "martin@example.org");

        account.shared = Some(SharedMail { parent: AccountId::new(), account_id: "b".into(), owner: "bea".into() });
        account.set_name("");
        assert_eq!(account.display_name, "bea", "the address would be the user's own");
    }

    #[test]
    fn account_ids_are_unique() {
        assert_ne!(AccountId::new(), AccountId::new());
    }
}
