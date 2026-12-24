//! One signed-in IMAP connection, with the commands the backend needs.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use async_imap::types::{Capabilities as ImapCapabilities, NameAttribute};
use futures_util::TryStreamExt;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::convert::{FetchMeta, quote};
use super::stream::{Patience, PatientStream};
use crate::account::{Endpoint, Security};
use crate::model::{MailboxRole, RenamedMailboxes};
use crate::{Error, Result};

/// How long Kastell waits for the server to accept a connection.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a new connection may take until it is signed in.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// How long the server may stay silent while Kastell waits for an answer.
/// Generous: some servers search large folders without an index.
const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a connection that was unused may take to show that it is alive.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How to sign in.
#[derive(Clone)]
pub enum ImapAuth {
    Password(String),
    /// An OAuth access token, sent with SASL XOAUTH2.
    Bearer(String),
}

impl std::fmt::Debug for ImapAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "Password(…)",
            Self::Bearer(_) => "Bearer(…)",
        })
    }
}

/// Where and how to connect.
#[derive(Debug, Clone)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
    pub auth: ImapAuth,
    /// The account's address, for the sender identity.
    pub email: String,
    /// The SMTP submission server.
    pub smtp: Endpoint,
    /// The user name for SMTP, usually the IMAP one.
    pub smtp_username: String,
    /// How to sign in to SMTP, usually as to IMAP.
    pub smtp_auth: ImapAuth,
    /// The ManageSieve server (STARTTLS), usually port 4190 on the IMAP host.
    pub sieve: (String, u16),
    /// Accept invalid TLS certificates. Only for local test servers.
    pub accept_invalid_certs: bool,
}

type Session = async_imap::Session<BufWriter<TlsStream<PatientStream<TcpStream>>>>;

/// A folder as LIST reports it.
#[derive(Debug, Clone)]
pub struct Name {
    pub name: String,
    pub delimiter: Option<String>,
    pub role: Option<MailboxRole>,
    pub selectable: bool,
    /// Gmail's "Important" folder (`\Important`), a view of messages
    /// that live in other folders too.
    pub important: bool,
}

/// What SELECT reported.
#[derive(Debug, Clone, Copy)]
pub struct Selected {
    pub uid_validity: u32,
}

/// What STATUS reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct Status {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub messages: u32,
    /// 0 if the server lacks CONDSTORE.
    pub highest_modseq: u64,
}

/// One fetched message.
pub struct Fetched {
    pub uid: u32,
    pub raw: Vec<u8>,
    flags: Vec<String>,
    internal_date: Option<String>,
    pub size: u64,
    /// Whether BODYSTRUCTURE shows attachments, if it was fetched.
    has_attachment: Option<bool>,
}

impl Fetched {
    /// Whether the message only waits to be removed, see [`VISIBLE`].
    pub fn is_deleted(&self) -> bool {
        is_deleted(&self.flags)
    }

    pub fn meta(&self) -> FetchMeta {
        FetchMeta {
            flags: self.flags.clone(),
            internal_date: self.internal_date.clone(),
            size: self.size,
            has_attachment: self.has_attachment,
        }
    }
}

/// Finds the messages Kastell shows. The others are marked as deleted and
/// wait to be removed: on servers without UIDPLUS Kastell leaves them like
/// that, and other mail programs do so too.
pub const VISIBLE: &str = "UNDELETED";

pub fn is_deleted(flags: &[String]) -> bool {
    flags.iter().any(|flag| flag.eq_ignore_ascii_case("\\Deleted"))
}

/// The header fields fetched for list entries: those [`super::convert::email_from_raw`]
/// reads, and those needed to read the start of the text.
const SUMMARY_HEADERS: &str = "FROM TO CC BCC REPLY-TO SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES \
                               MIME-VERSION CONTENT-TYPE CONTENT-TRANSFER-ENCODING";

/// The thread roots of a folder's messages, filled from the lowest UID
/// not yet seen.
#[derive(Debug, Default)]
pub struct ThreadIndex {
    pub uid_validity: u32,
    pub next_uid: u32,
    pub roots: HashMap<u32, String>,
}

/// The summaries of a folder's messages known to a connection.
#[derive(Debug, Default)]
pub struct Summaries {
    pub uid_validity: u32,
    pub emails: HashMap<u32, crate::model::Email>,
}

/// How long one IDLE lasts before it is renewed: servers may end it after
/// 30 minutes (RFC 2177).
const IDLE_RENEW: std::time::Duration = std::time::Duration::from_secs(25 * 60);

/// How often servers without IDLE are asked for news.
const POLL_EVERY: std::time::Duration = std::time::Duration::from_secs(3 * 60);

pub struct Connection {
    session: Session,
    patience: Patience,
    capabilities: ImapCapabilities,
    selected: Option<(String, Selected)>,
    names: Option<Vec<Name>>,
    /// Thread roots per folder, for servers whose SEARCH can't look into
    /// `Message-ID` and `References`.
    pub threads: HashMap<String, ThreadIndex>,
    /// Whether SEARCH finds messages by their ids, once that is known.
    pub finds_by_id: Option<bool>,
    /// Summaries of messages fetched before, per folder, so that a list
    /// refresh only asks for the flags of messages it knows.
    pub summaries: HashMap<String, Summaries>,
    broken: bool,
    last_used: std::time::Instant,
}

fn imap_error(error: async_imap::error::Error) -> Error {
    match error {
        async_imap::error::Error::Io(error) => Error::Io(error),
        async_imap::error::Error::ConnectionLost => {
            Error::Io(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "IMAP connection lost"))
        }
        other => Error::Imap(other.to_string()),
    }
}

fn not_answering(config: &ImapConfig) -> Error {
    let message = format!("{}:{} did not answer", config.host, config.port);
    Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, message))
}

impl Connection {
    /// Connects, secures the connection and signs in.
    pub async fn open(config: &ImapConfig) -> Result<Self> {
        tokio::time::timeout(OPEN_TIMEOUT, Self::connect(config)).await.map_err(|_| not_answering(config))?
    }

    async fn connect(config: &ImapConfig) -> Result<Self> {
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((config.host.as_str(), config.port)))
            .await
            .map_err(|_| not_answering(config))??;
        // Commands are short, and each one waits for its answer.
        tcp.set_nodelay(true)?;
        let tcp = match config.security {
            Security::Tls => tcp,
            Security::StartTls => starttls(tcp).await?,
        };
        let server_name = ServerName::try_from(config.host.clone())
            .map_err(|_| Error::Imap(format!("invalid host name {}", config.host)))?;
        let patience = Patience::new(ANSWER_TIMEOUT);
        let tcp = PatientStream::new(tcp, patience.clone());
        let tls = TlsConnector::from(tls_config(config.accept_invalid_certs)?).connect(server_name, tcp).await?;
        // async-imap writes a command in four pieces (tag, space, command,
        // line end) and then flushes. They go out together: one by one, the
        // system held the last ones back until the server confirmed the
        // first, about 40 ms for every command.
        let mut client = async_imap::Client::new(BufWriter::new(tls));
        if config.security == Security::Tls {
            client.read_response().await?.ok_or_else(|| Error::Imap("no greeting".into()))?;
        }
        let session = match &config.auth {
            ImapAuth::Password(password) => client.login(&config.username, password).await.map_err(|(e, _)| e),
            ImapAuth::Bearer(token) => {
                let auth = XOAuth2 { user: config.username.clone(), token: token.clone() };
                client.authenticate("XOAUTH2", auth).await.map_err(|(e, _)| e)
            }
        };
        let mut session = session.map_err(|error| match error {
            async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_) => Error::Unauthorized,
            other => imap_error(other),
        })?;
        let capabilities = session.capabilities().await.map_err(imap_error)?;
        Ok(Self {
            session,
            patience,
            capabilities,
            selected: None,
            names: None,
            threads: HashMap::new(),
            finds_by_id: None,
            summaries: HashMap::new(),
            broken: false,
            last_used: std::time::Instant::now(),
        })
    }

    pub async fn logout(mut self) {
        let _ = tokio::time::timeout(CHECK_TIMEOUT, self.session.logout()).await;
    }

    /// Whether the server still answers, for a connection that was unused
    /// for a while.
    pub async fn is_alive(&mut self) -> bool {
        matches!(tokio::time::timeout(CHECK_TIMEOUT, self.run("NOOP")).await, Ok(Ok(())))
    }

    /// How long the connection has been unused.
    pub fn idle_for(&self) -> std::time::Duration {
        self.last_used.elapsed()
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.has_str(capability)
    }

    fn fail(&mut self, error: async_imap::error::Error) -> Error {
        let error = imap_error(error);
        if matches!(error, Error::Io(_)) {
            self.broken = true;
        }
        error
    }

    /// Runs a command that only answers OK or NO. Forgets the folder list,
    /// since the command may have changed it.
    pub async fn run(&mut self, command: &str) -> Result<()> {
        self.last_used = std::time::Instant::now();
        if command != "NOOP" {
            self.names = None;
        }
        match self.session.run_command_and_check_ok(command).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.fail(error)),
        }
    }

    /// The storage limits of the inbox's quota roots (RFC 9208), in bytes:
    /// `(root, used, limit)`. `None` if the server has no QUOTA extension;
    /// empty if it sets no storage limit for the inbox.
    pub async fn storage_quotas(&mut self) -> Result<Option<Vec<(String, u64, u64)>>> {
        if !self.has("QUOTA") {
            return Ok(None);
        }
        self.last_used = std::time::Instant::now();
        let (_, quotas) = match self.session.get_quota_root("INBOX").await {
            Ok(answer) => answer,
            Err(error) => return Err(self.fail(error)),
        };
        Ok(Some(
            quotas
                .into_iter()
                .filter_map(|quota| {
                    let storage = quota
                        .resources
                        .iter()
                        .find(|r| matches!(r.name, async_imap::types::QuotaResourceName::Storage))?;
                    // STORAGE counts units of 1024 octets.
                    Some((quota.root_name.clone(), storage.usage * 1024, storage.limit * 1024))
                })
                .collect(),
        ))
    }

    /// Forgets the cached folder list, so that the next call asks the server.
    pub fn forget_folders(&mut self) {
        self.names = None;
    }

    /// The folders, cached until a command changes them.
    pub async fn list(&mut self) -> Result<Vec<Name>> {
        if let Some(names) = &self.names {
            return Ok(names.clone());
        }
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.list(Some(""), Some("*")).await?.try_collect().await }.await;
        let listed = result.map_err(|error| self.fail(error))?;
        let names: Vec<Name> = listed
            .iter()
            .map(|name| {
                let attributes = name.attributes();
                let role = if name.name().eq_ignore_ascii_case("INBOX") {
                    Some(MailboxRole::Inbox)
                } else {
                    attributes.iter().find_map(role_of)
                };
                Name {
                    name: name.name().to_owned(),
                    delimiter: name.delimiter().map(str::to_owned),
                    role,
                    selectable: !attributes.iter().any(|a| matches!(a, NameAttribute::NoSelect)),
                    important: attributes
                        .iter()
                        .any(|a| matches!(a, NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\Important"))),
                }
            })
            .collect();
        self.names = Some(names.clone());
        Ok(names)
    }

    /// The hierarchy delimiter, such as `/` or `.`.
    pub async fn delimiter(&mut self) -> Result<String> {
        Ok(self.list().await?.into_iter().find_map(|n| n.delimiter).unwrap_or_else(|| "/".into()))
    }

    /// Selects a folder unless it is selected already.
    pub async fn select(&mut self, mailbox: &str) -> Result<Selected> {
        self.last_used = std::time::Instant::now();
        if let Some((name, selected)) = &self.selected
            && name == mailbox
        {
            return Ok(*selected);
        }
        self.selected = None;
        let result = if self.has("CONDSTORE") {
            self.session.select_condstore(mailbox).await
        } else {
            self.session.select(mailbox).await
        };
        let selected = match result {
            Ok(mailbox) => Selected { uid_validity: mailbox.uid_validity.unwrap_or_default() },
            Err(error) => return Err(self.fail(error)),
        };
        self.selected = Some((mailbox.to_owned(), selected));
        Ok(selected)
    }

    /// Makes the next [`Self::select`] ask the server again, which tells
    /// whether the folder is still the same one.
    pub fn forget_selected(&mut self) {
        self.selected = None;
    }

    /// Leaves a folder before it is renamed or deleted.
    pub async fn unselect_if(&mut self, mailbox: &str) -> Result<()> {
        if self.selected.as_ref().is_some_and(|(name, _)| name == mailbox) {
            self.selected = None;
            if self.has("UNSELECT") {
                self.run("UNSELECT").await?;
            } else {
                self.select("INBOX").await?;
            }
        }
        Ok(())
    }

    /// Renames a folder with everything in it, and returns the old and new
    /// names of all of them. The folders another mail program shows (the
    /// subscribed ones) stay the same: servers keep that by name.
    pub async fn rename(&mut self, from: &str, to: &str) -> Result<RenamedMailboxes> {
        let delimiter = self.delimiter().await?;
        let new_name = |name: &str| match name.strip_prefix(from)? {
            "" => Some(to.to_owned()),
            rest if !delimiter.is_empty() && rest.starts_with(delimiter.as_str()) => Some(format!("{to}{rest}")),
            _ => None,
        };
        let names = self.list().await?;
        let renamed: RenamedMailboxes =
            names.iter().filter_map(|n| Some((n.name.clone(), new_name(&n.name)?))).collect();
        let subscribed = self.subscribed().await?;
        if let Some((selected, _)) = &self.selected
            && renamed.contains_key(selected)
        {
            let selected = selected.clone();
            self.unselect_if(&selected).await?;
        }
        self.run(&format!("RENAME {} {}", quote(from), quote(to))).await?;
        for (old, new) in renamed.iter().filter(|(old, _)| subscribed.contains(*old)) {
            for command in [format!("SUBSCRIBE {}", quote(new)), format!("UNSUBSCRIBE {}", quote(old))] {
                // The folder has moved by now, so this is no failure of the
                // move. Kastell itself shows folders without a subscription.
                if let Err(error) = self.run(&command).await {
                    tracing::warn!(%error, "could not keep the subscription of a renamed folder");
                }
            }
        }
        Ok(renamed)
    }

    /// The names of the subscribed folders. Servers may refuse to list them.
    async fn subscribed(&mut self) -> Result<BTreeSet<String>> {
        self.last_used = std::time::Instant::now();
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.lsub(Some(""), Some("*")).await?.try_collect().await }.await;
        match result.map_err(|error| self.fail(error)) {
            Ok(names) => Ok(names.iter().map(|name| name.name().to_owned()).collect()),
            Err(error) if self.is_broken() => Err(error),
            Err(error) => {
                tracing::debug!(%error, "the server does not list subscriptions");
                Ok(BTreeSet::new())
            }
        }
    }

    /// The UIDs in a folder that meet the criteria.
    pub async fn search(&mut self, mailbox: &str, criteria: &str) -> Result<Vec<u32>> {
        self.select(mailbox).await?;
        match self.session.uid_search(criteria).await {
            Ok(uids) => Ok(uids.into_iter().collect()),
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Message counts of a folder: all and unread.
    pub async fn counts(&mut self, mailbox: &str) -> Result<(u32, u32)> {
        // STATUS also counts messages marked as deleted. Where Kastell
        // leaves them like that, they would show as unread for good.
        if !self.has("UIDPLUS") {
            let all = self.search(mailbox, VISIBLE).await?.len();
            let unread = self.search(mailbox, &format!("UNSEEN {VISIBLE}")).await?.len();
            return Ok((all.try_into().unwrap_or(u32::MAX), unread.try_into().unwrap_or(u32::MAX)));
        }
        match self.session.status(mailbox, "(MESSAGES UNSEEN)").await {
            Ok(status) => Ok((status.exists, status.unseen.unwrap_or_default())),
            Err(error) => Err(self.fail(error)),
        }
    }

    pub async fn status(&mut self, mailbox: &str) -> Result<Status> {
        let items = if self.has("CONDSTORE") {
            "(UIDVALIDITY UIDNEXT MESSAGES HIGHESTMODSEQ)"
        } else {
            "(UIDVALIDITY UIDNEXT MESSAGES)"
        };
        match self.session.status(mailbox, items).await {
            Ok(status) => Ok(Status {
                uid_validity: status.uid_validity.unwrap_or_default(),
                uid_next: status.uid_next.unwrap_or_default(),
                messages: status.exists,
                highest_modseq: status.highest_modseq.unwrap_or_default(),
            }),
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Messages of the selected folder: whole, or their first `bytes`.
    pub async fn fetch(&mut self, uids: &str, bytes: Option<u32>) -> Result<Vec<Fetched>> {
        let body = match bytes {
            Some(bytes) => format!("BODY.PEEK[]<0.{bytes}>"),
            None => "BODY.PEEK[]".into(),
        };
        self.fetch_query(uids, &format!("(UID FLAGS INTERNALDATE RFC822.SIZE {body})")).await
    }

    /// Summaries of messages of the selected folder: the headers a list
    /// entry needs, the start of the text for the preview and whether
    /// there are attachments (from BODYSTRUCTURE). Much less than the
    /// first bytes of the whole message, whose header alone can be long.
    pub async fn fetch_summaries(&mut self, uids: &str, text_bytes: u32) -> Result<Vec<Fetched>> {
        let query = format!(
            "(UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS ({SUMMARY_HEADERS})] \
             BODY.PEEK[TEXT]<0.{text_bytes}>)"
        );
        self.fetch_query(uids, &query).await
    }

    /// The flags of messages of the selected folder.
    pub async fn fetch_flags(&mut self, uids: &str) -> Result<Vec<(u32, Vec<String>)>> {
        self.last_used = std::time::Instant::now();
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_fetch(uids, "(UID FLAGS)").await?.try_collect().await }.await;
        let fetches = result.map_err(|error| self.fail(error))?;
        Ok(fetches.iter().filter_map(|f| Some((f.uid?, f.flags().map(|flag| flag_name(&flag)).collect()))).collect())
    }

    /// Gmail's labels of messages of the selected folder (X-GM-LABELS),
    /// as folder names or system labels such as `\\Inbox`.
    pub async fn gmail_labels(&mut self, uids: &str) -> Result<Vec<String>> {
        self.last_used = std::time::Instant::now();
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_fetch(uids, "(UID X-GM-LABELS)").await?.try_collect().await }.await;
        let fetches = result.map_err(|error| self.fail(error))?;
        // Quoted labels, such as "\\Inbox", come with their escapes.
        let unescape = |label: &str| label.replace("\\\"", "\"").replace("\\\\", "\\");
        Ok(fetches.iter().filter_map(|f| f.gmail_labels()).flatten().map(|label| unescape(label)).collect())
    }

    async fn fetch_query(&mut self, uids: &str, query: &str) -> Result<Vec<Fetched>> {
        self.last_used = std::time::Instant::now();
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_fetch(uids, query).await?.try_collect().await }.await;
        let fetches = result.map_err(|error| self.fail(error))?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                let raw = match (f.body(), f.header()) {
                    (Some(body), _) => body.to_vec(),
                    // A summary: the header fields, then the start of the text.
                    (None, Some(header)) => [header, f.text().unwrap_or_default()].concat(),
                    (None, None) => Vec::new(),
                };
                Some(Fetched {
                    uid: f.uid?,
                    raw,
                    flags: f.flags().map(|flag| flag_name(&flag)).collect(),
                    internal_date: f.internal_date().map(|d| d.to_rfc3339()),
                    size: f.size.unwrap_or_default().into(),
                    has_attachment: f.bodystructure().map(super::convert::has_attachment),
                })
            })
            .collect())
    }

    /// The headers that make up a conversation (`Message-ID`,
    /// `In-Reply-To`, `References`) of messages in the selected folder.
    pub async fn thread_headers(&mut self, uids: &str) -> Result<Vec<(u32, Vec<u8>)>> {
        let session = &mut self.session;
        let query = "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES)])";
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_fetch(uids, query).await?.try_collect().await }.await;
        let fetches = result.map_err(|error| self.fail(error))?;
        Ok(fetches.iter().filter_map(|f| Some((f.uid?, f.header().unwrap_or_default().to_vec()))).collect())
    }

    /// Stores a whole message in a folder (APPEND) with the given flags,
    /// such as `(\\Seen \\Draft)`.
    pub async fn append(&mut self, mailbox: &str, flags: &str, raw: &[u8]) -> Result<()> {
        self.last_used = std::time::Instant::now();
        match self.session.append(mailbox, Some(flags), None, raw).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Waits on `mailbox` and calls `on_change` whenever the server reports
    /// something there, until the connection fails. Uses IDLE (renewed
    /// before servers give up on it); servers without IDLE are asked with
    /// NOOP every few minutes. Takes the connection, which does nothing
    /// else meanwhile.
    pub async fn watch(self, mailbox: &str, on_change: impl Fn()) -> Result<()> {
        let has_idle = self.has("IDLE");
        let mut session = self.session;
        session.select(mailbox).await.map_err(imap_error)?;
        if !has_idle {
            loop {
                tokio::time::sleep(POLL_EVERY).await;
                session.noop().await.map_err(imap_error)?;
                on_change();
            }
        }
        loop {
            let mut handle = session.idle();
            handle.init().await.map_err(imap_error)?;
            // Silence is what IDLE is about; `IDLE_RENEW` ends the wait.
            self.patience.set(IDLE_RENEW * 2);
            let response = {
                let (wait, _stop) = handle.wait_with_timeout(IDLE_RENEW);
                wait.await.map_err(imap_error)?
            };
            self.patience.set(ANSWER_TIMEOUT);
            session = handle.done().await.map_err(imap_error)?;
            if matches!(response, async_imap::extensions::idle::IdleResponse::NewData(_)) {
                on_change();
            }
        }
    }

    /// UIDs in a folder whose flags changed after a mod-sequence (CONDSTORE).
    pub async fn changed_since(&mut self, mailbox: &str, modseq: u64) -> Result<Vec<u32>> {
        self.select(mailbox).await?;
        let session = &mut self.session;
        let query = format!("(UID) (CHANGEDSINCE {modseq})");
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_fetch("1:*", &query).await?.try_collect().await }.await;
        let fetches = result.map_err(|error| self.fail(error))?;
        Ok(fetches.iter().filter_map(|f| f.uid).collect())
    }

    /// Changes flags of messages in the selected folder, such as
    /// `+FLAGS.SILENT (\Seen)`.
    pub async fn store(&mut self, uids: &[u32], change: &str) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let set = super::convert::uid_set(uids.iter().copied());
        let session = &mut self.session;
        let result: std::result::Result<Vec<_>, _> =
            async { session.uid_store(&set, change).await?.try_collect().await }.await;
        result.map(|_| ()).map_err(|error| self.fail(error))
    }

    /// Removes `uids`, which are marked as deleted, from the selected
    /// folder. Servers without UIDPLUS can only remove every message marked
    /// as deleted, also those another mail program marked and may still
    /// take back. There the marks stay, and Kastell does not show the
    /// messages ([`VISIBLE`]).
    pub async fn expunge(&mut self, uids: &[u32]) -> Result<()> {
        if !self.has("UIDPLUS") {
            return Ok(());
        }
        let set = super::convert::uid_set(uids.iter().copied());
        let session = &mut self.session;
        let result: std::result::Result<(), _> = async {
            session.uid_expunge(&set).await?.try_collect::<Vec<_>>().await?;
            Ok(())
        }
        .await;
        result.map_err(|error| self.fail(error))
    }

    /// Moves messages to another folder, with MOVE or else copy and delete.
    pub async fn move_uids(&mut self, from: &str, uids: &[u32], to: &str) -> Result<()> {
        if uids.is_empty() || from == to {
            return Ok(());
        }
        self.select(from).await?;
        let set = super::convert::uid_set(uids.iter().copied());
        if self.has("MOVE") {
            return self.session.uid_mv(&set, to).await.map_err(|error| self.fail(error));
        }
        if let Err(error) = self.session.uid_copy(&set, to).await {
            return Err(self.fail(error));
        }
        self.store(uids, "+FLAGS.SILENT (\\Deleted)").await?;
        self.expunge(uids).await
    }
}

/// The role of a folder from its SPECIAL-USE attribute (RFC 6154).
fn role_of(attribute: &NameAttribute<'_>) -> Option<MailboxRole> {
    match attribute {
        NameAttribute::Sent => Some(MailboxRole::Sent),
        NameAttribute::Drafts => Some(MailboxRole::Drafts),
        NameAttribute::Trash => Some(MailboxRole::Trash),
        NameAttribute::Junk => Some(MailboxRole::Junk),
        NameAttribute::Archive => Some(MailboxRole::Archive),
        NameAttribute::All => Some(MailboxRole::All),
        NameAttribute::Flagged => Some(MailboxRole::Flagged),
        _ => None,
    }
}

fn flag_name(flag: &async_imap::types::Flag<'_>) -> String {
    use async_imap::types::Flag;
    match flag {
        Flag::Seen => "\\Seen".into(),
        Flag::Answered => "\\Answered".into(),
        Flag::Flagged => "\\Flagged".into(),
        Flag::Deleted => "\\Deleted".into(),
        Flag::Draft => "\\Draft".into(),
        Flag::Recent => "\\Recent".into(),
        Flag::MayCreate => "\\*".into(),
        Flag::Custom(name) => name.to_string(),
    }
}

/// Upgrades a plain connection with STARTTLS. Reads the greeting first;
/// the TLS session then starts without one.
async fn starttls(tcp: TcpStream) -> Result<TcpStream> {
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    if !line.starts_with("* OK") {
        return Err(Error::Imap(format!("unexpected greeting: {}", line.trim())));
    }
    reader.get_mut().write_all(b"k1 STARTTLS\r\n").await?;
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Err(Error::Imap("the server closed the connection during STARTTLS".into()));
        }
        if line.starts_with("k1 OK") {
            return Ok(reader.into_inner());
        }
        if line.starts_with("k1 ") {
            return Err(Error::Imap(format!("STARTTLS refused: {}", line.trim())));
        }
    }
}

pub(super) fn tls_config(accept_invalid_certs: bool) -> Result<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Imap(e.to_string()))?;
    let config = if accept_invalid_certs {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(provider)))
            .with_no_client_auth()
    } else {
        use rustls_platform_verifier::BuilderVerifierExt;
        builder.with_platform_verifier().map_err(|e| Error::Imap(e.to_string()))?.with_no_client_auth()
    };
    Ok(Arc::new(config))
}

/// Accepts any certificate, for local test servers only.
#[derive(Debug)]
struct AcceptAnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// SASL XOAUTH2 (Google, Microsoft).
struct XOAuth2 {
    user: String,
    token: String,
}

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;

    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}
