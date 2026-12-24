//! Mail tools beyond reading and drafting: marking, moving and sorting
//! conversations, folders, forwarding, attachments, discarding drafts and
//! cancelling a delayed send.

use kastell_core::compose::Attachment;
use kastell_core::model::{OnExists, SentMessage, keyword};

use super::*;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MarkArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// thread_id values from list_messages or search.
    pub thread_ids: Vec<String>,
    /// true marks the conversations read, false marks the newest message unread.
    #[serde(default)]
    pub read: Option<bool>,
    /// true flags (stars) every message of the conversations, false clears it.
    #[serde(default)]
    pub flagged: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// thread_id values from list_messages or search.
    pub thread_ids: Vec<String>,
    /// Mailbox id or role the conversations are in. Defaults to the inbox.
    #[serde(default)]
    pub from: Option<String>,
    /// Mailbox id or role to move them to, such as "archive". Not the trash:
    /// use delete_thread.
    pub to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JunkArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// thread_id values from list_messages or search.
    pub thread_ids: Vec<String>,
    /// Mailbox id or role the conversations are in. Defaults to the inbox,
    /// or to junk when junk is false.
    #[serde(default)]
    pub mailbox: Option<String>,
    /// true (the default) moves them to junk and trains the spam filter;
    /// false moves them back to the inbox as wanted mail.
    #[serde(default)]
    pub junk: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateMailboxArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    pub name: String,
    /// Mailbox id or role of the parent folder; at the top when empty.
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenameMailboxArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Mailbox id from list_mailboxes. Folders with a role cannot be renamed.
    pub mailbox: String,
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MailboxArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Mailbox id from list_mailboxes.
    pub mailbox: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ForwardArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of the message to forward, from list_messages, search or read_thread.
    pub message_id: String,
    /// Recipients, comma separated.
    pub to: String,
    #[serde(default)]
    pub cc: Option<String>,
    #[serde(default)]
    pub bcc: Option<String>,
    /// Text above the forwarded message.
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AttachmentArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of the message, from read_thread.
    pub message_id: String,
    /// The attachment's index or name, as read_thread lists it.
    pub attachment: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveAttachmentArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of the message, from read_thread.
    pub message_id: String,
    /// The attachment's index or name, as read_thread lists it.
    pub attachment: String,
    /// Folder of the file storage (id or path); the top when empty.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CancelSendArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// From send_draft.
    pub email_id: String,
    /// From send_draft.
    pub submission_id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailboxChanged {
    pub mailbox: MailboxInfo,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AttachmentContent {
    pub message_id: String,
    pub attachment: AttachmentInfo,
    /// The text, for text attachments up to 512 KB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Why there is no text, if there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FileSaved {
    pub file: FileInfo,
}

/// An attachment found in a message, with its content when Kastell had to
/// decrypt the message for it.
struct Found {
    info: AttachmentInfo,
    blob_id: Option<String>,
    data: Option<Vec<u8>>,
}

#[tool_router(router = mail_router, vis = "pub(crate)")]
impl KastellMcp {
    #[tool(description = "Mark conversations read or unread, flagged or not. Needs draft access.")]
    async fn mark_threads(&self, Parameters(args): Parameters<MarkArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let threads = thread_ids(&args.thread_ids)?;
        if args.read.is_none() && args.flagged.is_none() {
            return Err("Say read, flagged or both.".into());
        }
        let mut done = Vec::new();
        if let Some(read) = args.read {
            self.core.set_threads_keyword(&account, &threads, keyword::SEEN, read).await.map_err(error)?;
            done.push(if read { "read" } else { "unread" });
        }
        if let Some(flagged) = args.flagged {
            self.core.set_threads_keyword(&account, &threads, keyword::FLAGGED, flagged).await.map_err(error)?;
            done.push(if flagged { "flagged" } else { "not flagged" });
        }
        Ok(Json(Done { result: format!("Marked {} conversation(s) {}.", threads.len(), done.join(" and ")) }))
    }

    #[tool(description = "Move conversations to another mailbox, for example to the archive. Moving to junk \
        also trains the spam filter. Needs draft access. To delete, use delete_thread.")]
    async fn move_threads(&self, Parameters(args): Parameters<MoveArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let threads = thread_ids(&args.thread_ids)?;
        let from = self.mailbox(&account, args.from.as_deref()).await?;
        let to = self.mailbox(&account, Some(&args.to)).await?;
        if from == to {
            return Err("The conversations are already in that mailbox.".into());
        }
        let role = self.core.cached_mailboxes(account.id).map_err(error)?.into_iter().find(|m| m.id == to);
        let name = role.as_ref().map(|m| m.name.clone()).unwrap_or_default();
        match role.and_then(|m| m.role) {
            Some(MailboxRole::Trash) => return Err("Use delete_thread to move conversations to the trash.".into()),
            Some(MailboxRole::Junk) => {
                self.core.mark_junk(&account, &threads, &from, true).await.map_err(error)?;
            }
            _ => self.core.move_threads(&account, &threads, &from, &to).await.map_err(error)?,
        }
        Ok(Json(Done { result: format!("Moved {} conversation(s) to {name}.", threads.len()) }))
    }

    #[tool(description = "Mark conversations as junk (moves them to junk and trains the spam filter) or as \
        wanted mail (back to the inbox). Needs draft access.")]
    async fn mark_junk(&self, Parameters(args): Parameters<JunkArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let threads = thread_ids(&args.thread_ids)?;
        let junk = args.junk.unwrap_or(true);
        let default = if junk { "inbox" } else { "junk" };
        let from = self.mailbox(&account, Some(nonempty(&args.mailbox).unwrap_or(default))).await?;
        self.core.mark_junk(&account, &threads, &from, junk).await.map_err(error)?;
        let what = if junk { "junk" } else { "not junk" };
        Ok(Json(Done { result: format!("Marked {} conversation(s) as {what}.", threads.len()) }))
    }

    #[tool(description = "Create a mail folder, at the top or inside another one. Needs draft access.")]
    async fn create_mailbox(
        &self,
        Parameters(args): Parameters<CreateMailboxArgs>,
    ) -> Result<Json<MailboxChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let name = args.name.trim();
        if name.is_empty() {
            return Err("The folder needs a name.".into());
        }
        let parent = match nonempty(&args.parent) {
            Some(key) => Some(self.mailbox(&account, Some(key)).await?),
            None => None,
        };
        let (id, mailboxes) = self.core.create_mailbox(&account, name, parent.as_deref()).await.map_err(error)?;
        changed(&mailboxes, &id)
    }

    #[tool(description = "Rename a mail folder of the user's own. Needs draft access.")]
    async fn rename_mailbox(
        &self,
        Parameters(args): Parameters<RenameMailboxArgs>,
    ) -> Result<Json<MailboxChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let name = args.name.trim();
        if name.is_empty() {
            return Err("The folder needs a name.".into());
        }
        let id = self.mailbox(&account, Some(&args.mailbox)).await?;
        let renamed = self.core.rename_mailbox(&account, &id, name).await.map_err(error)?;
        self.core.follow_in_filters(&account, &renamed.ids).await.map_err(|e| {
            format!("The folder was renamed, but the filter rules that move mail to it were not changed: {}", error(e))
        })?;
        changed(&renamed.mailboxes, renamed.ids.get(&id).unwrap_or(&id))
    }

    #[tool(description = "Ask to delete a mail folder without subfolders; its messages go to the trash. \
        Needs draft access. The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn delete_mailbox(&self, Parameters(args): Parameters<MailboxArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let id = self.mailbox(&account, Some(&args.mailbox)).await?;
        let mailboxes = self.core.cached_mailboxes(account.id).map_err(error)?;
        let mailbox = mailboxes.iter().find(|m| m.id == id).ok_or("The folder is gone.")?;
        if mailbox.role.is_some() {
            return Err(format!("{} is a special folder and cannot be deleted.", mailbox.name));
        }
        if mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(id.as_str())) {
            return Err(format!("{} has subfolders; delete or move them first.", mailbox.name));
        }
        let name = mailbox.name.clone();
        self.confirmed(&account, Action::DeleteMailbox { mailbox_id: id.clone(), name: name.clone() }).await?;
        self.core.delete_mailbox(&account, &id).await.map_err(error)?;
        Ok(Json(Done { result: format!("Deleted the folder \"{name}\".") }))
    }

    #[tool(description = "Save a draft that forwards a message with its attachments. Needs draft access. \
        Nothing is sent; use send_draft for that. Encrypted messages are not forwarded.")]
    async fn forward_message(&self, Parameters(args): Parameters<ForwardArgs>) -> Result<Json<DraftCreated>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let original = self.message(&account, &args.message_id).await?;
        if kastell_core::crypto::looks_protected(&original) {
            return Err("The message is encrypted or signed; forward it in Kastell itself.".into());
        }
        let identities = self.core.identities(&account).await.map_err(error)?;
        let identity = own_identity(&account, &identities)?;
        let texts = QuoteTexts {
            reply_header: String::new(),
            forward_header: "---------- Forwarded message ----------".into(),
        };
        let mut draft = Draft::forward(&original, identity, &texts);
        draft.prepend_text(args.body.as_deref().unwrap_or_default());
        draft.to = addresses(&args.to)?;
        if draft.to.is_empty() {
            return Err("Say whom to forward the message to.".into());
        }
        if let Some(cc) = nonempty(&args.cc) {
            draft.cc = addresses(cc)?;
        }
        if let Some(bcc) = nonempty(&args.bcc) {
            draft.bcc.extend(addresses(bcc)?);
        }
        let draft_id = self.core.save_draft(&account, &draft).await.map_err(error)?;
        Ok(Json(DraftCreated { draft_id, to: format_addresses(&draft.to), subject: draft.subject }))
    }

    #[tool(description = "Read an attachment of a message. Text attachments up to 512 KB come back as text; \
        for other files only what is known about them (save_attachment puts them in the file storage, where \
        search_files looks inside documents).")]
    async fn read_attachment(
        &self,
        Parameters(args): Parameters<AttachmentArgs>,
    ) -> Result<Json<AttachmentContent>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let found = self.attachment(&account, &args.message_id, &args.attachment).await?;
        let info = found.info;
        let note = if info.size > READ_LIMIT {
            Some(format!("The attachment has {} bytes, more than read_attachment returns.", info.size))
        } else if !maybe_text(&info.media_type) {
            Some(format!("The attachment is not text ({}).", info.media_type))
        } else {
            None
        };
        if let Some(note) = note {
            return Ok(Json(AttachmentContent {
                message_id: args.message_id,
                attachment: info,
                text: None,
                note: Some(note),
            }));
        }
        let bytes = match (found.data, found.blob_id) {
            (Some(data), _) => data,
            (None, Some(blob)) => {
                self.core.download_attachment(&account, &blob, &info.media_type, &info.name).await.map_err(error)?
            }
            (None, None) => return Err("The attachment has no content.".into()),
        };
        let (text, note) = match String::from_utf8(bytes) {
            Ok(text) => (Some(text), None),
            Err(_) => (None, Some("The attachment is not UTF-8 text.".to_owned())),
        };
        Ok(Json(AttachmentContent { message_id: args.message_id, attachment: info, text, note }))
    }

    #[tool(description = "Save an attachment of a message in the account's file storage. Needs draft access. \
        A file with the same name is kept; the new one gets a free name.")]
    async fn save_attachment(
        &self,
        Parameters(args): Parameters<SaveAttachmentArgs>,
    ) -> Result<Json<FileSaved>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let files = self.files(&account).await?;
        let folder = match nonempty(&args.folder) {
            Some(key) => {
                let node = find_file(&files, key)?;
                if !node.is_folder() {
                    return Err(format!("{key} is a file, not a folder."));
                }
                Some(node.id.clone())
            }
            None => None,
        };
        let found = self.attachment(&account, &args.message_id, &args.attachment).await?;
        let info = found.info;
        let file = match (found.data, found.blob_id) {
            (Some(data), _) => self
                .core
                .upload_file(&account, folder.as_deref(), &info.name, data, OnExists::Rename)
                .await
                .map_err(error)?,
            (None, Some(blob_id)) => {
                let attachment = Attachment::new(blob_id, &info.name, &info.media_type, info.size);
                self.core.save_attachment_to_files(&account, &attachment, folder.as_deref()).await.map_err(error)?
            }
            (None, None) => return Err("The attachment has no content.".into()),
        };
        let files = self.core.cached_files(account.id).map_err(error)?;
        Ok(Json(FileSaved { file: file_info(&files, &file) }))
    }

    #[tool(description = "Ask to throw away a saved draft for good. Needs draft access. The user must confirm \
        in the Kastell window; this waits up to five minutes.")]
    async fn discard_draft(&self, Parameters(args): Parameters<SendArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let email = self.draft_email(&account, &args.draft_id).await?;
        let subject = email.subject.clone().unwrap_or_default();
        self.confirmed(&account, Action::DiscardDraft { draft_id: email.id.clone(), subject: subject.clone() }).await?;
        self.core.discard_draft(&account, &email.id).await.map_err(error)?;
        Ok(Json(Done { result: format!("Discarded the draft \"{subject}\".") }))
    }

    #[tool(description = "Stop a message that send_draft sent with a delay, while the server still holds it. \
        It goes back to drafts. Needs draft access.")]
    async fn cancel_send(&self, Parameters(args): Parameters<CancelSendArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        if !account.is_jmap() {
            return Err("Only JMAP accounts hold messages back on the server.".into());
        }
        let sent = SentMessage {
            email_id: args.email_id.trim().to_owned(),
            submission_id: args.submission_id.trim().to_owned(),
            send_at: None,
        };
        self.core.cancel_send(&account, &sent).await.map_err(|e| format!("Could not stop the message: {e}"))?;
        Ok(Json(Done { result: "The message was not sent; it is back in drafts.".into() }))
    }
}

impl KastellMcp {
    /// An attachment by index or name, decrypting the message if needed.
    async fn attachment(&self, account: &Account, message_id: &str, key: &str) -> Result<Found, String> {
        let email = self.message(account, message_id).await?;
        let key = key.trim();
        let pick = |names: Vec<String>| -> Result<usize, String> {
            if let Ok(index) = key.parse::<usize>()
                && index < names.len()
            {
                return Ok(index);
            }
            names
                .iter()
                .position(|n| n == key)
                .or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(key)))
                .ok_or_else(|| format!("The message has no attachment {key}. Use read_thread."))
        };
        if let Some(opened) = self.core.open_protected(account, &email).await.map_err(error)? {
            let index = pick(opened.attachments.iter().map(|a| a.name.clone()).collect())?;
            let attachment = opened.attachments.into_iter().nth(index).ok_or("The attachment is gone.")?;
            let info = AttachmentInfo {
                index,
                name: attachment.name,
                media_type: attachment.media_type,
                size: attachment.data.len() as u64,
            };
            return Ok(Found { info, blob_id: None, data: Some(attachment.data) });
        }
        let message = full_message(&email);
        let index = pick(message.attachments.iter().map(|a| a.name.clone()).collect())?;
        let info = message.attachments.into_iter().nth(index).ok_or("The attachment is gone.")?;
        let blob_id = email.attachments.get(index).and_then(|p| p.blob_id.clone());
        Ok(Found { info, blob_id, data: None })
    }
}

fn thread_ids(ids: &[String]) -> Result<Vec<String>, String> {
    let ids: Vec<String> = ids.iter().map(|i| i.trim().to_owned()).filter(|i| !i.is_empty()).collect();
    if ids.is_empty() {
        return Err("Name at least one conversation (thread_ids).".into());
    }
    Ok(ids)
}

fn changed(mailboxes: &[Mailbox], id: &str) -> Result<Json<MailboxChanged>, String> {
    let mailbox = mailboxes.iter().find(|m| m.id == id).ok_or("The folder is not listed yet.")?;
    Ok(Json(MailboxChanged { mailbox: mailbox_info(mailbox) }))
}
