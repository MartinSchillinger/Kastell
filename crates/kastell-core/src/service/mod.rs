//! High-level operations the UI calls: add accounts, connect, sync.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use url::Url;

use crate::account::{Account, AccountId, AuthMethod, DavServers, EmailAddress, ImapServers, Server, SyncSettings};
use crate::backend::graph::GraphBackend;
use crate::backend::imap::{ImapAuth, ImapBackend, ImapConfig};
use crate::backend::{Capabilities, MailBackend};
use crate::compose::{Attachment, Draft, OpenFiles};
use crate::crypto::keys::{Keyring, Source as KeySource, UnlockedKey};
use crate::crypto::openpgp::Certificate;
use crate::crypto::pgp_mime::{self, Attachment as MimeAttachment, Content, Envelope, Opened, Protection};
use crate::crypto::smime::SmimeCertificate;
use crate::discovery::Discovery;
use crate::http::HttpClient;
use crate::jmap::{AppPassword, Credentials, JmapClient, NewAppPassword, Quota, StorageEncryption, capability};
use crate::model::{
    Address, AddressBook, Calendar, CalendarChange, Contact, ContactDraft, Email, Event, EventDraft, Filters, Identity,
    Invitation, Mailbox, MailboxRole, MailboxShare, Reply, Rule, SentMessage, ShareRights, Vacation,
    default_address_book, default_calendar, keyword,
};
use crate::oauth::{self, LoopbackRedirect, ServerMetadata, Tokens};
use crate::secrets::{SecretKind, SecretStore};
use crate::store::{DataKind, ListingEntry, Removed, Store, Unreadable};
use crate::{Error, NotAllowed, Result};

pub use deleting::{Deleted, Trashed};
pub use leaving::LeavingFolder;
pub use message_action::MessageAction;

/// Pauses between reconnects of the push connection.
const PUSH_RETRY_MIN: std::time::Duration = std::time::Duration::from_secs(2);
const PUSH_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(300);

/// Which of the account's own keys the server encrypts stored mail with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKey {
    OpenPgp,
    Smime,
}

impl StorageKey {
    fn as_str(self) -> &'static str {
        match self {
            Self::OpenPgp => "openpgp",
            Self::Smime => "smime",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "openpgp" => Some(Self::OpenPgp),
            "smime" => Some(Self::Smime),
            _ => None,
        }
    }
}

/// Where Kastell remembers that it turned on encryption at rest for an
/// account, and with which key, in the sync state table.
const STORAGE_KEY_STATE: &str = "x:EncryptionAtRest";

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
    http: HttpClient,
    db: Arc<Database>,
    /// Entries of the database that cannot be read.
    unreadable: Arc<Unreadable>,
    secrets: Arc<dyn SecretStore>,
    /// The OAuth sign-ins, renewed one caller at a time.
    sign_ins: Arc<SignIns>,
    /// Connected clients, so that not every operation fetches the session.
    clients: Mutex<std::collections::HashMap<AccountId, CachedClient>>,
    /// The IMAP backends of IMAP accounts, each with its connection.
    imap: Mutex<std::collections::HashMap<AccountId, CachedImap>>,
    /// The Graph backends of Microsoft accounts.
    graph: Mutex<std::collections::HashMap<AccountId, Arc<GraphBackend>>>,
    /// Accounts whose search index is being filled right now.
    indexing: Mutex<std::collections::HashSet<AccountId>>,
    /// One delta sync per account at a time, so that two callers (a push
    /// and F5, say) do not both report the same new mail.
    syncing: Mutex<std::collections::HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// How often the folders of an account were renamed or moved here, so
    /// that a list asked for before that does not bring the old ones back.
    folder_changes: Mutex<std::collections::HashMap<AccountId, u64>>,
    /// Accept invalid TLS certificates on IMAP and SMTP connections. Only
    /// for local test servers.
    accept_invalid_certs: bool,
    /// Tells [`Kastell::watch`] that an account's connection settings
    /// changed, so it starts over with them.
    restarts: tokio::sync::broadcast::Sender<AccountId>,
    /// The attachments of drafts that are in memory.
    files: OpenFiles,
    /// The drafts being written, by the key their compose pane chose.
    drafts: Mutex<std::collections::HashMap<String, Arc<drafts::OpenDraft>>>,
    /// How many drafts are being saved right now, so that quitting can wait
    /// for them.
    saving_drafts: Counter,
    /// The messages on their way to a server.
    outbox: Outbox,
    /// Conversations on their way out of a folder.
    leaving: Arc<Mutex<leaving::Leaving>>,
    /// How many changes that move or delete messages are going on.
    changing_mail: Counter,
    /// A conversation was snoozed, or its time changed.
    snoozed_changed: tokio::sync::Notify,
    /// Accounts whose snoozed conversations the server has to be asked about
    /// again, because that failed.
    snoozed_unchecked: Mutex<std::collections::HashSet<AccountId>>,
    /// Kastell is about to quit, and its windows with it.
    quitting: std::sync::atomic::AtomicBool,
}

struct CachedClient {
    client: JmapClient,
    connected: std::time::Instant,
    /// When the access token expires, for OAuth accounts.
    expires: Option<SystemTime>,
}

struct CachedImap {
    backend: Arc<ImapBackend>,
    /// When the access token for new connections expires, for OAuth accounts.
    expires: Option<SystemTime>,
}

/// Whether an access token still works for the next request.
fn still_valid(expires: Option<SystemTime>) -> bool {
    expires.is_none_or(|expires| SystemTime::now() + std::time::Duration::from_secs(60) < expires)
}

/// Counts work that is going on.
#[derive(Clone, Default)]
struct Counter(Arc<std::sync::atomic::AtomicUsize>);

/// One piece of work, until it is dropped.
struct Counted(Counter);

impl Counter {
    fn begin(&self) -> Counted {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Counted(self.clone())
    }

    fn is_busy(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) > 0
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// New connection settings for an account, as typed in its settings. See
/// [`Kastell::update_connection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionChange {
    /// The servers; `None` keeps them. A mail account may move to another
    /// mail protocol (JMAP or IMAP), which empties its cache: the ids of
    /// folders, messages, events and cards differ between protocols. An
    /// account without mail keeps to CalDAV and CardDAV.
    pub server: Option<Server>,
    /// The user name for password sign-in; ignored for OAuth.
    pub username: String,
    /// A new password; `None` keeps the stored one.
    pub password: Option<String>,
    pub extra: crate::account::ExtraServers,
    /// A new SMTP password, where SMTP has a user name of its own; `None`
    /// keeps the stored one.
    pub smtp_password: Option<String>,
}

/// The id of the identity Kastell creates for the address of an IMAP
/// account. It cannot be deleted.
const LOCAL_DEFAULT_IDENTITY: &str = "imap";

/// How far back the search index fetches message bodies for accounts
/// whose server search is not used offline (IMAP).
pub const SEARCH_INDEX_DAYS: i64 = 365;

/// How long the whole of an older message stays in the cache after it was
/// opened.
pub const KEEP_OPENED_DAYS: i64 = 30;

/// How long a fetched session is reused before it is fetched again.
const SESSION_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

mod calendar;
mod contacts;
mod crypto;
mod database;
mod dav;
mod deleting;
mod drafts;
mod files;
mod filters;
mod global_search;
mod graph;
mod leaving;
mod mail;
mod mcp;
#[cfg(test)]
mod measure;
mod message_action;
mod outbox;
mod receipts;
mod security;
mod sieve;
mod sign_in;
mod snooze;

pub use drafts::KeptDraft;
pub use global_search::{Found, FoundContact, FoundEvent, FoundFile, FoundMail};
pub use mail::{ChangedMailboxes, MailSearch, SortedFiles};
pub use outbox::Outbox;
pub use snooze::{SnoozeChange, SnoozeSuggestion, snooze_suggestions};

use database::Database;
use sign_in::SignIns;

impl Kastell {
    pub fn new(http: impl Into<HttpClient>, store: Store, secrets: Arc<dyn SecretStore>) -> Self {
        let http = http.into();
        let sign_ins = Arc::new(SignIns::new(http.clone(), secrets.clone(), store.path()));
        let unreadable = store.unreadable();
        let db = Arc::new(Database::new(store));
        let outbox = Outbox::new(db.clone());
        Self {
            http,
            db,
            unreadable,
            secrets,
            sign_ins,
            clients: Mutex::new(Default::default()),
            imap: Mutex::new(Default::default()),
            graph: Mutex::new(Default::default()),
            indexing: Mutex::new(Default::default()),
            syncing: Mutex::new(Default::default()),
            folder_changes: Mutex::new(Default::default()),
            accept_invalid_certs: false,
            restarts: tokio::sync::broadcast::channel(16).0,
            files: OpenFiles::default(),
            drafts: Mutex::new(Default::default()),
            saving_drafts: Counter::default(),
            outbox,
            leaving: Default::default(),
            changing_mail: Counter::default(),
            snoozed_changed: tokio::sync::Notify::new(),
            snoozed_unchecked: Mutex::new(Default::default()),
            quitting: Default::default(),
        }
    }

    /// Accepts invalid TLS certificates on IMAP and SMTP connections, as
    /// [`crate::http::HttpOptions`] does for HTTP. Only for test servers.
    pub fn accepting_invalid_certs(mut self, accept: bool) -> Self {
        self.accept_invalid_certs = accept;
        self
    }

    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    pub(crate) fn store(&self) -> MutexGuard<'_, Store> {
        self.db.store()
    }

    /// The connection for reads that the user waits for, see
    /// [`Database::reads`].
    pub(crate) fn reads(&self) -> MutexGuard<'_, Store> {
        self.db.reads()
    }

    /// Runs a large write, see [`Database::write_large`].
    pub(crate) fn write_large<T>(&self, write: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        self.db.write_large(write)
    }

    /// Saves messages a few at a time. In between, whoever waits for the
    /// database (to save a draft, say) goes first: a sync may bring hundreds
    /// at once, and saving them all takes seconds on a slow computer.
    pub(crate) async fn save_emails(&self, account: AccountId, emails: &[Email], with_body: bool) -> Result<()> {
        const STEP: usize = 50;
        for step in emails.chunks(STEP) {
            self.db.let_others_go_first().await;
            self.write_large(|store| store.save_emails(account, step, with_body))?;
        }
        Ok(())
    }

    /// Saves a page of a list, like [`Self::save_emails`].
    pub(crate) async fn save_page(
        &self,
        account: AccountId,
        mailbox_id: &str,
        page: &crate::model::EmailPage,
    ) -> Result<()> {
        self.save_emails(account, &page.emails, false).await?;
        self.write_large(|store| store.save_listing(account, mailbox_id, page))
    }

    /// What could not be read from the database since Kastell started. Such
    /// entries are left out of lists, so the user has to hear about them.
    pub fn unreadable(&self) -> tokio::sync::watch::Receiver<std::collections::BTreeSet<DataKind>> {
        self.unreadable.kinds()
    }

    /// Waits until the cache of an account turns out to have entries that
    /// cannot be read, for [`Self::refetch_unreadable`].
    pub(crate) async fn found_unreadable(&self, account: AccountId) {
        self.unreadable.found(account).await;
    }

    /// Makes the next sync of an account fetch the entries of its cache
    /// again that cannot be read. Each is tried once.
    pub(crate) fn refetch_unreadable(&self, account: AccountId) -> Result<()> {
        let rows = self.unreadable.take(account);
        if rows.is_empty() {
            return Ok(());
        }
        tracing::info!(count = rows.len(), "fetching entries again that cannot be read");
        self.store().forget_cached(account, &rows)
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        self.reads().accounts()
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
        let account = Account::new(email, Server::Jmap { session_url }, AuthMethod::Password { username });
        let saved = self.save_new_account(&account, &client);
        self.with_secret(account.id, SecretKind::Password, &password, saved).await?;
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
        metadata.require_secure()?;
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
            Server::Jmap { session_url },
            AuthMethod::OAuth {
                client_id,
                token_endpoint: metadata.token_endpoint.clone(),
                revocation_endpoint: metadata.revocation_endpoint.clone(),
                client_secret: None,
            },
        );
        let tokens = serde_json::to_string(&tokens)?;
        let saved = self.save_new_account(&account, &client);
        self.with_secret(account.id, SecretKind::OAuthTokens, &tokens, saved).await?;
        Ok(account)
    }

    /// Puts the secret of a new account into the keychain and saves the
    /// account with `save`. If that fails, the secret goes away again, at
    /// the latest when Kastell starts the next time.
    pub(super) async fn with_secret(
        &self,
        id: AccountId,
        kind: SecretKind,
        secret: &str,
        save: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        self.store().note_left_secrets(id)?;
        let saved = match self.secrets.set(id, kind, secret) {
            Ok(()) => save.await,
            Err(error) => Err(error),
        };
        if saved.is_err() {
            self.forget_connections(id);
            if let Err(error) = self.delete_secrets(id) {
                // The user hears why there is no account; this is tried again.
                tracing::warn!(%error, account = %id, "could not delete the secrets of an account that was not saved");
            }
        }
        saved
    }

    fn delete_secrets(&self, id: AccountId) -> Result<()> {
        self.secrets.delete_all(id)?;
        self.store().forget_left_secrets(id)
    }

    /// Deletes the secrets that stayed in the keychain when their account
    /// was removed or could not be saved.
    pub fn delete_left_secrets(&self) -> Result<()> {
        let left = self.store().left_secrets()?;
        left.into_iter().map(|id| self.delete_secrets(id)).collect::<Vec<_>>().into_iter().collect()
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
        Ok(self.sign_ins.credentials(account).await?.0)
    }

    /// A connected client for the account. Sessions are reused for an hour,
    /// and OAuth tokens are refreshed shortly before they expire.
    pub async fn connect(&self, account: &Account) -> Result<JmapClient> {
        if !account.is_jmap() {
            return Err(Error::MissingCapability("JMAP".into()));
        }
        if let Some(cached) = self.clients.lock().expect("clients mutex").get(&account.id)
            && cached.connected.elapsed() < SESSION_TTL
            && !cached.client.session_is_stale()
            && still_valid(cached.expires)
        {
            return Ok(cached.client.clone());
        }
        let (credentials, expires) = self.sign_ins.credentials(account).await?;
        let client = JmapClient::connect(self.http.clone(), jmap_session(account)?, credentials).await?;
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
        match &account.server {
            Server::Jmap { .. } => Ok(Arc::new(self.connect(account).await?)),
            Server::Imap(_) => {
                if let Some(cached) = self.imap.lock().expect("imap mutex").get(&account.id)
                    && still_valid(cached.expires)
                {
                    return Ok(cached.backend.clone());
                }
                let (config, expires) = self.imap_sign_in(account).await?;
                let mut known = self.imap.lock().expect("imap mutex");
                let backend = match known.get(&account.id) {
                    // Its connections go on: only new ones need the token.
                    Some(cached) => {
                        cached.backend.reconfigure(config);
                        cached.backend.clone()
                    }
                    None => Arc::new(ImapBackend::new(config)),
                };
                known.insert(account.id, CachedImap { backend: backend.clone(), expires });
                Ok(backend)
            }
            Server::Graph { .. } => Ok(self.graph(account).await?),
            Server::Dav(_) => Err(Error::MissingCapability("mail".into())),
        }
    }

    /// How to reach the IMAP server of an account.
    async fn imap_config(&self, account: &Account) -> Result<ImapConfig> {
        Ok(self.imap_sign_in(account).await?.0)
    }

    /// Like [`Self::imap_config`], and until when an OAuth token in it works.
    async fn imap_sign_in(&self, account: &Account) -> Result<(ImapConfig, Option<SystemTime>)> {
        let Some(ImapServers { imap, smtp }) = account.imap_servers() else {
            return Err(Error::MissingCapability("IMAP".into()));
        };
        let (credentials, expires) = self.sign_ins.credentials(account).await?;
        let (username, auth) = match credentials {
            Credentials::Basic { username, password } => (username, ImapAuth::Password(password)),
            Credentials::Bearer(token) => (account.email.to_string(), ImapAuth::Bearer(token)),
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
        let config = ImapConfig {
            host: imap.host.clone(),
            port: imap.port,
            security: imap.security,
            username,
            auth,
            smtp: smtp.clone(),
            smtp_username,
            smtp_auth,
            sieve,
            accept_invalid_certs: self.accept_invalid_certs,
        };
        Ok((config, expires))
    }

    /// Signs in to an IMAP server with a password and saves the account.
    /// Nothing is saved if the sign-in fails.
    pub async fn add_imap_account(
        &self,
        email: EmailAddress,
        server: ImapServers,
        username: String,
        password: String,
    ) -> Result<Account> {
        let account = Account::new(email, Server::Imap(server), AuthMethod::Password { username });
        let saved = async {
            let config = self.imap_config(&account).await?;
            ImapBackend::check(&config).await?;
            let mailboxes = ImapBackend::new(config).mailboxes().await?;
            let store = self.store();
            store.save_account(&account)?;
            store.replace_mailboxes(account.id, &mailboxes)
        };
        self.with_secret(account.id, SecretKind::Password, &password, saved).await?;
        Ok(account)
    }

    /// Signs in to a CalDAV and/or CardDAV server with a password and saves
    /// an account without mail. Each server given must show its calendar
    /// or address book home; nothing is saved otherwise.
    pub async fn add_dav_account(
        &self,
        email: EmailAddress,
        servers: DavServers,
        username: String,
        password: String,
    ) -> Result<Account> {
        if servers.calendars.is_none() && servers.contacts.is_none() {
            return Err(Error::ServerNotFound(email.domain().to_owned()));
        }
        let mut account = Account::new(email, Server::Dav(servers), AuthMethod::Password { username });
        // Nothing to wait for: calendar servers have no push.
        account.sync.push = false;
        let saved = async {
            self.check_dav(&account).await?;
            self.store().save_account(&account)
        };
        self.with_secret(account.id, SecretKind::Password, &password, saved).await?;
        Ok(account)
    }

    /// Makes [`Self::watch`] drop the account's push connection and start
    /// over, then report the account once.
    pub fn restart_watch(&self, id: AccountId) {
        let _ = self.restarts.send(id);
    }

    /// Renames an account; a blank name brings back the default. Changes
    /// nothing else, whatever the caller last knew about the account.
    pub fn rename_account(&self, id: AccountId, name: &str) -> Result<Account> {
        Ok(self.store().rename_account(id, name)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)
    }

    /// Gives an account the name it had `before`, unless it is no longer
    /// called `after`.
    pub fn undo_rename(&self, id: AccountId, before: &str, after: &str) -> Result<Account> {
        self.change_account(id, |account| {
            if account.display_name != after {
                return Err(Error::ChangedElsewhere);
            }
            account.set_name(before);
            Ok(())
        })
    }

    /// Changes how often Kastell checks an account for news, unless the
    /// saved settings are no longer the `seen` ones.
    pub fn set_sync(&self, id: AccountId, sync: SyncSettings, seen: SyncSettings) -> Result<Account> {
        let account = self.change_account(id, |account| {
            if account.sync != seen {
                return Err(Error::ChangedElsewhere);
            }
            account.sync = sync;
            Ok(())
        })?;
        self.restart_watch(id);
        Ok(account)
    }

    fn change_account(&self, id: AccountId, change: impl FnOnce(&mut Account) -> Result<()>) -> Result<Account> {
        Ok(self.store().change_account(id, change)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)
    }

    /// Moves an account in the order in which all accounts are listed: in
    /// front of `before`, or to the end.
    pub fn move_account(&self, id: AccountId, before: Option<AccountId>) -> Result<()> {
        if self.store().move_account(id, before)? { Ok(()) } else { Err(rusqlite::Error::QueryReturnedNoRows.into()) }
    }

    /// Saves settings that need no check with the server: the account's
    /// name and how it is kept up to date.
    pub fn save_account_settings(&self, account: &Account) -> Result<()> {
        self.store().save_account(account)?;
        let _ = self.restarts.send(account.id);
        Ok(())
    }

    /// Changes how Kastell connects to an account: servers, user names,
    /// passwords and extra servers. With `check`, signs in with the
    /// new settings first (IMAP and SMTP, or the JMAP session) and keeps
    /// the old ones if that fails. Returns the saved account.
    pub async fn update_connection(&self, account: &Account, change: ConnectionChange, check: bool) -> Result<Account> {
        let mut updated = account.clone();
        let mut switched = false;
        if let Some(server) = change.server {
            switched = std::mem::discriminant(&server) != std::mem::discriminant(&account.server);
            if switched {
                let mail = !matches!(server, Server::Dav(_));
                if mail != account.has_mail() || account.is_shared() {
                    return Err(Error::MissingCapability("switching the protocol".into()));
                }
            }
            updated.server = server;
        }
        // A password typed while switching an OAuth account replaces the
        // OAuth sign-in: OAuth tokens rarely open the other protocol.
        if switched
            && matches!(updated.auth, AuthMethod::OAuth { .. })
            && change.password.is_some()
            && !change.username.trim().is_empty()
        {
            updated.auth = AuthMethod::Password { username: change.username.trim().to_owned() };
        }
        if let AuthMethod::Password { username } = &mut updated.auth
            && !change.username.trim().is_empty()
        {
            *username = change.username.trim().to_owned();
        }
        updated.extra = change.extra;

        let old_password = self.secrets.get(account.id, SecretKind::Password)?;
        let old_smtp = self.secrets.get(account.id, SecretKind::SmtpPassword)?;
        let saved = async {
            if let Some(password) = &change.password {
                self.secrets.set(account.id, SecretKind::Password, password)?;
            }
            match (&updated.extra.smtp_username, &change.smtp_password) {
                (None, _) => self.secrets.delete(account.id, SecretKind::SmtpPassword)?,
                (Some(_), Some(password)) => self.secrets.set(account.id, SecretKind::SmtpPassword, password)?,
                (Some(_), None) => {}
            }
            self.forget_connections(account.id);
            if check {
                self.check_connection(&updated).await?;
            }
            if switched {
                // Ids of folders, messages, events and cards belong to the
                // protocol: start over with an empty cache.
                self.store().clear_server_cache(account.id)?;
            }
            self.store().save_account_keeping_settings(&updated)
        }
        .await;
        self.forget_connections(account.id);
        if saved.is_err() {
            // The old settings only work with the old passwords.
            let restore = |kind, old: &Option<String>| match old {
                Some(old) => self.secrets.set(account.id, kind, old),
                None => self.secrets.delete(account.id, kind),
            };
            let password = restore(SecretKind::Password, &old_password);
            restore(SecretKind::SmtpPassword, &old_smtp).and(password)?;
        }
        let updated = saved?;
        let _ = self.restarts.send(account.id);
        Ok(updated)
    }

    /// Signs in with an account's settings, without keeping the connection.
    async fn check_connection(&self, account: &Account) -> Result<()> {
        match &account.server {
            Server::Jmap { session_url } => {
                let credentials = self.credentials(account).await?;
                JmapClient::connect(self.http.clone(), session_url, credentials).await?;
                Ok(())
            }
            Server::Imap(_) => {
                let config = self.imap_config(account).await?;
                ImapBackend::check(&config).await
            }
            Server::Dav(_) => self.check_dav(account).await,
            Server::Graph { .. } => self.graph(account).await?.me().await.map(drop),
        }
    }

    /// What the account's server can do beyond plain mail.
    pub async fn capabilities(&self, account: &Account) -> Result<Capabilities> {
        if !account.has_mail() {
            let features = account.features();
            return Ok(Capabilities {
                calendars: features.calendars,
                contacts: features.contacts,
                ..Capabilities::default()
            });
        }
        Ok(self.mail(account).await?.capabilities())
    }

    /// Drops the cached connections of an account, after its credentials changed.
    fn forget_connections(&self, id: AccountId) {
        self.clients.lock().expect("clients mutex").remove(&id);
        self.imap.lock().expect("imap mutex").remove(&id);
        self.graph.lock().expect("graph mutex").remove(&id);
    }

    /// The names of principals, for showing whom a calendar is shared with.
    pub async fn principal_names(&self, account: &Account, ids: &[String]) -> Result<BTreeMap<String, String>> {
        self.connect(account).await?.principal_names(ids).await
    }

    /// Removes an account, its cache and its secrets. If the keychain does
    /// not let go of those, the account is gone all the same: the reason is
    /// returned, and Kastell tries again when it starts the next time.
    pub fn remove_account(&self, id: AccountId) -> Result<Option<Error>> {
        // The folders others share with the account go with it.
        for shared in self.accounts()?.into_iter().filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == id)) {
            self.forget_connections(shared.id);
            self.store().delete_account(shared.id)?;
        }
        self.forget_connections(id);
        self.store().delete_account(id)?;
        self.sign_ins.forget(id);
        Ok(self.delete_secrets(id).err())
    }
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

/// The JMAP session URL of an account, or an error for other protocols.
fn jmap_session(account: &Account) -> Result<&Url> {
    account.session_url().ok_or_else(|| Error::MissingCapability("JMAP".into()))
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

    /// What Kastell refuses on its own is no answer of a server, so it needs
    /// no connection either.
    #[tokio::test]
    async fn refuses_by_itself_what_is_not_allowed() {
        let store = Store::open_in_memory().unwrap();
        let mut account = Account::jmap(
            EmailAddress::parse("a@example.org").unwrap(),
            Url::parse("https://127.0.0.1:9/jmap/session").unwrap(),
            AuthMethod::Password { username: "a".into() },
        );
        account.app_password_id = Some("p1".into());
        store.save_account(&account).unwrap();
        let folders = json!([
            {"id": "in", "name": "Inbox", "role": "inbox"},
            {"id": "work", "name": "Work"},
            {"id": "sub", "name": "Sub", "parentId": "work"},
        ]);
        store.replace_mailboxes(account.id, &serde_json::from_value::<Vec<Mailbox>>(folders).unwrap()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()));
        let reason = |result: Result<()>| match result {
            Err(Error::NotAllowed(reason)) => reason,
            _ => panic!("not refused by Kastell itself"),
        };
        assert_eq!(reason(kastell.delete_app_password(&account, "p1").await), NotAllowed::OwnAppPassword);
        assert_eq!(reason(kastell.delete_mailbox(&account, "in").await.map(drop)), NotAllowed::SystemFolder);
        assert_eq!(reason(kastell.delete_mailbox(&account, "work").await.map(drop)), NotAllowed::HasSubfolders);
    }

    #[tokio::test]
    async fn searches_the_local_index_offline_and_counts_other_accounts() {
        let store = Store::open_in_memory().unwrap();
        // Nothing listens there: the server part of the search fails.
        let offline = |email: &str| {
            Account::jmap(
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
        assert_eq!(kastell.search_elsewhere(&[work.id], "erklärung").unwrap(), [(home.id, 1)]);
        assert!(kastell.search_elsewhere(&[work.id], "nirgends").unwrap().is_empty());

        let merged = kastell.search(&work, "erklärung", 10).await.unwrap();
        assert_eq!(merged, local, "without the server, the local results are shown");
        assert!(kastell.search(&work, "nirgends", 10).await.is_err(), "nothing local and no server is an error");
    }

    /// A password made up per test run, so that no password is written
    /// into the code.
    fn test_password() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    /// The `Authorization` header for Basic sign-in as `martin`.
    fn basic_auth(password: &str) -> String {
        use base64::Engine as _;
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("martin:{password}")))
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
        let password = test_password();
        let server = jmap_server(&basic_auth(&password)).await;
        let (kastell, secrets) = service();
        let session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();

        let account =
            kastell.add_password_account(email(), session_url, "martin".into(), password.clone()).await.unwrap();
        assert_eq!(kastell.accounts().unwrap(), vec![account.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap().as_deref(), Some(password.as_str()));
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
        let account = Account::new(
            email(),
            Server::Imap(ImapServers { imap: endpoint(9), smtp: endpoint(9) }),
            AuthMethod::Password { username: "martin".into() },
        );
        secrets.set(account.id, SecretKind::Password, "old").unwrap();
        kastell.store().save_account(&account).unwrap();
        account
    }

    /// What the user calls an account ("Arbeit") is nobody else's business;
    /// a key shows the sender name.
    #[tokio::test]
    async fn a_new_key_carries_the_sender_name_not_the_account_name() {
        let (kastell, secrets) = service();
        let account = imap_account(&kastell, &secrets);
        let account = kastell.rename_account(account.id, "Arbeit").unwrap();
        let seen = kastell.identities(&account).await.unwrap().remove(0);
        assert_eq!(seen.name, "", "the account's name does not reach recipients");
        let identity = Identity { name: "Martin Schmidt".into(), ..seen.clone() };
        kastell.update_identity(&account, &identity, &seen).await.unwrap();
        let late = kastell.update_identity(&account, &identity, &seen).await;
        assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
        for _ in 0..2 {
            assert_eq!(kastell.undo_identity(&account, &seen, &identity).await.unwrap(), seen);
        }
        kastell.update_identity(&account, &identity, &seen).await.unwrap();

        let key = kastell.create_openpgp_key(&account).await.unwrap();
        assert_eq!(key.user_ids(), [format!("Martin Schmidt <{}>", account.email)]);
    }

    #[test]
    fn an_account_changed_elsewhere_is_not_changed_back() {
        let (kastell, secrets) = service();
        let account = imap_account(&kastell, &secrets);
        // What an account holds stays out of the failure messages.
        let (before, after) = (account.display_name.as_str(), "Arbeit");
        kastell.rename_account(account.id, after).unwrap();
        assert!(kastell.undo_rename(account.id, before, after).unwrap() == account);
        kastell.rename_account(account.id, "Privat").unwrap();
        let late = kastell.undo_rename(account.id, before, after);
        assert!(matches!(late, Err(Error::ChangedElsewhere)));

        let rarely = SyncSettings { push: false, poll_minutes: 30 };
        let saved = kastell.set_sync(account.id, rarely, account.sync).unwrap();
        assert_eq!((saved.sync, saved.display_name.as_str()), (rarely, "Privat"));
        let late = kastell.set_sync(account.id, SyncSettings { poll_minutes: 5, ..rarely }, account.sync);
        assert!(matches!(late, Err(Error::ChangedElsewhere)));
        assert!(kastell.accounts().unwrap() == [saved]);

        use crate::mcp::Access;
        kastell.set_mcp_access(account.id, Access::Draft).unwrap();
        kastell.undo_mcp_access(account.id, Access::Off, Access::Draft).unwrap();
        let late = kastell.undo_mcp_access(account.id, Access::Read, Access::Draft);
        assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
        assert_eq!(kastell.mcp_access(account.id).unwrap(), Access::Off);
    }

    #[tokio::test]
    async fn connection_changes_keep_the_old_settings_when_the_check_fails() {
        let (kastell, secrets) = service();
        let account = imap_account(&kastell, &secrets);
        let extra = crate::account::ExtraServers { smtp_username: Some("smtp-user".into()), ..Default::default() };
        let change = ConnectionChange {
            server: Some(account.server.clone()),
            username: "neu".into(),
            password: Some("new".into()),
            extra: extra.clone(),
            smtp_password: Some("smtp".into()),
        };
        // Nothing listens on port 9: the check fails and nothing changes.
        assert!(kastell.update_connection(&account, change.clone(), true).await.is_err());
        assert_eq!(kastell.accounts().unwrap(), vec![account.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap().as_deref(), Some("old"));
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap(), None);

        // Saved without the check, as for a server that is down right now.
        // The page still has the account from before the user renamed it.
        kastell.rename_account(account.id, "Arbeit").unwrap();
        let sync = SyncSettings { push: false, poll_minutes: 5 };
        kastell.set_sync(account.id, sync, account.sync).unwrap();
        let saved = kastell.update_connection(&account, change, false).await.unwrap();
        assert_eq!(saved.display_name, "Arbeit");
        assert_eq!(saved.auth, AuthMethod::Password { username: "neu".into() });
        assert_eq!(saved.extra, extra);
        assert_eq!(saved.sync, sync);
        assert_eq!(kastell.accounts().unwrap(), vec![saved.clone()]);
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap().as_deref(), Some("smtp"));
        let config = kastell.imap_config(&saved).await.unwrap();
        assert_eq!(config.smtp_username, "smtp-user");
        assert!(matches!(&config.smtp_auth, crate::backend::imap::ImapAuth::Password(p) if p == "smtp"));
        assert_eq!(config.sieve, ("127.0.0.1".to_owned(), 4190));

        // Without its own user name, SMTP signs in like IMAP again.
        let change = ConnectionChange {
            server: Some(saved.server.clone()),
            username: "neu".into(),
            password: None,
            extra: crate::account::ExtraServers::default(),
            smtp_password: None,
        };
        let saved = kastell.update_connection(&saved, change, false).await.unwrap();
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap(), None);
        assert_eq!(kastell.imap_config(&saved).await.unwrap().smtp_username, "neu");
    }

    #[test]
    fn accounts_saved_before_sync_settings_read_with_defaults() {
        let mut value = serde_json::to_value(Account::jmap(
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
        let server = jmap_server(&basic_auth(&test_password())).await;
        let (kastell, _) = service();
        let session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();
        let result = kastell.add_password_account(email(), session_url, "martin".into(), test_password()).await;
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

    /// A token lasts an hour, the connections of an account much longer.
    /// Those that are open go on, new ones sign in with a new token.
    #[tokio::test]
    async fn imap_signs_in_with_a_token_that_still_works() {
        let tokens = MockServer::start().await;
        let number = std::sync::atomic::AtomicUsize::new(1);
        let renew = move |_: &wiremock::Request| {
            let n = number.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // So short that it is renewed for the next command.
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": format!("at-{n}"), "refresh_token": "rt", "expires_in": 30}))
        };
        Mock::given(method("POST")).and(path("/token")).respond_with(renew).mount(&tokens).await;
        let server = crate::backend::imap::test_server::TestServer::start("UIDPLUS MOVE").await;
        let (kastell, secrets) = service();
        let kastell = kastell.accepting_invalid_certs(true);
        let auth = AuthMethod::OAuth {
            client_id: "app".into(),
            token_endpoint: Url::parse(&format!("{}/token", tokens.uri())).unwrap(),
            revocation_endpoint: None,
            client_secret: None,
        };
        let account = Account::new(email(), Server::Imap(server.servers()), auth);
        kastell.store().save_account(&account).unwrap();
        let expired = Tokens { access_token: "at-0".into(), refresh_token: Some("rt".into()), expires_at: Some(1) };
        secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(&expired).unwrap()).unwrap();

        let used = || -> Vec<String> {
            let tokens = server.state().tokens.clone();
            tokens.iter().map(|t| t.split("Bearer ").nth(1).unwrap().trim_end_matches('\u{1}').to_owned()).collect()
        };
        kastell.sync_mailboxes(&account).await.unwrap();
        kastell.sync_mailboxes(&account).await.unwrap();
        assert_eq!(used(), ["at-1"], "one connection");
        // The one for what the user does is opened later.
        kastell.create_mailbox(&account, "New", None).await.unwrap();
        assert_eq!(used().len(), 2);
        assert_ne!(used()[1], "at-1");
    }

    /// A keychain that lets go of nothing while it is locked.
    #[derive(Default)]
    struct Stubborn {
        secrets: MemoryStore,
        locked: std::sync::atomic::AtomicBool,
    }

    impl Stubborn {
        fn lock(&self, locked: bool) {
            self.locked.store(locked, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl SecretStore for Stubborn {
        fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>> {
            self.secrets.get(account, kind)
        }
        fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
            self.secrets.set(account, kind, secret)
        }
        fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
            // Only the first kind, which must not keep the others.
            if kind == SecretKind::Password && self.locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Secrets("locked".into()));
            }
            self.secrets.delete(account, kind)
        }
    }

    #[tokio::test]
    async fn secrets_that_stayed_are_deleted_later() {
        let secrets = Arc::new(Stubborn::default());
        let kastell = Kastell::new(reqwest::Client::new(), Store::open_in_memory().unwrap(), secrets.clone());
        let removed = imap_account(&kastell, &secrets.secrets);
        secrets.set(removed.id, SecretKind::SmtpPassword, "smtp").unwrap();
        secrets.lock(true);
        assert!(matches!(kastell.remove_account(removed.id), Ok(Some(Error::Secrets(_)))));
        assert!(kastell.accounts().unwrap().is_empty());
        assert_eq!(secrets.get(removed.id, SecretKind::SmtpPassword).unwrap(), None);

        // Nothing listens on port 9, so this account is not saved.
        let kept = imap_account(&kastell, &secrets.secrets);
        let Server::Imap(servers) = kept.server.clone() else { unreachable!() };
        let failed = kastell.add_imap_account(email(), servers, "martin".into(), test_password()).await;
        assert!(failed.is_err());
        let left = kastell.store().left_secrets().unwrap();
        assert_eq!(left.len(), 2);

        assert!(kastell.delete_left_secrets().is_err());
        secrets.lock(false);
        kastell.delete_left_secrets().unwrap();
        for id in left {
            assert_eq!(secrets.get(id, SecretKind::Password).unwrap(), None);
        }
        assert!(kastell.store().left_secrets().unwrap().is_empty());
        assert!(secrets.get(kept.id, SecretKind::Password).unwrap().is_some(), "another account keeps its own");
    }

    /// New passwords without the settings that go with them would lock the
    /// user out.
    #[tokio::test]
    async fn a_connection_that_cannot_be_saved_keeps_the_old_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("kastell.db");
        let secrets = Arc::new(MemoryStore::default());
        let kastell = Kastell::new(reqwest::Client::new(), Store::open(&file).unwrap(), secrets.clone());
        let account = imap_account(&kastell, &secrets);
        let refuse = "CREATE TRIGGER refuse BEFORE UPDATE ON accounts BEGIN SELECT RAISE(ABORT, 'full'); END";
        rusqlite::Connection::open(&file).unwrap().execute_batch(refuse).unwrap();
        let change = ConnectionChange {
            server: None,
            username: "neu".into(),
            password: Some("new".into()),
            extra: crate::account::ExtraServers { smtp_username: Some("smtp-user".into()), ..Default::default() },
            smtp_password: Some("smtp".into()),
        };
        assert!(kastell.update_connection(&account, change, false).await.is_err());
        assert_eq!(secrets.get(account.id, SecretKind::Password).unwrap().as_deref(), Some("old"));
        assert_eq!(secrets.get(account.id, SecretKind::SmtpPassword).unwrap(), None);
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
