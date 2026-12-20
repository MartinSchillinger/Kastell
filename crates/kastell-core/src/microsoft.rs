//! Signing in to Microsoft 365, Exchange Online and Outlook.com.
//!
//! Microsoft accounts are read over Microsoft Graph with one OAuth 2.0
//! sign-in for mail, calendars, contacts and the vacation reply. Kastell is
//! a public client of an app registration in Microsoft Entra ("any
//! organisation and personal Microsoft accounts", platform "mobile and
//! desktop", redirect `http://localhost`): no client secret, PKCE, and the
//! `common` authority so that work and personal accounts both work.
//!
//! The registration's application id comes from the environment at build
//! time (`KASTELL_MICROSOFT_CLIENT_ID`); the same variable at run time wins,
//! for trying another registration.

use url::Url;

use crate::account::{AuthMethod, EmailAddress, Server};

/// Everything Kastell does with a Microsoft account. Short scope names
/// mean Graph's (`https://graph.microsoft.com/…`).
pub const SCOPES: &[&str] = &[
    "offline_access",
    "User.Read",
    "Mail.ReadWrite",
    "Mail.Send",
    "Calendars.ReadWrite",
    "Contacts.ReadWrite",
    "MailboxSettings.ReadWrite",
];

const LOGIN: &str = "https://login.microsoftonline.com/";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/";

/// Kastell's app registration at Microsoft and the endpoints it talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrosoftOAuth {
    pub client_id: String,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    /// Where an admin allows Kastell for a whole organisation.
    pub admin_consent_endpoint: Url,
    /// The Graph API root.
    pub graph: Url,
}

impl MicrosoftOAuth {
    /// Microsoft's endpoints with the given application id.
    pub fn new(client_id: impl Into<String>) -> Self {
        let login = Url::parse(LOGIN).expect("static URL");
        let join = |path: &str| login.join(path).expect("static URL");
        Self {
            client_id: client_id.into(),
            authorization_endpoint: join("common/oauth2/v2.0/authorize"),
            token_endpoint: join("common/oauth2/v2.0/token"),
            admin_consent_endpoint: join("organizations/v2.0/adminconsent"),
            graph: Url::parse(GRAPH).expect("static URL"),
        }
    }

    /// The registration this build of Kastell uses, if it has one.
    pub fn configured() -> Option<Self> {
        let id = std::env::var("KASTELL_MICROSOFT_CLIENT_ID")
            .ok()
            .or(option_env!("KASTELL_MICROSOFT_CLIENT_ID").map(str::to_owned))
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())?;
        Some(Self::new(id))
    }

    /// How a Microsoft account signs in: tokens refreshed at Microsoft.
    /// Microsoft has no revocation endpoint for public clients.
    pub fn auth(&self) -> AuthMethod {
        AuthMethod::OAuth {
            client_id: self.client_id.clone(),
            token_endpoint: self.token_endpoint.clone(),
            revocation_endpoint: None,
            client_secret: None,
        }
    }

    /// The server of a Microsoft account.
    pub fn server(&self) -> Server {
        Server::Graph { api: self.graph.clone() }
    }

    /// The page to send an admin of an organisation that does not let its
    /// users allow apps themselves.
    pub fn admin_consent_url(&self) -> Url {
        let mut url = self.admin_consent_endpoint.clone();
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("scope", "https://graph.microsoft.com/.default")
            .append_pair("redirect_uri", "http://localhost");
        url
    }
}

/// Whether a sign-in error from Microsoft means that an admin of the
/// organisation has to allow Kastell first: AADSTS65001 (no consent yet,
/// and the user may not give it), AADSTS90094 (admin consent required)
/// and AADSTS90095 (admin approval workflow).
pub fn needs_admin_consent(message: &str) -> bool {
    ["AADSTS65001", "AADSTS90094", "AADSTS90095"].iter().any(|code| message.contains(code))
}

/// Whether the address is one of Microsoft's own consumer domains
/// (Outlook.com, Hotmail, Live, MSN). Microsoft 365 domains of companies
/// show up by their MX records instead (see [`crate::discovery`]).
pub fn is_microsoft_address(email: &EmailAddress) -> bool {
    let domain = email.domain();
    let first = domain.split('.').next().unwrap_or_default();
    matches!(first, "outlook" | "hotmail" | "live" | "windowslive")
        || matches!(domain, "msn.com" | "passport.com" | "passport.net")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_use_the_common_authority() {
        let microsoft = MicrosoftOAuth::new("app-1");
        assert_eq!(
            microsoft.authorization_endpoint.as_str(),
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
        );
        assert_eq!(microsoft.token_endpoint.as_str(), "https://login.microsoftonline.com/common/oauth2/v2.0/token");
        assert_eq!(microsoft.server(), Server::Graph { api: Url::parse("https://graph.microsoft.com/v1.0/").unwrap() });
        let AuthMethod::OAuth { client_id, client_secret, revocation_endpoint, .. } = microsoft.auth() else {
            panic!("OAuth expected")
        };
        assert_eq!(client_id, "app-1");
        assert!(client_secret.is_none() && revocation_endpoint.is_none(), "a public client has no secret");
    }

    #[test]
    fn admin_consent_link_names_the_app() {
        let url = MicrosoftOAuth::new("app-1").admin_consent_url();
        assert!(url.as_str().starts_with("https://login.microsoftonline.com/organizations/v2.0/adminconsent?"));
        assert!(url.query_pairs().any(|(k, v)| k == "client_id" && v == "app-1"));
        assert!(needs_admin_consent("access_denied: AADSTS65001: The user or administrator has not consented"));
        assert!(needs_admin_consent("AADSTS90094: Admin consent is required"));
        assert!(!needs_admin_consent("access_denied: AADSTS65004: User declined to consent"));
    }

    #[test]
    fn recognises_microsoft_consumer_addresses() {
        let is = |address: &str| is_microsoft_address(&EmailAddress::parse(address).unwrap());
        assert!(is("ada@outlook.com") && is("ada@outlook.de") && is("ada@hotmail.co.uk"));
        assert!(is("ada@live.com") && is("ada@msn.com"));
        assert!(!is("ada@example.org") && !is("ada@gmail.com") && !is("ada@outlookfan.org"));
    }
}
