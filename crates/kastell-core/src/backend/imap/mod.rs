//! IMAP as a [`MailBackend`] (RFC 9051 / RFC 3501 with CONDSTORE, MOVE,
//! UIDPLUS and SPECIAL-USE where the server offers them).
//!
//! One connection per account, used for one command at a time. Ids are
//! made from folder, UIDVALIDITY and UID ([`convert::MessageRef`]);
//! conversations are grouped by the first message id in `References`.
//! Sending (SMTP) and IDLE push follow in later steps.

mod connection;
pub mod convert;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use connection::{Connection, Fetched};
pub use connection::{ImapAuth, ImapConfig};
use convert::{MessageRef, email_from_raw, parse_blob_id, part_content, quote, uid_set};

use super::{Capabilities, MailBackend};
use crate::compose::Draft;
use crate::jmap::{Address, Email, EmailChanges, EmailPage, Identity, Mailbox, MailboxRole, SentMessage, UploadedBlob};
use crate::list_view::{ListOptions, QuickFilter};
use crate::{Error, Result};

/// How much of a message is fetched for list entries: enough for the
/// headers and a preview.
const SUMMARY_BYTES: u32 = 16 * 1024;

/// After this long without a command, the connection is checked first.
const IDLE_CHECK: std::time::Duration = std::time::Duration::from_secs(120);

/// Folders whose changes [`MailBackend::mail_changes`] follows: those with
/// these roles. Other folders are brought up to date when they are opened.
const TRACKED_ROLES: [MailboxRole; 5] =
    [MailboxRole::Inbox, MailboxRole::Sent, MailboxRole::Drafts, MailboxRole::Junk, MailboxRole::Archive];

/// An IMAP account.
pub struct ImapBackend {
    config: ImapConfig,
    /// The connection, opened on first use and again after errors.
    connection: tokio::sync::Mutex<Option<Connection>>,
}

impl ImapBackend {
    pub fn new(config: ImapConfig) -> Self {
        Self { config, connection: tokio::sync::Mutex::new(None) }
    }

    /// Signs in once, to check the settings before an account is saved.
    pub async fn check(config: &ImapConfig) -> Result<()> {
        Connection::open(config).await?.logout().await;
        Ok(())
    }

    /// The connection, opened if there is none or the old one stopped
    /// answering (servers close idle connections after a while).
    async fn connection(&self) -> Result<tokio::sync::MutexGuard<'_, Option<Connection>>> {
        let mut guard = self.connection.lock().await;
        if let Some(connection) = guard.as_mut()
            && connection.idle_for() > IDLE_CHECK
            && connection.run("NOOP").await.is_err()
        {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(Connection::open(&self.config).await?);
        }
        Ok(guard)
    }
}

/// Runs commands on the account's connection; drops the connection if
/// it broke, so the next call opens a new one.
macro_rules! on_connection {
    ($self:ident, $c:ident => $body:expr) => {
        async move {
            let mut guard = $self.connection().await?;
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
    /// All folders with their message counts.
    async fn mailboxes(&mut self) -> Result<Vec<Mailbox>> {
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
            });
        }
        Ok(mailboxes)
    }

    /// Summaries (or whole messages) of some UIDs of the selected folder.
    async fn fetch_emails(&mut self, mailbox: &str, uids: &[u32], bodies: bool) -> Result<Vec<Email>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let selected = self.select(mailbox).await?;
        let fetched =
            self.fetch(&uid_set(uids.iter().copied()), if bodies { None } else { Some(SUMMARY_BYTES) }).await?;
        Ok(fetched
            .into_iter()
            .map(|f| {
                let message =
                    MessageRef { mailbox: mailbox.to_owned(), uid_validity: selected.uid_validity, uid: f.uid };
                email_from_raw(&message, &f.raw, &f.meta(), bodies)
            })
            .collect())
    }

    /// The messages of a conversation in every folder.
    async fn conversation(&mut self, root: &str, bodies: bool) -> Result<Vec<Email>> {
        let id = quote(root);
        let criteria = format!("OR HEADER Message-ID {id} HEADER References {id}");
        let mut found = Vec::new();
        for name in self.list().await? {
            if !name.selectable {
                continue;
            }
            let uids = self.search(&name.name, &criteria).await?;
            if !uids.is_empty() {
                found.push((name.name, uids));
            }
        }
        // Some servers (Stalwart among them) don't search these headers.
        // A conversation someone opens has messages, so nothing found
        // means looking through the headers here.
        if found.is_empty() {
            found = self.indexed_conversation(root).await?;
        }
        let mut emails = Vec::new();
        for (mailbox, uids) in found {
            emails.extend(self.fetch_emails(&mailbox, &uids, bodies).await?);
        }
        emails.sort_by(|a, b| a.sent_at.cmp(&b.sent_at).then_with(|| a.received_at.cmp(&b.received_at)));
        Ok(emails)
    }

    /// The messages of a conversation per folder, from the thread index,
    /// which is first brought up to date with the messages added since.
    async fn indexed_conversation(&mut self, root: &str) -> Result<Vec<(String, Vec<u32>)>> {
        let mut found = Vec::new();
        for name in self.list().await? {
            if !name.selectable {
                continue;
            }
            let selected = self.select(&name.name).await?;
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
        let window = if grouped { (limit * 3).min(1000) } else { limit };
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
        // IDLE push, sending and Sieve come with the next steps.
        Capabilities::default()
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        on_connection!(self, c => c.mailboxes())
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
                    let page = c.page(&name.name, &criteria, limit, false).await?;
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
        on_connection!(self, c => async {
                for (mailbox, uids) in by_folder(ids) {
                    c.select(&mailbox).await?;
                    c.store(&uids, "+FLAGS.SILENT (\\Deleted)").await?;
                    c.expunge(&uids).await?;
                }
                Ok(())
        })
    }

    fn mail_state(&self) -> BoxFuture<'_, Result<String>> {
        on_connection!(self, c => async { Ok(serde_json::to_string(&c.sync_state().await?)?) })
    }

    fn mail_changes<'a>(&'a self, state: &'a str, max: u64) -> BoxFuture<'a, Result<Option<EmailChanges>>> {
        on_connection!(self, c => async {
                let Ok(since) = serde_json::from_str::<SyncState>(state) else { return Ok(None) };
                c.changes(&since, max).await
        })
    }

    fn upload<'a>(&'a self, _data: Vec<u8>, _media_type: &'a str) -> BoxFuture<'a, Result<UploadedBlob>> {
        async { Err(not_yet("attachments")) }.boxed()
    }

    fn download<'a>(
        &'a self,
        blob_id: &'a str,
        _media_type: &'a str,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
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

    fn save_draft<'a>(&'a self, _draft: &'a Draft, _drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async { Err(not_yet("drafts")) }.boxed()
    }

    fn send<'a>(
        &'a self,
        _draft: &'a Draft,
        _drafts: &'a str,
        _sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async { Err(not_yet("sending")) }.boxed()
    }

    fn send_raw<'a>(
        &'a self,
        _raw: Vec<u8>,
        _draft: &'a Draft,
        _drafts: &'a str,
        _sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async { Err(not_yet("sending")) }.boxed()
    }

    fn cancel_send<'a>(
        &'a self,
        _sent: &'a SentMessage,
        _drafts: &'a str,
        _sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        async { Err(not_yet("undo send")) }.boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn ids_are_grouped_by_folder() {
        let ids = ["1.9.INBOX".to_owned(), "5.9.INBOX".to_owned(), "2.3.Archiv".to_owned(), "junk".to_owned()];
        let folders = by_folder(&ids);
        assert_eq!(folders.get("INBOX"), Some(&vec![1, 5]));
        assert_eq!(folders.get("Archiv"), Some(&vec![2]));
        assert_eq!(folders.len(), 2);
    }
}
