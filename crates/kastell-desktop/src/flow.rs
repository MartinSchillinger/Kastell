//! The "Add account" dialog as a plain state machine, free of any UI code,
//! so every transition can be unit-tested.

use kastell_core::account::{Account, EmailAddress};
use kastell_core::discovery::{Discovery, Found, SignIn, parse_server_input};
use kastell_core::mail_settings::{self, ImapSettings};
use kastell_core::oauth::ServerMetadata;
use url::Url;

/// Whether IMAP accounts can be added. They are still being built (0.6.0),
/// so releases before that keep them hidden unless the environment variable
/// `KASTELL_EXPERIMENTAL_IMAP` is set, or a test turns them on.
pub fn imap_enabled() -> bool {
    IMAP.load(std::sync::atomic::Ordering::Relaxed) || std::env::var_os("KASTELL_EXPERIMENTAL_IMAP").is_some()
}

/// Turns IMAP accounts on for this process (tests).
pub fn enable_imap() {
    IMAP.store(true, std::sync::atomic::Ordering::Relaxed);
}

static IMAP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An error shown in the dialog. Each maps to a translation key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowError {
    InvalidEmail,
    InvalidServer,
    ServerNotFound { domain: String },
    Unauthorized,
    Other(String),
}

impl FlowError {
    pub fn translation_key(&self) -> &'static str {
        match self {
            Self::InvalidEmail => "error-invalid-email",
            Self::InvalidServer => "error-invalid-server",
            Self::ServerNotFound { .. } => "error-server-not-found",
            Self::Unauthorized => "error-unauthorized",
            Self::Other(_) => "error-generic",
        }
    }

    pub fn from_core(error: &kastell_core::Error, email: &EmailAddress) -> Self {
        match error {
            kastell_core::Error::Unauthorized => Self::Unauthorized,
            kastell_core::Error::ServerNotFound(_) => Self::ServerNotFound { domain: email.domain().to_owned() },
            other => Self::Other(other.to_string()),
        }
    }
}

/// Where the dialog is.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a single value per dialog")]
pub enum Step {
    /// Asking for the email address.
    Email { error: Option<FlowError> },
    /// Looking for the server.
    Discovering { email: EmailAddress },
    /// Automatic discovery failed: asking for the server address.
    Manual { email: EmailAddress, error: Option<FlowError> },
    /// Asking for the IMAP and SMTP servers instead.
    ManualImap { email: EmailAddress, error: Option<FlowError> },
    /// The server offers OAuth: the browser sign-in is the main action.
    ChooseSignIn { email: EmailAddress, discovery: Discovery, metadata: ServerMetadata },
    /// Asking for username and password.
    Password { email: EmailAddress, server: Found, error: Option<FlowError> },
    /// The browser is open; waiting for the redirect.
    WaitingForBrowser { email: EmailAddress, discovery: Discovery },
    /// Checking the password with the server.
    SigningIn { email: EmailAddress, server: Found },
    /// The account was added.
    Done { account: Account },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddAccountFlow {
    step: Step,
}

impl Default for AddAccountFlow {
    fn default() -> Self {
        Self { step: Step::Email { error: None } }
    }
}

impl AddAccountFlow {
    pub fn step(&self) -> &Step {
        &self.step
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.step, Step::Discovering { .. } | Step::WaitingForBrowser { .. } | Step::SigningIn { .. })
    }

    /// The user entered an email address. Returns it if discovery should start.
    pub fn submit_email(&mut self, input: &str) -> Option<EmailAddress> {
        match EmailAddress::parse(input) {
            Ok(email) => {
                self.step = Step::Discovering { email: email.clone() };
                Some(email)
            }
            Err(_) => {
                self.step = Step::Email { error: Some(FlowError::InvalidEmail) };
                None
            }
        }
    }

    /// The user entered a server address after automatic discovery failed.
    /// Returns the URL to probe.
    pub fn submit_server(&mut self, input: &str) -> Option<Url> {
        let Step::Manual { email, .. } = &self.step else { return None };
        let email = email.clone();
        match parse_server_input(input) {
            Ok(url) if url.host_str().is_some_and(|h| !h.is_empty()) => {
                self.step = Step::Discovering { email };
                Some(url)
            }
            _ => {
                self.step = Step::Manual { email, error: Some(FlowError::InvalidServer) };
                None
            }
        }
    }

    /// Discovery (automatic or manual) finished.
    pub fn discovery_finished(&mut self, result: Result<Found, kastell_core::Error>) {
        let Step::Discovering { email } = &self.step else { return };
        let email = email.clone();
        self.step = match result {
            Ok(Found::Jmap(discovery)) => match discovery.sign_in_options().into_iter().next() {
                Some(SignIn::OAuth(metadata)) => Step::ChooseSignIn { email, discovery, metadata: *metadata },
                _ => Step::Password { email, server: Found::Jmap(discovery), error: None },
            },
            Ok(server @ Found::Imap(_)) if imap_enabled() => Step::Password { email, server, error: None },
            Ok(Found::Imap(_)) => {
                Step::Manual { error: Some(FlowError::ServerNotFound { domain: email.domain().to_owned() }), email }
            }
            Err(error) => Step::Manual { error: Some(FlowError::from_core(&error, &email)), email },
        };
    }

    /// The user wants to enter IMAP and SMTP servers instead of a JMAP
    /// server.
    pub fn enter_imap(&mut self) {
        if !imap_enabled() {
            return;
        }
        if let Step::Manual { email, .. } = &self.step {
            self.step = Step::ManualImap { email: email.clone(), error: None };
        }
    }

    /// The user entered IMAP and SMTP servers. Whether they work shows at
    /// sign-in.
    pub fn submit_imap(&mut self, imap: &str, smtp: &str) {
        let Step::ManualImap { email, .. } = &self.step else { return };
        let email = email.clone();
        self.step = match mail_settings::from_input(imap, smtp) {
            Some(server) => {
                let settings = ImapSettings { server, username: email.to_string(), hint: None };
                Step::Password { email, server: Found::Imap(settings), error: None }
            }
            None => Step::ManualImap { email, error: Some(FlowError::InvalidServer) },
        };
    }

    /// The user prefers a password over OAuth.
    pub fn use_password(&mut self) {
        if let Step::ChooseSignIn { email, discovery, .. } = &self.step {
            self.step = Step::Password { email: email.clone(), server: Found::Jmap(discovery.clone()), error: None };
        }
    }

    /// The user starts the browser sign-in. Returns what the core needs.
    pub fn start_oauth(&mut self) -> Option<(EmailAddress, Discovery, ServerMetadata)> {
        let Step::ChooseSignIn { email, discovery, metadata } = &self.step else { return None };
        let started = (email.clone(), discovery.clone(), metadata.clone());
        self.step = Step::WaitingForBrowser { email: email.clone(), discovery: discovery.clone() };
        Some(started)
    }

    /// The user submits username and password.
    pub fn start_password_sign_in(&mut self) -> Option<(EmailAddress, Found)> {
        let Step::Password { email, server, .. } = &self.step else { return None };
        let started = (email.clone(), server.clone());
        self.step = Step::SigningIn { email: email.clone(), server: server.clone() };
        Some(started)
    }

    /// Password or OAuth sign-in finished.
    pub fn sign_in_finished(&mut self, result: Result<Account, kastell_core::Error>) {
        let (email, server) = match &self.step {
            Step::SigningIn { email, server } => (email.clone(), server.clone()),
            Step::WaitingForBrowser { email, discovery } => (email.clone(), Found::Jmap(discovery.clone())),
            _ => return,
        };
        self.step = match result {
            Ok(account) => Step::Done { account },
            // After any failure the password form is the safe way forward;
            // OAuth can be retried with "Back".
            Err(error) => Step::Password { error: Some(FlowError::from_core(&error, &email)), email, server },
        };
    }

    /// One step back. From the first step there is nowhere to go.
    pub fn back(&mut self) {
        self.step = match &self.step {
            Step::Manual { .. } | Step::ChooseSignIn { .. } => Step::Email { error: None },
            Step::ManualImap { email, .. } => Step::Manual { email: email.clone(), error: None },
            Step::Password { email, server: Found::Jmap(discovery), .. } => {
                match discovery.sign_in_options().into_iter().next() {
                    Some(SignIn::OAuth(metadata)) => {
                        Step::ChooseSignIn { email: email.clone(), discovery: discovery.clone(), metadata: *metadata }
                    }
                    _ => Step::Email { error: None },
                }
            }
            Step::Password { .. } => Step::Email { error: None },
            other => other.clone(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kastell_core::account::AuthMethod;

    fn metadata() -> ServerMetadata {
        serde_json::from_value(serde_json::json!({
            "authorization_endpoint": "https://mail.example.org/login",
            "token_endpoint": "https://mail.example.org/auth/token",
            "code_challenge_methods_supported": ["S256"]
        }))
        .unwrap()
    }

    fn discovery(oauth: bool) -> Discovery {
        Discovery {
            session_url: Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            capabilities: vec![],
            oauth: oauth.then(metadata),
        }
    }

    fn account() -> Account {
        Account::new(
            EmailAddress::parse("martin@example.org").unwrap(),
            discovery(false).session_url,
            AuthMethod::Password { username: "martin".into() },
        )
    }

    #[test]
    fn invalid_email_stays_on_first_step() {
        let mut flow = AddAccountFlow::default();
        assert_eq!(flow.submit_email("kein-at-zeichen"), None);
        assert_eq!(flow.step(), &Step::Email { error: Some(FlowError::InvalidEmail) });
    }

    #[test]
    fn oauth_is_offered_first_when_available() {
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("martin@example.org").unwrap();
        assert!(flow.is_busy());
        flow.discovery_finished(Ok(Found::Jmap(discovery(true))));
        assert!(matches!(flow.step(), Step::ChooseSignIn { .. }));

        let (started_email, _, metadata) = flow.start_oauth().unwrap();
        assert_eq!(started_email, email);
        assert_eq!(metadata, self::metadata());
        assert!(matches!(flow.step(), Step::WaitingForBrowser { .. }));

        let account = account();
        flow.sign_in_finished(Ok(account.clone()));
        assert_eq!(flow.step(), &Step::Done { account });
    }

    #[test]
    fn password_is_used_without_oauth() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        flow.discovery_finished(Ok(Found::Jmap(discovery(false))));
        assert!(matches!(flow.step(), Step::Password { error: None, .. }));
        assert!(flow.start_oauth().is_none(), "OAuth cannot start without metadata");
        assert!(flow.start_password_sign_in().is_some());
        flow.sign_in_finished(Err(kastell_core::Error::Unauthorized));
        assert!(matches!(flow.step(), Step::Password { error: Some(FlowError::Unauthorized), .. }));
    }

    #[test]
    fn user_can_choose_password_and_go_back_to_oauth() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        flow.discovery_finished(Ok(Found::Jmap(discovery(true))));
        flow.use_password();
        assert!(matches!(flow.step(), Step::Password { .. }));
        flow.back();
        assert!(matches!(flow.step(), Step::ChooseSignIn { .. }));
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn failed_discovery_asks_for_server_and_retries() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        flow.discovery_finished(Err(kastell_core::Error::ServerNotFound("martin@example.org".into())));
        assert!(matches!(
            flow.step(),
            Step::Manual { error: Some(FlowError::ServerNotFound { domain }), .. } if domain == "example.org"
        ));

        assert_eq!(flow.submit_server("https://"), None);
        assert!(matches!(flow.step(), Step::Manual { error: Some(FlowError::InvalidServer), .. }));

        let url = flow.submit_server("mail.example.org").unwrap();
        assert_eq!(url.as_str(), "https://mail.example.org/");
        flow.discovery_finished(Ok(Found::Jmap(discovery(false))));
        assert!(matches!(flow.step(), Step::Password { .. }));
    }

    #[test]
    fn imap_servers_go_straight_to_the_password() {
        enable_imap();
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("ada@gmail.com").unwrap();
        let settings = mail_settings::known_provider(&email).unwrap();
        flow.discovery_finished(Ok(Found::Imap(settings.clone())));
        assert_eq!(flow.step(), &Step::Password { email: email.clone(), server: Found::Imap(settings), error: None });
        let (_, server) = flow.start_password_sign_in().unwrap();
        assert!(matches!(server, Found::Imap(_)));
        flow.sign_in_finished(Err(kastell_core::Error::Unauthorized));
        assert!(matches!(flow.step(), Step::Password { server: Found::Imap(_), error: Some(_), .. }));
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn imap_servers_can_be_typed_in() {
        enable_imap();
        let mut flow = AddAccountFlow::default();
        flow.submit_email("ada@example.org");
        flow.discovery_finished(Err(kastell_core::Error::ServerNotFound("ada@example.org".into())));
        flow.enter_imap();
        flow.submit_imap("", "smtp.example.org");
        assert!(matches!(flow.step(), Step::ManualImap { error: Some(FlowError::InvalidServer), .. }));
        flow.submit_imap("imap.example.org", "smtp.example.org:587");
        let Step::Password { server: Found::Imap(settings), .. } = flow.step() else { panic!("{:?}", flow.step()) };
        assert_eq!(settings.host(), "imap.example.org");
        assert_eq!(settings.username, "ada@example.org");
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn stray_events_are_ignored() {
        let mut flow = AddAccountFlow::default();
        flow.discovery_finished(Ok(Found::Jmap(discovery(true))));
        flow.sign_in_finished(Ok(account()));
        flow.use_password();
        assert_eq!(flow.submit_server("x.org"), None);
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn every_error_has_a_translation() {
        let i18n = crate::i18n::I18n::new("de");
        for error in [
            FlowError::InvalidEmail,
            FlowError::InvalidServer,
            FlowError::ServerNotFound { domain: "x".into() },
            FlowError::Unauthorized,
            FlowError::Other("x".into()),
        ] {
            let key = error.translation_key();
            assert_ne!(i18n.t_args(key, &[("domain", "x"), ("details", "y")]), key);
        }
    }
}
