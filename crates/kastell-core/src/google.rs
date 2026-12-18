//! Google calendars and contacts.
//!
//! Gmail accounts read mail over IMAP with an app password, but Google's
//! CalDAV and CardDAV servers only take OAuth 2.0 tokens. So Kastell signs
//! in to Google a second time, for calendars and contacts only. Those
//! scopes are "sensitive", not "restricted" like full mail access, so the
//! app needs Google's lighter verification and no security audit.
//!
//! The OAuth client is a "Desktop app" client of a Google Cloud project
//! with the CalDAV API and the CardDAV API turned on. Its id and secret
//! come from the environment at build time (`KASTELL_GOOGLE_CLIENT_ID`,
//! `KASTELL_GOOGLE_CLIENT_SECRET`); the same variables at run time win, for
//! trying another project. Google treats the secret of a desktop client as
//! public: it ships with the app.

use url::Url;

use crate::account::{Account, AuthMethod, DavAccess, MailServer};

/// Calendars (read and write) and contacts over CardDAV.
pub const SCOPES: &[&str] = &["https://www.googleapis.com/auth/calendar", "https://www.googleapis.com/auth/carddav"];

const AUTHORIZATION_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const REVOCATION_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";
const CALDAV: &str = "https://apidata.googleusercontent.com/caldav/v2/";
const CARDDAV: &str = "https://www.googleapis.com/carddav/v1/principals/";

/// Kastell's OAuth client at Google and the endpoints it talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleOAuth {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub revocation_endpoint: Url,
    /// Base of the CalDAV principals (`<base><email>/user`).
    pub caldav: Url,
    /// Base of the CardDAV principals (`<base><email>`).
    pub carddav: Url,
}

impl GoogleOAuth {
    /// Google's endpoints with the given client.
    pub fn new(client_id: impl Into<String>, client_secret: Option<String>) -> Self {
        let url = |s: &str| Url::parse(s).expect("static URL");
        Self {
            client_id: client_id.into(),
            client_secret,
            authorization_endpoint: url(AUTHORIZATION_ENDPOINT),
            token_endpoint: url(TOKEN_ENDPOINT),
            revocation_endpoint: url(REVOCATION_ENDPOINT),
            caldav: url(CALDAV),
            carddav: url(CARDDAV),
        }
    }

    /// The client this build of Kastell uses, if it has one.
    pub fn configured() -> Option<Self> {
        let pick = |runtime: Option<String>, built: Option<&str>| {
            runtime.or(built.map(str::to_owned)).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
        };
        let id = pick(std::env::var("KASTELL_GOOGLE_CLIENT_ID").ok(), option_env!("KASTELL_GOOGLE_CLIENT_ID"))?;
        let secret =
            pick(std::env::var("KASTELL_GOOGLE_CLIENT_SECRET").ok(), option_env!("KASTELL_GOOGLE_CLIENT_SECRET"));
        Some(Self::new(id, secret))
    }

    /// Where the calendars and contacts of `account` are, and how Kastell
    /// signs in to them.
    pub fn access(&self, account: &Account) -> DavAccess {
        let user = google_user(account);
        DavAccess {
            calendars: self.caldav.join(&format!("{user}/user")).ok(),
            contacts: self.carddav.join(&user).ok(),
            auth: AuthMethod::OAuth {
                client_id: self.client_id.clone(),
                token_endpoint: self.token_endpoint.clone(),
                revocation_endpoint: Some(self.revocation_endpoint.clone()),
                client_secret: self.client_secret.clone(),
            },
        }
    }
}

/// The Google account an account signs in with: the IMAP user name where
/// it is an address, otherwise the account's address.
fn google_user(account: &Account) -> String {
    match &account.auth {
        AuthMethod::Password { username } if username.contains('@') => username.clone(),
        _ => account.email.to_string(),
    }
}

/// Whether the account's mail is at Google (Gmail, or Google Workspace
/// with its own domain), so its calendars and contacts are too.
pub fn is_google(account: &Account) -> bool {
    if account.is_shared() || account.is_jmap() {
        return false;
    }
    let gmail = matches!(account.email.domain(), "gmail.com" | "googlemail.com");
    let imap_at_google = matches!(
        &account.mail_server,
        Some(MailServer::Imap { imap, .. }) if imap.host.eq_ignore_ascii_case("imap.gmail.com")
    );
    gmail || imap_at_google
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{EmailAddress, Endpoint, Security};

    fn imap_account(email: &str, host: &str) -> Account {
        let endpoint = |host: &str, port| Endpoint { host: host.into(), port, security: Security::Tls };
        let mut account = Account::new(
            EmailAddress::parse(email).unwrap(),
            Url::parse(&format!("https://{host}/")).unwrap(),
            AuthMethod::Password { username: email.into() },
        );
        account.mail_server =
            Some(MailServer::Imap { imap: endpoint(host, 993), smtp: endpoint("smtp.gmail.com", 465) });
        account
    }

    #[test]
    fn recognises_gmail_and_workspace_accounts() {
        assert!(is_google(&imap_account("martin@gmail.com", "imap.gmail.com")));
        assert!(is_google(&imap_account("martin@example.org", "imap.gmail.com")));
        assert!(!is_google(&imap_account("martin@example.org", "imap.example.org")));
        let jmap = Account::new(
            EmailAddress::parse("martin@gmail.com").unwrap(),
            Url::parse("https://mail.example.org/").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        assert!(!is_google(&jmap), "a JMAP account is never Google");
    }

    #[test]
    fn access_points_at_the_principals_of_the_user() {
        let google = GoogleOAuth::new("id-1", Some("secret-1".into()));
        let access = google.access(&imap_account("martin@gmail.com", "imap.gmail.com"));
        assert_eq!(
            access.calendars.unwrap().as_str(),
            "https://apidata.googleusercontent.com/caldav/v2/martin@gmail.com/user"
        );
        assert_eq!(
            access.contacts.unwrap().as_str(),
            "https://www.googleapis.com/carddav/v1/principals/martin@gmail.com"
        );
        let AuthMethod::OAuth { client_id, client_secret, token_endpoint, .. } = access.auth else {
            panic!("OAuth expected")
        };
        assert_eq!(client_id, "id-1");
        assert_eq!(client_secret.as_deref(), Some("secret-1"));
        assert_eq!(token_endpoint.as_str(), TOKEN_ENDPOINT);
    }
}
