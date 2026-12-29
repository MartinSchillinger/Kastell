//! The protocols Kastell speaks with mail servers, behind one interface.
//!
//! The [`Kastell`](crate::service::Kastell) service, and through it the
//! desktop app and the MCP server, never call a protocol client directly
//! for mail. They ask for the account's [`MailBackend`] and use what its
//! [`Capabilities`] say it can do. There are three: JMAP
//! ([`crate::jmap::JmapClient`]), IMAP + SMTP ([`imap`]) and Microsoft
//! Graph ([`graph`]).
//!
//! The data types are the ones the JMAP module defines ([`Email`],
//! [`Mailbox`], …): JMAP was designed as a neutral model of mail, and other
//! backends map onto it. Ids are opaque strings each backend chooses.
//! Calendars, contacts and filter rules are not part of it: the service
//! chooses by the account's [`Server`](crate::account::Server) where they
//! are, since they can come from another server than the mail.

pub mod graph;
pub mod imap;
mod jmap;

use futures_util::future::BoxFuture;

use crate::compose::Draft;
use crate::crypto::pgp_mime;
use crate::jmap::EmailChanges;
use crate::list_view::ListOptions;
use crate::model::{Email, EmailPage, Mailbox, Quota, RenamedMailboxes, SentMessage, UploadedBlob};
use crate::{Error, Result};

/// What a backend can do beyond reading and writing mail. The app hides
/// what is missing instead of pretending.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// The server reports changes as they happen.
    pub push: bool,
    /// The server holds outgoing mail back, so sending can be undone even
    /// when Kastell is closed.
    pub server_undo_send: bool,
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
    /// The server keeps the order the user gives the folders. Kastell keeps
    /// it itself where it does not.
    pub folder_order: bool,
}

/// What changes when the user moves a folder.
#[derive(Debug, Clone, Copy)]
pub struct MailboxMove<'a> {
    pub id: &'a str,
    /// The folder it is in and the one it goes into (`None`: the top), if
    /// it does not stay in the same one.
    pub parent: Option<(Option<&'a str>, Option<&'a str>)>,
    /// The new places of folders by their ids, `None` for the usual one.
    /// Empty without [`Capabilities::folder_order`].
    pub order: &'a [(String, Option<u32>)],
}

/// The files of a draft's attachments, for a message Kastell builds itself.
async fn attachment_data(mail: &dyn MailBackend, draft: &Draft) -> Result<Vec<pgp_mime::Attachment>> {
    let mut attachments = Vec::new();
    for attachment in &draft.attachments {
        let data = match attachment.file.content() {
            Some(data) => data.to_vec(),
            None => {
                let data = mail.download(&attachment.blob_id, &attachment.media_type, &attachment.name).await?;
                // The draft's old copy is about to be deleted, and the draft
                // goes on naming the file by it.
                let message = imap::convert::parse_blob_id(&attachment.blob_id).0;
                if draft.saved_as.as_deref() == Some(message) {
                    attachment.file.fill(data.clone());
                }
                data
            }
        };
        attachments.push(pgp_mime::Attachment {
            name: attachment.name.clone(),
            media_type: attachment.media_type.clone(),
            cid: attachment.cid.clone(),
            data,
        });
    }
    Ok(attachments)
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

    /// Renames a folder. Returns the ids that changed with it.
    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<RenamedMailboxes>>;

    /// Moves a folder with everything in it. Returns the ids that changed.
    fn move_mailbox<'a>(&'a self, change: MailboxMove<'a>) -> BoxFuture<'a, Result<RenamedMailboxes>>;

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

    /// The messages of conversations, as summaries. Those of the same
    /// conversation come oldest first.
    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>>;

    /// Like [`Self::thread_members`], but only the messages in `mailbox`,
    /// for actions that leave the other folders alone. Backends that have to
    /// look into each folder override this.
    fn thread_members_in<'a>(
        &'a self,
        thread_ids: &'a [String],
        mailbox: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Email>>> {
        Box::pin(async move {
            let mut members = self.thread_members(thread_ids).await?;
            members.retain(|email| email.is_in(mailbox));
            Ok(members)
        })
    }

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

    /// Stores data for an attachment and returns its blob. Only for JMAP:
    /// other servers have no place for files that no message has yet.
    fn upload<'a>(&'a self, _data: Vec<u8>, _media_type: &'a str) -> BoxFuture<'a, Result<UploadedBlob>> {
        Box::pin(async { Err(Error::MissingCapability("files without a message".into())) })
    }

    /// The content of a blob: an attachment or a whole message.
    fn download<'a>(&'a self, blob_id: &'a str, media_type: &'a str, name: &'a str) -> BoxFuture<'a, Result<Vec<u8>>>;

    /// The account's storage limits. `None` if the server cannot tell;
    /// empty if it sets none.
    fn quotas(&self) -> BoxFuture<'_, Result<Option<Vec<Quota>>>> {
        Box::pin(async { Ok(None) })
    }

    /// Saves a draft in the `drafts` folder and returns its id.
    fn save_draft<'a>(&'a self, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>>;

    /// Saves a draft built locally (encrypted) as it is, in place of the
    /// saved one, and returns its id.
    fn save_raw_draft<'a>(&'a self, raw: Vec<u8>, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>>;

    /// Sends a draft. It is held back for `hold_secs` seconds where the
    /// server can ([`Capabilities::server_undo_send`]) and sent at once
    /// elsewhere: there Kastell holds messages back itself, see
    /// [`MailBackend::hold`].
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

    /// Sends the read receipt a message asked for. No copy of it is kept;
    /// `drafts` is where a JMAP server holds it for a moment.
    fn send_receipt<'a>(&'a self, _receipt: &'a OutgoingReceipt, _drafts: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Err(Error::MissingCapability("sending mail".into())) })
    }

    /// Undoes sending while the server holds the message back; it goes back
    /// to drafts.
    fn cancel_send<'a>(
        &'a self,
        _sent: &'a SentMessage,
        _drafts: &'a str,
        _sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Err(Error::AlreadySent) })
    }

    /// Prepares a message that Kastell itself holds back before it sends it
    /// with [`MailBackend::deliver`]: puts a copy in drafts, in place of the
    /// saved draft, so that the message is not lost whatever happens.
    /// `raw` is the message if it was built locally (signed or encrypted).
    fn hold<'a>(
        &'a self,
        _raw: Option<Vec<u8>>,
        _draft: &'a Draft,
        _drafts: &'a str,
    ) -> BoxFuture<'a, Result<HeldMessage>> {
        Box::pin(async { Err(Error::MissingCapability("sending mail".into())) })
    }

    /// Sends a message prepared with [`MailBackend::hold`]; its copy moves
    /// from drafts to sent.
    fn deliver<'a>(
        &'a self,
        _held: &'a HeldMessage,
        _sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Refused(Error::MissingCapability("sending mail".into()))) })
    }
}

/// A read receipt ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingReceipt {
    /// The message that asked for it.
    pub email_id: String,
    /// The sender identity it is sent with.
    pub identity_id: String,
    pub from: String,
    pub to: Vec<String>,
    /// The receipt as a whole message.
    pub raw: Vec<u8>,
}

/// A message ready to be sent, with a copy in drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldMessage {
    /// The id of the copy in drafts.
    pub copy: String,
    /// What the backend needs besides the message, in a form of its own.
    pub envelope: String,
    /// The message, unless the copy itself is what gets sent.
    pub raw: Option<Vec<u8>>,
}

/// Why a message was not sent. The difference decides whether Kastell may
/// try again by itself: never when the message may have gone out.
#[derive(Debug)]
pub enum DeliveryError {
    /// The server was not reached: the message is certainly not sent, and
    /// trying again later may work.
    NotReached(Error),
    /// The server did not take the message.
    Refused(Error),
    /// The connection broke while the message was handed over: nobody
    /// knows whether it was sent.
    Unclear(Error),
}

impl From<DeliveryError> for Error {
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::NotReached(error) | DeliveryError::Refused(error) | DeliveryError::Unclear(error) => error,
        }
    }
}
