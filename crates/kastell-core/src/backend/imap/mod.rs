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

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use connection::{Connection, Fetched};
pub use connection::{ImapAuth, ImapConfig};
use convert::{MessageRef, email_from_raw, keyword_for_flag, parse_blob_id, part_content, quote, uid_set};

use super::{Capabilities, MailBackend};
use crate::compose::Draft;
use crate::crypto::pgp_mime::{self, Attachment as MimeAttachment, Content, Mailbox as MimeMailbox};
use crate::jmap::EmailChanges;
use crate::list_view::{ListOptions, QuickFilter};
use crate::model::{Address, Email, EmailPage, Identity, Mailbox, MailboxRole, Quota, SentMessage, UploadedBlob};
use crate::{Error, Result};

/// How much of the text is fetched for list entries, besides the header
/// fields they need: enough for the preview.
const PREVIEW_BYTES: u32 = 4 * 1024;

/// How much of a message the search index fetches. Smaller messages come
/// whole (and can be shown from the cache); of larger ones, mostly made
/// of attachments, the beginning holds the text.
const INDEX_BYTES: u32 = 256 * 1024;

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
    config: ImapConfig,
    /// The connection, opened on first use and again after errors. Shared
    /// with sends that are held back.
    connection: Arc<tokio::sync::Mutex<Option<Connection>>>,
    /// The connection for background work: sync, folder counts, the
    /// search index.
    background: tokio::sync::Mutex<Option<Connection>>,
    /// Attachments uploaded for drafts, until the draft is saved or sent:
    /// IMAP has no place for loose files. Kept for this session only.
    uploads: std::sync::Mutex<HashMap<String, Vec<u8>>>,
    /// Messages held back for undo send, by submission id.
    pending: Arc<std::sync::Mutex<HashMap<String, Arc<PendingSend>>>>,
}

/// A message waiting out its undo time.
#[derive(Default)]
struct PendingSend {
    state: AtomicU8,
    wake: tokio::sync::Notify,
}

const WAITING: u8 = 0;
const SENDING: u8 = 1;
const CANCELLED: u8 = 2;

/// The prefix of blob ids of uploaded attachments.
const UPLOAD: &str = "upload:";

impl ImapBackend {
    pub fn new(config: ImapConfig) -> Self {
        Self {
            config,
            connection: Arc::new(tokio::sync::Mutex::new(None)),
            background: tokio::sync::Mutex::new(None),
            uploads: std::sync::Mutex::new(HashMap::new()),
            pending: Arc::default(),
        }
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
        lock_connection(&self.connection, &self.config).await
    }

    async fn background_connection(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Connection>>> {
        lock_connection(&self.background, &self.config).await
    }

    /// The files of a draft's attachments.
    async fn attachment_data(&self, draft: &Draft) -> Result<Vec<MimeAttachment>> {
        let mut attachments = Vec::new();
        for attachment in &draft.attachments {
            let data = self.download(&attachment.blob_id, &attachment.media_type, &attachment.name).await?;
            attachments.push(MimeAttachment {
                name: attachment.name.clone(),
                media_type: attachment.media_type.clone(),
                data,
            });
        }
        Ok(attachments)
    }

    /// The draft as a whole message: to send (without Bcc) and to keep in
    /// the drafts folder (with Bcc), with the same message id.
    async fn build(&self, draft: &Draft) -> Result<(Vec<u8>, Vec<u8>)> {
        let envelope = draft.mime_envelope();
        let content = Content {
            text: draft.body.clone(),
            html: draft.html.clone(),
            attachments: self.attachment_data(draft).await?,
        };
        let bcc: Vec<_> = draft.bcc.iter().map(|a| MimeMailbox::new(a.name.as_deref(), &a.email)).collect();
        Ok((pgp_mime::build_plain(&envelope, &content, &[])?, pgp_mime::build_plain(&envelope, &content, &bcc)?))
    }

    /// Sends `raw` now, or after `hold_secs` with a copy (`draft_raw`) in
    /// the drafts folder meanwhile, so that nothing is lost if Kastell
    /// quits during the wait. Undo send cancels the wait; the copy stays
    /// in drafts.
    async fn dispatch(
        &self,
        raw: Vec<u8>,
        draft_raw: Vec<u8>,
        draft: &Draft,
        drafts: &str,
        sent: &str,
        hold_secs: u32,
    ) -> Result<SentMessage> {
        let from = draft.from.as_ref().ok_or_else(|| Error::Smtp("a message needs a sender".into()))?.email.clone();
        let recipients: Vec<String> = draft.recipients().map(|a| a.email.clone()).collect();
        let message_id = convert::message_id_of(&raw).unwrap_or_default();
        let delivery = Delivery {
            config: self.config.clone(),
            connection: self.connection.clone(),
            from,
            recipients,
            raw,
            message_id,
            sent: sent.to_owned(),
            draft_copy: draft.saved_as.clone(),
        };
        let submission_id = format!("smtp:{}", uuid::Uuid::new_v4());
        if hold_secs == 0 {
            let email_id = delivery.run().await?;
            return Ok(SentMessage { email_id, submission_id, send_at: None });
        }
        let copy = {
            let mut guard = self.connection().await?;
            let c = guard.as_mut().expect("connected");
            let copy = c.append_message(drafts, "(\\Seen \\Draft)", &draft_raw, &delivery.message_id).await;
            let copy = match copy {
                Ok(copy) => {
                    if let Some(old) = &draft.saved_as {
                        c.destroy(std::slice::from_ref(old)).await?;
                    }
                    Ok(copy)
                }
                Err(error) => Err(error),
            };
            if c.is_broken() {
                *guard = None;
            }
            copy?
        };
        let delivery = Delivery { draft_copy: Some(copy.clone()), ..delivery };
        let pending = Arc::new(PendingSend::default());
        self.pending.lock().expect("pending sends").insert(submission_id.clone(), pending.clone());
        let all_pending = self.pending.clone();
        let id = submission_id.clone();
        let hold = std::time::Duration::from_secs(hold_secs.into());
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(hold) => {}
                _ = pending.wake.notified() => {}
            }
            let go = pending.state.compare_exchange(WAITING, SENDING, Ordering::SeqCst, Ordering::SeqCst).is_ok();
            if go && let Err(error) = delivery.run().await {
                // The message is still in drafts, where the user finds it.
                tracing::warn!("sending a held-back message failed: {error}");
            }
            all_pending.lock().expect("pending sends").remove(&id);
        });
        let send_at = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(hold_secs.into());
        Ok(SentMessage { email_id: copy, submission_id, send_at: Some(send_at.to_string()) })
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

/// Everything needed to send a message, also after the caller is gone.
struct Delivery {
    config: ImapConfig,
    connection: Arc<tokio::sync::Mutex<Option<Connection>>>,
    from: String,
    recipients: Vec<String>,
    raw: Vec<u8>,
    message_id: String,
    sent: String,
    /// The draft this message replaces, deleted once it is sent.
    draft_copy: Option<String>,
}

impl Delivery {
    /// Sends the message, keeps a copy in the sent folder and deletes the
    /// draft. Returns the id of the sent copy ("" if it can't be found).
    /// Once the server took the message, later steps don't fail it.
    async fn run(self) -> Result<String> {
        smtp::submit(&self.config, &self.from, &self.recipients, &self.raw).await?;
        let mut guard = match lock_connection(&self.connection, &self.config).await {
            Ok(guard) => guard,
            Err(error) => {
                tracing::warn!("sent, but no IMAP connection for the sent copy: {error}");
                return Ok(String::new());
            }
        };
        let c = guard.as_mut().expect("connected");
        let copy = c.append_message(&self.sent, "(\\Seen)", &self.raw, &self.message_id).await;
        if let Some(draft) = &self.draft_copy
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
            return Ok(fetched.into_iter().map(|f| email_from_raw(&message(f.uid), &f.raw, &f.meta(), true)).collect());
        }
        let cache = self.summaries.entry(mailbox.to_owned()).or_default();
        if cache.uid_validity != selected.uid_validity || cache.emails.len() > MAX_SUMMARIES {
            *cache = connection::Summaries { uid_validity: selected.uid_validity, ..Default::default() };
        }
        let (known, missing): (Vec<u32>, Vec<u32>) = uids.iter().partition(|uid| cache.emails.contains_key(uid));
        let mut emails = Vec::with_capacity(uids.len());
        if !known.is_empty() {
            let flags = self.fetch_flags(&uid_set(known.iter().copied())).await?;
            let cache = self.summaries.entry(mailbox.to_owned()).or_default();
            let present: BTreeSet<u32> = flags.iter().map(|(uid, _)| *uid).collect();
            for (uid, flags) in flags {
                if let Some(email) = cache.emails.get_mut(&uid) {
                    email.keywords = flags.iter().filter_map(|f| keyword_for_flag(f)).map(|k| (k, true)).collect();
                    emails.push(email.clone());
                }
            }
            // Gone from the server meanwhile.
            for uid in known.iter().filter(|uid| !present.contains(uid)) {
                cache.emails.remove(uid);
            }
        }
        if !missing.is_empty() {
            let fetched = self.fetch_summaries(&uid_set(missing.iter().copied()), PREVIEW_BYTES).await?;
            let cache = self.summaries.entry(mailbox.to_owned()).or_default();
            for f in fetched {
                let email = email_from_raw(&message(f.uid), &f.raw, &f.meta(), false);
                cache.emails.insert(f.uid, email.clone());
                emails.push(email);
            }
        }
        Ok(emails)
    }

    /// Messages for the search index: whole if they are small, otherwise
    /// their beginning, which holds the text. Each comes with whether it
    /// is whole.
    async fn fetch_for_index(&mut self, ids: &[String]) -> Result<Vec<(Email, bool)>> {
        let mut emails = Vec::new();
        for (mailbox, uids) in by_folder(ids) {
            let selected = self.select(&mailbox).await?;
            for f in self.fetch(&uid_set(uids.iter().copied()), Some(INDEX_BYTES)).await? {
                let message = MessageRef { mailbox: mailbox.clone(), uid_validity: selected.uid_validity, uid: f.uid };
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
        for (mailbox, uids) in by_folder(ids) {
            self.select(&mailbox).await?;
            self.store(&uids, "+FLAGS.SILENT (\\Deleted)").await?;
            self.expunge(&uids).await?;
        }
        Ok(())
    }

    /// The messages of a conversation in every folder.
    async fn conversation(&mut self, root: &str, bodies: bool) -> Result<Vec<Email>> {
        let id = quote(root);
        let criteria = format!("OR HEADER Message-ID {id} HEADER References {id}");
        let names = self.list().await?;
        // Gmail: look only in the folders (labels) the conversation has,
        // instead of in each of the many labels.
        let folders = match self.gmail_folders(&names, root, &criteria).await {
            Ok(folders) => folders,
            Err(error) => {
                tracing::debug!(%error, "Gmail labels not available, searching every folder");
                None
            }
        };
        // Gmail's own search finds the message by its id more reliably.
        let criteria = match &folders {
            Some(_) => format!("OR X-GM-RAW {} {criteria}", quote(&format!("rfc822msgid:{root}"))),
            None => criteria,
        };
        let mut found = Vec::new();
        for name in names {
            if !name.selectable || folders.as_ref().is_some_and(|f| !f.contains(&name.name)) {
                continue;
            }
            let searched = self.search(&name.name, &criteria).await;
            let Some(uids) = self.skip_gone(searched)? else { continue };
            if !uids.is_empty() {
                found.push((name.name, uids));
            }
        }
        // Some servers (Stalwart among them) don't search these headers.
        // A conversation someone opens has messages, so nothing found
        // means looking through the headers here.
        if found.is_empty() {
            found = self.indexed_conversation(root, folders.as_ref()).await?;
        }
        let mut emails = Vec::new();
        for (mailbox, uids) in found {
            emails.extend(self.fetch_emails(&mailbox, &uids, bodies).await?);
        }
        emails.sort_by(|a, b| a.sent_at.cmp(&b.sent_at).then_with(|| a.received_at.cmp(&b.received_at)));
        Ok(emails)
    }

    /// The folders that hold messages of a conversation on Gmail, from the
    /// labels of its messages in "All Mail": `None` if the server is not
    /// Gmail or the conversation isn't found there.
    async fn gmail_folders(
        &mut self,
        names: &[connection::Name],
        root: &str,
        criteria: &str,
    ) -> Result<Option<BTreeSet<String>>> {
        if !self.has("X-GM-EXT-1") {
            return Ok(None);
        }
        let Some(all) = names.iter().find(|n| n.role == Some(MailboxRole::All) && n.selectable) else {
            return Ok(None);
        };
        let all = all.name.clone();
        let raw = quote(&format!("rfc822msgid:{root}"));
        let uids = self.search(&all, &format!("OR X-GM-RAW {raw} {criteria}")).await?;
        if uids.is_empty() {
            return Ok(None);
        }
        let labels = self.gmail_labels(&uid_set(uids)).await?;
        Ok(Some(gmail_label_folders(names, &all, &labels)))
    }

    /// The messages of a conversation per folder, from the thread index,
    /// which is first brought up to date with the messages added since.
    /// Only `folders` are looked through, if given.
    async fn indexed_conversation(
        &mut self,
        root: &str,
        folders: Option<&BTreeSet<String>>,
    ) -> Result<Vec<(String, Vec<u32>)>> {
        let mut found = Vec::new();
        for name in self.list().await? {
            if !name.selectable || folders.is_some_and(|f| !f.contains(&name.name)) {
                continue;
            }
            let selected = self.select(&name.name).await;
            let Some(selected) = self.skip_gone(selected)? else { continue };
            let index = self.threads.entry(name.name.clone()).or_default();
            if index.uid_validity != selected.uid_validity {
                *index =
                    connection::ThreadIndex { uid_validity: selected.uid_validity, next_uid: 1, ..Default::default() };
            }
            let next_uid = index.next_uid;
            // "n:*" also answers with the last message when there is none
            // from n on, so older UIDs are left out.
            let headers = self.thread_headers(&format!("{next_uid}:*")).await?;
            let index = self.threads.entry(name.name.clone()).or_default();
            for (uid, raw) in headers.into_iter().filter(|(uid, _)| *uid >= next_uid) {
                if let Some(thread) = convert::thread_root_of_headers(&raw) {
                    index.roots.insert(uid, thread);
                }
                index.next_uid = index.next_uid.max(uid + 1);
            }
            let mut uids: Vec<u32> = index.roots.iter().filter(|(_, r)| r.as_str() == root).map(|(u, _)| *u).collect();
            uids.sort_unstable();
            if !uids.is_empty() {
                found.push((name.name, uids));
            }
        }
        Ok(found)
    }

    /// The messages of a conversation. A message outside any conversation
    /// has the thread id `<` and its own id.
    async fn thread(&mut self, thread_id: &str, bodies: bool) -> Result<Vec<Email>> {
        match thread_id.strip_prefix('<').and_then(MessageRef::parse) {
            Some(message) => self.fetch_emails(&message.mailbox, &[message.uid], bodies).await,
            None => self.conversation(thread_id, bodies).await,
        }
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
            let uids = self.search(&name.name, "ALL").await?;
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
            if unchanged {
                new_state.insert(name.name, old.clone());
                continue;
            }
            let now: BTreeSet<u32> = self.search(&name.name, "ALL").await?.into_iter().collect();
            let before: BTreeSet<u32> = convert::parse_uid_set(&old.uids).into_iter().collect();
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

/// The messages among `ids`, grouped by folder.
fn by_folder<'a>(ids: impl IntoIterator<Item = &'a String>) -> HashMap<String, Vec<u32>> {
    let mut folders: HashMap<String, Vec<u32>> = HashMap::new();
    for message in ids.into_iter().filter_map(|id| MessageRef::parse(id)) {
        folders.entry(message.mailbox).or_default().push(message.uid);
    }
    folders
}

fn not_yet(what: &str) -> Error {
    Error::MissingCapability(format!("{what} for IMAP accounts"))
}

impl MailBackend for ImapBackend {
    fn capabilities(&self) -> Capabilities {
        // Push through IDLE on the inbox (polling where the server has no
        // IDLE). Undo send is held back in Kastell, not on the server.
        // Sieve comes with a later step.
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

    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                let delimiter = c.delimiter().await?;
                let encoded = convert::encode_mailbox_name(name);
                let full = match id.rsplit_once(delimiter.as_str()) {
                    Some((parent, _)) if !delimiter.is_empty() => format!("{parent}{delimiter}{encoded}"),
                    _ => encoded,
                };
                c.unselect_if(id).await?;
                c.run(&format!("RENAME {} {}", quote(id), quote(&full))).await
        })
    }

    fn delete_mailbox<'a>(&'a self, id: &'a str, trash: &'a str) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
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
                let uids = c.search(id, "UNSEEN").await?;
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
        on_connection!(self, c => c.page(mailbox_id, criteria, limit, options.grouped))
    }

    fn search<'a>(&'a self, text: &'a str, limit: usize) -> BoxFuture<'a, Result<EmailPage>> {
        on_connection!(self, c => async {
                let criteria = format!("TEXT {}", quote(text));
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
        on_connection!(self, c => c.thread(thread_id, true))
    }

    fn emails_with_bodies<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                let mut emails = Vec::new();
                for (mailbox, uids) in by_folder(ids) {
                    emails.extend(c.fetch_emails(&mailbox, &uids, true).await?);
                }
                Ok(emails)
        })
    }

    fn emails_for_index<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<(Email, bool)>>> {
        on_background!(self, c => c.fetch_for_index(ids))
    }

    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        on_connection!(self, c => async {
                let mut emails = Vec::new();
                for thread in thread_ids {
                    emails.extend(c.thread(thread, false).await?);
                }
                Ok(emails)
        })
    }

    fn set_keyword<'a>(&'a self, ids: &'a [String], keyword: &'a str, value: bool) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                let flag = convert::flag_for_keyword(keyword);
                let change = format!("{}FLAGS.SILENT ({flag})", if value { '+' } else { '-' });
                for (mailbox, uids) in by_folder(ids) {
                    c.select(&mailbox).await?;
                    c.store(&uids, &change).await?;
                }
                Ok(())
        })
    }

    fn move_emails<'a>(&'a self, emails: &'a [Email], from: &'a str, to: &'a str) -> BoxFuture<'a, Result<()>> {
        on_connection!(self, c => async {
                if from == to {
                    return Ok(());
                }
                let uids: Vec<u32> = emails
                    .iter()
                    .filter_map(|e| MessageRef::parse(&e.id))
                    .filter(|m| m.mailbox == from)
                    .map(|m| m.uid)
                    .collect();
                c.move_uids(from, &uids, to).await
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
                let uids: Vec<u32> = emails
                    .iter()
                    .filter_map(|e| MessageRef::parse(&e.id))
                    .filter(|m| m.mailbox == from)
                    .map(|m| m.uid)
                    .collect();
                if uids.is_empty() {
                    return Ok(());
                }
                let (set, clear) = if junk { ("$Junk", "$NotJunk") } else { ("$NotJunk", "$Junk") };
                c.select(from).await?;
                c.store(&uids, &format!("+FLAGS.SILENT ({set})")).await?;
                c.store(&uids, &format!("-FLAGS.SILENT ({clear})")).await?;
                if from != to {
                    c.move_uids(from, &uids, to).await?;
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

    fn upload<'a>(&'a self, data: Vec<u8>, media_type: &'a str) -> BoxFuture<'a, Result<UploadedBlob>> {
        let blob_id = format!("{UPLOAD}{}", uuid::Uuid::new_v4());
        let blob =
            UploadedBlob { blob_id: blob_id.clone(), media_type: media_type.to_owned(), size: data.len() as u64 };
        self.uploads.lock().expect("uploads").insert(blob_id, data);
        async move { Ok(blob) }.boxed()
    }

    fn download<'a>(
        &'a self,
        blob_id: &'a str,
        _media_type: &'a str,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        if blob_id.starts_with(UPLOAD) {
            let data = self.uploads.lock().expect("uploads").get(blob_id).cloned();
            return async move { data.ok_or_else(|| Error::Imap(format!("the attachment {blob_id} is gone"))) }.boxed();
        }
        on_connection!(self, c => async {
                let (email_id, part) = parse_blob_id(blob_id);
                let message = MessageRef::parse(email_id).ok_or_else(|| Error::Imap(format!("no message {email_id}")))?;
                c.select(&message.mailbox).await?;
                let fetched: Vec<Fetched> = c.fetch(&message.uid.to_string(), None).await?;
                let raw = fetched.into_iter().next().ok_or_else(|| Error::Imap(format!("message {email_id} is gone")))?.raw;
                match part {
                    None => Ok(raw),
                    Some(part) => part_content(&raw, part).ok_or_else(|| Error::Imap(format!("no part {part} in {email_id}"))),
                }
        })
    }

    fn identities(&self) -> BoxFuture<'_, Result<Vec<Identity>>> {
        let address = Address { name: None, email: self.config.email.clone() };
        let identity = Identity {
            id: "imap".into(),
            name: String::new(),
            email: address.email,
            reply_to: None,
            bcc: None,
            text_signature: None,
            html_signature: None,
            may_delete: false,
        };
        async move { Ok(vec![identity]) }.boxed()
    }

    fn save_identity<'a>(&'a self, _identity: &'a Identity) -> BoxFuture<'a, Result<Identity>> {
        async { Err(not_yet("sender identities")) }.boxed()
    }

    fn delete_identity<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<()>> {
        async { Err(not_yet("sender identities")) }.boxed()
    }

    fn save_draft<'a>(&'a self, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async move {
            let (_, raw) = self.build(draft).await?;
            let message_id = convert::message_id_of(&raw).unwrap_or_default();
            let mut guard = self.connection().await?;
            let c = guard.as_mut().expect("connected");
            let saved = async {
                let id = c.append_message(drafts, "(\\Seen \\Draft)", &raw, &message_id).await?;
                if let Some(old) = &draft.saved_as {
                    c.destroy(std::slice::from_ref(old)).await?;
                }
                Ok(id)
            }
            .await;
            if c.is_broken() {
                *guard = None;
            }
            saved
        }
        .boxed()
    }

    /// Sends over SMTP. With `hold_secs`, the message waits in Kastell
    /// (and as a copy in drafts) and can be taken back until then.
    fn send<'a>(
        &'a self,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move {
            let (raw, draft_raw) = self.build(draft).await?;
            self.dispatch(raw, draft_raw, draft, drafts, sent, hold_secs).await
        }
        .boxed()
    }

    fn send_raw<'a>(
        &'a self,
        raw: Vec<u8>,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move {
            let draft_raw = raw.clone();
            self.dispatch(raw, draft_raw, draft, drafts, sent, hold_secs).await
        }
        .boxed()
    }

    fn cancel_send<'a>(
        &'a self,
        sent: &'a SentMessage,
        _drafts: &'a str,
        _sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        let pending = self.pending.lock().expect("pending sends").get(&sent.submission_id).cloned();
        let cancelled = pending.is_some_and(|pending| {
            let stopped =
                pending.state.compare_exchange(WAITING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst).is_ok();
            pending.wake.notify_one();
            stopped
        });
        async move { if cancelled { Ok(()) } else { Err(Error::Smtp("the message has already been sent".into())) } }
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Endpoint, Security};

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
                email: "ada@example.org".into(),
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
        let ids = ["1.9.INBOX".to_owned(), "5.9.INBOX".to_owned(), "2.3.Archiv".to_owned(), "junk".to_owned()];
        let folders = by_folder(&ids);
        assert_eq!(folders.get("INBOX"), Some(&vec![1, 5]));
        assert_eq!(folders.get("Archiv"), Some(&vec![2]));
        assert_eq!(folders.len(), 2);
    }
}
