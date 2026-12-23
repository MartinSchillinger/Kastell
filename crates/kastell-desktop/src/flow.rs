//! The "Add account" dialog as a plain state machine, free of any UI code,
//! so every transition can be unit-tested.

use kastell_core::account::{Account, DavServers, EmailAddress, Endpoint, ImapServers, Security};
use kastell_core::discovery::{Discovery, Found, Hosting, Offer, Probe, ServiceReport, SignIn, parse_server_input};
use kastell_core::mail_settings::{self, ImapSettings};
use kastell_core::oauth::ServerMetadata;
use kastell_core::provider::Provider;
use url::Url;

/// An error shown in the dialog. Each maps to a translation key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowError {
    InvalidEmail,
    InvalidServer,
    ServerNotFound {
        domain: String,
    },
    Unauthorized,
    /// Two-factor authentication is on: an app password is needed.
    SecondFactor,
    /// The organisation of a Microsoft account lets only its admins allow
    /// apps; `url` is the page to send them.
    AdminConsent {
        url: String,
    },
    /// This build of Kastell has no Microsoft app registration.
    MicrosoftUnavailable,
    Other(String),
}

impl FlowError {
    pub fn translation_key(&self) -> &'static str {
        match self {
            Self::InvalidEmail => "error-invalid-email",
            Self::InvalidServer => "error-invalid-server",
            Self::ServerNotFound { .. } => "error-server-not-found",
            Self::Unauthorized => "error-unauthorized",
            Self::SecondFactor => "error-second-factor",
            Self::AdminConsent { .. } => "error-admin-consent",
            Self::MicrosoftUnavailable => "error-microsoft-unavailable",
            Self::Other(_) => "error-generic",
        }
    }

    pub fn from_core(error: &kastell_core::Error, email: &EmailAddress) -> Self {
        match error {
            kastell_core::Error::Unauthorized => Self::Unauthorized,
            kastell_core::Error::SecondFactorRequired => Self::SecondFactor,
            kastell_core::Error::ServerNotFound(_) => Self::ServerNotFound { domain: email.domain().to_owned() },
            kastell_core::Error::AdminConsentRequired { url } => Self::AdminConsent { url: url.clone() },
            other => Self::Other(other.to_string()),
        }
    }
}

/// The kinds of account on the first page of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountKind {
    /// Find out from the address.
    #[default]
    Automatic,
    Jmap,
    Imap,
    Google,
    /// Microsoft 365 and Outlook.com over Microsoft Graph.
    Microsoft,
    /// Only calendars (CalDAV) and contacts (CardDAV), no mail. Listed
    /// under "Advanced".
    Dav,
}

impl AccountKind {
    pub const ALL: [AccountKind; 5] =
        [AccountKind::Automatic, AccountKind::Jmap, AccountKind::Imap, AccountKind::Google, AccountKind::Microsoft];
    /// The kinds behind "Advanced".
    pub const ADVANCED: [AccountKind; 1] = [AccountKind::Dav];

    pub fn id(self) -> &'static str {
        match self {
            AccountKind::Automatic => "automatic",
            AccountKind::Jmap => "jmap",
            AccountKind::Imap => "imap",
            AccountKind::Google => "google",
            AccountKind::Microsoft => "microsoft",
            AccountKind::Dav => "dav",
        }
    }

    /// Whether the kind can be chosen today.
    pub fn is_available(self) -> bool {
        true
    }
}

/// The IMAP and SMTP servers as typed into the manual form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFields {
    pub imap_host: String,
    pub imap_port: String,
    pub imap_security: Security,
    pub smtp_host: String,
    pub smtp_port: String,
    pub smtp_security: Security,
}

impl Default for ServerFields {
    fn default() -> Self {
        Self {
            imap_host: String::new(),
            imap_port: String::new(),
            imap_security: Security::Tls,
            smtp_host: String::new(),
            smtp_port: String::new(),
            smtp_security: Security::Tls,
        }
    }
}

impl ServerFields {
    /// The fields for servers found before, to change them.
    pub fn of(server: &ImapServers) -> Self {
        let ImapServers { imap, smtp } = server;
        Self {
            imap_host: imap.host.clone(),
            imap_port: imap.port.to_string(),
            imap_security: imap.security,
            smtp_host: smtp.host.clone(),
            smtp_port: smtp.port.to_string(),
            smtp_security: smtp.security,
        }
    }

    /// The servers, if every field is valid. An empty port means the usual
    /// one for the chosen security.
    pub fn server(&self) -> Option<ImapServers> {
        let imap = mail_settings::endpoint_from_fields(&self.imap_host, &self.imap_port, self.imap_security, 993, 143)?;
        let smtp = mail_settings::endpoint_from_fields(&self.smtp_host, &self.smtp_port, self.smtp_security, 465, 587)?;
        Some(ImapServers { imap, smtp })
    }
}

/// Where the dialog is.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a single value per dialog")]
pub enum Step {
    /// Asking for the kind of account and the email address.
    Email { error: Option<FlowError> },
    /// Looking for servers; the sources that have answered so far.
    Discovering { email: EmailAddress, answered: Vec<(Probe, bool)> },
    /// Several ways to connect were found: the user picks one.
    ChooseProtocol { email: EmailAddress, offers: Vec<Offer>, selected: usize },
    /// Asking for the JMAP server address.
    Manual { email: EmailAddress, error: Option<FlowError> },
    /// Asking for the IMAP and SMTP servers.
    ManualImap { email: EmailAddress, error: Option<FlowError> },
    /// Asking for the CalDAV and CardDAV servers and the sign-in of an
    /// account without mail; the dialog fills in what the search found.
    Dav { email: EmailAddress, error: Option<FlowError> },
    /// Checking the calendar and contact servers.
    SigningInDav { email: EmailAddress, servers: DavServers },
    /// A Microsoft account: "Sign in with Microsoft" in the browser.
    Microsoft { email: EmailAddress, error: Option<FlowError> },
    /// The browser is open for the Microsoft sign-in.
    WaitingForMicrosoft { email: EmailAddress },
    /// The server offers OAuth: the browser sign-in is the main action.
    ChooseSignIn { email: EmailAddress, discovery: Discovery, metadata: ServerMetadata },
    /// Asking for username and password.
    Password { email: EmailAddress, server: Found, error: Option<FlowError> },
    /// The browser is open; waiting for the redirect.
    WaitingForBrowser { email: EmailAddress, discovery: Discovery },
    /// Checking the password with the server.
    SigningIn { email: EmailAddress, server: Found },
    /// Signed in: what works, the account's name and how often to check.
    Summary { account: Account },
    /// The account was added.
    Done { account: Account },
}

impl Step {
    /// The address being added, once there is one.
    pub fn email(&self) -> Option<&EmailAddress> {
        match self {
            Step::Email { .. } => None,
            Step::Discovering { email, .. }
            | Step::ChooseProtocol { email, .. }
            | Step::Manual { email, .. }
            | Step::ManualImap { email, .. }
            | Step::Dav { email, .. }
            | Step::SigningInDav { email, .. }
            | Step::ChooseSignIn { email, .. }
            | Step::Password { email, .. }
            | Step::WaitingForBrowser { email, .. }
            | Step::Microsoft { email, .. }
            | Step::WaitingForMicrosoft { email }
            | Step::SigningIn { email, .. } => Some(email),
            Step::Summary { account } | Step::Done { account } => Some(&account.email),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddAccountFlow {
    step: Step,
    kind: AccountKind,
    /// What the last search found, for going back to the choice and for
    /// the extra servers saved with the account.
    report: Option<ServiceReport>,
}

impl Default for Step {
    fn default() -> Self {
        Step::Email { error: None }
    }
}

impl AddAccountFlow {
    pub fn step(&self) -> &Step {
        &self.step
    }

    pub fn kind(&self) -> AccountKind {
        self.kind
    }

    pub fn report(&self) -> Option<&ServiceReport> {
        self.report.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.step,
            Step::Discovering { .. }
                | Step::WaitingForBrowser { .. }
                | Step::WaitingForMicrosoft { .. }
                | Step::SigningIn { .. }
                | Step::SigningInDav { .. }
        )
    }

    /// The user picked a kind of account on the first page.
    pub fn choose_kind(&mut self, kind: AccountKind) {
        if matches!(self.step, Step::Email { .. }) && kind.is_available() {
            self.kind = kind;
        }
    }

    /// The user entered an email address. Returns it if discovery should start.
    pub fn submit_email(&mut self, input: &str) -> Option<EmailAddress> {
        match EmailAddress::parse(input) {
            Ok(email) => {
                self.report = None;
                self.step = Step::Discovering { email: email.clone(), answered: Vec::new() };
                Some(email)
            }
            Err(_) => {
                self.step = Step::Email { error: Some(FlowError::InvalidEmail) };
                None
            }
        }
    }

    /// A source of the search has answered.
    pub fn probe_answered(&mut self, probe: Probe, found: bool) {
        if let Step::Discovering { answered, .. } = &mut self.step
            && !answered.iter().any(|(p, _)| *p == probe)
        {
            answered.push((probe, found));
        }
    }

    /// The search for the address's servers ended. With one way to
    /// connect, the dialog goes straight to signing in; with several, the
    /// user chooses; with none, the servers are asked for.
    pub fn survey_finished(&mut self, report: ServiceReport) {
        let Step::Discovering { email, .. } = &self.step else { return };
        let email = email.clone();
        if self.kind == AccountKind::Dav {
            self.report = Some(report);
            self.step = Step::Dav { email, error: None };
            return;
        }
        let offers: Vec<Offer> = match self.kind {
            AccountKind::Automatic => report.offers(),
            AccountKind::Jmap => report.jmap.clone().map(Offer::Jmap).into_iter().collect(),
            AccountKind::Imap => report.imap.clone().map(Offer::Imap).into_iter().collect(),
            AccountKind::Google => {
                let google = match (&report.imap, report.hosting) {
                    (Some(settings), Some(Hosting::Google)) => Some(settings.clone()),
                    _ => Some(mail_settings::google_hosted(&email)),
                };
                google.map(Offer::Imap).into_iter().collect()
            }
            AccountKind::Microsoft => vec![Offer::Microsoft],
            AccountKind::Dav => unreachable!("handled above"),
        };
        self.report = Some(report);
        let available: Vec<&Offer> = offers.iter().filter(|o| o.is_available()).collect();
        self.step = match (available.as_slice(), offers.len()) {
            ([Offer::Microsoft], 1) => Step::Microsoft { email, error: None },
            ([only], 1) => self.sign_in_step(email, only.found().expect("available")),
            (_, 0) => {
                let error = Some(FlowError::ServerNotFound { domain: email.domain().to_owned() });
                match self.kind {
                    AccountKind::Imap | AccountKind::Google => Step::ManualImap { email, error },
                    _ => Step::Manual { email, error },
                }
            }
            _ => {
                let selected = offers.iter().position(Offer::is_available).unwrap_or(0);
                Step::ChooseProtocol { email, offers, selected }
            }
        };
    }

    fn sign_in_step(&self, email: EmailAddress, server: Found) -> Step {
        match server {
            Found::Jmap(discovery) => match discovery.sign_in_options().into_iter().next() {
                Some(SignIn::OAuth(metadata)) => Step::ChooseSignIn { email, discovery, metadata: *metadata },
                _ => Step::Password { email, server: Found::Jmap(discovery), error: None },
            },
            server @ Found::Imap(_) => Step::Password { email, server, error: None },
        }
    }

    /// The user marks one of the offers.
    pub fn select_offer(&mut self, index: usize) {
        if let Step::ChooseProtocol { offers, selected, .. } = &mut self.step
            && offers.get(index).is_some_and(Offer::is_available)
        {
            *selected = index;
        }
    }

    /// The user goes on with the marked offer.
    pub fn use_selected_offer(&mut self) {
        let Step::ChooseProtocol { email, offers, selected } = &self.step else { return };
        if matches!(offers.get(*selected), Some(Offer::Microsoft)) {
            self.step = Step::Microsoft { email: email.clone(), error: None };
            return;
        }
        let Some(found) = offers.get(*selected).and_then(Offer::found) else { return };
        self.step = self.sign_in_step(email.clone(), found);
    }

    /// The servers on the way to signing in, to change them by hand.
    pub fn current_server(&self) -> Option<Found> {
        match &self.step {
            Step::ChooseProtocol { offers, selected, .. } => offers.get(*selected).and_then(Offer::found),
            Step::Password { server, .. } | Step::SigningIn { server, .. } => Some(server.clone()),
            Step::ChooseSignIn { discovery, .. } => Some(Found::Jmap(discovery.clone())),
            _ => None,
        }
    }

    /// The provider whose needs the dialog explains now: before signing in,
    /// after it refused the sign-in, or when it has no server to find.
    pub fn provider(&self) -> Option<Provider> {
        match &self.step {
            Step::Password { server: Found::Imap(settings), .. } => Provider::of_imap_host(settings.host()),
            Step::Manual { email, error: Some(FlowError::ServerNotFound { .. }) }
            | Step::ManualImap { email, error: Some(FlowError::ServerNotFound { .. }) } => {
                Provider::without_server(email)
            }
            _ => None,
        }
    }

    /// The user wants to change the servers by hand: the form for the
    /// protocol on the way, which the dialog fills with
    /// [`Self::current_server`].
    pub fn edit_servers(&mut self) {
        let email = match &self.step {
            Step::ChooseProtocol { email, .. }
            | Step::Password { email, .. }
            | Step::ChooseSignIn { email, .. }
            | Step::Manual { email, .. } => email.clone(),
            _ => return,
        };
        self.step = match self.current_server() {
            Some(Found::Jmap(_)) => Step::Manual { email, error: None },
            _ => Step::ManualImap { email, error: None },
        };
    }

    /// The user entered a server address after automatic discovery failed.
    /// Returns the URL to probe.
    pub fn submit_server(&mut self, input: &str) -> Option<Url> {
        let Step::Manual { email, .. } = &self.step else { return None };
        let email = email.clone();
        match parse_server_input(input) {
            Ok(url) if url.host_str().is_some_and(|h| !h.is_empty()) => {
                self.step = Step::Discovering { email, answered: Vec::new() };
                Some(url)
            }
            _ => {
                self.step = Step::Manual { email, error: Some(FlowError::InvalidServer) };
                None
            }
        }
    }

    /// Checking a JMAP server typed in by hand finished.
    pub fn discovery_finished(&mut self, result: Result<Found, kastell_core::Error>) {
        let Step::Discovering { email, .. } = &self.step else { return };
        let email = email.clone();
        self.step = match result {
            Ok(found) => self.sign_in_step(email, found),
            Err(error) => Step::Manual { error: Some(FlowError::from_core(&error, &email)), email },
        };
    }

    /// The user wants to enter IMAP and SMTP servers instead of a JMAP
    /// server.
    pub fn enter_imap(&mut self) {
        if let Step::Manual { email, .. } = &self.step {
            self.step = Step::ManualImap { email: email.clone(), error: None };
        }
    }

    /// The user entered IMAP and SMTP servers. Whether they work shows at
    /// sign-in.
    pub fn submit_imap(&mut self, fields: &ServerFields) {
        let Step::ManualImap { email, .. } = &self.step else { return };
        let email = email.clone();
        self.step = match fields.server() {
            Some(server) => {
                let settings = ImapSettings { server, username: email.to_string() };
                Step::Password { email, server: Found::Imap(settings), error: None }
            }
            None => Step::ManualImap { email, error: Some(FlowError::InvalidServer) },
        };
    }

    /// The calendar and contact servers the search found, for the form.
    pub fn found_dav(&self) -> DavServers {
        let report = self.report.as_ref();
        DavServers {
            calendars: report.and_then(|r| r.caldav.clone()),
            contacts: report.and_then(|r| r.carddav.clone()),
        }
    }

    /// The user entered the servers of an account without mail. An empty
    /// field leaves calendars or contacts out, but one must be given.
    /// Returns what the core needs to sign in.
    pub fn submit_dav(&mut self, calendars: &str, contacts: &str) -> Option<(EmailAddress, DavServers)> {
        let Step::Dav { email, .. } = &self.step else { return None };
        let email = email.clone();
        let parse = |input: &str| match input.trim() {
            "" => Ok(None),
            text => parse_server_input(text).map(Some).map_err(|_| ()),
        };
        match (parse(calendars), parse(contacts)) {
            (Ok(calendars), Ok(contacts)) if calendars.is_some() || contacts.is_some() => {
                let servers = DavServers { calendars, contacts };
                self.step = Step::SigningInDav { email: email.clone(), servers: servers.clone() };
                Some((email, servers))
            }
            _ => {
                self.step = Step::Dav { email, error: Some(FlowError::InvalidServer) };
                None
            }
        }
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

    /// The user starts the Microsoft sign-in. Returns the address, or
    /// `None` (with an error shown) if this build has no Microsoft app.
    pub fn start_microsoft(&mut self, configured: bool) -> Option<EmailAddress> {
        let Step::Microsoft { email, .. } = &self.step else { return None };
        let email = email.clone();
        if !configured {
            self.step = Step::Microsoft { email, error: Some(FlowError::MicrosoftUnavailable) };
            return None;
        }
        self.step = Step::WaitingForMicrosoft { email: email.clone() };
        Some(email)
    }

    /// The user submits username and password.
    pub fn start_password_sign_in(&mut self) -> Option<(EmailAddress, Found)> {
        let Step::Password { email, server, .. } = &self.step else { return None };
        let started = (email.clone(), server.clone());
        self.step = Step::SigningIn { email: email.clone(), server: server.clone() };
        Some(started)
    }

    /// Password or OAuth sign-in finished. A new IMAP account takes the
    /// calendar, contacts and filter servers the search found.
    pub fn sign_in_finished(&mut self, result: Result<Account, kastell_core::Error>) {
        if let Step::SigningInDav { email, .. } = &self.step {
            self.step = match result {
                Ok(account) => Step::Summary { account },
                Err(error) => Step::Dav { error: Some(FlowError::from_core(&error, email)), email: email.clone() },
            };
            return;
        }
        if let Step::WaitingForMicrosoft { email } = &self.step {
            self.step = match result {
                Ok(account) => Step::Summary { account },
                Err(error) => {
                    Step::Microsoft { error: Some(FlowError::from_core(&error, email)), email: email.clone() }
                }
            };
            return;
        }
        let (email, server) = match &self.step {
            Step::SigningIn { email, server } => (email.clone(), server.clone()),
            Step::WaitingForBrowser { email, discovery } => (email.clone(), Found::Jmap(discovery.clone())),
            _ => return,
        };
        self.step = match result {
            Ok(mut account) => {
                if !account.is_jmap()
                    && let Some(report) = &self.report
                {
                    account.extra.caldav = report.caldav.clone();
                    account.extra.carddav = report.carddav.clone();
                    account.extra.sieve = report.sieve.clone();
                }
                Step::Summary { account }
            }
            // After any failure the password form is the safe way forward;
            // OAuth can be retried with "Back".
            Err(error) => Step::Password { error: Some(FlowError::from_core(&error, &email)), email, server },
        };
    }

    /// The user is done with the summary. Returns the account to save.
    pub fn finish(&mut self, display_name: &str, poll_minutes: u16) -> Option<Account> {
        let Step::Summary { account } = &self.step else { return None };
        let mut account = account.clone();
        let name = display_name.trim();
        account.display_name = if name.is_empty() { account.email.to_string() } else { name.to_owned() };
        account.sync.poll_minutes = poll_minutes;
        self.step = Step::Done { account: account.clone() };
        Some(account)
    }

    /// The step before a sign-in: the choice when there was one.
    fn before_sign_in(&self, email: &EmailAddress) -> Step {
        let offers = self.report.as_ref().map(ServiceReport::offers).unwrap_or_default();
        if self.kind == AccountKind::Automatic && offers.len() > 1 {
            let selected = offers.iter().position(Offer::is_available).unwrap_or(0);
            Step::ChooseProtocol { email: email.clone(), offers, selected }
        } else {
            Step::Email { error: None }
        }
    }

    /// One step back. From the first step there is nowhere to go.
    pub fn back(&mut self) {
        self.step = match &self.step {
            Step::ChooseProtocol { .. } | Step::Dav { .. } => Step::Email { error: None },
            Step::Manual { email, .. } | Step::ManualImap { email, .. } => self.before_sign_in(email),
            Step::ChooseSignIn { email, .. } | Step::Microsoft { email, .. } => self.before_sign_in(email),
            Step::Password { email, server: Found::Jmap(discovery), .. } => {
                match discovery.sign_in_options().into_iter().next() {
                    Some(SignIn::OAuth(metadata)) => {
                        Step::ChooseSignIn { email: email.clone(), discovery: discovery.clone(), metadata: *metadata }
                    }
                    _ => self.before_sign_in(email),
                }
            }
            Step::Password { email, .. } => self.before_sign_in(email),
            other => other.clone(),
        };
    }
}

/// The port and security shown in an empty manual form: what the
/// security setting implies.
pub fn default_port(security: Security, tls: u16, starttls: u16) -> u16 {
    match security {
        Security::Tls => tls,
        Security::StartTls => starttls,
    }
}

/// An endpoint for showing: `host:port`.
pub fn endpoint_label(endpoint: &Endpoint) -> String {
    format!("{}:{}", endpoint.host, endpoint.port)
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

    fn jmap_report(oauth: bool) -> ServiceReport {
        ServiceReport { jmap: Some(discovery(oauth)), ..ServiceReport::default() }
    }

    fn imap_settings(email: &str) -> ImapSettings {
        mail_settings::google_hosted(&EmailAddress::parse(email).unwrap())
    }

    fn account() -> Account {
        Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            discovery(false).session_url,
            AuthMethod::Password { username: "martin".into() },
        )
    }

    fn fields(imap: &str, smtp: &str, smtp_port: &str) -> ServerFields {
        ServerFields {
            imap_host: imap.into(),
            smtp_host: smtp.into(),
            smtp_port: smtp_port.into(),
            smtp_security: Security::StartTls,
            ..ServerFields::default()
        }
    }

    #[test]
    fn invalid_email_stays_on_first_step() {
        let mut flow = AddAccountFlow::default();
        assert_eq!(flow.submit_email("kein-at-zeichen"), None);
        assert_eq!(flow.step(), &Step::Email { error: Some(FlowError::InvalidEmail) });
    }

    #[test]
    fn a_single_offer_goes_straight_to_signing_in() {
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("martin@example.org").unwrap();
        assert!(flow.is_busy());
        flow.probe_answered(Probe::Jmap, true);
        flow.probe_answered(Probe::Jmap, true);
        assert!(matches!(flow.step(), Step::Discovering { answered, .. } if answered.len() == 1));
        flow.survey_finished(jmap_report(true));
        assert!(matches!(flow.step(), Step::ChooseSignIn { .. }));

        let (started_email, _, metadata) = flow.start_oauth().unwrap();
        assert_eq!(started_email, email);
        assert_eq!(metadata, self::metadata());
        assert!(matches!(flow.step(), Step::WaitingForBrowser { .. }));

        let account = account();
        flow.sign_in_finished(Ok(account.clone()));
        assert_eq!(flow.step(), &Step::Summary { account: account.clone() });
        let finished = flow.finish("  Arbeit ", 5).unwrap();
        assert_eq!(finished.display_name, "Arbeit");
        assert_eq!(finished.sync.poll_minutes, 5);
        assert_eq!(flow.step(), &Step::Done { account: finished });
    }

    #[test]
    fn calendar_and_contact_accounts_ask_for_their_servers() {
        let mut flow = AddAccountFlow::default();
        flow.choose_kind(AccountKind::Dav);
        let email = flow.submit_email("martin@example.org").unwrap();
        let mut report = jmap_report(false);
        report.caldav = Some(Url::parse("https://dav.example.org/.well-known/caldav").unwrap());
        flow.survey_finished(report);
        assert_eq!(flow.step(), &Step::Dav { email: email.clone(), error: None }, "never the mail offers");
        assert_eq!(flow.found_dav().calendars.unwrap().as_str(), "https://dav.example.org/.well-known/caldav");
        assert_eq!(flow.found_dav().contacts, None);

        assert_eq!(flow.submit_dav("", " "), None, "one server is needed");
        assert_eq!(flow.step(), &Step::Dav { email: email.clone(), error: Some(FlowError::InvalidServer) });
        let (_, servers) = flow.submit_dav("", "cloud.example.org/remote.php/dav").unwrap();
        assert_eq!(servers.calendars, None);
        assert_eq!(servers.contacts.unwrap().as_str(), "https://cloud.example.org/remote.php/dav");
        assert!(flow.is_busy());

        flow.sign_in_finished(Err(kastell_core::Error::Unauthorized));
        assert_eq!(flow.step(), &Step::Dav { email: email.clone(), error: Some(FlowError::Unauthorized) });
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn several_offers_are_offered_for_choice() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        let mut report = jmap_report(false);
        report.imap = Some(imap_settings("martin@example.org"));
        report.caldav = Some(Url::parse("https://dav.example.org/.well-known/caldav").unwrap());
        flow.survey_finished(report);
        let Step::ChooseProtocol { offers, selected, .. } = flow.step() else { panic!("{:?}", flow.step()) };
        assert_eq!((offers.len(), *selected), (2, 0), "JMAP comes first and is marked");

        flow.select_offer(1);
        flow.use_selected_offer();
        assert!(matches!(flow.step(), Step::Password { server: Found::Imap(_), .. }));
        flow.back();
        assert!(matches!(flow.step(), Step::ChooseProtocol { .. }), "back to the choice");
        flow.select_offer(1);
        flow.use_selected_offer();
        flow.start_password_sign_in().unwrap();
        let mut imap = account();
        imap.server = kastell_core::account::Server::Imap(imap_settings("martin@example.org").server);
        flow.sign_in_finished(Ok(imap));
        let Step::Summary { account } = flow.step() else { panic!() };
        assert_eq!(account.extra.caldav.as_ref().unwrap().host_str(), Some("dav.example.org"));
    }

    #[test]
    fn offers_that_cannot_be_used_are_not_chosen() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("ada@firma.de");
        flow.survey_finished(ServiceReport { pop3: true, ..ServiceReport::default() });
        let Step::ChooseProtocol { offers, .. } = flow.step() else { panic!("{:?}", flow.step()) };
        assert_eq!(offers, &[Offer::Pop3]);
        flow.use_selected_offer();
        assert!(matches!(flow.step(), Step::ChooseProtocol { .. }));
        flow.edit_servers();
        assert!(matches!(flow.step(), Step::ManualImap { .. }));
    }

    #[test]
    fn microsoft_accounts_sign_in_with_microsoft() {
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("ada@firma.de").unwrap();
        flow.survey_finished(ServiceReport { hosting: Some(Hosting::Microsoft), ..ServiceReport::default() });
        assert_eq!(flow.step(), &Step::Microsoft { email: email.clone(), error: None }, "straight to the sign-in");

        assert_eq!(flow.start_microsoft(false), None);
        assert_eq!(
            flow.step(),
            &Step::Microsoft { email: email.clone(), error: Some(FlowError::MicrosoftUnavailable) }
        );
        assert_eq!(flow.start_microsoft(true), Some(email.clone()));
        assert!(flow.is_busy());

        let url = "https://login.microsoftonline.com/organizations/v2.0/adminconsent?client_id=a".to_owned();
        flow.sign_in_finished(Err(kastell_core::Error::AdminConsentRequired { url: url.clone() }));
        assert_eq!(
            flow.step(),
            &Step::Microsoft { email: email.clone(), error: Some(FlowError::AdminConsent { url }) }
        );

        flow.start_microsoft(true).unwrap();
        let mut microsoft = account();
        microsoft.server =
            kastell_core::account::Server::Graph { api: Url::parse("https://graph.microsoft.com/v1.0/").unwrap() };
        flow.sign_in_finished(Ok(microsoft.clone()));
        assert_eq!(flow.step(), &Step::Summary { account: microsoft });

        // Chosen by hand on the first page, it skips the search's choice too.
        let mut flow = AddAccountFlow::default();
        flow.choose_kind(AccountKind::Microsoft);
        assert_eq!(flow.kind(), AccountKind::Microsoft);
        let email = flow.submit_email("ada@outlook.com").unwrap();
        flow.survey_finished(ServiceReport::default());
        assert_eq!(flow.step(), &Step::Microsoft { email, error: None });
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn a_chosen_kind_looks_only_for_its_protocol() {
        let mut flow = AddAccountFlow::default();
        flow.choose_kind(AccountKind::Imap);
        flow.submit_email("martin@example.org");
        flow.survey_finished(jmap_report(false));
        assert!(matches!(flow.step(), Step::ManualImap { error: Some(FlowError::ServerNotFound { .. }), .. }));

        let mut flow = AddAccountFlow::default();
        flow.choose_kind(AccountKind::Google);
        flow.submit_email("ada@firma.de");
        flow.survey_finished(ServiceReport::default());
        let Step::Password { server: Found::Imap(settings), .. } = flow.step() else { panic!("{:?}", flow.step()) };
        assert_eq!(settings.host(), "imap.gmail.com");
    }

    #[test]
    fn password_is_used_without_oauth() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        flow.survey_finished(jmap_report(false));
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
        flow.survey_finished(jmap_report(true));
        flow.use_password();
        assert!(matches!(flow.step(), Step::Password { .. }));
        flow.back();
        assert!(matches!(flow.step(), Step::ChooseSignIn { .. }));
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn nothing_found_asks_for_server_and_retries() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("martin@example.org");
        flow.survey_finished(ServiceReport::default());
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
    fn found_servers_can_be_changed_after_a_failed_sign_in() {
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("ada@gmail.com").unwrap();
        let settings = mail_settings::known_provider(&email).unwrap();
        flow.survey_finished(ServiceReport { imap: Some(settings.clone()), ..ServiceReport::default() });
        assert_eq!(flow.step(), &Step::Password { email: email.clone(), server: Found::Imap(settings), error: None });
        flow.start_password_sign_in().unwrap();
        flow.sign_in_finished(Err(kastell_core::Error::Unauthorized));
        assert!(matches!(flow.current_server(), Some(Found::Imap(_))));
        flow.edit_servers();
        assert!(matches!(flow.step(), Step::ManualImap { error: None, .. }));
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn the_provider_is_known_before_and_after_a_refused_sign_in() {
        let mut flow = AddAccountFlow::default();
        let email = flow.submit_email("ada@gmx.de").unwrap();
        assert_eq!(flow.provider(), None);
        let settings = mail_settings::known_provider(&email).unwrap();
        flow.survey_finished(ServiceReport { imap: Some(settings), ..ServiceReport::default() });
        assert_eq!(flow.provider(), Some(Provider::Gmx));
        flow.start_password_sign_in().unwrap();
        flow.sign_in_finished(Err(kastell_core::Error::Unauthorized));
        assert_eq!(flow.provider(), Some(Provider::Gmx));

        // Another server typed in by hand: GMX has no say there.
        flow.edit_servers();
        assert_eq!(flow.provider(), None);
        flow.submit_imap(&fields("imap.example.org", "smtp.example.org", ""));
        assert!(matches!(flow.step(), Step::Password { .. }));
        assert_eq!(flow.provider(), None);
        flow.edit_servers();
        flow.submit_imap(&fields("imap.fastmail.com", "smtp.fastmail.com", ""));
        assert_eq!(flow.provider(), Some(Provider::Fastmail), "also for an own domain");
    }

    #[test]
    fn providers_without_a_server_are_explained() {
        for (kind, address, provider) in [
            (AccountKind::Automatic, "ada@proton.me", Some(Provider::Proton)),
            (AccountKind::Imap, "ada@tuta.com", Some(Provider::Tuta)),
            (AccountKind::Automatic, "ada@example.org", None),
        ] {
            let mut flow = AddAccountFlow::default();
            flow.choose_kind(kind);
            flow.submit_email(address);
            flow.survey_finished(ServiceReport::default());
            assert!(matches!(flow.step(), Step::Manual { .. } | Step::ManualImap { .. }));
            assert_eq!(flow.provider(), provider, "{address}");
        }
        // The hint makes way for what is wrong with the typed server.
        let mut flow = AddAccountFlow::default();
        flow.submit_email("ada@proton.me");
        flow.survey_finished(ServiceReport::default());
        flow.submit_server("https://");
        assert_eq!(flow.provider(), None);
    }

    #[test]
    fn imap_servers_can_be_typed_in() {
        let mut flow = AddAccountFlow::default();
        flow.submit_email("ada@example.org");
        flow.survey_finished(ServiceReport::default());
        flow.enter_imap();
        flow.submit_imap(&fields("", "smtp.example.org", ""));
        assert!(matches!(flow.step(), Step::ManualImap { error: Some(FlowError::InvalidServer), .. }));
        flow.submit_imap(&fields("imap.example.org", "smtp.example.org", ""));
        let Step::Password { server: Found::Imap(settings), .. } = flow.step() else { panic!("{:?}", flow.step()) };
        assert_eq!(settings.host(), "imap.example.org");
        let ImapServers { smtp, .. } = &settings.server;
        assert_eq!((smtp.port, smtp.security), (587, Security::StartTls));
        assert_eq!(settings.username, "ada@example.org");
        assert_eq!(ServerFields::of(&settings.server).smtp_port, "587");
        flow.back();
        assert_eq!(flow.step(), &Step::Email { error: None });
    }

    #[test]
    fn stray_events_are_ignored() {
        let mut flow = AddAccountFlow::default();
        flow.survey_finished(jmap_report(true));
        flow.sign_in_finished(Ok(account()));
        flow.use_password();
        flow.use_selected_offer();
        assert!(flow.finish("x", 5).is_none());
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
