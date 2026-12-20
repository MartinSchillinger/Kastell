//! The protocols Kastell speaks with mail servers, behind one interface.
//!
//! The [`Kastell`](crate::service::Kastell) service, and through it the
//! desktop app and the MCP server, never call a protocol client directly
//! for mail. They ask for the account's [`MailBackend`] and use what its
//! [`Capabilities`] say it can do. JMAP ([`crate::jmap::JmapClient`]) is
//! the first backend; IMAP + SMTP ([`imap`]) and Microsoft Graph
//! ([`graph`]) follow.
//!
//! The data types are the ones the JMAP module defines ([`Email`],
//! [`Mailbox`], …): JMAP was designed as a neutral model of mail, and other
//! backends map onto it. Ids are opaque strings each backend chooses.
//! Calendars, contacts and filter rules still go to the JMAP client
//! directly; they get their own traits together with CalDAV and CardDAV.

pub mod graph;
pub mod imap;
mod jmap;

use futures_util::future::BoxFuture;

use crate::Result;
use crate::compose::Draft;
use crate::jmap::EmailChanges;
use crate::list_view::ListOptions;
use crate::model::{Email, EmailPage, Identity, Mailbox, Quota, SentMessage, UploadedBlob};

/// What a backend can do beyond reading and writing mail. The app hides
/// what is missing instead of pretending.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// The server reports changes as they happen.
    pub push: bool,
    /// The server holds outgoing mail back, so sending can be undone even
    /// when Kastell is closed.
    pub server_undo_send: bool,
    /// Sender identities live on the server and can be edited there.
    pub identities: bool,
    /// Filter rules can be managed (Sieve).
    pub filters: bool,
    /// An automatic vacation reply can be set.
    pub vacation: bool,
    /// Calendars are available.
    pub calendars: bool,
    /// Address books are available.
    pub contacts: bool,
    /// The server keeps files and folders for the account (JMAP FileNode).
    pub files: bool,
}

/// The mail operations of one connected account.
///
/// Every method talks to the server; caching is the service's job. Methods
/// that act on messages take the messages (as [`MailBackend::thread_members`]
/// returns them) rather than ids, so backends know where each one lives.
pub trait MailBackend: Send + Sync {
    fn capabilities(&self) -> Capabilities;

    /// All folders of the account.
    fn mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>>;

    /// Creates a folder and returns its id.
    fn create_mailbox<'a>(&'a self, name: &'a str, parent_id: Option<&'a str>) -> BoxFuture<'a, Result<String>>;

    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Moves the messages of a folder to `trash`, then removes the folder.
    fn delete_mailbox<'a>(&'a self, id: &'a str, trash: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Marks every unread message of a folder as read and returns their ids.
    fn mark_mailbox_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<String>>>;

    /// The newest conversations (or messages, if not grouped) of a folder.
    fn list<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>>;

    /// Like [`Self::list`], from `position` on: the next page of a list
    /// that is scrolled further down.
    fn list_from<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        position: usize,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>> {
        Box::pin(async move {
            let mut page = self.list(mailbox_id, options, position + limit).await?;
            page.emails.drain(..position.min(page.emails.len()));
            page.thread_sizes.retain(|thread, _| page.emails.iter().any(|e| &e.thread_id == thread));
            page.position = position as u64;
            Ok(page)
        })
    }

    /// Searches the whole account, newest conversations first.
    fn search<'a>(&'a self, text: &'a str, limit: usize) -> BoxFuture<'a, Result<EmailPage>>;

    /// The messages of a conversation with their bodies, oldest first.
    fn thread<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<Vec<Email>>>;

    /// Messages with their bodies. Missing ones are left out.
    fn emails_with_bodies<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>>;

    /// Messages for the local search index, each with whether it came
    /// whole. Backends may leave large messages incomplete (attachments),
    /// as long as their text is there. Missing ones are left out.
    fn emails_for_index<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<(Email, bool)>>> {
        Box::pin(async move { Ok(self.emails_with_bodies(ids).await?.into_iter().map(|e| (e, true)).collect()) })
    }

    /// The messages of conversations, as summaries, oldest first.
    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>>;

    /// Sets or clears a keyword such as `$seen` or `$flagged`.
    fn set_keyword<'a>(&'a self, ids: &'a [String], keyword: &'a str, value: bool) -> BoxFuture<'a, Result<()>>;

    /// Moves the messages among `emails` that are in `from` to `to`.
    fn move_emails<'a>(&'a self, emails: &'a [Email], from: &'a str, to: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Marks the messages among `emails` that are in `from` as spam or not
    /// spam and moves them to `to`, so the server can learn from it.
    fn mark_junk<'a>(
        &'a self,
        emails: &'a [Email],
        from: &'a str,
        to: &'a str,
        junk: bool,
    ) -> BoxFuture<'a, Result<()>>;

    /// Deletes messages for good.
    fn destroy_emails<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>>;

    /// The current sync state of the account's mail, opaque to the caller.
    fn mail_state(&self) -> BoxFuture<'_, Result<String>>;

    /// What changed since `state`, at most `max` messages at a time. `None`
    /// if the server cannot tell any more: the caller starts over.
    fn mail_changes<'a>(&'a self, state: &'a str, max: u64) -> BoxFuture<'a, Result<Option<EmailChanges>>>;

    /// Stores data for an attachment and returns its blob.
    fn upload<'a>(&'a self, data: Vec<u8>, media_type: &'a str) -> BoxFuture<'a, Result<UploadedBlob>>;

    /// The content of a blob: an attachment or a whole message.
    fn download<'a>(&'a self, blob_id: &'a str, media_type: &'a str, name: &'a str) -> BoxFuture<'a, Result<Vec<u8>>>;

    /// The account's storage limits. `None` if the server cannot tell;
    /// empty if it sets none.
    fn quotas(&self) -> BoxFuture<'_, Result<Option<Vec<Quota>>>> {
        Box::pin(async { Ok(None) })
    }

    fn identities(&self) -> BoxFuture<'_, Result<Vec<Identity>>>;

    fn save_identity<'a>(&'a self, identity: &'a Identity) -> BoxFuture<'a, Result<Identity>>;

    fn delete_identity<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Saves a draft in the `drafts` folder and returns its id.
    fn save_draft<'a>(&'a self, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>>;

    /// Sends a draft, held back for `hold_secs` seconds where the server can.
    fn send<'a>(
        &'a self,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>>;

    /// Sends a message built locally (signed or encrypted) as it is.
    fn send_raw<'a>(
        &'a self,
        raw: Vec<u8>,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>>;

    /// Undoes sending while the message is still held back; it goes back
    /// to drafts.
    fn cancel_send<'a>(
        &'a self,
        sent: &'a SentMessage,
        drafts: &'a str,
        sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
}
