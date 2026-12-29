//! IMAP as a [`MailBackend`] (RFC 9051 / RFC 3501 with CONDSTORE, MOVE,
//! UIDPLUS and SPECIAL-USE where the server offers them).
//!
//! Two connections per account, each used for one command at a time: one
//! for what the user waits for (lists, conversations, actions) and one for
//! background work (folder counts, sync, the search index), so that a click
//! never queues behind a long background fetch. Ids are
//! made from folder, UIDVALIDITY and UID ([`convert::MessageRef`]);
//! conversations are grouped by the first message id in `References`.
//! Sending goes over SMTP ([`smtp`]); the copy for the sent folder is
//! stored with APPEND. Undo send holds the message back in Kastell (see
//! [`ImapBackend::send`]). Push comes from IDLE on the inbox
//! ([`ImapBackend::watch`]).

mod connection;
pub mod convert;
pub mod sieve;
mod smtp;
mod stream;
#[cfg(test)]
pub(crate) mod test_server;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use connection::{Connection, Fetched, VISIBLE, is_deleted};
pub use connection::{ImapAuth, ImapConfig};
use convert::{MessageRef, email_from_raw, keyword_for_flag, parse_blob_id, part_content, quote, uid_set};

use super::{Capabilities, DeliveryError, HeldMessage, MailBackend, MailboxMove, OutgoingReceipt};
use crate::compose::{Draft, is_only_here};
use crate::crypto::pgp_mime::{self, Content, Mailbox as MimeMailbox};
use crate::jmap::EmailChanges;
use crate::list_view::{ListOptions, QuickFilter};
use crate::model::{Email, EmailPage, Mailbox, MailboxRole, Quota, RenamedMailboxes, SentMessage};
use crate::{Error, Result};

/// How much of the text is fetched for list entries, besides the header
/// fields they need: enough for the preview.
const PREVIEW_BYTES: u32 = 4 * 1024;

/// How much of a message the search index fetches. Smaller messages come
/// whole (and can be shown from the cache); of larger ones, mostly made
/// of attachments, the beginning holds the text.
const INDEX_BYTES: u32 = 256 * 1024;

/// How long a search may get, in bytes: servers take lines of at least 8192
/// (RFC 7162, section 4).
const MAX_SEARCH: usize = 7500;

/// The most summaries a connection keeps per folder.
const MAX_SUMMARIES: usize = 20_000;

/// After this long without a command, the connection is checked first.
const IDLE_CHECK: std::time::Duration = std::time::Duration::from_secs(120);

/// Folders whose changes [`MailBackend::mail_changes`] follows: those with
/// these roles. Other folders are brought up to date when they are opened.
const TRACKED_ROLES: [MailboxRole; 5] =
    [MailboxRole::Inbox, MailboxRole::Sent, MailboxRole::Drafts, MailboxRole::Junk, MailboxRole::Archive];

/// An IMAP account.
pub struct ImapBackend {
    /// How the next connection signs in: OAuth tokens only last an hour.
    config: std::sync::Mutex<Arc<ImapConfig>>,
    /// The connection, opened on first use and again after errors.
    connection: tokio::sync::Mutex<Option<Connection>>,
    /// The connection for background work: sync, folder counts, the
    /// search index.
    background: tokio::sync::Mutex<Option<Connection>>,
}

/// How SMTP gets a message, beside the message itself.
#[derive(Debug, Serialize, Deserialize)]
struct Envelope {
    from: String,
    recipients: Vec<String>,
    message_id: String,
}

impl Envelope {
    fn new(draft: &Draft, raw: &[u8]) -> Result<Self> {
        let from = draft.from.as_ref().ok_or_else(|| Error::Smtp("a message needs a sender".into()))?.email.clone();
        let recipients = draft.recipients().map(|a| a.email.clone()).collect();
        Ok(Self { from, recipients, message_id: convert::message_id_of(raw).unwrap_or_default() })
    }
}

impl ImapBackend {
    pub fn new(config: ImapConfig) -> Self {
        Self {
            config: std::sync::Mutex::new(Arc::new(config)),
            connection: tokio::sync::Mutex::new(None),
            background: tokio::sync::Mutex::new(None),
        }
    }

    /// Uses `config` for new connections. Open ones stay.
    pub fn reconfigure(&self, config: ImapConfig) {
        *self.config.lock().expect("imap config") = Arc::new(config);
    }

    fn config(&self) -> Arc<ImapConfig> {
        self.config.lock().expect("imap config").clone()
    }

    /// Signs in to IMAP and SMTP once, to check the settings before an
    /// account is saved.
    pub async fn check(config: &ImapConfig) -> Result<()> {
        Connection::open(config).await?.logout().await;
        smtp::check(config).await
    }

    /// Watches the inbox on a connection of its own (IDLE) and calls
    /// `on_change` when something happens there, until the connection
    /// fails. Other folders are brought up to date by the regular sync.
    pub async fn watch(config: &ImapConfig, on_change: impl Fn()) -> Result<()> {
        Connection::open(config).await?.watch("INBOX", on_change).await
    }

    async fn connection(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Connection>>> {
        lock_connection(&self.connection, &self.config()).await
    }

    async fn background_connection(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Connection>>> {
        lock_connection(&self.background, &self.config()).await
    }

    /// The draft as a whole message: to send (without Bcc) and to keep in
    /// the drafts folder (with Bcc), with the same message id.
    async fn build(&self, draft: &Draft) -> Result<(Vec<u8>, Vec<u8>)> {
        let envelope = draft.mime_envelope();
        let content = Content {
            text: draft.body.clone(),
            html: draft.html.clone(),
            attachments: super::attachment_data(self, draft).await?,
        };
        let bcc: Vec<_> = draft.bcc.iter().map(|a| MimeMailbox::new(a.name.as_deref(), &a.email)).collect();
        Ok((pgp_mime::build_plain(&envelope, &content, &[])?, pgp_mime::build_plain(&envelope, &content, &bcc)?))
    }

    /// Puts `raw` into the drafts folder in place of the saved draft and
    /// returns its id.
    async fn save_copy(&self, raw: &[u8], message_id: &str, draft: &Draft, drafts: &str) -> Result<String> {
        let mut guard = self.connection().await?;
        let c = guard.as_mut().expect("connected");
        let saved = async {
            let id = c.append_message(drafts, "(\\Seen \\Draft)", raw, message_id).await?;
            if let Some(old) = &draft.saved_as {
                match c.destroy(std::slice::from_ref(old)).await {
                    // The new copy is saved. The old one may be there twice
                    // now, but another message must not go in its place.
                    Err(Error::FolderRecreated(_)) => {
                        tracing::info!("the drafts folder was created again, the old copy of a draft is left alone");
                    }
                    result => result?,
                }
            }
            Ok(id)
        }
        .await;
        if c.is_broken() {
            *guard = None;
        }
        saved
    }

    /// Sends a message, keeps a copy in the sent folder and deletes the
    /// draft. Returns the id of the sent copy ("" if it can't be found).
    /// Once the server took the message, later steps don't fail it.
    async fn submit(
        &self,
        raw: &[u8],
        envelope: &Envelope,
        draft_copy: Option<&String>,
        sent: &str,
    ) -> Result<String, DeliveryError> {
        smtp::submit(&self.config(), &envelope.from, &envelope.recipients, raw).await?;
        let mut guard = match self.connection().await {
            Ok(guard) => guard,
            Err(error) => {
                tracing::warn!("sent, but no IMAP connection for the sent copy: {error}");
                return Ok(String::new());
            }
        };
        let c = guard.as_mut().expect("connected");
        let copy = c.append_message(sent, "(\\Seen)", raw, &envelope.message_id).await;
        if let Some(draft) = draft_copy
            && let Err(error) = c.destroy(std::slice::from_ref(draft)).await
        {
            tracing::warn!("sent, but the draft stayed: {error}");
        }
        if c.is_broken() {
            *guard = None;
        }
        Ok(copy.unwrap_or_else(|error| {
            tracing::warn!("sent, but storing the sent copy failed: {error}");
            String::new()
        }))
    }

    /// Sends a message now, in place of the saved draft.
    async fn send_now(&self, raw: &[u8], draft: &Draft, sent: &str) -> Result<SentMessage> {
        let envelope = Envelope::new(draft, raw)?;
        let email_id = self.submit(raw, &envelope, draft.saved_as.as_ref(), sent).await?;
        Ok(SentMessage { email_id, submission_id: format!("smtp:{}", uuid::Uuid::new_v4()), send_at: None })
    }
}

/// The connection of `slot`, opened if there is none or the old one
/// stopped answering (servers close idle connections after a while).
async fn lock_connection<'a>(
    slot: &'a tokio::sync::Mutex<Option<Connection>>,
    config: &ImapConfig,
) -> Result<tokio::sync::MutexGuard<'a, Option<Connection>>> {
    let mut guard = slot.lock().await;
    if let Some(connection) = guard.as_mut()
        && connection.idle_for() > IDLE_CHECK
        && !connection.is_alive().await
    {
        *guard = None;
    }
    if guard.is_none() {
        *guard = Some(Connection::open(config).await?);
    }
    Ok(guard)
}

/// Runs commands on the account's connection; drops the connection if
/// it broke, so the next call opens a new one.
macro_rules! on_connection {
    ($self:ident, $c:ident => $body:expr) => {
        on_connection!($self.connection(), $c => $body)
    };
    ($connection:expr, $c:ident => $body:expr) => {
        async move {
            let mut guard = $connection.await?;
            let $c = guard.as_mut().expect("connected");
            let result = $body.await;
            if $c.is_broken() {
                *guard = None;
            }
            result
        }
        .boxed()
    };
}

/// Like [`on_connection`], on the connection for background work.
macro_rules! on_background {
    ($self:ident, $c:ident => $body:expr) => {
        on_connection!($self.background_connection(), $c => $body)
    };
}

/// The sync state of one folder, kept as JSON by the service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct FolderState {
    #[serde(rename = "v")]
    uid_validity: u32,
    #[serde(rename = "n")]
    uid_next: u32,
    #[serde(rename = "m", default)]
    highest_modseq: u64,
    #[serde(rename = "c", default)]
    messages: u32,
    /// The UIDs in the folder, as a sequence set.
    #[serde(rename = "u", default)]
    uids: String,
}

type SyncState = BTreeMap<String, FolderState>;

impl Connection {
    /// Selects the folder of some messages. Fails if it is not the folder
    /// their ids are from: they would name other messages in it.
    async fn select_same(&mut self, messages: &InFolder) -> Result<()> {
        let selected = self.select(&messages.mailbox).await?;
        if selected.uid_validity != messages.uid_validity {
            return Err(Error::FolderRecreated(messages.mailbox.clone()));
        }
        Ok(())
    }

    /// Makes sure that `folders` are still the ones the ids are from,
    /// before anything in them is changed.
    async fn check_same(&mut self, folders: &[InFolder]) -> Result<()> {
        for messages in folders {
            self.forget_selected();
            self.select_same(messages).await?;
        }
        Ok(())
    }

    /// The result of a command on one of several folders, `None` if the
    /// server refused it (the folder was deleted since it was listed, for
    /// example elsewhere or on the other connection): the folder is
    /// skipped and the folder list asked for again next time.
    fn skip_gone<T>(&mut self, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(Error::Imap(error)) if !self.is_broken() => {
                tracing::debug!(%error, "skipping a folder the server refused");
                self.forget_folders();
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// All folders with their message counts.
    async fn mailboxes(&mut self) -> Result<Vec<Mailbox>> {
        // Folders may have been changed on the other connection.
        self.forget_folders();
        let names = self.list().await?;
        let known: BTreeSet<&str> = names.iter().map(|n| n.name.as_str()).collect();
        let mut mailboxes = Vec::new();
        for (position, name) in names.iter().enumerate() {
            let (parent_id, leaf) = match &name.delimiter {
                Some(d) => match name.name.rsplit_once(d.as_str()) {
                    Some((parent, leaf)) if known.contains(parent) => (Some(parent.to_owned()), leaf),
                    _ => (None, name.name.as_str()),
                },
                None => (None, name.name.as_str()),
            };
            let (total, unread) =
                if name.selectable { self.counts(&name.name).await.unwrap_or_default() } else { (0, 0) };
            mailboxes.push(Mailbox {
                id: name.name.clone(),
                name: if name.role == Some(MailboxRole::Inbox) {
                    "Inbox".into()
                } else {
                    convert::decode_mailbox_name(leaf)
                },
                parent_id,
                role: name.role,
                sort_order: position as u32,
                placed: None,
                total_emails: total.into(),
                unread_emails: unread.into(),
                total_threads: total.into(),
                unread_threads: unread.into(),
                is_subscribed: true,
                share_with: None,
                my_rights: (!name.selectable).then(|| serde_json::json!({"mayReadItems": false})),
            });
        }
        Ok(mailboxes)
    }

    /// Summaries (or whole messages) of some UIDs of a folder. Summaries
    /// fetched before are only brought up to date with their flags.
    async fn fetch_emails(&mut self, mailbox: &str, uids: &[u32], bodies: bool) -> Result<Vec<Email>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let selected = self.select(mailbox).await?;
        let message = |uid: u32| MessageRef { mailbox: mailbox.to_owned(), uid_validity: selected.uid_validity, uid };
        if bodies {
            let fetched = self.fetch(&uid_set(uids.iter().copied()), None).await?;
            return Ok(fetched
                .into_iter()
                .filter(|f| !f.is_deleted())
                .map(|f| email_from_raw(&message(f.uid), &f.raw, &f.meta(), true))
                .collect());
        }
        let cache = self.summaries.entry(mailbox.to_owned()).or_default();
        if cache.uid_validity != selected.uid_validity || cache.emails.len() > MAX_SUMMARIES {
            *cache = connection::Summaries { uid_validity: selected.uid_validity, ..Default::default() };
        }
        let (known, missing): (Vec<u32>, Vec<u32>) = uids.iter().partition(|uid| cache.emails.contains_key(uid));
        let mut emails = Vec::with_capacity(uids.len());
        if !known.is_empty() {
            let mut flags = self.fetch_flags(&uid_set(known.iter().copied())).await?;
            flags.retain(|(_, flags)| !is_deleted(flags));
            let cache = self.summaries.entry(mailbox.to_owned()).or_default();
            let present: BTreeSet<u32> = flags.iter().map(|(uid, _)| *uid).collect();
            for (uid, flags) in flags {
                if let Some(email) = cache.emails.get_mut(&uid) {
                    email.keywords = flags.iter().filter_map(|f| keyword_for_flag(f)).map(|k| (k, true)).collect();
                    emails.push(email.clone());
                }
            }
            // Gone from the server meanwhile, or about to be.
            for uid in known.iter().filter(|uid| !present.contains(uid)) {
                cache.emails.remove(uid);
            }
        }
        if !missing.is_empty() {
            let fetched = self.fetch_summaries(&uid_set(missing.iter().copied()), PREVIEW_BYTES).await?;
            let cache = self.summaries.entry(mailbox.to_owned()).or_default();
            for f in fetched.into_iter().filter(|f| !f.is_deleted()) {
                let email = email_from_raw(&message(f.uid), &f.raw, &f.meta(), false);
                cache.emails.insert(f.uid, email.clone());
                emails.push(email);
            }
        }
        Ok(emails)
    }

    /// Messages for the search index: whole if they are small, otherwise
    /// their beginning, which holds the text. Each comes with whether it
    /// is whole. Those of a folder that was created again are gone.
    async fn fetch_for_index(&mut self, ids: &[String]) -> Result<Vec<(Email, bool)>> {
        let mut emails = Vec::new();
        self.forget_selected();
        for messages in by_folder(ids) {
            match self.select_same(&messages).await {
                Err(Error::FolderRecreated(_)) => continue,
                result => result?,
            }
            let InFolder { mailbox, uid_validity, uids } = messages;
            let fetched = self.fetch(&uid_set(uids), Some(INDEX_BYTES)).await?;
            for f in fetched.into_iter().filter(|f| !f.is_deleted()) {
                let message = MessageRef { mailbox: mailbox.clone(), uid_validity, uid: f.uid };
                let whole = f.raw.len() as u64 >= f.size;
                emails.push((email_from_raw(&message, &f.raw, &f.meta(), true), whole));
            }
        }
        Ok(emails)
    }

    /// Stores a message in a folder and returns its id. The new UID is
    /// found by the message id among the messages from the old UIDNEXT on,
    /// since APPEND itself doesn't tell it without UIDPLUS.
    async fn append_message(&mut self, mailbox: &str, flags: &str, raw: &[u8], message_id: &str) -> Result<String> {
        let before = self.status(mailbox).await?;
        self.append(mailbox, flags, raw).await?;
        let selected = self.select(mailbox).await?;
        let from = before.uid_next.max(1);
        let headers = self.thread_headers(&format!("{from}:*")).await?;
        let uid = headers
            .into_iter()
            .filter(|(uid, _)| *uid >= from)
            .filter(|(_, raw)| convert::message_id_of(raw).as_deref() == Some(message_id))
            .map(|(uid, _)| uid)
            .max()
            .ok_or_else(|| Error::Imap(format!("the stored message is not in {mailbox}")))?;
        Ok(MessageRef { mailbox: mailbox.to_owned(), uid_validity: selected.uid_validity, uid }.id())
    }

    /// Deletes messages for good.
    async fn destroy(&mut self, ids: &[String]) -> Result<()> {
        let folders = by_folder(ids);
        self.check_same(&folders).await?;
        for messages in &folders {
            self.select_same(messages).await?;
            self.store(&messages.uids, "+FLAGS.SILENT (\\Deleted)").await?;
            self.expunge(&messages.uids).await?;
        }
        Ok(())
    }

    /// The messages of some conversations, oldest first: those in every
    /// folder, or only those in `within`. A message outside any
    /// conversation has the thread id `<` and its own id.
    ///
    /// Asks once per folder for all conversations together, since an
    /// account can have many folders and the user can choose many
    /// conversations.
    async fn conversations(&mut self, thread_ids: &[String], within: Option<&str>, bodies: bool) -> Result<Vec<Email>> {
        let mut single = Vec::new();
        let mut roots = Vec::new();
        for id in thread_ids.iter().collect::<BTreeSet<_>>() {
            match id.strip_prefix('<').filter(|message| MessageRef::parse(message).is_some()) {
                Some(message) => single.push(message.to_owned()),
                None => roots.push(id.as_str()),
            }
        }
        let mut found = Vec::new();
        for messages in by_folder(&single) {
            if within.is_none_or(|folder| folder == messages.mailbox) {
                self.select_same(&messages).await?;
                found.extend(self.fetch_emails(&messages.mailbox, &messages.uids, bodies).await?);
            }
        }
        if !roots.is_empty() {
            found.extend(self.conversations_of(roots, within, bodies).await?);
        }
        found.sort_by(|a, b| a.sent_at.cmp(&b.sent_at).then_with(|| a.received_at.cmp(&b.received_at)));
        Ok(found)
    }

    /// The messages of the conversations that begin with the message ids
    /// `missing`, in every folder or only in `within`.
    async fn conversations_of(
        &mut self,
        mut missing: Vec<&str>,
        within: Option<&str>,
        bodies: bool,
    ) -> Result<Vec<Email>> {
        let mut found = BTreeMap::new();
        let folders = match within {
            Some(folder) => {
                // The one folder that counts must not be skipped silently.
                self.select(folder).await?;
                vec![folder.to_owned()]
            }
            None => {
                let names = self.list().await?;
                // Gmail: look first only in the folders (labels) the
                // conversations have, instead of in each of the many labels.
                match self.gmail_folders(&names, &missing).await {
                    Ok(Some(folders)) => {
                        let folders: Vec<String> = folders.into_iter().collect();
                        self.search_conversations(&folders, &mut missing, bodies, &mut found).await?;
                    }
                    Ok(None) => {}
                    Err(error) if self.is_broken() => return Err(error),
                    Err(error) => tracing::debug!(%error, "Gmail labels not available, searching every folder"),
                }
                names.into_iter().filter(|name| name.selectable).map(|name| name.name).collect()
            }
        };
        self.search_conversations(&folders, &mut missing, bodies, &mut found).await?;
        // Some servers (Stalwart among them) don't search these headers.
        // There, nothing found means looking through the headers here.
        // Elsewhere the messages are gone, and reading the headers of whole
        // folders would only take long.
        if !missing.is_empty() && !self.finds_by_id(&folders).await? {
            for (mailbox, uids) in self.indexed_conversations(&folders, &missing).await? {
                let emails = self.fetch_emails(&mailbox, &uids, bodies).await?;
                found.extend(emails.into_iter().map(|email| (email.id.clone(), email)));
            }
        }
        Ok(found.into_values().collect())
    }

    /// Searches `folders` for the messages of the conversations `missing`,
    /// adds them to `found` and takes the conversations that have some off
    /// `missing`.
    async fn search_conversations(
        &mut self,
        folders: &[String],
        missing: &mut Vec<&str>,
        bodies: bool,
        found: &mut BTreeMap<String, Email>,
    ) -> Result<()> {
        if missing.is_empty() {
            return Ok(());
        }
        let searches = conversation_searches(missing, self.is_gmail());
        for folder in folders {
            let mut uids = BTreeSet::new();
            for criteria in &searches {
                let searched = self.search(folder, criteria).await;
                let Some(part) = self.skip_gone(searched)? else { break };
                uids.extend(part);
            }
            let uids: Vec<u32> = uids.into_iter().collect();
            let emails = self.fetch_emails(folder, &uids, bodies).await?;
            found.extend(emails.into_iter().map(|email| (email.id.clone(), email)));
        }
        missing.retain(|root| !found.values().any(|email| names_message(email, root)));
        Ok(())
    }

    /// Whether the server's SEARCH finds a message by its id. Tried once
    /// per connection, with the newest message of the first of `folders`
    /// that has one with an id.
    async fn finds_by_id(&mut self, folders: &[String]) -> Result<bool> {
        if let Some(known) = self.finds_by_id {
            return Ok(known);
        }
        for folder in folders {
            let selected = self.select(folder).await;
            if self.skip_gone(selected)?.is_none() {
                continue;
            }
            let newest = self.thread_headers("*").await;
            let newest = self.skip_gone(newest)?.unwrap_or_default();
            let Some((uid, id)) = newest.iter().find_map(|(uid, raw)| Some((*uid, convert::message_id_of(raw)?)))
            else {
                continue;
            };
            let searched = self.search(folder, &format!("UID {uid} HEADER Message-ID {}", quote(&id))).await;
            let finds = self.skip_gone(searched)?.is_some_and(|uids| uids.contains(&uid));
            self.finds_by_id = Some(finds);
            return Ok(finds);
        }
        Ok(false)
    }

    fn is_gmail(&self) -> bool {
        self.has("X-GM-EXT-1")
    }

    /// The folders that hold messages of the conversations on Gmail, from
    /// the labels of their messages in "All Mail": `None` if the server is
    /// not Gmail or none of the conversations is found there.
    async fn gmail_folders(&mut self, names: &[connection::Name], roots: &[&str]) -> Result<Option<BTreeSet<String>>> {
        if !self.is_gmail() {
            return Ok(None);
        }
        let Some(all) = names.iter().find(|n| n.role == Some(MailboxRole::All) && n.selectable) else {
            return Ok(None);
        };
        let mut uids = BTreeSet::new();
        for criteria in conversation_searches(roots, true) {
            uids.extend(self.search(&all.name, &criteria).await?);
        }
        if uids.is_empty() {
            return Ok(None);
        }
        let labels = self.gmail_labels(&uid_set(uids)).await?;
        Ok(Some(gmail_label_folders(names, &all.name, &labels)))
    }

    /// The messages of conversations in `folders`, from the thread index,
    /// which is first brought up to date with the messages added since.
    async fn indexed_conversations(&mut self, folders: &[String], roots: &[&str]) -> Result<Vec<(String, Vec<u32>)>> {
        let mut found = Vec::new();
        for folder in folders {
            let selected = self.select(folder).await;
            let Some(selected) = self.skip_gone(selected)? else { continue };
            let index = self.threads.entry(folder.clone()).or_default();
            if index.uid_validity != selected.uid_validity {
                *index =
                    connection::ThreadIndex { uid_validity: selected.uid_validity, next_uid: 1, ..Default::default() };
            }
            let next_uid = index.next_uid;
            // "n:*" also answers with the last message when there is none
            // from n on, so older UIDs are left out.
            let headers = self.thread_headers(&format!("{next_uid}:*")).await?;
            let index = self.threads.entry(folder.clone()).or_default();
            for (uid, raw) in headers.into_iter().filter(|(uid, _)| *uid >= next_uid) {
                if let Some(thread) = convert::thread_root_of_headers(&raw) {
                    index.roots.insert(uid, thread);
                }
                index.next_uid = index.next_uid.max(uid + 1);
            }
            let wanted = index.roots.iter().filter(|(_, root)| roots.contains(&root.as_str()));
            let mut uids: Vec<u32> = wanted.map(|(uid, _)| *uid).collect();
            uids.sort_unstable();
            if !uids.is_empty() {
                found.push((folder.clone(), uids));
            }
        }
        Ok(found)
    }

    /// The newest messages of a folder that meet `criteria`, newest first,
    /// one per conversation if `grouped`.
    async fn page(&mut self, mailbox: &str, criteria: &str, limit: usize, grouped: bool) -> Result<EmailPage> {
        let mut uids = self.search(mailbox, criteria).await?;
        let total = uids.len() as u64;
        uids.sort_unstable_by(|a, b| b.cmp(a));
        let window = if grouped { (limit * 3).min(3000) } else { limit };
        uids.truncate(window);
        let mut emails = self.fetch_emails(mailbox, &uids, false).await?;
        emails.sort_by(|a, b| b.received_at.cmp(&a.received_at));
        Ok(group(emails, limit, grouped, total))
    }

    /// The sync state of the tracked folders.
    async fn sync_state(&mut self) -> Result<SyncState> {
        let mut state = SyncState::new();
        for name in self.list().await? {
            if !name.selectable || !name.role.is_some_and(|r| TRACKED_ROLES.contains(&r)) {
                continue;
            }
            let status = self.status(&name.name).await?;
            let uids = self.search(&name.name, VISIBLE).await?;
            state.insert(
                name.name,
                FolderState {
                    uid_validity: status.uid_validity,
                    uid_next: status.uid_next,
                    highest_modseq: status.highest_modseq,
                    messages: status.messages,
                    uids: uid_set(uids),
                },
            );
        }
        Ok(state)
    }

    /// What changed in the tracked folders; `None` if a folder was
    /// recreated (new UIDVALIDITY), so the caller starts over.
    async fn changes(&mut self, since: &SyncState, max: u64) -> Result<Option<EmailChanges>> {
        let mut new_state = SyncState::new();
        let mut changes = EmailChanges {
            new_state: String::new(),
            has_more: false,
            changed: Vec::new(),
            created: Vec::new(),
            destroyed: Vec::new(),
        };
        for name in self.list().await? {
            if !name.selectable || !name.role.is_some_and(|r| TRACKED_ROLES.contains(&r)) {
                continue;
            }
            let status = self.status(&name.name).await?;
            let Some(old) = since.get(&name.name) else { return Ok(None) };
            if status.uid_validity != old.uid_validity {
                return Ok(None);
            }
            let unchanged = status.uid_next == old.uid_next
                && status.messages == old.messages
                && (status.highest_modseq == 0 || status.highest_modseq == old.highest_modseq);
            // Without UIDPLUS a deleted message stays in the folder, and
            // without CONDSTORE its mark does not show in the state.
            let marks_show = self.has("UIDPLUS") || status.highest_modseq > 0;
            if unchanged && marks_show {
                new_state.insert(name.name, old.clone());
                continue;
            }
            let now: BTreeSet<u32> = self.search(&name.name, VISIBLE).await?.into_iter().collect();
            let before: BTreeSet<u32> = convert::parse_uid_set(&old.uids).into_iter().collect();
            if unchanged && now == before {
                new_state.insert(name.name, old.clone());
                continue;
            }
            let message =
                |uid: u32| MessageRef { mailbox: name.name.clone(), uid_validity: status.uid_validity, uid }.id();
            changes.destroyed.extend(before.difference(&now).map(|&uid| message(uid)));
            let created: Vec<u32> = now.difference(&before).copied().collect();
            let mut wanted: BTreeSet<u32> = created.iter().copied().collect();
            if old.highest_modseq > 0 && status.highest_modseq > old.highest_modseq {
                wanted.extend(self.changed_since(&name.name, old.highest_modseq).await?);
            } else if status.highest_modseq == 0 {
                // Without CONDSTORE flag changes are not reported: reload
                // the newest messages, which are the ones on screen.
                wanted.extend(now.iter().rev().take(200));
            }
            wanted.retain(|uid| now.contains(uid));
            let mut wanted: Vec<u32> = wanted.into_iter().collect();
            if wanted.len() as u64 > max {
                wanted.drain(..wanted.len() - max as usize);
            }
            let emails = self.fetch_emails(&name.name, &wanted, false).await?;
            changes.created.extend(created.iter().map(|&uid| message(uid)));
            changes.changed.extend(emails);
            new_state.insert(
                name.name,
                FolderState {
                    uid_validity: status.uid_validity,
                    uid_next: status.uid_next,
                    highest_modseq: status.highest_modseq,
                    messages: status.messages,
                    uids: uid_set(now),
                },
            );
        }
        changes.created.retain(|id| changes.changed.iter().any(|e| &e.id == id));
        changes.new_state = serde_json::to_string(&new_state)?;
        Ok(Some(changes))
    }
}

/// Keeps the newest message of each conversation (if `grouped`), at most
/// `limit`, from emails sorted newest first.
fn group(emails: Vec<Email>, limit: usize, grouped: bool, total: u64) -> EmailPage {
    let mut thread_sizes = BTreeMap::new();
    let mut listed = Vec::new();
    for email in emails {
        if grouped {
            let size = thread_sizes.entry(email.thread_id.clone()).or_insert(0usize);
            *size += 1;
            if *size > 1 {
                continue;
            }
        }
        listed.push(email);
    }
    listed.truncate(limit);
    if grouped {
        thread_sizes.retain(|thread, _| listed.iter().any(|e| &e.thread_id == thread));
    }
    EmailPage { emails: listed, thread_sizes, position: 0, total: Some(total), query_state: String::new() }
}

/// Search criteria for the messages of conversations, by the message ids
/// they begin with: one search for all of them, or several if it gets too
/// long. `gmail` adds Gmail's own search, which finds a message by its id
/// more reliably.
fn conversation_searches(roots: &[&str], gmail: bool) -> Vec<String> {
    let mut searches: Vec<Vec<String>> = Vec::new();
    let mut length = usize::MAX;
    for root in roots {
        let id = quote(root);
        // In-Reply-To counts for messages without References.
        let mut keys: Vec<String> =
            ["Message-ID", "References", "In-Reply-To"].map(|field| format!("HEADER {field} {id}")).into();
        if gmail {
            keys.push(format!("X-GM-RAW {}", quote(&format!("rfc822msgid:{root}"))));
        }
        let criteria = any_of(&keys);
        // Two conditions are joined by "OR " and a space.
        let added = criteria.len() + 4;
        match searches.last_mut() {
            Some(search) if length + added <= MAX_SEARCH => {
                search.push(criteria);
                length += added;
            }
            _ => {
                searches.push(vec![criteria]);
                length = added;
            }
        }
    }
    searches.iter().map(|search| format!("{} {VISIBLE}", any_of(search))).collect()
}

/// Search criteria that are met if one of `criteria` is. `OR` takes two;
/// they are nested evenly, since servers limit how deep they can be.
fn any_of(criteria: &[String]) -> String {
    match criteria {
        [] => String::new(),
        [only] => only.clone(),
        _ => {
            let (first, second) = criteria.split_at(criteria.len() / 2);
            format!("OR {} {}", any_of(first), any_of(second))
        }
    }
}

/// Whether a message is the one with the id `root` or answers it, so that a
/// search for `root` finds it.
fn names_message(email: &Email, root: &str) -> bool {
    let ids = [&email.message_id, &email.references, &email.in_reply_to];
    ids.into_iter().flatten().flatten().any(|id| id == root)
}

/// The folders of Gmail labels: "All Mail" and those of the labels, such
/// as the inbox for `\\Inbox` or a folder named like a label of the user.
fn gmail_label_folders(names: &[connection::Name], all: &str, labels: &[String]) -> BTreeSet<String> {
    let mut folders = BTreeSet::from([all.to_owned()]);
    for label in labels {
        let role = match label.to_ascii_lowercase().as_str() {
            "\\inbox" => Some(MailboxRole::Inbox),
            "\\sent" => Some(MailboxRole::Sent),
            "\\draft" | "\\drafts" => Some(MailboxRole::Drafts),
            "\\starred" | "\\flagged" => Some(MailboxRole::Flagged),
            _ => None,
        };
        let important = label.eq_ignore_ascii_case("\\Important");
        let folder = names.iter().find(|n| match role {
            Some(role) => n.role == Some(role),
            None if important => n.important,
            None => n.name == *label,
        });
        if let Some(folder) = folder {
            folders.insert(folder.name.clone());
        }
    }
    folders
}

/// Some messages of a folder, as their ids name them.
#[derive(Debug, PartialEq, Eq)]
struct InFolder {
    mailbox: String,
    uid_validity: u32,
    uids: Vec<u32>,
}

/// The messages among `ids`, grouped by folder. A folder comes twice if some
/// of the ids are from before it was created again.
fn by_folder<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<InFolder> {
    let mut folders: BTreeMap<(String, u32), Vec<u32>> = BTreeMap::new();
    for message in ids.into_iter().filter_map(|id| MessageRef::parse(id)) {
        folders.entry((message.mailbox, message.uid_validity)).or_default().push(message.uid);
    }
    folders.into_iter().map(|((mailbox, uid_validity), uids)| InFolder { mailbox, uid_validity, uids }).collect()
}

/// The messages among `emails` that are in the folder `from`.
fn in_folder(emails: &[Email], from: &str) -> Vec<InFolder> {
    let mut folders = by_folder(emails.iter().map(|e| &e.id));
    folders.retain(|messages| messages.mailbox == from);
    folders
}

impl MailBackend for ImapBackend {
    fn capabilities(&self) -> Capabilities {
        // Push through IDLE on the inbox (polling where the server has no
        // IDLE). Undo send is held back in Kastell, not on the server.
        // Filters go over ManageSieve ([`sieve`]), not through the backend.
        Capabilities { push: true, ..Capabilities::default() }
    }

    fn quotas(&self) -> BoxFuture<'_, Result<Option<Vec<Quota>>>> {
        on_background!(self, c => async {
            Ok(c.storage_quotas().await?.map(|quotas| {
                quotas
                    .into_iter()
                    .map(|(root, used, limit)| Quota {
                        id: root,
                        resource_type: "octets".into(),
                        used,
                        hard_limit: Some(limit),
                        soft_limit: None,
                        warn_limit: None,
                        name: None,
                        types: Vec::new(),
                    })
                    .collect()
            }))
        })
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        on_background!(self, c => c.mailboxes())
    }

    fn create_mailbox<'a>(&'a self, name: &'a str, parent_id: Option<&'a str>) -> BoxFuture<'a, Result<String>> {
        on_connection!(self, c => async {
                let encoded = convert::encode_mailbox_name(name);
                let full = match parent_id {
                    Some(parent) => format!("{parent}{}{encoded}", c.delimiter().await?),
                    None => encoded,
                };
                c.run(&format!("CREATE {}", quote(&full))).await?;
                Ok(full)
        })
    }

    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        on_connection!(self, c => async {
                let delimiter = c.delimiter().await?;
                let encoded = convert::encode_mailbox_name(name);
                let full = match id.rsplit_once(delimiter.as_str()) {
                    Some((parent, _)) if !delimiter.is_empty() => format!("{parent}{delimiter}{encoded}"),
                    _ => encoded,
                };
                c.rename(id, &full).await
        })
    }

    /// IMAP has no place for the order of folders.
    fn move_mailbox<'a>(&'a self, change: MailboxMove<'a>) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        on_connection!(self, c => async {
                let Some((_, to)) = change.parent else { return Ok(RenamedMailboxes::new()) };
                let delimiter = c.delimiter().await?;
                let leaf = match change.id.rsplit_once(delimiter.as_str()) {
                    Some((_, leaf)) if !delimiter.is_empty() => leaf,
                    _ => change.id,
                };
                let full = to.map_or_else(|| leaf.to_owned(), |parent| format!("{parent}{delimiter}{leaf}"));
                c.rename(change.id, &full).await
        })
    }

    fn delete_mailbox<'a>(&'a self, id: &'a str, trash: &'a str) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                // Also those marked as deleted, perhaps by another mail
                // program: they would go for good with the folder.
                let uids = c.search(id, "ALL").await?;
                if !uids.is_empty() {
                    c.move_uids(id, &uids, trash).await?;
                }
                c.unselect_if(id).await?;
                c.run(&format!("DELETE {}", quote(id))).await
        })
    }

    fn mark_mailbox_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<String>>> {
        on_connection!(self, c => async {
                let uids = c.search(id, &format!("UNSEEN {VISIBLE}")).await?;
                if uids.is_empty() {
                    return Ok(Vec::new());
                }
                let selected = c.select(id).await?;
                c.store(&uids, "+FLAGS.SILENT (\\Seen)").await?;
                Ok(uids
                    .into_iter()
                    .map(|uid| MessageRef { mailbox: id.to_owned(), uid_validity: selected.uid_validity, uid }.id())
                    .collect())
        })
    }

    fn list<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>> {
        let criteria = match options.filter {
            QuickFilter::All => "ALL",
            QuickFilter::Unread => "UNSEEN",
            QuickFilter::Flagged => "FLAGGED",
            QuickFilter::Pinned => "KEYWORD $Pinned",
        };
        on_connection!(self, c => async {
                c.page(mailbox_id, &format!("{criteria} {VISIBLE}"), limit, options.grouped).await
        })
    }

    fn search<'a>(&'a self, text: &'a str, limit: usize) -> BoxFuture<'a, Result<EmailPage>> {
        on_connection!(self, c => async {
                let criteria = format!("TEXT {} {VISIBLE}", quote(text));
                let mut found = Vec::new();
                let mut total = 0;
                for name in c.list().await? {
                    let skipped = matches!(name.role, Some(MailboxRole::Trash | MailboxRole::Junk));
                    if !name.selectable || skipped {
                        continue;
                    }
                    let page = c.page(&name.name, &criteria, limit, false).await;
                    let Some(page) = c.skip_gone(page)? else { continue };
                    total += page.total.unwrap_or_default();
                    found.extend(page.emails);
                }
                found.sort_by(|a, b| b.received_at.cmp(&a.received_at));
                Ok(group(found, limit, true, total))
        })
    }

    fn thread<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                c.forget_selected();
                c.conversations(&[thread_id.to_owned()], None, true).await
        })
    }

    fn emails_with_bodies<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                let mut emails = Vec::new();
                c.forget_selected();
                for messages in by_folder(ids) {
                    c.select_same(&messages).await?;
                    emails.extend(c.fetch_emails(&messages.mailbox, &messages.uids, true).await?);
                }
                Ok(emails)
        })
    }

    fn emails_for_index<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<(Email, bool)>>> {
        on_background!(self, c => c.fetch_for_index(ids))
    }

    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                c.forget_selected();
                c.conversations(thread_ids, None, false).await
        })
    }

    fn thread_members_in<'a>(
        &'a self,
        thread_ids: &'a [String],
        mailbox: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                c.forget_selected();
                c.conversations(thread_ids, Some(mailbox), false).await
        })
    }

    fn set_keyword<'a>(&'a self, ids: &'a [String], keyword: &'a str, value: bool) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                let flag = convert::flag_for_keyword(keyword);
                let change = format!("{}FLAGS.SILENT ({flag})", if value { '+' } else { '-' });
                let folders = by_folder(ids);
                c.check_same(&folders).await?;
                for messages in &folders {
                    c.select_same(messages).await?;
                    c.store(&messages.uids, &change).await?;
                }
                Ok(())
        })
    }

    fn move_emails<'a>(&'a self, emails: &'a [Email], from: &'a str, to: &'a str) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                if from == to {
                    return Ok(());
                }
                let folders = in_folder(emails, from);
                c.check_same(&folders).await?;
                for messages in &folders {
                    c.move_uids(from, &messages.uids, to).await?;
                }
                Ok(())
        })
    }

    fn mark_junk<'a>(
        &'a self,
        emails: &'a [Email],
        from: &'a str,
        to: &'a str,
        junk: bool,
    ) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                let (set, clear) = if junk { ("$Junk", "$NotJunk") } else { ("$NotJunk", "$Junk") };
                let folders = in_folder(emails, from);
                c.check_same(&folders).await?;
                for InFolder { uids, .. } in &folders {
                    c.store(uids, &format!("+FLAGS.SILENT ({set})")).await?;
                    c.store(uids, &format!("-FLAGS.SILENT ({clear})")).await?;
                    if from != to {
                        c.move_uids(from, uids, to).await?;
                    }
                }
                Ok(())
        })
    }

    fn destroy_emails<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => c.destroy(ids))
    }

    fn mail_state(&self) -> BoxFuture<'_, Result<String>> {
        on_background!(self, c => async { Ok(serde_json::to_string(&c.sync_state().await?)?) })
    }

    fn mail_changes<'a>(&'a self, state: &'a str, max: u64) -> BoxFuture<'a, Result<Option<EmailChanges>>> {
        on_background!(self, c => async {
                let Ok(since) = serde_json::from_str::<SyncState>(state) else { return Ok(None) };
                c.changes(&since, max).await
        })
    }

    fn download<'a>(
        &'a self,
        blob_id: &'a str,
        _media_type: &'a str,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        if is_only_here(blob_id) {
            return async move { Err(Error::Imap(format!("the attachment {blob_id} is gone"))) }.boxed();
        }
        on_connection!(self, c => async {
                let (email_id, part) = parse_blob_id(blob_id);
                let MessageRef { mailbox, uid_validity, uid } =
                    MessageRef::parse(email_id).ok_or_else(|| Error::Imap(format!("no message {email_id}")))?;
                c.forget_selected();
                c.select_same(&InFolder { mailbox, uid_validity, uids: vec![uid] }).await?;
                let fetched: Vec<Fetched> = c.fetch(&uid.to_string(), None).await?;
                let raw = fetched.into_iter().next().ok_or_else(|| Error::Imap(format!("message {email_id} is gone")))?.raw;
                match part {
                    None => Ok(raw),
                    Some(part) => part_content(&raw, part).ok_or_else(|| Error::Imap(format!("no part {part} in {email_id}"))),
                }
        })
    }

    fn save_draft<'a>(&'a self, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async move {
            let (_, raw) = self.build(draft).await?;
            let message_id = convert::message_id_of(&raw).unwrap_or_default();
            self.save_copy(&raw, &message_id, draft, drafts).await
        }
        .boxed()
    }

    fn save_raw_draft<'a>(&'a self, raw: Vec<u8>, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async move {
            let message_id = convert::message_id_of(&raw).unwrap_or_default();
            self.save_copy(&raw, &message_id, draft, drafts).await
        }
        .boxed()
    }

    fn send<'a>(
        &'a self,
        draft: &'a Draft,
        _drafts: &'a str,
        sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move {
            let (raw, _) = self.build(draft).await?;
            self.send_now(&raw, draft, sent).await
        }
        .boxed()
    }

    fn send_raw<'a>(
        &'a self,
        raw: Vec<u8>,
        draft: &'a Draft,
        _drafts: &'a str,
        sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move { self.send_now(&raw, draft, sent).await }.boxed()
    }

    fn send_receipt<'a>(&'a self, receipt: &'a OutgoingReceipt, _drafts: &'a str) -> BoxFuture<'a, Result<()>> {
        async move {
            let config = self.config();
            // Without a sender, so that nobody answers it (RFC 8098, 3).
            // Some servers take mail only from the user's address.
            match smtp::submit(&config, "", &receipt.to, &receipt.raw).await {
                Err(DeliveryError::Refused(Error::Smtp(refusal))) => {
                    tracing::info!(%refusal, "a receipt goes out with the user as its sender");
                    Ok(smtp::submit(&config, &receipt.from, &receipt.to, &receipt.raw).await?)
                }
                result => Ok(result?),
            }
        }
        .boxed()
    }

    fn hold<'a>(
        &'a self,
        raw: Option<Vec<u8>>,
        draft: &'a Draft,
        drafts: &'a str,
    ) -> BoxFuture<'a, Result<HeldMessage>> {
        async move {
            let (raw, draft_raw) = match raw {
                Some(raw) => (raw.clone(), raw),
                None => self.build(draft).await?,
            };
            let envelope = Envelope::new(draft, &raw)?;
            let copy = self.save_copy(&draft_raw, &envelope.message_id, draft, drafts).await?;
            Ok(HeldMessage { copy, envelope: serde_json::to_string(&envelope)?, raw: Some(raw) })
        }
        .boxed()
    }

    fn deliver<'a>(&'a self, held: &'a HeldMessage, sent: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>> {
        async move {
            let envelope: Envelope =
                serde_json::from_str(&held.envelope).map_err(|e| DeliveryError::Refused(e.into()))?;
            let raw = held.raw.as_deref().unwrap_or_default();
            self.submit(raw, &envelope, Some(&held.copy), sent).await.map(|_| ())
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{Folder, TestServer};
    use super::*;
    use crate::account::{Endpoint, ImapServers, Security};

    fn email(id: &str, thread: &str, received: &str) -> Email {
        serde_json::from_value(serde_json::json!({"id": id, "threadId": thread, "receivedAt": received})).unwrap()
    }

    #[test]
    fn grouping_keeps_the_newest_message_of_each_conversation() {
        let emails = vec![
            email("3.1.INBOX", "a", "2026-12-17T12:00:00Z"),
            email("2.1.INBOX", "b", "2026-12-17T11:00:00Z"),
            email("1.1.INBOX", "a", "2026-12-17T10:00:00Z"),
        ];
        let page = group(emails.clone(), 10, true, 3);
        assert_eq!(page.emails.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["3.1.INBOX", "2.1.INBOX"]);
        assert_eq!(page.thread_sizes.get("a"), Some(&2));
        assert_eq!(page.total, Some(3));
        let flat = group(emails, 2, false, 3);
        assert_eq!(flat.emails.len(), 2);
        assert!(flat.thread_sizes.is_empty());
    }

    /// A server that accepts the connection and then says nothing, as
    /// after a network change or behind some firewalls.
    #[tokio::test(start_paused = true)]
    async fn gives_up_on_a_silent_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        for security in [Security::Tls, Security::StartTls] {
            let auth = ImapAuth::Password(uuid::Uuid::new_v4().to_string());
            let config = ImapConfig {
                host: "127.0.0.1".into(),
                port,
                security,
                username: "ada".into(),
                auth: auth.clone(),
                smtp: Endpoint { host: "127.0.0.1".into(), port, security: Security::Tls },
                smtp_username: "ada".into(),
                smtp_auth: auth,
                sieve: ("127.0.0.1".into(), port),
                accept_invalid_certs: true,
            };
            let error = ImapBackend::check(&config).await.unwrap_err();
            assert!(matches!(&error, Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut), "{error:?}");
        }
    }

    /// Receipts go out without a sender. A server that only takes the user's
    /// own address gets that.
    #[tokio::test]
    async fn receipts_go_out_however_the_server_wants_the_sender() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        for strict in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let taken = tokio::spawn(async move {
                let mut taken = Vec::new();
                loop {
                    let (tcp, _) = listener.accept().await.unwrap();
                    let mut stream = BufReader::new(test_server::acceptor().accept(tcp).await.unwrap());
                    stream.write_all(b"220 ready\r\n").await.unwrap();
                    loop {
                        stream.flush().await.unwrap();
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let answer = match line.split([' ', '\r']).next().unwrap() {
                            "EHLO" => "250-here\r\n250 AUTH PLAIN",
                            "AUTH" => "235 welcome",
                            "MAIL" if strict && line.starts_with("MAIL FROM:<>") => "553 not your address",
                            "DATA" => "354 go on",
                            "." => {
                                stream.write_all(b"250 taken\r\n").await.unwrap();
                                stream.flush().await.unwrap();
                                return taken;
                            }
                            "MAIL" | "RCPT" => {
                                taken.push(line.trim_end().to_owned());
                                "250 fine"
                            }
                            _ => continue,
                        };
                        stream.write_all(format!("{answer}\r\n").as_bytes()).await.unwrap();
                    }
                }
            });
            let auth = ImapAuth::Password(uuid::Uuid::new_v4().to_string());
            let config = ImapConfig {
                host: "127.0.0.1".into(),
                port,
                security: Security::Tls,
                username: "ada".into(),
                auth: auth.clone(),
                smtp: Endpoint { host: "127.0.0.1".into(), port, security: Security::Tls },
                smtp_username: "ada".into(),
                smtp_auth: auth,
                sieve: ("127.0.0.1".into(), port),
                accept_invalid_certs: true,
            };
            let receipt = OutgoingReceipt {
                email_id: "e".into(),
                identity_id: "i".into(),
                from: "ada@example.org".into(),
                to: vec!["bea@example.org".into()],
                raw: b"Subject: Gelesen\r\n\r\nAngezeigt.\r\n".to_vec(),
            };
            ImapBackend::new(config).send_receipt(&receipt, "").await.unwrap();
            let sender = if strict { "MAIL FROM:<ada@example.org>" } else { "MAIL FROM:<>" };
            let taken = taken.await.unwrap();
            assert!(taken[0].starts_with(sender), "{taken:?}");
            assert_eq!(taken[1..], ["RCPT TO:<bea@example.org>"]);
        }
    }

    fn backend(server: &TestServer) -> ImapBackend {
        let ImapServers { imap, smtp } = server.servers();
        let auth = ImapAuth::Password(uuid::Uuid::new_v4().to_string());
        let config = ImapConfig {
            host: imap.host.clone(),
            port: imap.port,
            security: imap.security,
            username: "ada".into(),
            auth: auth.clone(),
            smtp,
            smtp_username: "ada".into(),
            smtp_auth: auth,
            sieve: (imap.host, imap.port),
            accept_invalid_certs: true,
        };
        ImapBackend::new(config)
    }

    async fn listed(imap: &ImapBackend, folder: &str) -> Vec<Email> {
        imap.list(folder, &ListOptions::default(), 50).await.unwrap().emails
    }

    fn subjects(emails: &[Email]) -> Vec<&str> {
        let mut subjects: Vec<&str> = emails.iter().filter_map(|e| e.subject.as_deref()).collect();
        subjects.sort_unstable();
        subjects
    }

    /// Somebody deletes a folder and creates it again: its first message
    /// gets the UID another one had before.
    fn recreate(server: &TestServer, folder: &str) {
        server.change(folder, |folder| {
            *folder = Folder::new(folder.uid_validity + 1);
            folder.add("innocent", None, &[]);
        });
    }

    #[tokio::test]
    async fn ids_from_before_a_folder_was_recreated_change_nothing() {
        for extensions in ["UIDPLUS MOVE", "UIDPLUS", ""] {
            let server = TestServer::start(extensions).await;
            server.change("Trash", |trash| trash.add("old", None, &[]));
            let imap = backend(&server);
            let old = listed(&imap, "Trash").await;
            assert_eq!(subjects(&old), ["old"]);
            recreate(&server, "Trash");

            let ids = [old[0].id.clone()];
            let threads = [old[0].thread_id.clone()];
            let draft = Draft { saved_as: Some(ids[0].clone()), ..Draft::default() };
            let results = [
                imap.destroy_emails(&ids).await,
                imap.move_emails(&old, "Trash", "INBOX").await,
                imap.mark_junk(&old, "Trash", "Junk", true).await,
                imap.mark_junk(&old, "Trash", "Trash", false).await,
                imap.set_keyword(&ids, "$seen", true).await,
                // Reading must not pass the other message off as this one.
                imap.thread_members(&threads).await.map(|_| ()),
                imap.thread(&threads[0]).await.map(|_| ()),
                imap.emails_with_bodies(&ids).await.map(|_| ()),
                imap.download(&old[0].blob_id, "", "").await.map(|_| ()),
            ];
            for (number, result) in results.iter().enumerate() {
                assert!(matches!(result, Err(Error::FolderRecreated(f)) if f == "Trash"), "{number}: {result:?}");
            }
            assert!(imap.emails_for_index(&ids).await.unwrap().is_empty());
            // Saving a draft again keeps the new copy and spares the message.
            imap.save_draft(&draft, "Drafts").await.unwrap();
            assert_eq!(server.subjects("Drafts").len(), 1);

            assert_eq!(server.subjects("Trash"), ["innocent"]);
            assert_eq!(server.state().changes, Vec::<String>::new());
            server.change("Trash", |trash| assert!(trash.mails[0].flags.is_empty()));
            // The folder as it is now works.
            let now = listed(&imap, "Trash").await;
            imap.destroy_emails(&[now[0].id.clone()]).await.unwrap();
            assert!(listed(&imap, "Trash").await.is_empty());
        }
    }

    /// Of a conversation in two folders, one of them recreated, nothing is
    /// changed in the other one either.
    #[tokio::test]
    async fn a_recreated_folder_stops_the_whole_change() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| inbox.add("first", None, &[]));
        server.change("Trash", |trash| trash.add("second", None, &[]));
        let imap = backend(&server);
        let ids = [listed(&imap, "INBOX").await[0].id.clone(), listed(&imap, "Trash").await[0].id.clone()];
        recreate(&server, "Trash");
        assert!(matches!(imap.destroy_emails(&ids).await, Err(Error::FolderRecreated(_))));
        assert!(matches!(imap.set_keyword(&ids, "$seen", true).await, Err(Error::FolderRecreated(_))));
        assert_eq!(server.state().changes, Vec::<String>::new());
        assert_eq!(server.subjects("INBOX"), ["first"]);
    }

    #[tokio::test]
    async fn deleting_spares_messages_other_programs_marked() {
        for extensions in ["UIDPLUS MOVE", "UIDPLUS", ""] {
            let server = TestServer::start(extensions).await;
            server.change("Trash", |trash| {
                trash.add("mine", None, &[]);
                trash.add("marked elsewhere", None, &["\\Deleted"]);
                trash.add("other", None, &[]);
            });
            let imap = backend(&server);
            let state = imap.mail_state().await.unwrap();
            let trash = listed(&imap, "Trash").await;
            assert_eq!(subjects(&trash), ["mine", "other"], "{extensions}");
            let mine = trash.iter().find(|e| e.subject.as_deref() == Some("mine")).unwrap();
            imap.destroy_emails(std::slice::from_ref(&mine.id)).await.unwrap();

            let left = server.subjects("Trash");
            match extensions {
                "" => assert_eq!(left, ["mine*", "marked elsewhere*", "other"], "only marked"),
                _ => assert_eq!(left, ["marked elsewhere*", "other"]),
            }
            assert_eq!(subjects(&listed(&imap, "Trash").await), ["other"], "{extensions}");
            assert!(imap.thread(&mine.thread_id).await.unwrap().is_empty());
            assert!(imap.emails_with_bodies(std::slice::from_ref(&mine.id)).await.unwrap().is_empty());
            assert!(imap.emails_for_index(std::slice::from_ref(&mine.id)).await.unwrap().is_empty());
            assert!(imap.mail_changes(&state, 500).await.unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn moving_without_uidplus_takes_the_message_out_of_the_folder() {
        let server = TestServer::start("").await;
        server.change("INBOX", |inbox| {
            inbox.add("moved", Some("a@example.org"), &[]);
            inbox.add("marked elsewhere", Some("b@example.org"), &["\\Deleted"]);
        });
        let imap = backend(&server);
        let state = imap.mail_state().await.unwrap();
        let inbox = listed(&imap, "INBOX").await;
        imap.move_emails(&inbox, "INBOX", "Archive").await.unwrap();
        assert_eq!(server.subjects("INBOX"), ["moved*", "marked elsewhere*"]);
        assert_eq!(server.subjects("Archive"), ["moved"]);
        assert!(listed(&imap, "INBOX").await.is_empty());

        // The conversation has the message once, the counts leave it out …
        let conversation = imap.thread("a@example.org").await.unwrap();
        assert_eq!(conversation.iter().map(|e| e.is_in("Archive")).collect::<Vec<_>>(), [true]);
        let folders = imap.mailboxes().await.unwrap();
        let counts = |id: &str| folders.iter().find(|m| m.id == id).map(|m| (m.total_emails, m.unread_emails));
        assert_eq!((counts("INBOX"), counts("Archive")), (Some((0, 0)), Some((1, 1))));
        // … and the next sync says that it is gone, although the server
        // reports the same number of messages as before.
        let changes = imap.mail_changes(&state, 500).await.unwrap().unwrap();
        assert_eq!(changes.destroyed, [inbox[0].id.clone()]);
        let changes = imap.mail_changes(&changes.new_state, 500).await.unwrap().unwrap();
        assert!(changes.destroyed.is_empty() && changes.changed.is_empty(), "nothing new");
    }

    /// Deleting a folder moves everything in it to the trash first, also
    /// what Kastell does not show.
    #[tokio::test]
    async fn deleting_a_folder_keeps_marked_messages() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("Archive", |folder| folder.add("marked elsewhere", None, &["\\Deleted"]));
        backend(&server).delete_mailbox("Archive", "Trash").await.unwrap();
        assert_eq!(server.subjects("Trash"), ["marked elsewhere*"]);
    }

    /// Moving a folder renames everything in it, on the server and in what
    /// other mail programs show.
    #[tokio::test]
    async fn moving_a_folder_takes_its_subfolders_and_subscriptions_along() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for name in ["Work", "Work/Clients", "Workshop", "Old"] {
            server.state().folders.insert(name.into(), Folder::new(7));
        }
        server.state().subscribed = ["Work", "Work/Clients", "Workshop"].map(str::to_owned).into();
        server.change("Work/Clients", |folder| folder.add("kept", None, &[]));
        let imap = backend(&server);
        // The folder is open, and renaming must not depend on that.
        listed(&imap, "Work/Clients").await;
        let change = |id, from, to| MailboxMove { id, parent: Some((from, to)), order: &[] };
        let ids = imap.move_mailbox(change("Work", None, Some("Old"))).await.unwrap();
        let expected = [("Work", "Old/Work"), ("Work/Clients", "Old/Work/Clients")];
        assert_eq!(ids, expected.map(|(old, new)| (old.to_owned(), new.to_owned())).into());
        assert_eq!(server.subjects("Old/Work/Clients"), ["kept"]);
        assert_eq!(server.state().subscribed, ["Old/Work", "Old/Work/Clients", "Workshop"].map(str::to_owned).into());

        let ids = imap.move_mailbox(change("Old/Work/Clients", Some("Old/Work"), None)).await.unwrap();
        assert_eq!(ids, [("Old/Work/Clients".to_owned(), "Clients".to_owned())].into());
        // The server refuses a name that is taken, and nothing changes.
        server.state().folders.insert("Old/Workshop".into(), Folder::new(8));
        assert!(imap.move_mailbox(change("Workshop", None, Some("Old"))).await.is_err());
        assert!(server.state().folders.contains_key("Workshop") && server.state().subscribed.contains("Workshop"));
        let ids = imap.rename_mailbox("Old/Work", "Job").await.unwrap();
        assert_eq!(ids, [("Old/Work".to_owned(), "Old/Job".to_owned())].into());
    }

    /// The commands since the last call, without their arguments.
    fn commands(server: &TestServer) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for command in std::mem::take(&mut server.state().commands) {
            *counts.entry(command.split(' ').next().unwrap_or_default().to_owned()).or_default() += 1;
        }
        counts
    }

    fn counted<const N: usize>(counts: [(&str, usize); N]) -> BTreeMap<String, usize> {
        counts.map(|(command, count)| (command.to_owned(), count)).into()
    }

    /// 50 conversations of a message in the inbox and an answer in the sent
    /// folder, in an account with 50 folders. Returns their thread ids.
    fn many_conversations(server: &TestServer) -> Vec<String> {
        for number in 0..44 {
            server.state().folders.insert(format!("Project {number}"), Folder::new(1));
        }
        let ids: Vec<String> = (0..50).map(|n| format!("question-{n}@example.org")).collect();
        for (number, id) in ids.iter().enumerate() {
            server.change("INBOX", |inbox| inbox.add(&format!("Question {number}"), Some(id), &[]));
            server.change("Sent", |sent| {
                let references = format!("References: <{id}>");
                sent.add_answer(&format!("Answer {number}"), &format!("answer-{number}@example.org"), &references);
            });
        }
        ids
    }

    /// Was 5201 commands, one search per conversation and folder.
    #[tokio::test]
    async fn many_conversations_need_few_commands() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = many_conversations(&server);
        let imap = backend(&server);
        let inbox = listed(&imap, "INBOX").await;
        commands(&server);

        // Each folder is opened and searched once, and those with messages
        // are read (the inbox is known, so only its flags).
        let members = imap.thread_members(&threads).await.unwrap();
        assert_eq!(members.len(), 100);
        let everywhere = commands(&server);
        assert_eq!(everywhere, counted([("LIST", 1), ("SELECT", 50), ("SEARCH", 50), ("FETCH", 2)]));

        // For moving only the folder they are moved out of counts.
        let members = imap.thread_members_in(&threads, "INBOX").await.unwrap();
        assert_eq!(subjects(&members), subjects(&inbox));
        assert_eq!(commands(&server), counted([("SELECT", 1), ("SEARCH", 1), ("FETCH", 1)]));
    }

    /// Stalwart finds nothing by message ids: Kastell reads the headers
    /// itself, also once per folder.
    #[tokio::test]
    async fn conversations_are_found_without_header_search() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = many_conversations(&server);
        server.state().ignores_headers = true;
        let imap = backend(&server);
        assert_eq!(imap.thread_members(&threads).await.unwrap().len(), 100);
        let everywhere = commands(&server);
        let total: usize = everywhere.values().sum();
        assert!(total < 220, "{everywhere:?}");
        let members = imap.thread_members_in(&threads, "Sent").await.unwrap();
        assert_eq!(members.len(), 50);
        assert!(members.iter().all(|e| e.is_in("Sent")));
        assert_eq!(commands(&server), counted([("SELECT", 1), ("SEARCH", 1), ("FETCH", 2)]));
    }

    /// The headers of a whole folder are not read just because someone
    /// moved the conversation on another device.
    #[tokio::test]
    async fn a_conversation_that_is_gone_costs_little() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = many_conversations(&server);
        let imap = backend(&server);
        for _ in 0..2 {
            assert!(imap.thread_members_in(&["gone@example.org".to_owned()], "INBOX").await.unwrap().is_empty());
            let fetches: Vec<String> =
                server.state().commands.drain(..).filter(|c| c.starts_with("FETCH") && c.contains("1:*")).collect();
            assert!(fetches.is_empty(), "{fetches:?}");
        }
        let some = [threads[0].clone(), "gone@example.org".to_owned()];
        assert_eq!(imap.thread_members(&some).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn conversations_have_every_answer() {
        for ignores_headers in [false, true] {
            let server = TestServer::start("UIDPLUS MOVE").await;
            server.state().ignores_headers = ignores_headers;
            server.change("INBOX", |inbox| {
                inbox.add("a", Some("a@example.org"), &[]);
                inbox.add("b", Some("b@example.org"), &[]);
                inbox.add("alone", None, &[]);
            });
            server.change("Sent", |sent| {
                sent.add_answer("Re: a", "a2@example.org", "References: <a@example.org> <x@example.org>");
                // Some programs leave References out.
                sent.add_answer("Re: b", "b2@example.org", "In-Reply-To: <b@example.org>");
            });
            let imap = backend(&server);
            let alone = listed(&imap, "INBOX").await.into_iter().find(|e| e.subject.as_deref() == Some("alone"));
            let threads = ["b@example.org".to_owned(), alone.unwrap().thread_id, "a@example.org".to_owned()];
            let all = imap.thread_members(&threads).await.unwrap();
            assert_eq!(subjects(&all), ["Re: a", "Re: b", "a", "alone", "b"]);
            let sent = imap.thread_members_in(&threads, "Sent").await.unwrap();
            assert_eq!(subjects(&sent), ["Re: a", "Re: b"], "the lone message is in another folder");
            assert_eq!(subjects(&imap.thread("b@example.org").await.unwrap()), ["Re: b", "b"]);
        }
    }

    /// A folder that was deleted elsewhere is left out where every folder
    /// counts, but an action must not look successful without its folder.
    #[tokio::test]
    async fn a_missing_folder_is_only_an_error_where_it_counts() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = many_conversations(&server);
        let imap = backend(&server);
        listed(&imap, "INBOX").await;
        assert_eq!(imap.thread_members(&threads).await.unwrap().len(), 100);
        server.state().folders.remove("Sent");
        assert_eq!(imap.thread_members(&threads).await.unwrap().len(), 50);
        assert!(matches!(imap.thread_members_in(&threads, "Sent").await, Err(Error::Imap(_))));
    }

    /// "All Mail" on Gmail lacks what is in the trash.
    #[tokio::test]
    async fn gmail_conversations_are_searched_in_their_labels() {
        let server = TestServer::start("UIDPLUS MOVE X-GM-EXT-1").await;
        let threads = many_conversations(&server);
        let mut all_mail = Folder::new(1);
        for folder in ["INBOX", "Sent"] {
            server.change(folder, |folder| {
                folder.mails.iter().for_each(|m| all_mail.push(m.raw.clone(), m.flags.clone()))
            });
        }
        server.state().folders.insert("All Mail".into(), all_mail);
        server.change("Trash", |trash| {
            trash.add("deleted", Some("deleted@example.org"), &[]);
            trash.add_answer("Re: Question 7", "late@example.org", &format!("References: <{}>", threads[7]));
        });
        let imap = backend(&server);
        assert_eq!(imap.thread_members(&threads).await.unwrap().len(), 200, "with the copies in All Mail");
        let searched = commands(&server);
        assert!(searched["SEARCH"] <= 8, "{searched:?}");

        let both = [threads[7].clone(), "deleted@example.org".to_owned()];
        assert!(subjects(&imap.thread_members(&both).await.unwrap()).contains(&"deleted"));
        let trash = imap.thread_members_in(&both, "Trash").await.unwrap();
        assert_eq!(subjects(&trash), ["Re: Question 7", "deleted"]);
    }

    #[test]
    fn long_searches_are_split() {
        let ids: Vec<String> = (0..60).map(|n| format!("{n}-{}@example.org", "x".repeat(60))).collect();
        let roots: Vec<&str> = ids.iter().map(String::as_str).collect();
        let searches = conversation_searches(&roots, true);
        assert!(searches.len() > 1);
        for search in &searches {
            assert!(search.len() < 8000 && search.ends_with(" UNDELETED"), "{}", search.len());
        }
        for root in &roots {
            assert_eq!(searches.iter().filter(|s| s.contains(&format!("Message-ID \"{root}\""))).count(), 1);
        }
        // An id that is too long by itself is still searched for.
        let long = "y".repeat(9000);
        assert_eq!(conversation_searches(&["a", &long, "b"], false).len(), 3);
        assert_eq!(
            conversation_searches(&["a"], false),
            ["OR HEADER Message-ID \"a\" OR HEADER References \"a\" HEADER In-Reply-To \"a\" UNDELETED"]
        );
    }

    fn name(name: &str, role: Option<MailboxRole>, important: bool) -> connection::Name {
        connection::Name { name: name.into(), delimiter: Some("/".into()), role, selectable: true, important }
    }

    #[test]
    fn gmail_labels_name_the_folders_to_search() {
        let names = [
            name("INBOX", Some(MailboxRole::Inbox), false),
            name("[Gmail]/All Mail", Some(MailboxRole::All), false),
            name("[Gmail]/Sent Mail", Some(MailboxRole::Sent), false),
            name("[Gmail]/Important", None, true),
            name("[Gmail]/Starred", Some(MailboxRole::Flagged), false),
            name("Arbeit/Projekte", None, false),
            name("Privat", None, false),
        ];
        let labels = ["\\Inbox", "\\Important", "\\Sent", "Arbeit/Projekte", "\\Unknown", "Weg"].map(String::from);
        let folders = gmail_label_folders(&names, "[Gmail]/All Mail", &labels);
        assert_eq!(
            folders.into_iter().collect::<Vec<_>>(),
            ["Arbeit/Projekte", "INBOX", "[Gmail]/All Mail", "[Gmail]/Important", "[Gmail]/Sent Mail"]
        );
    }

    #[test]
    fn ids_are_grouped_by_folder() {
        let ids = ["1.9.INBOX", "5.9.INBOX", "2.3.Archiv", "7.8.INBOX", "junk"].map(String::from);
        let messages = |mailbox: &str, uid_validity, uids: &[u32]| InFolder {
            mailbox: mailbox.into(),
            uid_validity,
            uids: uids.to_vec(),
        };
        let expected = [messages("Archiv", 3, &[2]), messages("INBOX", 8, &[7]), messages("INBOX", 9, &[1, 5])];
        assert_eq!(by_folder(&ids), expected);
    }
}
