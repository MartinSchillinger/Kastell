//! High-level operations the UI calls: add accounts, connect, sync.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use url::Url;

use crate::account::{Account, AccountId, AuthMethod, EmailAddress, MailServer};
use crate::backend::imap::{ImapAuth, ImapBackend, ImapConfig};
use crate::backend::{Capabilities, MailBackend};
use crate::compose::{Attachment, Draft};
use crate::crypto::keys::{Keyring, Source as KeySource, UnlockedKey};
use crate::crypto::openpgp::Certificate;
use crate::crypto::pgp_mime::{self, Attachment as MimeAttachment, Content, Envelope, Opened, Protection};
use crate::crypto::smime::SmimeCertificate;
use crate::discovery::Discovery;
use crate::jmap::{
    Address, AddressBook, AppPassword, Calendar, CalendarChange, Contact, ContactDraft, Credentials, Email, Event,
    EventDraft, Filters, Identity, Invitation, JmapClient, Mailbox, MailboxRole, MailboxShare, NewAppPassword, Quota,
    Reply, Rule, SentMessage, ShareRights, StorageEncryption, Vacation, capability, default_address_book,
    default_calendar, keyword,
};
use crate::oauth::{self, LoopbackRedirect, ServerMetadata, Tokens};
use crate::secrets::{SecretKind, SecretStore};
use crate::store::{ListingEntry, Store};
use crate::{Error, Result};

/// Pauses between reconnects of the push connection.
const PUSH_RETRY_MIN: std::time::Duration = std::time::Duration::from_secs(2);
const PUSH_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(300);

/// Which of the account's own keys the server encrypts stored mail with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKey {
    OpenPgp,
    Smime,
}

/// What [`Kastell::sync_changes`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub changed: Vec<String>,
    /// New emails, as summaries, for notifications.
    pub created: Vec<Email>,
    pub destroyed: Vec<String>,
    /// The cache could not be updated incrementally; reload listings.
    pub reset: bool,
}

/// The sync state key of the contacts cache.
const CONTACT_STATE: &str = "ContactCard";
/// The sync state key of the calendar cache.
const EVENT_STATE: &str = "CalendarEvent";

/// How long Kastell waits for the browser sign-in to finish.
const OAUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// The Kastell core service: one per app instance.
pub struct Kastell {
    http: reqwest::Client,
    store: Mutex<Store>,
    secrets: Arc<dyn SecretStore>,
    /// Connected clients, so that not every operation fetches the session.
    clients: Mutex<std::collections::HashMap<AccountId, CachedClient>>,
    /// The IMAP backends of IMAP accounts, each with its connection.
    imap: Mutex<std::collections::HashMap<AccountId, Arc<ImapBackend>>>,
    /// Accounts whose search index is being filled right now.
    indexing: Mutex<std::collections::HashSet<AccountId>>,
    /// One delta sync per account at a time, so that two callers (a push
    /// and F5, say) do not both report the same new mail.
    syncing: Mutex<std::collections::HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Accept invalid TLS certificates on IMAP and SMTP connections. Only
    /// for local test servers.
    accept_invalid_certs: bool,
    /// Tells [`Kastell::watch`] that an account's connection settings
    /// changed, so it starts over with them.
    restarts: tokio::sync::broadcast::Sender<AccountId>,
}

struct CachedClient {
    client: JmapClient,
    connected: std::time::Instant,
    /// When the access token expires, for OAuth accounts.
    expires: Option<SystemTime>,
}

/// New connection settings for an account, as typed in its settings. See
/// [`Kastell::update_connection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionChange {
    /// JMAP: the session URL. Ignored for other accounts.
    pub session_url: Option<Url>,
    /// IMAP: the servers. Ignored for JMAP accounts.
    pub mail_server: Option<MailServer>,
    /// The user name for password sign-in; ignored for OAuth.
    pub username: String,
    /// A new password; `None` keeps the stored one.
    pub password: Option<String>,
    pub extra: crate::account::ExtraServers,
    /// A new SMTP password, where SMTP has a user name of its own; `None`
    /// keeps the stored one.
    pub smtp_password: Option<String>,
    pub sync: crate::account::SyncSettings,
}

/// The id of the identity Kastell creates for the address of an IMAP
/// account. It cannot be deleted.
const LOCAL_DEFAULT_IDENTITY: &str = "imap";

/// How far back the search index fetches message bodies for accounts
/// whose server search is not used offline (IMAP).
pub const SEARCH_INDEX_DAYS: i64 = 365;

/// How long a fetched session is reused before it is fetched again.
const SESSION_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

#[path = "service_dav.rs"]
mod dav_sync;
#[path = "service_sieve.rs"]
mod sieve_filters;

impl Kastell {
    pub fn new(http: reqwest::Client, store: Store, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            http,
            store: Mutex::new(store),
            secrets,
            clients: Mutex::new(Default::default()),
            imap: Mutex::new(Default::default()),
            indexing: Mutex::new(Default::default()),
            syncing: Mutex::new(Default::default()),
            accept_invalid_certs: false,
            restarts: tokio::sync::broadcast::channel(16).0,
        }
    }

    /// Accepts invalid TLS certificates on IMAP and SMTP connections, as
    /// [`crate::http::HttpOptions`] does for HTTP. Only for test servers.
    pub fn accepting_invalid_certs(mut self, accept: bool) -> Self {
        self.accept_invalid_certs = accept;
        self
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().expect("store mutex poisoned")
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        self.store().accounts()
    }

    pub fn cached_mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>> {
        self.store().mailboxes(account)
    }

    /// Signs in with a password, checks it against the server and saves the
    /// account. Nothing is saved if the sign-in fails.
    pub async fn add_password_account(
        &self,
        email: EmailAddress,
        session_url: Url,
        username: String,
        password: String,
    ) -> Result<Account> {
        let credentials = Credentials::Basic { username: username.clone(), password: password.clone() };
        let client = JmapClient::connect(self.http.clone(), &session_url, credentials).await?;
        let account = Account::new(email, session_url, AuthMethod::Password { username });
        self.secrets.set(account.id, SecretKind::Password, &password)?;
        if let Err(e) = self.save_new_account(&account, &client).await {
            self.secrets.delete_all(account.id).ok();
            return Err(e);
        }
        Ok(account)
    }

    /// Runs the OAuth flow in the browser and saves the account.
    ///
    /// `open_browser` is called with the URL the user must visit. The future
    /// resolves once the browser has redirected back to Kastell.
    pub async fn add_oauth_account(
        &self,
        email: EmailAddress,
        discovery: &Discovery,
        metadata: &ServerMetadata,
        open_browser: impl FnOnce(&Url),
    ) -> Result<Account> {
        let redirect = LoopbackRedirect::bind().await?;
        let client_id = match &metadata.registration_endpoint {
            Some(endpoint) => {
                oauth::register_client(&self.http, endpoint, redirect.redirect_uri(), &metadata.scopes()).await?
            }
            None => oauth::DEFAULT_CLIENT_ID.to_owned(),
        };
        let request =
            oauth::authorization_request(metadata, &client_id, redirect.redirect_uri(), Some(&email.to_string()));
        open_browser(&request.url);
        let code = tokio::time::timeout(OAUTH_TIMEOUT, redirect.wait_for_code(&request.state))
            .await
            .map_err(|_| Error::OAuth("no sign-in within 10 minutes".into()))??;
        let tokens = oauth::exchange_code(&self.http, &metadata.token_endpoint, &request, &code).await?;
        self.finish_oauth_account(email, discovery.session_url.clone(), metadata, client_id, tokens).await
    }

    /// Saves an OAuth account once tokens are known. Split from
    /// [`Self::add_oauth_account`] so it can be tested without a browser.
    pub async fn finish_oauth_account(
        &self,
        email: EmailAddress,
        session_url: Url,
        metadata: &ServerMetadata,
        client_id: String,
        tokens: Tokens,
    ) -> Result<Account> {
        let credentials = Credentials::Bearer(tokens.access_token.clone());
        let client = JmapClient::connect(self.http.clone(), &session_url, credentials).await?;
        let account = Account::new(
            email,
            session_url,
            AuthMethod::OAuth {
                client_id,
                token_endpoint: metadata.token_endpoint.clone(),
                revocation_endpoint: metadata.revocation_endpoint.clone(),
                client_secret: None,
            },
        );
        self.secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(&tokens)?)?;
        if let Err(e) = self.save_new_account(&account, &client).await {
            self.secrets.delete_all(account.id).ok();
            return Err(e);
        }
        Ok(account)
    }

    async fn save_new_account(&self, account: &Account, client: &JmapClient) -> Result<()> {
        let mailboxes = client.mailboxes().await?;
        let store = self.store();
        store.save_account(account)?;
        store.replace_mailboxes(account.id, &mailboxes)?;
        Ok(())
    }

    /// Current credentials of an account. Refreshes OAuth tokens when needed
    /// and stores the new ones.
    pub async fn credentials(&self, account: &Account) -> Result<Credentials> {
        Ok(self.credentials_until(account).await?.0)
    }

    /// Credentials and, for OAuth, when they expire.
    async fn credentials_until(&self, account: &Account) -> Result<(Credentials, Option<SystemTime>)> {
        match &account.auth {
            AuthMethod::Password { username } => {
                let password =
                    self.secrets.get(account.sign_in_account(), SecretKind::Password)?.ok_or(Error::Unauthorized)?;
                Ok((Credentials::Basic { username: username.clone(), password }, None))
            }
            AuthMethod::OAuth { .. } => {
                self.oauth_credentials(account.sign_in_account(), &account.auth, SecretKind::OAuthTokens).await
            }
        }
    }

    /// A bearer token from the keychain entry `kind`, refreshed and stored
    /// again shortly before it expires.
    pub(crate) async fn oauth_credentials(
        &self,
        owner: AccountId,
        auth: &AuthMethod,
        kind: SecretKind,
    ) -> Result<(Credentials, Option<SystemTime>)> {
        let AuthMethod::OAuth { client_id, token_endpoint, client_secret, .. } = auth else {
            return Err(Error::Unauthorized);
        };
        let stored = self.secrets.get(owner, kind)?.ok_or(Error::Unauthorized)?;
        let mut tokens: Tokens = serde_json::from_str(&stored)?;
        if tokens.needs_refresh(SystemTime::now()) {
            let refresh_token = tokens.refresh_token.as_deref().ok_or(Error::Unauthorized)?;
            tokens =
                match oauth::refresh(&self.http, token_endpoint, client_id, client_secret.as_deref(), refresh_token)
                    .await
                {
                    // A refresh token that was revoked or ran out: sign in again.
                    Err(Error::OAuth(message)) if message.starts_with("invalid_grant") => {
                        return Err(Error::Unauthorized);
                    }
                    other => other?,
                };
            self.secrets.set(owner, kind, &serde_json::to_string(&tokens)?)?;
        }
        let expires = tokens.expires_at.map(|secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
        Ok((Credentials::Bearer(tokens.access_token), expires))
    }

    /// A connected client for the account. Sessions are reused for an hour,
    /// and OAuth tokens are refreshed shortly before they expire.
    pub async fn connect(&self, account: &Account) -> Result<JmapClient> {
        if !account.is_jmap() {
            return Err(Error::MissingCapability("JMAP".into()));
        }
        let soon = SystemTime::now() + std::time::Duration::from_secs(60);
        if let Some(cached) = self.clients.lock().expect("clients mutex").get(&account.id)
            && cached.connected.elapsed() < SESSION_TTL
            && !cached.client.session_is_stale()
            && cached.expires.is_none_or(|expires| soon < expires)
        {
            return Ok(cached.client.clone());
        }
        let (credentials, expires) = self.credentials_until(account).await?;
        let client = JmapClient::connect(self.http.clone(), &account.session_url, credentials).await?;
        let client = match &account.shared {
            Some(shared) => client.owned_by(&shared.account_id),
            None => client,
        };
        let cached = CachedClient { client: client.clone(), connected: std::time::Instant::now(), expires };
        self.clients.lock().expect("clients mutex").insert(account.id, cached);
        Ok(client)
    }

    /// The mail backend of an account, connected. Every mail operation goes
    /// through it, whatever protocol the account speaks.
    pub async fn mail(&self, account: &Account) -> Result<Arc<dyn MailBackend>> {
        match &account.mail_server {
            None => Ok(Arc::new(self.connect(account).await?)),
            Some(MailServer::Imap { .. }) => {
                if let Some(backend) = self.imap.lock().expect("imap mutex").get(&account.id) {
                    return Ok(backend.clone());
                }
                let backend = Arc::new(ImapBackend::new(self.imap_config(account).await?));
                self.imap.lock().expect("imap mutex").insert(account.id, backend.clone());
                Ok(backend)
            }
        }
    }

    /// How to reach the IMAP server of an account.
    async fn imap_config(&self, account: &Account) -> Result<ImapConfig> {
        let Some(MailServer::Imap { imap, smtp }) = &account.mail_server else {
            return Err(Error::MissingCapability("IMAP".into()));
        };
        let (username, auth) = match &account.auth {
            AuthMethod::Password { username } => {
                let password = self.secrets.get(account.id, SecretKind::Password)?.ok_or(Error::Unauthorized)?;
                (username.clone(), ImapAuth::Password(password))
            }
            AuthMethod::OAuth { .. } => {
                let Credentials::Bearer(token) = self.credentials(account).await? else {
                    return Err(Error::Unauthorized);
                };
                (account.email.to_string(), ImapAuth::Bearer(token))
            }
        };
        let (smtp_username, smtp_auth) = match &account.extra.smtp_username {
            Some(smtp_username) => {
                let password = match self.secrets.get(account.id, SecretKind::SmtpPassword)? {
                    Some(password) => ImapAuth::Password(password),
                    None => auth.clone(),
                };
                (smtp_username.clone(), password)
            }
            None => (username.clone(), auth.clone()),
        };
        let sieve = match &account.extra.sieve {
            Some(sieve) => (sieve.host.clone(), sieve.port),
            None => (imap.host.clone(), crate::backend::imap::sieve::PORT),
        };
        Ok(ImapConfig {
            host: imap.host.clone(),
            port: imap.port,
            security: imap.security,
            username,
            auth,
            email: account.email.to_string(),
            smtp: smtp.clone(),
            smtp_username,
            smtp_auth,
            sieve,
            accept_invalid_certs: self.accept_invalid_certs,
        })
    }

    /// Signs in to an IMAP server with a password and saves the account.
    /// Nothing is saved if the sign-in fails.
    pub async fn add_imap_account(
        &self,
        email: EmailAddress,
        server: MailServer,
        username: String,
        password: String,
    ) -> Result<Account> {
        let MailServer::Imap { imap, .. } = &server;
        let url = Url::parse(&format!("imap://{}:{}", imap.host, imap.port))?;
        let mut account = Account::new(email, url, AuthMethod::Password { username });
        account.mail_server = Some(server);
        self.secrets.set(account.id, SecretKind::Password, &password)?;
        let saved = async {
            let config = self.imap_config(&account).await?;
            ImapBackend::check(&config).await?;
            let mailboxes = ImapBackend::new(config).mailboxes().await?;
            let store = self.store();
            store.save_account(&account)?;
            store.replace_mailboxes(account.id, &mailboxes)
        }
        .await;
        if let Err(e) = saved {
            self.secrets.delete_all(account.id).ok();
            return Err(e);
        }
        Ok(account)
    }

    /// Saves settings that need no check with the server: the account's
    /// name and how it is kept up to date.
    pub fn save_account_settings(&self, account: &Account) -> Result<()> {
        self.store().save_account(account)?;
        let _ = self.restarts.send(account.id);
        Ok(())
    }

    /// Changes how Kastell connects to an account: servers, user names,
    /// passwords, extra servers and sync. With `check`, signs in with the
    /// new settings first (IMAP and SMTP, or the JMAP session) and keeps
    /// the old ones if that fails. Returns the saved account.
    pub async fn update_connection(&self, account: &Account, change: ConnectionChange, check: bool) -> Result<Account> {
        let mut updated = account.clone();
        if account.is_jmap() {
            if let Some(url) = change.session_url {
                updated.session_url = url;
            }
        } else if let Some(server) = change.mail_server {
            let MailServer::Imap { imap, .. } = &server;
            updated.session_url = Url::parse(&format!("imap://{}:{}", imap.host, imap.port))?;
            updated.mail_server = Some(server);
        }
        if let AuthMethod::Password { username } = &mut updated.auth
            && !change.username.trim().is_empty()
        {
            *username = change.username.trim().to_owned();
        }
        updated.extra = change.extra;
        updated.sync = change.sync;

        let old_password = self.secrets.get(account.id, SecretKind::Password)?;
        let old_smtp = self.secrets.get(account.id, SecretKind::SmtpPassword)?;
        if let Some(password) = &change.password {
            self.secrets.set(account.id, SecretKind::Password, password)?;
        }
        match (&updated.extra.smtp_username, &change.smtp_password) {
            (None, _) => self.secrets.delete(account.id, SecretKind::SmtpPassword)?,
            (Some(_), Some(password)) => self.secrets.set(account.id, SecretKind::SmtpPassword, password)?,
            (Some(_), None) => {}
        }
        self.forget_connections(account.id);
        if check && let Err(error) = self.check_connection(&updated).await {
            let restore = |kind, old: &Option<String>| match old {
                Some(old) => self.secrets.set(account.id, kind, old),
                None => self.secrets.delete(account.id, kind),
            };
            restore(SecretKind::Password, &old_password)?;
            restore(SecretKind::SmtpPassword, &old_smtp)?;
            self.forget_connections(account.id);
            return Err(error);
        }
        self.store().save_account(&updated)?;
        self.forget_connections(account.id);
        let _ = self.restarts.send(account.id);
        Ok(updated)
    }

    /// Signs in with an account's settings, without keeping the connection.
    async fn check_connection(&self, account: &Account) -> Result<()> {
        if account.is_jmap() {
            let credentials = self.credentials(account).await?;
            JmapClient::connect(self.http.clone(), &account.session_url, credentials).await?;
            return Ok(());
        }
        let config = self.imap_config(account).await?;
        ImapBackend::check(&config).await
    }

    /// What the account's server can do beyond plain mail.
    pub async fn capabilities(&self, account: &Account) -> Result<Capabilities> {
        Ok(self.mail(account).await?.capabilities())
    }

    /// Fetches the mailboxes from the server and updates the cache.
    pub async fn sync_mailboxes(&self, account: &Account) -> Result<Vec<Mailbox>> {
        let mailboxes = self.mail(account).await?.mailboxes().await?;
        self.store().replace_mailboxes(account.id, &mailboxes)?;
        Ok(mailboxes)
    }

    /// The cached conversations of a mailbox, for instant display.
    pub fn cached_listing(&self, account: AccountId, mailbox_id: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        self.store().listing(account, mailbox_id, limit)
    }

    /// Fetches the newest conversations of a mailbox and updates the cache.
    pub async fn sync_listing(&self, account: &Account, mailbox_id: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let options = crate::list_view::ListOptions::default();
        let page = self.mail(account).await?.list(mailbox_id, &options, limit).await?;
        let store = self.store();
        store.save_page(account.id, mailbox_id, &page)?;
        store.listing(account.id, mailbox_id, limit)
    }

    /// Creates a folder, at the top or inside another one, and returns the
    /// updated folders with the id of the new one.
    pub async fn create_mailbox(
        &self,
        account: &Account,
        name: &str,
        parent_id: Option<&str>,
    ) -> Result<(String, Vec<Mailbox>)> {
        let id = self.mail(account).await?.create_mailbox(name.trim(), parent_id).await?;
        Ok((id, self.sync_mailboxes(account).await?))
    }

    /// Renames a folder. Folders with a role (inbox, trash, …) keep their name.
    pub async fn rename_mailbox(&self, account: &Account, id: &str, name: &str) -> Result<Vec<Mailbox>> {
        self.check_user_mailbox(account, id)?;
        self.mail(account).await?.rename_mailbox(id, name.trim()).await?;
        self.sync_mailboxes(account).await
    }

    /// Deletes a folder without subfolders. Its messages go to the trash
    /// first, like messages deleted one by one.
    pub async fn delete_mailbox(&self, account: &Account, id: &str) -> Result<Vec<Mailbox>> {
        let mailboxes = self.check_user_mailbox(account, id)?;
        if mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(id)) {
            return Err(Error::Jmap { kind: "mailboxHasChild".into(), description: String::new() });
        }
        let trash = self.mailbox_with_role(account, MailboxRole::Trash).await?;
        self.mail(account).await?.delete_mailbox(id, &trash).await?;
        self.sync_mailboxes(account).await
    }

    /// Marks every unread message of a folder as read; returns how many.
    pub async fn mark_mailbox_read(&self, account: &Account, id: &str) -> Result<usize> {
        let ids = self.mail(account).await?.mark_mailbox_read(id).await?;
        if !ids.is_empty() {
            let store = self.store();
            for email in &ids {
                store.update_email(account.id, email, |e| {
                    e.keywords.insert(keyword::SEEN.into(), true);
                })?;
            }
        }
        Ok(ids.len())
    }

    /// The cached folders, if `id` is one the user made (no role).
    fn check_user_mailbox(&self, account: &Account, id: &str) -> Result<Vec<Mailbox>> {
        let mailboxes = self.cached_mailboxes(account.id)?;
        match mailboxes.iter().find(|m| m.id == id) {
            Some(m) if m.role.is_none() => Ok(mailboxes),
            Some(_) => Err(Error::Jmap { kind: "forbidden".into(), description: "system folder".into() }),
            None => Err(Error::MissingMailbox(id.to_owned())),
        }
    }

    /// The content of an attachment.
    pub async fn download_attachment(
        &self,
        account: &Account,
        blob_id: &str,
        media_type: &str,
        name: &str,
    ) -> Result<Vec<u8>> {
        self.mail(account).await?.download(blob_id, media_type, name).await
    }

    /// A mailbox listed with quick filter or without grouping. The default
    /// listing is synced into the cache; the others are asked from the
    /// server each time, and only their messages are cached.
    pub async fn list_mailbox(
        &self,
        account: &Account,
        mailbox_id: &str,
        options: crate::list_view::ListOptions,
        limit: usize,
    ) -> Result<Vec<ListingEntry>> {
        if options.is_default() {
            return self.sync_listing(account, mailbox_id, limit).await;
        }
        let page = self.mail(account).await?.list(mailbox_id, &options, limit).await?;
        self.store().save_emails(account.id, &page.emails, false)?;
        Ok(page
            .emails
            .into_iter()
            .map(|email| {
                let thread_size =
                    if options.grouped { page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1) } else { 1 };
                ListingEntry { email, thread_size }
            })
            .collect())
    }

    /// The cached conversation with all its bodies, for showing it at once
    /// while [`Self::open_thread`] asks the server. Empty if any message of
    /// it is only known by its summary.
    pub fn cached_thread(&self, account: AccountId, thread_id: &str) -> Result<Vec<Email>> {
        self.store().thread(account, thread_id)
    }

    /// The next page of a mailbox listing, from `position` on, for a list
    /// scrolled to its end. The default listing keeps it in the cache.
    pub async fn list_more(
        &self,
        account: &Account,
        mailbox_id: &str,
        options: crate::list_view::ListOptions,
        position: usize,
        limit: usize,
    ) -> Result<Vec<ListingEntry>> {
        let page = self.mail(account).await?.list_from(mailbox_id, &options, position, limit).await?;
        let store = self.store();
        if options.is_default() {
            store.save_page(account.id, mailbox_id, &page)?;
        } else {
            store.save_emails(account.id, &page.emails, false)?;
        }
        Ok(page
            .emails
            .into_iter()
            .map(|email| {
                let thread_size =
                    if options.grouped { page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1) } else { 1 };
                ListingEntry { email, thread_size }
            })
            .collect())
    }

    /// Loads a conversation with bodies. Falls back to the cache when the
    /// server cannot be reached.
    pub async fn open_thread(&self, account: &Account, thread_id: &str) -> Result<Vec<Email>> {
        let fetched = match self.mail(account).await {
            Ok(mail) => mail.thread(thread_id).await,
            Err(e) => Err(e),
        };
        match fetched {
            Ok(emails) => {
                self.store().save_emails(account.id, &emails, true)?;
                self.learn_autocrypt(&emails);
                Ok(emails)
            }
            Err(error) => {
                let cached = self.store().thread(account.id, thread_id)?;
                if cached.is_empty() { Err(error) } else { Ok(cached) }
            }
        }
    }

    /// Marks emails as read or unread on the server and in the cache.
    pub async fn set_read(&self, account: &Account, email_ids: &[String], read: bool) -> Result<()> {
        self.mail(account).await?.set_keyword(email_ids, keyword::SEEN, read).await?;
        let store = self.store();
        for id in email_ids {
            store.update_email(account.id, id, |email| {
                if read {
                    email.keywords.insert(keyword::SEEN.into(), true);
                } else {
                    email.keywords.remove(keyword::SEEN);
                }
            })?;
        }
        Ok(())
    }

    /// The sender identities of an account. Stalwart creates one per
    /// address. IMAP servers keep none, so Kastell keeps them on this device,
    /// starting with one for the account's address; whether the SMTP server
    /// accepts another address as sender is up to it.
    pub async fn identities(&self, account: &Account) -> Result<Vec<Identity>> {
        if let Some(shared) = &account.shared {
            // Mail from someone else's folders is written as the user.
            let parent = self.store().account(shared.parent)?.ok_or(Error::Unauthorized)?;
            return Box::pin(self.identities(&parent)).await;
        }
        if account.is_jmap() {
            return self.mail(account).await?.identities().await;
        }
        let store = self.store();
        let mut identities = store.local_identities(account.id)?;
        if identities.is_empty() {
            let default = Identity {
                id: LOCAL_DEFAULT_IDENTITY.into(),
                name: String::new(),
                email: account.email.to_string(),
                reply_to: None,
                bcc: None,
                text_signature: None,
                html_signature: None,
                may_delete: false,
            };
            store.save_local_identity(account.id, &default)?;
            identities.push(default);
        }
        Ok(identities)
    }

    /// Creates (empty id) or updates a sender identity.
    pub async fn save_identity(&self, account: &Account, identity: &Identity) -> Result<Identity> {
        if account.is_jmap() {
            return self.mail(account).await?.save_identity(identity).await;
        }
        let mut saved = identity.clone();
        if saved.id.is_empty() {
            EmailAddress::parse(&saved.email)?;
            saved.id = uuid::Uuid::new_v4().to_string();
        }
        saved.may_delete = saved.id != LOCAL_DEFAULT_IDENTITY;
        // Make sure the default exists before the first added one.
        self.identities(account).await?;
        self.store().save_local_identity(account.id, &saved)?;
        Ok(saved)
    }

    pub async fn delete_identity(&self, account: &Account, identity_id: &str) -> Result<()> {
        if account.is_jmap() {
            return self.mail(account).await?.delete_identity(identity_id).await;
        }
        if identity_id == LOCAL_DEFAULT_IDENTITY {
            return Err(Error::Jmap { kind: "forbidden".into(), description: "the account's own address".into() });
        }
        self.store().delete_local_identity(account.id, identity_id)
    }

    /// The id of the mailbox with a role, from the cache or the server.
    pub async fn mailbox_with_role(&self, account: &Account, role: MailboxRole) -> Result<String> {
        let find = |list: &[Mailbox]| list.iter().find(|m| m.role.as_ref() == Some(&role)).map(|m| m.id.clone());
        if let Some(id) = find(&self.cached_mailboxes(account.id)?) {
            return Ok(id);
        }
        let synced = self.sync_mailboxes(account).await?;
        find(&synced).ok_or_else(|| Error::MissingMailbox(format!("{role:?}").to_lowercase()))
    }

    /// Saves a draft on the server and returns its new id.
    pub async fn save_draft(&self, account: &Account, draft: &Draft) -> Result<String> {
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        self.mail(account).await?.save_draft(draft, &drafts).await
    }

    /// Deletes a saved draft.
    pub async fn discard_draft(&self, account: &Account, draft_id: &str) -> Result<()> {
        self.mail(account).await?.destroy_emails(&[draft_id.to_owned()]).await
    }

    /// Uploads a file from disk as an attachment.
    pub async fn attach_file(&self, account: &Account, path: &std::path::Path) -> Result<Attachment> {
        let data = tokio::fs::read(path).await?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let media_type = media_type_for(&name);
        let blob = self.mail(account).await?.upload(data, media_type).await?;
        Ok(Attachment { blob_id: blob.blob_id, name, media_type: media_type.to_owned(), size: blob.size })
    }

    /// Sends a message, held back by the server for `undo_secs` seconds.
    /// Signed or encrypted drafts are built locally and sent as they are.
    pub async fn send(&self, account: &Account, draft: &Draft, undo_secs: u32) -> Result<SentMessage> {
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        let sent = self.mailbox_with_role(account, MailboxRole::Sent).await?;
        let mut draft = draft.clone();
        draft.autocrypt = self.autocrypt_header(account, &draft);
        let draft = &draft;
        if draft.sign || draft.encrypt {
            let raw = self.protected_message(account, draft).await?;
            return self.mail(account).await?.send_raw(raw, draft, &drafts, &sent, undo_secs).await;
        }
        self.mail(account).await?.send(draft, &drafts, &sent, undo_secs).await
    }

    /// Undoes sending while the server still holds the message. It is back in drafts afterwards.
    pub async fn cancel_send(&self, account: &Account, sent: &SentMessage) -> Result<()> {
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        let sent_box = self.mailbox_with_role(account, MailboxRole::Sent).await?;
        self.mail(account).await?.cancel_send(sent, &drafts, &sent_box).await
    }

    /// Searches the local index of an account: instant and offline, but
    /// only mail Kastell has cached. Conversations come newest first.
    pub fn search_local(&self, account: AccountId, text: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let query = crate::search::Query::parse(text);
        // Several messages of one conversation may match; ask for more rows.
        let hits = self.store().search_emails(&query, Some(&[account]), limit.saturating_mul(4))?;
        let store = self.store();
        let mut entries: Vec<ListingEntry> = Vec::new();
        for hit in hits {
            if entries.len() == limit {
                break;
            }
            if entries.iter().any(|e| e.email.thread_id == hit.email.thread_id) {
                continue;
            }
            let thread_size = store.thread_size(account, &hit.email.thread_id)?.max(1);
            entries.push(ListingEntry { email: hit.email, thread_size });
        }
        Ok(entries)
    }

    /// Searches the whole account: the local index, completed by the
    /// server with mail Kastell has not cached yet. Without a connection
    /// the local results are all there is. Conversations come newest first.
    pub async fn search(&self, account: &Account, text: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let query = crate::search::Query::parse(text);
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let local = self.search_local(account.id, text, limit)?;
        // The server gets the words without the field prefixes.
        let server_text = query.terms.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ");
        let server = match self.mail(account).await {
            Ok(mail) => mail.search(&server_text, limit).await,
            Err(error) => Err(error),
        };
        let mut entries: Vec<ListingEntry> = Vec::new();
        let page = match server {
            Ok(page) => page,
            Err(error) if local.is_empty() => return Err(error),
            Err(error) => {
                tracing::warn!(%error, "server search failed, showing local results only");
                return Ok(local);
            }
        };
        self.store().save_emails(account.id, &page.emails, false)?;
        for email in page.emails {
            let thread_size = page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1);
            entries.push(ListingEntry { email, thread_size });
        }
        // What only the local index found (parts of words, say) may be gone
        // from the server since the last sync: check it, and forget it if so.
        let local_only: Vec<ListingEntry> =
            local.into_iter().filter(|l| !entries.iter().any(|e| e.email.thread_id == l.email.thread_id)).collect();
        if !local_only.is_empty() {
            let ids: Vec<String> = local_only.iter().map(|e| e.email.id.clone()).collect();
            let present = self.mail(account).await?.emails_with_bodies(&ids).await?;
            let store = self.store();
            store.save_emails(account.id, &present, true)?;
            let gone: Vec<String> = ids.into_iter().filter(|id| !present.iter().any(|e| &e.id == id)).collect();
            store.delete_emails(account.id, &gone)?;
            entries.extend(local_only.into_iter().filter(|e| !gone.contains(&e.email.id)));
        }
        entries.sort_by(|a, b| b.email.received_at.cmp(&a.email.received_at));
        entries.truncate(limit);
        Ok(entries)
    }

    /// Fetches the bodies of cached messages from the last year that the
    /// search index only knows by their summary, so that their text can be
    /// found offline. JMAP accounts are left alone: there the server search
    /// finds what is not cached. At most `max` messages per call; returns
    /// how many were indexed. Does nothing while a call for the account runs.
    pub async fn fill_search_index(&self, account: &Account, max: usize) -> Result<usize> {
        const BATCH: usize = 25;
        if account.is_jmap() || !self.indexing.lock().expect("indexing mutex poisoned").insert(account.id) {
            return Ok(0);
        }
        let result = async {
            let since = jiff::Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_hours(24 * SEARCH_INDEX_DAYS))
                .map(|t| t.to_string())
                .unwrap_or_default();
            let mail = self.mail(account).await?;
            let mut done = 0;
            while done < max {
                let ids = self.store().emails_without_body(account.id, &since, BATCH.min(max - done))?;
                if ids.is_empty() {
                    break;
                }
                let fetched = mail.emails_for_index(&ids).await?;
                let (whole, partial): (Vec<_>, Vec<_>) = fetched.into_iter().partition(|(_, whole)| *whole);
                let whole: Vec<Email> = whole.into_iter().map(|(email, _)| email).collect();
                let partial: Vec<Email> = partial.into_iter().map(|(email, _)| email).collect();
                let store = self.store();
                store.save_emails(account.id, &whole, true)?;
                store.save_indexed_emails(account.id, &partial)?;
                let emails: Vec<&Email> = whole.iter().chain(&partial).collect();
                // Messages gone from the server do not come back: forget them,
                // or they would be asked for again and again.
                let missing: Vec<String> =
                    ids.iter().filter(|id| !emails.iter().any(|e| &e.id == *id)).cloned().collect();
                store.delete_emails(account.id, &missing)?;
                done += ids.len();
            }
            Ok(done)
        }
        .await;
        self.indexing.lock().expect("indexing mutex poisoned").remove(&account.id);
        result
    }

    /// How many conversations in the local index of the other accounts
    /// match `text`, by account, in sidebar order. Accounts without hits
    /// are left out.
    pub fn search_elsewhere(&self, except: AccountId, text: &str) -> Result<Vec<(AccountId, usize)>> {
        let query = crate::search::Query::parse(text);
        let others: Vec<AccountId> = self.accounts()?.into_iter().map(|a| a.id).filter(|id| *id != except).collect();
        let hits = self.store().search_emails(&query, Some(&others), 5000)?;
        let mut threads: BTreeMap<AccountId, std::collections::BTreeSet<String>> = BTreeMap::new();
        for hit in hits {
            threads.entry(hit.account).or_default().insert(hit.email.thread_id);
        }
        Ok(others.into_iter().filter_map(|id| threads.get(&id).map(|t| (id, t.len()))).collect())
    }

    /// Moves the messages of conversations that are in `from` to `to`.
    /// Messages of the conversation in other mailboxes stay where they are.
    pub async fn move_threads(&self, account: &Account, thread_ids: &[String], from: &str, to: &str) -> Result<()> {
        let mail = self.mail(account).await?;
        let members = mail.thread_members(thread_ids).await?;
        mail.move_emails(&members, from, to).await?;
        self.store().remove_from_listing(account.id, from, thread_ids)
    }

    /// Reports conversations as spam (`junk`) or as not spam: marks their
    /// messages in `from` with `$junk` or `$notjunk` and moves them to the
    /// junk folder or the inbox. The server learns from both.
    pub async fn mark_junk(&self, account: &Account, thread_ids: &[String], from: &str, junk: bool) -> Result<()> {
        let to = self.mailbox_with_role(account, if junk { MailboxRole::Junk } else { MailboxRole::Inbox }).await?;
        let mail = self.mail(account).await?;
        let members = mail.thread_members(thread_ids).await?;
        mail.mark_junk(&members, from, &to, junk).await?;
        if from != to {
            self.store().remove_from_listing(account.id, from, thread_ids)?;
        }
        Ok(())
    }

    /// Moves conversations to the trash. In the trash they are deleted for good.
    pub async fn delete_threads(&self, account: &Account, thread_ids: &[String], from: &str) -> Result<()> {
        let trash = self.mailbox_with_role(account, MailboxRole::Trash).await?;
        if from != trash {
            return self.move_threads(account, thread_ids, from, &trash).await;
        }
        let mail = self.mail(account).await?;
        let members = mail.thread_members(thread_ids).await?;
        let ids: Vec<String> = members.into_iter().filter(|e| e.is_in(&trash)).map(|e| e.id).collect();
        mail.destroy_emails(&ids).await?;
        self.store().remove_from_listing(account.id, from, thread_ids)
    }

    /// Sets or clears a keyword on every message of conversations, for
    /// example `$seen` for read/unread or `$flagged`.
    pub async fn set_threads_keyword(
        &self,
        account: &Account,
        thread_ids: &[String],
        keyword: &str,
        value: bool,
    ) -> Result<Vec<String>> {
        let mail = self.mail(account).await?;
        let members = mail.thread_members(thread_ids).await?;
        // Unread applies to the newest message only, like other mail apps.
        let ids: Vec<String> = if keyword == keyword::SEEN && !value {
            members.last().map(|e| e.id.clone()).into_iter().collect()
        } else {
            members.iter().filter(|e| e.has_keyword(keyword) != value).map(|e| e.id.clone()).collect()
        };
        if !ids.is_empty() {
            mail.set_keyword(&ids, keyword, value).await?;
        }
        let store = self.store();
        for id in &ids {
            store.update_email(account.id, id, |email| {
                if value {
                    email.keywords.insert(keyword.to_owned(), true);
                } else {
                    email.keywords.remove(keyword);
                }
            })?;
        }
        Ok(ids)
    }

    /// Brings the email cache up to date with `Email/changes`. Returns the
    /// ids of created, updated and destroyed emails. On the first call, or
    /// when the server cannot calculate the changes, only the current state
    /// is recorded and `reset` is set: callers then reload their listings.
    pub async fn sync_changes(&self, account: &Account) -> Result<SyncOutcome> {
        let lock = self.syncing.lock().expect("sync locks").entry(account.id).or_default().clone();
        let _turn = lock.lock().await;
        self.sync_changes_now(account).await
    }

    async fn sync_changes_now(&self, account: &Account) -> Result<SyncOutcome> {
        let mail = self.mail(account).await?;
        let mut outcome = SyncOutcome::default();
        let Some(mut state) = self.store().sync_state(account.id, "Email")? else {
            let current = mail.mail_state().await?;
            self.store().set_sync_state(account.id, "Email", Some(&current))?;
            outcome.reset = true;
            return Ok(outcome);
        };
        loop {
            let Some(changes) = mail.mail_changes(&state, 500).await? else {
                self.store().set_sync_state(account.id, "Email", None)?;
                return Box::pin(self.sync_changes_now(account)).await;
            };
            let store = self.store();
            store.save_emails(account.id, &changes.changed, false)?;
            store.delete_emails(account.id, &changes.destroyed)?;
            store.set_sync_state(account.id, "Email", Some(&changes.new_state))?;
            outcome.created.extend(changes.changed.iter().filter(|e| changes.created.contains(&e.id)).cloned());
            outcome.changed.extend(changes.changed.into_iter().map(|e| e.id));
            outcome.destroyed.extend(changes.destroyed);
            state = changes.new_state;
            if !changes.has_more {
                return Ok(outcome);
            }
        }
    }

    /// Whether the account's server lets the user manage app passwords and
    /// two-factor sign-in from Kastell (Stalwart 1.0+ over JMAP).
    pub async fn supports_account_security(&self, account: &Account) -> Result<bool> {
        if !account.is_jmap() {
            return Ok(false);
        }
        Ok(self.connect(account).await?.supports_account_security())
    }

    /// The account's app passwords, oldest first.
    pub async fn app_passwords(&self, account: &Account) -> Result<Vec<AppPassword>> {
        self.connect(account).await?.app_passwords().await
    }

    /// Creates an app password for another program. Its secret is in the
    /// answer and nowhere else.
    pub async fn create_app_password(
        &self,
        account: &Account,
        description: &str,
        expires_at: Option<&str>,
    ) -> Result<NewAppPassword> {
        self.connect(account).await?.create_app_password(description.trim(), expires_at).await
    }

    /// Revokes an app password. The one Kastell signs in with stays.
    pub async fn delete_app_password(&self, account: &Account, id: &str) -> Result<()> {
        if account.app_password_id.as_deref() == Some(id) {
            return Err(Error::Jmap { kind: "forbidden".into(), description: "Kastell signs in with it".into() });
        }
        self.connect(account).await?.delete_app_password(id).await
    }

    /// Whether signing in to the account needs a one-time code.
    pub async fn two_factor_enabled(&self, account: &Account) -> Result<bool> {
        self.connect(account).await?.two_factor_enabled().await
    }

    /// Turns on two-factor sign-in with `secret`, once `code` shows that the
    /// user's authenticator app has it. `password` is the account's real
    /// password, which the server asks for.
    ///
    /// An account that signs in to Kastell with that password would be
    /// locked out afterwards, so Kastell first makes an app password for
    /// itself (named `device`) and signs in with that from then on. Returns
    /// the account as it is saved now.
    pub async fn enable_two_factor(
        &self,
        account: &Account,
        password: &str,
        secret: &crate::totp::Secret,
        code: &str,
        device: &str,
    ) -> Result<Account> {
        if !secret.verify(code, crate::totp::now()) {
            return Err(Error::InvalidCode);
        }
        self.check_password(account, password).await?;
        let mut account = account.clone();
        if let AuthMethod::Password { username } = &account.auth {
            let created = self.connect(&account).await?.create_app_password(device, None).await?;
            let credentials = Credentials::Basic { username: username.clone(), password: created.secret.clone() };
            // Make sure the new password works before the old one is replaced.
            JmapClient::connect(self.http.clone(), &account.session_url, credentials).await?;
            self.secrets.set(account.id, SecretKind::Password, &created.secret)?;
            account.app_password_id = Some(created.password.id);
            self.store().save_account(&account)?;
            self.forget_connections(account.id);
        }
        let url = secret.url(account.email.domain(), &account.email.to_string());
        self.connect(&account).await?.enable_two_factor(password, &url).await?;
        Ok(account)
    }

    /// Turns two-factor sign-in off. Kastell keeps signing in with its app
    /// password, if it has one.
    pub async fn disable_two_factor(&self, account: &Account, password: &str, code: &str) -> Result<()> {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        self.connect(account).await?.disable_two_factor(password, &code).await
    }

    /// Replaces the password Kastell signs in with, for example with an app
    /// password after two-factor sign-in was turned on elsewhere. Checked
    /// with the server before it is kept.
    pub async fn replace_password(&self, account: &Account, password: &str) -> Result<()> {
        let AuthMethod::Password { username } = &account.auth else {
            return Err(Error::MissingCapability("password sign-in".into()));
        };
        if account.is_jmap() {
            let credentials = Credentials::Basic { username: username.clone(), password: password.into() };
            JmapClient::connect(self.http.clone(), &account.session_url, credentials).await?;
        }
        let old = self.secrets.get(account.id, SecretKind::Password)?;
        self.secrets.set(account.id, SecretKind::Password, password)?;
        self.forget_connections(account.id);
        if !account.is_jmap()
            && let Err(error) = self.mail(account).await?.mailboxes().await
        {
            // IMAP: the new password did not work; keep the old one.
            if let Some(old) = old {
                self.secrets.set(account.id, SecretKind::Password, &old)?;
            }
            self.forget_connections(account.id);
            return Err(error);
        }
        Ok(())
    }

    /// Checks the account's real password with the server, which refuses
    /// it once two-factor sign-in is on (that is reported as such).
    async fn check_password(&self, account: &Account, password: &str) -> Result<()> {
        let username = match &account.auth {
            AuthMethod::Password { username } => username.clone(),
            AuthMethod::OAuth { .. } => account.email.to_string(),
        };
        let credentials = Credentials::Basic { username, password: password.into() };
        JmapClient::connect(self.http.clone(), &account.session_url, credentials).await.map(|_| ())
    }

    /// Drops the cached connections of an account, after its credentials changed.
    fn forget_connections(&self, id: AccountId) {
        self.clients.lock().expect("clients mutex").remove(&id);
        self.imap.lock().expect("imap mutex").remove(&id);
    }

    /// The cached contacts of an account, sorted by name.
    pub fn cached_contacts(&self, account: AccountId) -> Result<Vec<Contact>> {
        self.store().contacts(account)
    }

    pub fn cached_address_books(&self, account: AccountId) -> Result<Vec<AddressBook>> {
        self.store().address_books(account)
    }

    /// Brings the contacts cache up to date. The first sync loads every
    /// card; later ones fetch only what changed. Returns whether anything
    /// changed. Servers without contacts have none, which is no error.
    pub async fn sync_contacts(&self, account: &Account) -> Result<bool> {
        if account.is_shared() {
            // Shared folders are mail only; their owner's calendars and
            // contacts come through the parent account, if shared.
            return Ok(false);
        }
        if !account.is_jmap() {
            return self.sync_dav_contacts(account).await.map_err(|e| dav_sync::dav_error(account, e));
        }
        let mut client = self.connect(account).await?;
        if client.contacts_account_id().is_err() {
            return Ok(false);
        }
        let mut changed = self.sync_contacts_of(account, &client, "", "").await?;
        // An address book shared since the session was fetched shows up as
        // a new account in a fresh session.
        if client.session_is_stale() {
            client = self.connect(account).await?;
        }
        let mut owners = Vec::new();
        for (owner, name) in client.session().shared_accounts(capability::CONTACTS) {
            match self.sync_contacts_of(account, &client.owned_by(&owner), &owner, &name).await {
                Ok(owner_changed) => {
                    changed |= owner_changed;
                    owners.push(owner);
                }
                Err(error) if shares_nothing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.store().keep_contact_owners(account.id, &owners)?;
        Ok(changed)
    }

    /// Syncs the address books and cards of one owner, `""` for the
    /// user's own.
    async fn sync_contacts_of(&self, account: &Account, client: &JmapClient, owner: &str, name: &str) -> Result<bool> {
        let mark = |mut contact: Contact| {
            contact.owner = owner.to_owned();
            contact
        };
        let mut books = client.address_books().await?;
        for book in &mut books {
            book.owner = owner.to_owned();
            book.owner_name = name.to_owned();
        }
        let cached: Vec<AddressBook> =
            self.store().address_books(account.id)?.into_iter().filter(|b| b.owner == owner).collect();
        let books_changed = cached != books;
        if books_changed {
            self.store().replace_address_books(account.id, owner, &books)?;
        }
        let state_key = if owner.is_empty() { CONTACT_STATE.to_owned() } else { format!("{CONTACT_STATE}:{owner}") };
        // Cards of an address book shared or unshared since the last sync
        // come or go without showing up as changes: fetch them all.
        let ids = |list: &[AddressBook]| list.iter().map(|b| b.id.clone()).collect::<std::collections::BTreeSet<_>>();
        if !owner.is_empty() && ids(&cached) != ids(&books) {
            self.store().set_sync_state(account.id, &state_key, None)?;
        }
        let Some(mut state) = self.store().sync_state(account.id, &state_key)? else {
            let (state, contacts) = client.all_contacts().await?;
            let contacts: Vec<Contact> = contacts.into_iter().map(mark).collect();
            {
                let store = self.store();
                store.replace_contacts(account.id, owner, &contacts)?;
                store.set_sync_state(account.id, &state_key, Some(&state))?;
            }
            self.learn_contact_keys(&contacts);
            return Ok(true);
        };
        let mut changed = books_changed;
        loop {
            let changes = match client.contact_changes(&state, 500).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => {
                    self.store().set_sync_state(account.id, &state_key, None)?;
                    return Box::pin(self.sync_contacts_of(account, client, owner, name)).await;
                }
                other => other?,
            };
            let updated: Vec<Contact> = changes.changed.into_iter().map(mark).collect();
            {
                let store = self.store();
                store.save_contacts(account.id, &updated)?;
                store.delete_contacts(account.id, owner, &changes.destroyed)?;
                store.set_sync_state(account.id, &state_key, Some(&changes.new_state))?;
            }
            self.learn_contact_keys(&updated);
            changed |= !updated.is_empty() || !changes.destroyed.is_empty();
            state = changes.new_state;
            if !changes.has_more {
                return Ok(changed);
            }
        }
    }

    /// Creates a contact (`id` is `None`) or updates one, and caches the
    /// card as the server now has it.
    pub async fn save_contact(&self, account: &Account, id: Option<&str>, draft: &ContactDraft) -> Result<Contact> {
        self.save_contact_in(account, "", id, draft).await
    }

    /// Like [`Self::save_contact`], for a card in the address books of
    /// `owner` (someone who shares them; empty for the user's own).
    pub async fn save_contact_in(
        &self,
        account: &Account,
        owner: &str,
        id: Option<&str>,
        draft: &ContactDraft,
    ) -> Result<Contact> {
        if !account.is_jmap() {
            return self.save_dav_contact(account, id, draft).await;
        }
        let client = self.connect(account).await?.owned_by(owner);
        let id = match id {
            Some(id) => {
                client.update_contact(id, draft).await?;
                id.to_owned()
            }
            None => {
                let mut books: Vec<AddressBook> =
                    self.store().address_books(account.id)?.into_iter().filter(|b| b.owner == owner).collect();
                if books.is_empty() {
                    books = client.address_books().await?;
                    if owner.is_empty() {
                        self.store().replace_address_books(account.id, "", &books)?;
                    }
                }
                let book = default_address_book(&books).ok_or_else(|| Error::Jmap {
                    kind: "forbidden".into(),
                    description: "no address book that may be written".into(),
                })?;
                client.create_contact(&book.id, draft).await?
            }
        };
        let mut contact = client
            .contacts(std::slice::from_ref(&id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("contact {id} is gone") })?;
        contact.owner = owner.to_owned();
        self.store().save_contacts(account.id, std::slice::from_ref(&contact))?;
        Ok(contact)
    }

    pub async fn delete_contact(&self, account: &Account, id: &str) -> Result<()> {
        self.delete_contact_in(account, "", id).await
    }

    /// Like [`Self::delete_contact`], in the address books of `owner`.
    pub async fn delete_contact_in(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        if !account.is_jmap() {
            return self.delete_dav_contact(account, id).await;
        }
        self.connect(account).await?.owned_by(owner).destroy_contact(id).await?;
        self.store().delete_contacts(account.id, owner, &[id.to_owned()])
    }

    /// Shares an address book of the user's own with another user of the
    /// server, found by address. `None` stops sharing.
    pub async fn share_address_book(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_address_book_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_address_book`], for a principal known by id.
    pub async fn set_address_book_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        self.connect(account).await?.share_address_book(id, principal, rights).await?;
        self.sync_contacts(account).await.map(drop)
    }

    /// Addresses from the contacts of all accounts whose name or address
    /// contains the text, for completing recipients. Each address once.
    pub fn suggest_recipients(&self, text: &str, limit: usize) -> Result<Vec<Address>> {
        let text = text.trim().to_lowercase();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = std::collections::HashSet::new();
        let mut starts = Vec::new();
        let mut contains = Vec::new();
        for contact in self.store().all_contacts()? {
            let name = contact.display_name();
            let name_lower = name.to_lowercase();
            for email in contact.emails() {
                let address = email.address.to_lowercase();
                if !(name_lower.contains(&text) || address.contains(&text)) || !seen.insert(address.clone()) {
                    continue;
                }
                let starts_with =
                    address.starts_with(&text) || name_lower.split_whitespace().any(|word| word.starts_with(&text));
                let suggestion = Address { name: (name != email.address).then(|| name.clone()), email: email.address };
                if starts_with { starts.push(suggestion) } else { contains.push(suggestion) }
            }
        }
        starts.extend(contains);
        starts.truncate(limit);
        Ok(starts)
    }

    pub fn cached_calendars(&self, account: AccountId) -> Result<Vec<Calendar>> {
        self.store().calendars(account)
    }

    /// The cached events of an account; recurring ones once each.
    pub fn cached_events(&self, account: AccountId) -> Result<Vec<Event>> {
        self.store().events(account)
    }

    /// Brings the calendar cache up to date, like [`Self::sync_contacts`]:
    /// the user's own calendars and those other users share with them.
    pub async fn sync_calendars(&self, account: &Account) -> Result<bool> {
        if account.is_shared() {
            // Shared folders are mail only; their owner's calendars and
            // contacts come through the parent account, if shared.
            return Ok(false);
        }
        if !account.is_jmap() {
            return self.sync_dav_calendars(account).await.map_err(|e| dav_sync::dav_error(account, e));
        }
        let mut client = self.connect(account).await?;
        if client.calendars_account_id().is_err() {
            return Ok(false);
        }
        let mut changed = self.sync_calendars_of(account, &client, "", "").await?;
        // A calendar shared since the session was fetched shows up as a new
        // account in a fresh session.
        if client.session_is_stale() {
            client = self.connect(account).await?;
        }
        let mut owners = Vec::new();
        for (owner, name) in client.session().shared_accounts(capability::CALENDARS) {
            match self.sync_calendars_of(account, &client.owned_by(&owner), &owner, &name).await {
                Ok(owner_changed) => {
                    changed |= owner_changed;
                    owners.push(owner);
                }
                Err(error) if shares_nothing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.store().keep_calendar_owners(account.id, &owners)?;
        Ok(changed)
    }

    /// Syncs the calendars of one owner, `""` for the user's own.
    async fn sync_calendars_of(&self, account: &Account, client: &JmapClient, owner: &str, name: &str) -> Result<bool> {
        let mark = |mut event: Event| {
            event.owner = owner.to_owned();
            event
        };
        let mut calendars = client.calendars().await?;
        for calendar in &mut calendars {
            calendar.owner = owner.to_owned();
            calendar.owner_name = name.to_owned();
        }
        let cached: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner == owner).collect();
        let calendars_changed = cached != calendars;
        if calendars_changed {
            self.store().replace_calendars(account.id, owner, &calendars)?;
        }
        let state_key = if owner.is_empty() { EVENT_STATE.to_owned() } else { format!("{EVENT_STATE}:{owner}") };
        // When someone shares another calendar, or stops sharing one, its
        // events come or go without showing up as changes: fetch them all.
        let ids = |list: &[Calendar]| list.iter().map(|c| c.id.clone()).collect::<std::collections::BTreeSet<_>>();
        if !owner.is_empty() && ids(&cached) != ids(&calendars) {
            self.store().set_sync_state(account.id, &state_key, None)?;
        }
        let Some(mut state) = self.store().sync_state(account.id, &state_key)? else {
            let (state, events) = client.all_events().await?;
            let events: Vec<Event> = events.into_iter().map(mark).collect();
            let store = self.store();
            store.replace_events(account.id, owner, &events)?;
            store.set_sync_state(account.id, &state_key, Some(&state))?;
            return Ok(true);
        };
        let mut changed = calendars_changed;
        loop {
            let changes = match client.event_changes(&state, 500).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => {
                    self.store().set_sync_state(account.id, &state_key, None)?;
                    return Box::pin(self.sync_calendars_of(account, client, owner, name)).await;
                }
                other => other?,
            };
            let store = self.store();
            let updated: Vec<Event> = changes.changed.into_iter().map(mark).collect();
            store.save_events(account.id, &updated)?;
            store.delete_events(account.id, owner, &changes.destroyed)?;
            store.set_sync_state(account.id, &state_key, Some(&changes.new_state))?;
            changed |= !updated.is_empty() || !changes.destroyed.is_empty();
            state = changes.new_state;
            if !changes.has_more {
                return Ok(changed);
            }
        }
    }

    /// The user's own calendars, from the cache or else the server.
    async fn own_calendars(&self, account: &Account, client: &JmapClient) -> Result<Vec<Calendar>> {
        let calendars: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner.is_empty()).collect();
        if !calendars.is_empty() {
            return Ok(calendars);
        }
        let calendars = client.calendars().await?;
        self.store().replace_calendars(account.id, "", &calendars)?;
        Ok(calendars)
    }

    /// Creates an event (`existing` is `None`) or updates one, and caches the
    /// event as the server now has it. A new event without a calendar goes
    /// to the default one.
    pub async fn save_event(&self, account: &Account, existing: Option<&Event>, draft: &EventDraft) -> Result<Event> {
        let owner = existing.map(|e| e.owner.clone()).unwrap_or_default();
        self.save_event_in(account, &owner, existing, draft).await
    }

    /// Like [`Self::save_event`], in the calendars of `owner` (`""` for the
    /// user's own, else another user's account that shares them).
    pub async fn save_event_in(
        &self,
        account: &Account,
        owner: &str,
        existing: Option<&Event>,
        draft: &EventDraft,
    ) -> Result<Event> {
        if !account.is_jmap() {
            return self.save_dav_event(account, existing, draft).await;
        }
        let client = self.connect(account).await?.owned_by(owner);
        let id = match existing {
            Some(event) => {
                client.update_event(event, draft).await?;
                event.id.clone()
            }
            None => {
                let mut draft = draft.clone();
                if draft.calendar_id.is_empty() {
                    let calendars = self.own_calendars(account, &client).await?;
                    draft.calendar_id = default_calendar(&calendars)
                        .ok_or_else(|| Error::Jmap {
                            kind: "forbidden".into(),
                            description: "no calendar that may be written".into(),
                        })?
                        .id
                        .clone();
                }
                client.create_event(&draft).await?
            }
        };
        let mut event = client
            .events(std::slice::from_ref(&id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("event {id} is gone") })?;
        event.owner = owner.to_owned();
        self.store().save_events(account.id, std::slice::from_ref(&event))?;
        Ok(event)
    }

    /// The vacation response of an account.
    pub async fn vacation(&self, account: &Account) -> Result<Vacation> {
        if !account.is_jmap() {
            return self.sieve_vacation(account).await;
        }
        self.connect(account).await?.vacation().await
    }

    pub async fn save_vacation(&self, account: &Account, vacation: &Vacation) -> Result<()> {
        if !account.is_jmap() {
            return self.save_sieve_vacation(account, vacation).await;
        }
        self.connect(account).await?.set_vacation(vacation).await
    }

    /// The storage limits of the account; empty if it has none.
    pub async fn quotas(&self, account: &Account) -> Result<Vec<Quota>> {
        self.connect(account).await?.quotas().await
    }

    /// Whether the server stores the account's mail encrypted.
    pub async fn storage_encryption(&self, account: &Account) -> Result<StorageEncryption> {
        self.connect(account).await?.storage_encryption().await
    }

    /// Lets the server encrypt the mail it stores for the account with the
    /// account's own public key: the OpenPGP key, or the S/MIME certificate.
    /// Only Kastell, with the secret key, can read that mail afterwards.
    pub async fn enable_storage_encryption(&self, account: &Account, key: StorageKey) -> Result<()> {
        let (public, fingerprint) = match key {
            StorageKey::OpenPgp => {
                let certificate = self
                    .openpgp_key(account.id)?
                    .ok_or_else(|| Error::Crypto("the account has no OpenPGP key".into()))?;
                (certificate.armored()?, certificate.fingerprint())
            }
            StorageKey::Smime => {
                let certificate = self
                    .smime_identity(account.id)?
                    .ok_or_else(|| Error::Crypto("the account has no S/MIME certificate".into()))?;
                (certificate.pem(), certificate.fingerprint())
            }
        };
        let description = format!("Kastell ({})", account.email);
        self.connect(account).await?.enable_storage_encryption(&public, &fingerprint, &description).await
    }

    /// Stops encrypting newly stored mail; encrypted mail stays encrypted.
    pub async fn disable_storage_encryption(&self, account: &Account) -> Result<()> {
        self.connect(account).await?.disable_storage_encryption().await
    }

    /// The filter rules Kastell keeps on the server.
    pub async fn filters(&self, account: &Account) -> Result<Filters> {
        if !account.is_jmap() {
            return self.sieve_filters(account).await;
        }
        self.connect(account).await?.filters().await
    }

    pub async fn save_filters(&self, account: &Account, rules: &[Rule]) -> Result<()> {
        if !account.is_jmap() {
            return self.save_sieve_filters(account, rules).await;
        }
        self.connect(account).await?.save_filters(rules).await
    }

    /// The meeting invitation in an email, if it carries one the server
    /// can read.
    pub async fn invitation(&self, account: &Account, email: &Email) -> Result<Option<Invitation>> {
        let Some(blob) = crate::jmap::invitation_part(email).and_then(|p| p.blob_id.clone()) else { return Ok(None) };
        if !account.is_jmap() {
            return Ok(None);
        }
        let client = self.connect(account).await?;
        if client.calendars_account_id().is_err() {
            return Ok(None);
        }
        client.invitation(&blob, &account.email.to_string()).await
    }

    /// Answers an invitation (see [`JmapClient::answer_invitation`]): new
    /// events go to the default calendar. Returns the invitation as it now
    /// stands.
    pub async fn answer_invitation(
        &self,
        account: &Account,
        invitation: &Invitation,
        reply: Reply,
    ) -> Result<Invitation> {
        let client = self.connect(account).await?;
        let calendars = self.own_calendars(account, &client).await?;
        let calendar_id = default_calendar(&calendars).map(|c| c.id.clone()).unwrap_or_default();
        let id = client.answer_invitation(invitation, reply, &calendar_id).await?;
        let event = client.events(std::slice::from_ref(&id)).await?.into_iter().next();
        if let Some(event) = &event {
            self.store().save_events(account.id, std::slice::from_ref(event))?;
        }
        Ok(Invitation { existing: event, ..invitation.clone() })
    }

    /// Removes a cancelled meeting from the calendar.
    pub async fn remove_cancelled_meeting(&self, account: &Account, invitation: &Invitation) -> Result<Invitation> {
        if let Some(event) = &invitation.existing {
            self.delete_event(account, &event.id).await?;
        }
        Ok(Invitation { existing: None, ..invitation.clone() })
    }

    /// Creates a calendar of the user's own and brings the cache up to date.
    pub async fn create_calendar(
        &self,
        account: &Account,
        name: &str,
        color: Option<&str>,
        default: bool,
    ) -> Result<String> {
        let id = self.connect(account).await?.create_calendar(name, color, default).await?;
        self.sync_calendars(account).await?;
        Ok(id)
    }

    /// Changes a calendar (name, colour, shown, switched on, order) and
    /// brings the cache up to date.
    pub async fn update_calendar(
        &self,
        account: &Account,
        owner: &str,
        id: &str,
        change: &CalendarChange,
    ) -> Result<()> {
        self.update_calendars(account, owner, &[(id.to_owned(), change.clone())]).await
    }

    /// Changes several calendars of one owner, for example their order,
    /// and syncs once at the end.
    pub async fn update_calendars(
        &self,
        account: &Account,
        owner: &str,
        changes: &[(String, CalendarChange)],
    ) -> Result<()> {
        if !account.is_jmap() {
            return self.update_dav_calendars(account, changes);
        }
        let client = self.connect(account).await?.owned_by(owner);
        for (id, change) in changes {
            client.update_calendar(id, change).await?;
        }
        self.sync_calendars(account).await.map(drop)
    }

    pub async fn set_default_calendar(&self, account: &Account, id: &str) -> Result<()> {
        self.connect(account).await?.set_default_calendar(id).await?;
        self.sync_calendars(account).await.map(drop)
    }

    /// Deletes a calendar of the user's own and its events on the server and
    /// in the cache.
    pub async fn delete_calendar(&self, account: &Account, id: &str) -> Result<()> {
        self.connect(account).await?.destroy_calendar(id).await?;
        let gone: Vec<String> = self
            .store()
            .events(account.id)?
            .into_iter()
            .filter(|e| e.owner.is_empty() && e.calendar_id() == id)
            .map(|e| e.id)
            .collect();
        self.store().delete_events(account.id, "", &gone)?;
        self.sync_calendars(account).await.map(drop)
    }

    /// Shares a calendar of the user's own with another user of the server,
    /// found by address, or changes what they may do. `None` stops sharing.
    pub async fn share_calendar(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_calendar_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_calendar`], for a principal known by id, for
    /// example to stop sharing with someone in the list of shares.
    pub async fn set_calendar_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        self.connect(account).await?.share_calendar(id, principal, rights).await?;
        self.sync_calendars(account).await.map(drop)
    }

    /// Shares a folder of the account with the user who has the address
    /// `email` (`None` stops sharing), and returns the folders as they are now.
    pub async fn share_mailbox(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<MailboxShare>,
    ) -> Result<Vec<Mailbox>> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_mailbox_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_mailbox`], for a principal known by id, for
    /// example to change or end a share in the list of shares.
    pub async fn set_mailbox_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<MailboxShare>,
    ) -> Result<Vec<Mailbox>> {
        if account.is_shared() {
            return Err(Error::Jmap { kind: "forbidden".into(), description: "another user's folder".into() });
        }
        self.connect(account).await?.share_mailbox(id, principal, rights).await?;
        self.sync_mailboxes(account).await
    }

    /// The names of principals, for showing whom a calendar is shared with.
    pub async fn principal_names(&self, account: &Account, ids: &[String]) -> Result<BTreeMap<String, String>> {
        self.connect(account).await?.principal_names(ids).await
    }

    pub async fn delete_event(&self, account: &Account, id: &str) -> Result<()> {
        self.delete_event_in(account, "", id).await
    }

    /// Like [`Self::delete_event`], in the calendars of `owner`.
    pub async fn delete_event_in(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        if !account.is_jmap() {
            return self.delete_dav_event(account, id).await;
        }
        self.connect(account).await?.owned_by(owner).destroy_event(id).await?;
        self.store().delete_events(account.id, owner, &[id.to_owned()])
    }

    /// Listens for push notifications of an account and reports the
    /// account on `notify` whenever mail, mailboxes, contacts or events
    /// change, and every few minutes as its [`SyncSettings`] say.
    /// Reconnects with growing pauses after errors, and at once when the
    /// account's connection settings change. Ends when `notify` is closed
    /// or the account was removed.
    pub async fn watch(&self, account: Account, notify: tokio::sync::mpsc::UnboundedSender<AccountId>) {
        let id = account.id;
        let mut restarts = self.restarts.subscribe();
        let mut pause = PUSH_RETRY_MIN;
        loop {
            if notify.is_closed() {
                return;
            }
            // Settings may have changed since the last round.
            let Ok(Some(account)) = self.store().account(id) else { return };
            let started = std::time::Instant::now();
            let poll = async {
                match account.sync.poll_every() {
                    Some(every) => loop {
                        tokio::time::sleep(every).await;
                        let _ = notify.send(id);
                    },
                    None => std::future::pending().await,
                }
            };
            let restart = async {
                loop {
                    match restarts.recv().await {
                        Ok(changed) if changed == id => return,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => std::future::pending().await,
                        _ => {}
                    }
                }
            };
            let listen = self.listen(&account, &notify);
            let result = tokio::select! {
                result = listen => result,
                () = poll => Ok(()),
                () = restart => {
                    pause = PUSH_RETRY_MIN;
                    let _ = notify.send(id);
                    continue;
                }
                () = notify.closed() => return,
            };
            if let Err(error) = result {
                tracing::info!(%error, account = %id, "push connection ended");
            }
            // A connection that lived for a while was fine: start over with short pauses.
            if started.elapsed() > PUSH_RETRY_MAX {
                pause = PUSH_RETRY_MIN;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(PUSH_RETRY_MAX);
            // Changes may have been missed while disconnected.
            let _ = notify.send(id);
        }
    }

    /// Push for one account until the connection fails; never ends when
    /// push is off.
    async fn listen(&self, account: &Account, notify: &tokio::sync::mpsc::UnboundedSender<AccountId>) -> Result<()> {
        if !account.sync.push {
            return std::future::pending().await;
        }
        if !account.is_jmap() {
            // IMAP: IDLE on the inbox; the sync finds out what changed.
            let config = self.imap_config(account).await?;
            return ImapBackend::watch(&config, || {
                let _ = notify.send(account.id);
            })
            .await;
        }
        let client = self.connect(account).await?;
        let mail_account = client.mail_account_id().unwrap_or_default();
        let contacts_account = client.contacts_account_id().unwrap_or_default();
        let calendars_account = client.calendars_account_id().unwrap_or_default();
        client
            .listen(|change| {
                if change.touches(&mail_account, &["Email", "Mailbox", "Thread", "EmailDelivery"])
                    || change.touches(&contacts_account, &["ContactCard", "AddressBook"])
                    || change.touches(&calendars_account, &["CalendarEvent", "Calendar"])
                {
                    let _ = notify.send(account.id);
                }
            })
            .await
    }

    /// One email with its body, or `None` if it does not exist.
    pub async fn email(&self, account: &Account, email_id: &str) -> Result<Option<Email>> {
        let mut emails = self.mail(account).await?.emails_with_bodies(&[email_id.to_owned()]).await?;
        self.learn_autocrypt(&emails);
        Ok(emails.pop())
    }

    /// Remembers the keys senders announce in their Autocrypt headers.
    /// Failures only mean a key is not learned.
    fn learn_autocrypt(&self, emails: &[Email]) {
        for certificate in emails.iter().filter_map(crate::crypto::autocrypt::announced) {
            if let Err(error) = self.keyring(|keyring| keyring.learn(&certificate, KeySource::Autocrypt)) {
                tracing::warn!(%error, "could not store an Autocrypt key");
            }
        }
    }

    /// Remembers the OpenPGP keys stored in contact cards.
    fn learn_contact_keys(&self, contacts: &[Contact]) {
        for data in contacts.iter().flat_map(Contact::crypto_keys) {
            let Ok(certificates) = Certificate::parse_all(&data) else { continue };
            for certificate in certificates {
                if let Err(error) = self.keyring(|keyring| keyring.learn(&certificate, KeySource::Contact)) {
                    tracing::warn!(%error, "could not store a contact's key");
                }
            }
        }
    }

    /// Looks up keys for addresses in their domains' Web Key Directories
    /// and returns the addresses a key was found for.
    pub async fn lookup_keys(&self, emails: &[String]) -> Result<Vec<String>> {
        let mut found = Vec::new();
        for email in emails {
            if let Some(certificate) = crate::crypto::wkd::lookup(&self.http, email).await? {
                self.keyring(|keyring| keyring.learn(&certificate, KeySource::Wkd))?;
                found.push(email.clone());
            }
        }
        Ok(found)
    }

    /// How assistants may use an account through MCP.
    pub fn mcp_access(&self, account: AccountId) -> Result<crate::mcp::Access> {
        self.store().mcp_access(account)
    }

    pub fn set_mcp_access(&self, account: AccountId, access: crate::mcp::Access) -> Result<()> {
        self.store().set_mcp_access(account, access)
    }

    /// Requests that wait for the user's confirmation, oldest first.
    /// Requests left behind by a stopped MCP server expire here.
    pub fn pending_mcp_requests(&self) -> Result<Vec<crate::mcp::Request>> {
        let store = self.store();
        let now = SystemTime::now();
        let mut pending = store.pending_mcp_requests()?;
        for stale in pending.iter().filter(|r| r.is_stale(now)) {
            store.decide_mcp_request(&stale.id, crate::mcp::RequestStatus::Expired)?;
        }
        pending.retain(|r| !r.is_stale(now));
        Ok(pending)
    }

    /// The user approves or denies a request.
    pub fn decide_mcp_request(&self, id: &str, approve: bool) -> Result<bool> {
        use crate::mcp::RequestStatus;
        self.store().decide_mcp_request(id, if approve { RequestStatus::Approved } else { RequestStatus::Denied })
    }

    /// Puts an action in front of the user without waiting for the answer.
    pub fn request_confirmation(&self, account: AccountId, action: crate::mcp::Action) -> Result<crate::mcp::Request> {
        let request = crate::mcp::Request::new(account, action);
        self.store().save_mcp_request(&request)?;
        Ok(request)
    }

    /// Asks the user to confirm an action in Kastell and waits for the
    /// answer. Gives up after `timeout`; the request then expires.
    pub async fn confirm(
        &self,
        account: AccountId,
        action: crate::mcp::Action,
        timeout: std::time::Duration,
    ) -> Result<crate::mcp::RequestStatus> {
        use crate::mcp::RequestStatus;
        let request = self.request_confirmation(account, action)?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let status = self.store().mcp_request(&request.id)?.map(|r| r.status).unwrap_or(RequestStatus::Denied);
            if status != RequestStatus::Pending {
                return Ok(status);
            }
            if std::time::Instant::now() >= deadline {
                self.store().decide_mcp_request(&request.id, RequestStatus::Expired)?;
                // The user may have decided at the last moment.
                return Ok(self.store().mcp_request(&request.id)?.map(|r| r.status).unwrap_or(RequestStatus::Expired));
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }

    fn keyring<T>(&self, then: impl FnOnce(&Keyring<'_>) -> Result<T>) -> Result<T> {
        let store = self.store();
        then(&Keyring::new(&store, self.secrets.as_ref()))
    }

    /// The certificate of the account's OpenPGP key in use, if it has one.
    pub fn openpgp_key(&self, account: AccountId) -> Result<Option<Certificate>> {
        self.keyring(|keyring| Ok(keyring.signing_key(account)?.map(|key| key.key.certificate())))
    }

    /// Creates a new OpenPGP key for the account's address.
    pub fn create_openpgp_key(&self, account: &Account) -> Result<Certificate> {
        let name = if account.display_name == account.email.to_string() { "" } else { &account.display_name };
        self.keyring(|keyring| keyring.create_key(account.id, name, &account.email.to_string()))
    }

    /// Imports a secret key backup that `passphrase` unlocks.
    pub fn import_openpgp_key(&self, account: AccountId, data: &[u8], passphrase: &str) -> Result<Certificate> {
        self.keyring(|keyring| keyring.import_secret_key(account, data, passphrase))
    }

    /// A backup of the key in use, locked with `passphrase`.
    pub fn export_openpgp_key(&self, account: AccountId, passphrase: &str) -> Result<String> {
        self.keyring(|keyring| {
            let key = keyring.signing_key(account)?.ok_or_else(|| Error::Crypto("no OpenPGP key".into()))?;
            keyring.export_secret_key(account, &key.key.fingerprint(), passphrase)
        })
    }

    /// Removes the key in use. Older keys of the account remain.
    pub fn remove_openpgp_key(&self, account: AccountId, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| {
            keyring.remove_secret_key(fingerprint)?;
            // Without the secret key, the own certificate is just clutter.
            if keyring.secret_keys(account)?.iter().all(|key| key.key.fingerprint() != fingerprint) {
                keyring.remove_certificate(fingerprint)?;
            }
            Ok(())
        })
    }

    /// Imports the public keys of correspondents from a file.
    pub fn import_certificates(&self, data: &[u8]) -> Result<Vec<Certificate>> {
        self.keyring(|keyring| keyring.import_certificates(data, KeySource::Import))
    }

    /// Every known public key, most recently updated first.
    pub fn certificates(&self) -> Result<Vec<Certificate>> {
        self.keyring(|keyring| keyring.certificates())
    }

    /// Every known public key with where it came from.
    pub fn certificates_with_source(&self) -> Result<Vec<(Certificate, KeySource)>> {
        self.keyring(|keyring| keyring.certificates_with_source())
    }

    pub fn remove_certificate(&self, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| keyring.remove_certificate(fingerprint))
    }

    /// The recipients of a draft that have no public key (or, for S/MIME,
    /// certificate) to encrypt to.
    pub fn missing_certificates(&self, draft: &Draft) -> Result<Vec<String>> {
        let emails = draft.recipients().map(|a| a.email.as_str());
        if draft.smime {
            return self.keyring(|keyring| keyring.missing_smime_certificates(emails));
        }
        self.keyring(|keyring| keyring.missing_certificates(emails))
    }

    /// The certificate of the account's S/MIME identity in use, if it has one.
    pub fn smime_identity(&self, account: AccountId) -> Result<Option<SmimeCertificate>> {
        self.keyring(|keyring| Ok(keyring.smime_identity_certificates(account)?.into_iter().next()))
    }

    /// Imports the account's S/MIME certificate and key from a PKCS #12 file.
    pub fn import_smime_identity(&self, account: AccountId, data: &[u8], password: &str) -> Result<SmimeCertificate> {
        self.keyring(|keyring| keyring.import_smime_identity(account, data, password))
    }

    pub fn remove_smime_identity(&self, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| keyring.remove_smime_identity(fingerprint))
    }

    /// Every known S/MIME certificate of others, with its source and
    /// whether it is a CA the user trusts.
    pub fn smime_certificates(&self) -> Result<Vec<(SmimeCertificate, KeySource, bool)>> {
        self.keyring(|keyring| keyring.smime_certificates())
    }

    /// Imports certificates of correspondents, or CAs to trust.
    pub fn import_smime_certificates(&self, data: &[u8]) -> Result<Vec<SmimeCertificate>> {
        self.keyring(|keyring| keyring.import_smime_certificates(data))
    }

    pub fn remove_smime_certificate(&self, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| keyring.remove_smime_certificate(fingerprint))
    }

    /// The Autocrypt header for a message from the account's key, if it has
    /// one and the sender is the account's address.
    fn autocrypt_header(&self, account: &Account, draft: &Draft) -> Option<String> {
        let from = draft.from.as_ref()?;
        let key = self.openpgp_key(account.id).ok()??;
        key.has_email(&from.email).then(|| crate::crypto::autocrypt::header(&from.email, &key).ok()).flatten()
    }

    /// The signed or encrypted message as it goes out, built locally.
    async fn protected_message(&self, account: &Account, draft: &Draft) -> Result<Vec<u8>> {
        let mail = self.mail(account).await?;
        let mut attachments = Vec::new();
        for attachment in &draft.attachments {
            let data = mail.download(&attachment.blob_id, &attachment.media_type, &attachment.name).await?;
            attachments.push(MimeAttachment {
                name: attachment.name.clone(),
                media_type: attachment.media_type.clone(),
                data,
            });
        }
        let from = draft.from.as_ref().ok_or_else(|| Error::Crypto("a message needs a sender".into()))?;
        let envelope = draft.mime_envelope();
        let content = Content { text: draft.body.clone(), html: None, attachments };
        if draft.smime {
            return self.keyring(|keyring| smime_message(keyring, account, draft, from, &envelope, &content));
        }
        self.keyring(|keyring| {
            let signer = keyring.signing_key(account.id)?;
            if draft.encrypt {
                let mut recipients = Vec::new();
                let mut missing = Vec::new();
                for address in draft.recipients().chain(std::iter::once(from)) {
                    match keyring.certificate_for(&address.email)? {
                        Some(certificate) => recipients.push(certificate),
                        None if std::ptr::eq(address, from) => {}
                        None => missing.push(address.email.clone()),
                    }
                }
                if !missing.is_empty() {
                    return Err(Error::Crypto(format!("no public key for {}", missing.join(", "))));
                }
                if let Some(own) = &signer {
                    recipients.push(own.key.certificate());
                }
                let mut seen = std::collections::HashSet::new();
                recipients.retain(|certificate| seen.insert(certificate.fingerprint()));
                let recipients: Vec<&Certificate> = recipients.iter().collect();
                let signer = signer.as_ref().filter(|_| draft.sign).map(UnlockedKey::as_pair);
                pgp_mime::build(&envelope, &content, Protection::Encrypt { recipients: &recipients, signer })
            } else {
                let signer = signer.ok_or_else(|| Error::Crypto("no OpenPGP key to sign with".into()))?;
                pgp_mime::build(
                    &envelope,
                    &content,
                    Protection::Sign { key: &signer.key, passphrase: &signer.passphrase },
                )
            }
        })
    }

    /// Opens a signed or encrypted email: decrypts it with the account's
    /// keys and checks its signature. `None` if the email is not protected.
    /// The result is not cached, so decrypted content never reaches the disk.
    pub async fn open_protected(&self, account: &Account, email: &Email) -> Result<Option<Opened>> {
        if !crate::crypto::looks_protected(email) {
            return Ok(None);
        }
        let raw = self.mail(account).await?.download(&email.blob_id, "message/rfc822", "message.eml").await?;
        self.keyring(|keyring| {
            let keys = keyring.secret_keys(account.id)?;
            let pgp: Vec<_> = keys.iter().map(UnlockedKey::as_pair).collect();
            let known = keyring.certificates()?;
            let known: Vec<_> = known.iter().collect();
            let identities = keyring.smime_identities(account.id)?;
            let smime: Vec<_> = identities.iter().collect();
            let trusted = keyring.trusted_cas()?;
            let trusted: Vec<_> = trusted.iter().collect();
            let keys = pgp_mime::Keys { pgp: &pgp, known: &known, smime: &smime, trusted: &trusted };
            let opened = pgp_mime::open_with(&raw, &keys)?;
            // A signed S/MIME message brings the sender's certificate.
            if let Some(opened) = &opened
                && let Err(error) = keyring.learn_smime(&opened.certificates)
            {
                tracing::warn!(%error, "could not store S/MIME certificates");
            }
            Ok(opened)
        })
    }

    /// Removes an account, its cache and its secrets.
    pub fn remove_account(&self, id: AccountId) -> Result<()> {
        // The folders others share with the account go with it.
        for shared in self.accounts()?.into_iter().filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == id)) {
            self.forget_connections(shared.id);
            self.store().delete_account(shared.id)?;
        }
        self.forget_connections(id);
        self.store().delete_account(id)?;
        self.secrets.delete_all(id)
    }

    /// Brings the accounts for folders other users share with `parent` in
    /// line with its server: one per sharing user, added after the
    /// accounts there are, removed when nothing is shared any more.
    /// Returns whether anything changed.
    pub async fn sync_shared_accounts(&self, parent: &Account) -> Result<bool> {
        if !parent.is_jmap() || parent.is_shared() {
            return Ok(false);
        }
        let session = self.connect(parent).await?.session().clone();
        let offered = session.shared_accounts(capability::MAIL);
        let existing: Vec<Account> =
            self.accounts()?.into_iter().filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == parent.id)).collect();
        let mut changed = false;
        for old in &existing {
            let shared = old.shared.as_ref().expect("filtered");
            if !offered.iter().any(|(id, _)| *id == shared.account_id) {
                self.forget_connections(old.id);
                self.store().delete_account(old.id)?;
                changed = true;
            }
        }
        for (account_id, owner) in offered {
            if existing.iter().any(|a| a.shared.as_ref().is_some_and(|s| s.account_id == account_id)) {
                continue;
            }
            let mut account = Account::new(parent.email.clone(), parent.session_url.clone(), parent.auth.clone());
            account.display_name = owner.clone();
            account.shared = Some(crate::account::SharedMail { parent: parent.id, account_id, owner });
            self.store().save_account(&account)?;
            changed = true;
        }
        Ok(changed)
    }
}

/// Builds an S/MIME signed or encrypted message. Encrypted mail also goes
/// to the sender's own certificate, so it stays readable in Sent.
fn smime_message(
    keyring: &Keyring<'_>,
    account: &Account,
    draft: &Draft,
    from: &Address,
    envelope: &Envelope,
    content: &Content,
) -> Result<Vec<u8>> {
    let identity = keyring.smime_identities(account.id)?.into_iter().next();
    if !draft.encrypt {
        let identity = identity.ok_or_else(|| Error::Crypto("no S/MIME certificate to sign with".into()))?;
        return pgp_mime::build(envelope, content, Protection::SmimeSign { identity: &identity });
    }
    let mut recipients = Vec::new();
    let mut missing = Vec::new();
    for address in draft.recipients() {
        match keyring.smime_certificate_for(&address.email)? {
            Some(certificate) => recipients.push(certificate),
            None => missing.push(address.email.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(Error::Crypto(format!("no S/MIME certificate for {}", missing.join(", "))));
    }
    match &identity {
        Some(identity) => recipients.push(identity.certificate.clone()),
        None => recipients.extend(keyring.smime_certificate_for(&from.email)?),
    }
    let mut seen = std::collections::HashSet::new();
    recipients.retain(|certificate| seen.insert(certificate.fingerprint()));
    let recipients: Vec<&SmimeCertificate> = recipients.iter().collect();
    let signer = identity.as_ref().filter(|_| draft.sign);
    pgp_mime::build(envelope, content, Protection::SmimeEncrypt { recipients: &recipients, signer })
}

/// `Email/set` patches that move the emails that are in `from` to `to`.
pub fn move_patches(emails: &[Email], from: &str, to: &str) -> serde_json::Map<String, serde_json::Value> {
    emails
        .iter()
        .filter(|e| e.is_in(from) && from != to)
        .map(|e| {
            let patch = serde_json::json!({ format!("mailboxIds/{from}"): null, format!("mailboxIds/{to}"): true });
            (e.id.clone(), patch)
        })
        .collect()
}

/// Patches that mark the messages in `from` as spam or not spam and move
/// them to `to`.
pub fn junk_patches(emails: &[Email], from: &str, to: &str, junk: bool) -> serde_json::Map<String, serde_json::Value> {
    emails
        .iter()
        .filter(|e| e.is_in(from))
        .map(|e| {
            let (set, clear) =
                if junk { (keyword::JUNK, keyword::NOT_JUNK) } else { (keyword::NOT_JUNK, keyword::JUNK) };
            let mut patch = serde_json::json!({ format!("keywords/{set}"): true, format!("keywords/{clear}"): null });
            if from != to {
                patch[format!("mailboxIds/{from}")] = serde_json::Value::Null;
                patch[format!("mailboxIds/{to}")] = serde_json::Value::Bool(true);
            }
            (e.id.clone(), patch)
        })
        .collect()
}

/// A media type from the file extension. Servers detect the real type
/// themselves; this only gives recipients a sensible hint.
pub fn media_type_for(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "odt" => "application/vnd.oasis.opendocument.text",
        _ => "application/octet-stream",
    }
}

/// Whether an error from another user's account means they share nothing
/// of that kind (any more): the session lists a shared account with every
/// capability, even when only, say, an address book is shared, and stays
/// cached after sharing ends.
fn shares_nothing(error: &Error) -> bool {
    matches!(error, Error::Jmap { kind, .. }
        if matches!(kind.as_str(), "accountNotSupportedByMethod" | "accountNotFound" | "forbidden"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn searches_the_local_index_offline_and_counts_other_accounts() {
        let store = Store::open_in_memory().unwrap();
        // Nothing listens there: the server part of the search fails.
        let offline = |email: &str| {
            Account::new(
                EmailAddress::parse(email).unwrap(),
                Url::parse("https://127.0.0.1:9/.well-known/jmap").unwrap(),
                AuthMethod::Password { username: email.into() },
            )
        };
        let (work, home, empty) = (offline("a@example.org"), offline("b@example.org"), offline("c@example.org"));
        let email = |id: &str, thread: &str, received: &str, subject: &str| -> Email {
            serde_json::from_value(json!({"id": id, "threadId": thread, "receivedAt": received, "subject": subject}))
                .unwrap()
        };
        for account in [&work, &home, &empty] {
            store.save_account(account).unwrap();
        }
        store
            .save_emails(
                work.id,
                &[
                    email("1", "t1", "2026-01-01T00:00:00Z", "Steuererklärung 2025"),
                    email("2", "t1", "2026-01-02T00:00:00Z", "Re: Steuererklärung 2025"),
                    email("3", "t2", "2026-01-03T00:00:00Z", "Erklärung zur Steuer"),
                ],
                false,
            )
            .unwrap();
        store.save_emails(home.id, &[email("4", "t9", "2026-02-01T00:00:00Z", "Ihre Erklärung")], false).unwrap();
        let secrets = Arc::new(MemoryStore::default());
        secrets.set(work.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, secrets);

        let local = kastell.search_local(work.id, "erklärung", 10).unwrap();
        let found: Vec<_> = local.iter().map(|e| (e.email.id.as_str(), e.thread_size)).collect();
        assert_eq!(found, [("3", 1), ("2", 2)], "one entry per conversation, newest first");
        assert_eq!(kastell.search_elsewhere(work.id, "erklärung").unwrap(), [(home.id, 1)]);
        assert!(kastell.search_elsewhere(work.id, "nirgends").unwrap().is_empty());

        let merged = kastell.search(&work, "erklärung", 10).await.unwrap();
        assert_eq!(merged, local, "without the server, the local results are shown");
        assert!(kastell.search(&work, "nirgends", 10).await.is_err(), "nothing local and no server is an error");
    }

    async fn jmap_server(auth_header: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/jmap/session"))
            .and(header("authorization", auth_header))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
                "accounts": {"b": {"name": "martin@example.org", "isPersonal": true}},
                "primaryAccounts": {"urn:ietf:params:jmap:mail": "b"},
                "username": "martin@example.org",
                "apiUrl": "/jmap/",
                "state": "1"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/jmap/session"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/jmap/"))
            .and(header("authorization", auth_header))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "methodResponses": [["Mailbox/get", {"accountId": "b", "state": "s", "notFound": [], "list": [
                    {"id": "m2", "name": "Archiv", "role": "archive"},
                    {"id": "m1", "name": "Posteingang", "role": "inbox", "unreadEmails": 2}
                ]}, "0"]],
                "sessionState": "1"
            })))
            .mount(&server)
            .await;
        server
    }

    fn service() -> (Kastell, Arc<MemoryStore>) {
        let secrets = Arc::new(MemoryStore::default());
        let kastell = Kastell::new(reqwest::Client::new(), Store::open_in_memory().unwrap(), secrets.clone());
        (kastell, secrets)
    }

    fn email() -> EmailAddress {
        EmailAddress::parse("martin@example.org").unwrap()
    }

    #[tokio::test]
    async fn adds_password_account_and_caches_mailboxes() {
        // "martin:pw" in Basic auth.
        let server = jmap_server("Basic bWFydGluOnB3").await;
        let (kastell, secrets) = service();
        let session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();

        let account = kastell.add_password_account(email(), session_url, "martin".into(), "pw".into()).await.unwrap();
        assert_eq!(kastell.accounts().unwrap(), vec![account.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap().as_deref(), Some("pw"));
        let names: Vec<_> = kastell.cached_mailboxes(account.id).unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["Posteingang", "Archiv"]);

        assert_eq!(kastell.sync_mailboxes(&account).await.unwrap().len(), 2);

        kastell.remove_account(account.id).unwrap();
        assert!(kastell.accounts().unwrap().is_empty());
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap(), None);
    }

    fn imap_account(kastell: &Kastell, secrets: &MemoryStore) -> Account {
        let endpoint =
            |port| crate::account::Endpoint { host: "127.0.0.1".into(), port, security: crate::account::Security::Tls };
        let mut account = Account::new(
            email(),
            Url::parse("imap://127.0.0.1:9").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        account.mail_server = Some(MailServer::Imap { imap: endpoint(9), smtp: endpoint(9) });
        secrets.set(account.id, SecretKind::Password, "old").unwrap();
        kastell.store().save_account(&account).unwrap();
        account
    }

    #[tokio::test]
    async fn connection_changes_keep_the_old_settings_when_the_check_fails() {
        let (kastell, secrets) = service();
        let account = imap_account(&kastell, &secrets);
        let extra = crate::account::ExtraServers { smtp_username: Some("smtp-user".into()), ..Default::default() };
        let change = ConnectionChange {
            session_url: None,
            mail_server: account.mail_server.clone(),
            username: "neu".into(),
            password: Some("new".into()),
            extra: extra.clone(),
            smtp_password: Some("smtp".into()),
            sync: crate::account::SyncSettings { push: false, poll_minutes: 5 },
        };
        // Nothing listens on port 9: the check fails and nothing changes.
        assert!(kastell.update_connection(&account, change.clone(), true).await.is_err());
        assert_eq!(kastell.accounts().unwrap(), vec![account.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap().as_deref(), Some("old"));
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap(), None);

        // Saved without the check, as for a server that is down right now.
        let saved = kastell.update_connection(&account, change, false).await.unwrap();
        assert_eq!(saved.auth, AuthMethod::Password { username: "neu".into() });
        assert_eq!(saved.extra, extra);
        assert_eq!(saved.sync.poll_minutes, 5);
        assert_eq!(kastell.accounts().unwrap(), vec![saved.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap().as_deref(), Some("smtp"));
        let config = kastell.imap_config(&saved).await.unwrap();
        assert_eq!(config.smtp_username, "smtp-user");
        assert!(matches!(&config.smtp_auth, crate::backend::imap::ImapAuth::Password(p) if p == "smtp"));
        assert_eq!(config.sieve, ("127.0.0.1".to_owned(), 4190));

        // Without its own user name, SMTP signs in like IMAP again.
        let change = ConnectionChange {
            session_url: None,
            mail_server: saved.mail_server.clone(),
            username: "neu".into(),
            password: None,
            extra: crate::account::ExtraServers::default(),
            smtp_password: None,
            sync: saved.sync,
        };
        let saved = kastell.update_connection(&saved, change, false).await.unwrap();
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap(), None);
        assert_eq!(kastell.imap_config(&saved).await.unwrap().smtp_username, "neu");
    }

    #[test]
    fn accounts_saved_before_sync_settings_read_with_defaults() {
        let mut value = serde_json::to_value(Account::new(
            email(),
            Url::parse("https://mail.example.org/jmap").unwrap(),
            AuthMethod::Password { username: "martin".into() },
        ))
        .unwrap();
        value.as_object_mut().unwrap().remove("sync");
        let account: Account = serde_json::from_value(value).unwrap();
        assert_eq!(account.sync, crate::account::SyncSettings::default());
        assert!(account.extra.is_empty());
    }

    #[tokio::test]
    async fn wrong_password_saves_nothing() {
        let server = jmap_server("Basic bWFydGluOnB3").await;
        let (kastell, _) = service();
        let session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();
        let result = kastell.add_password_account(email(), session_url, "martin".into(), "wrong".into()).await;
        assert!(matches!(result, Err(Error::Unauthorized)));
        assert!(kastell.accounts().unwrap().is_empty());
    }

    #[tokio::test]
    async fn second_factor_is_reported_as_such() {
        // Stalwart answers 402 when the account has two-factor
        // authentication and the client sent the password without a code.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/jmap/session"))
            .respond_with(ResponseTemplate::new(402))
            .mount(&server)
            .await;
        let (kastell, _) = service();
        let session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();
        let password = uuid::Uuid::new_v4().to_string();
        let result = kastell.add_password_account(email(), session_url, "martin".into(), password).await;
        assert!(matches!(result, Err(Error::SecondFactorRequired)));
    }

    #[tokio::test]
    async fn oauth_account_refreshes_expired_tokens() {
        let server = jmap_server("Bearer fresh").await;
        Mock::given(method("POST"))
            .and(path("/auth/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "fresh", "refresh_token": "rt-2", "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let (kastell, secrets) = service();
        let base = Url::parse(&server.uri()).unwrap();
        let metadata = ServerMetadata {
            issuer: None,
            authorization_endpoint: base.join("/login").unwrap(),
            token_endpoint: base.join("/auth/token").unwrap(),
            registration_endpoint: None,
            revocation_endpoint: None,
            device_authorization_endpoint: None,
            scopes_supported: vec![],
            grant_types_supported: vec![],
            code_challenge_methods_supported: vec![],
        };
        let tokens = Tokens { access_token: "fresh".into(), refresh_token: Some("rt-1".into()), expires_at: None };
        let account = kastell
            .finish_oauth_account(email(), base.join("/jmap/session").unwrap(), &metadata, "kastell".into(), tokens)
            .await
            .unwrap();
        assert!(matches!(account.auth, AuthMethod::OAuth { .. }));

        // Pretend the token expired: the next connect must refresh it.
        let expired = Tokens { access_token: "stale".into(), refresh_token: Some("rt-1".into()), expires_at: Some(1) };
        secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(&expired).unwrap()).unwrap();
        assert_eq!(kastell.sync_mailboxes(&account).await.unwrap().len(), 2);

        let stored: Tokens =
            serde_json::from_str(&secrets.get(account.id, SecretKind::OAuthTokens).unwrap().unwrap()).unwrap();
        assert_eq!(stored.access_token, "fresh");
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-2"));
    }

    #[test]
    fn moves_only_messages_in_the_source_mailbox() {
        let email = |id: &str, mailbox: &str| -> Email {
            serde_json::from_value(json!({"id": id, "mailboxIds": {mailbox: true}})).unwrap()
        };
        let patches = move_patches(&[email("1", "inbox"), email("2", "sent")], "inbox", "archive");
        assert_eq!(patches.len(), 1);
        assert_eq!(patches["1"], json!({"mailboxIds/inbox": null, "mailboxIds/archive": true}));
        assert!(move_patches(&[email("1", "inbox")], "inbox", "inbox").is_empty());
    }

    #[test]
    fn junk_patches_mark_and_move() {
        let email = |id: &str, mailbox: &str| -> Email {
            serde_json::from_value(json!({"id": id, "mailboxIds": {mailbox: true}})).unwrap()
        };
        let patches = junk_patches(&[email("1", "inbox"), email("2", "sent")], "inbox", "junk", true);
        assert_eq!(patches.len(), 1);
        assert_eq!(
            patches["1"],
            json!({"keywords/$junk": true, "keywords/$notjunk": null, "mailboxIds/inbox": null, "mailboxIds/junk": true})
        );
        let patches = junk_patches(&[email("1", "junk")], "junk", "inbox", false);
        assert_eq!(
            patches["1"],
            json!({"keywords/$notjunk": true, "keywords/$junk": null, "mailboxIds/junk": null, "mailboxIds/inbox": true})
        );
        // Already in the right folder: only the keyword changes.
        let patches = junk_patches(&[email("1", "inbox")], "inbox", "inbox", false);
        assert_eq!(patches["1"], json!({"keywords/$notjunk": true, "keywords/$junk": null}));
    }

    #[test]
    fn guesses_media_types() {
        assert_eq!(media_type_for("Plan.PDF"), "application/pdf");
        assert_eq!(media_type_for("foto.jpeg"), "image/jpeg");
        assert_eq!(media_type_for("README"), "application/octet-stream");
    }
}
