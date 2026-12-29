//! Microsoft Graph as a [`MailBackend`]: Microsoft 365, Exchange Online and
//! Outlook.com.
//!
//! Lists come from Graph's JSON (one request per page, conversations by
//! `conversationId`); a message that is opened comes as MIME
//! (`…/$value`), so Kastell's MIME parser, S/MIME and OpenPGP work as for
//! every other account. Sending goes the other way: Kastell builds the
//! MIME message and hands it to `sendMail`. Messages too large for that
//! (Graph takes about 4 MB per request) become a draft whose attachments
//! go up in upload sessions of up to 150 MB.
//!
//! Graph has no push for desktop apps (only webhooks to a public server),
//! so changes come from delta queries on the folders that matter
//! ([`TRACKED`]), asked every half minute by the service. Ids are Graph's
//! immutable ids: a message keeps its id when it moves.

pub mod client;
pub mod convert;
pub mod pim;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::client::{BatchRequest, GraphClient, Page, is_not_found};
use self::convert::{FOLDER, GraphFolder, GraphMessage, SUMMARY, WELL_KNOWN, id_path, odata_string};
use super::imap::convert::{parse_blob_id, part_content};
use super::{Capabilities, DeliveryError, HeldMessage, MailBackend, MailboxMove, OutgoingReceipt};
use crate::compose::{Draft, is_only_here};
use crate::crypto::pgp_mime::{self, Attachment as MimeAttachment, Content, Mailbox as MimeMailbox};
use crate::html::content_id;
use crate::jmap::EmailChanges;
use crate::list_view::{ListOptions, QuickFilter};
use crate::model::{Address, Email, EmailPage, Mailbox, MailboxRole, RenamedMailboxes, SentMessage};
use crate::{Error, Result};

/// Folders whose changes [`MailBackend::mail_changes`] follows. Others
/// are brought up to date when they are opened.
const TRACKED: [MailboxRole; 5] =
    [MailboxRole::Inbox, MailboxRole::Sent, MailboxRole::Drafts, MailboxRole::Junk, MailboxRole::Archive];

/// How far back the delta queries reach: changes to older messages (read
/// elsewhere, deleted) show when their folder is opened.
const DELTA_DAYS: i64 = 90;

/// Entries per delta page.
const DELTA_PAGE: u32 = 200;

/// The largest message `sendMail` and MIME drafts take: Graph accepts
/// 4 MB per request, and base64 makes a third more of it.
pub const MIME_LIMIT: usize = 3 * 1024 * 1024;

/// Attachments up to this size go into a draft in one request; larger
/// ones through an upload session.
const INLINE_ATTACHMENT: usize = 3 * 1024 * 1024;

/// The most pages one list asks for while collecting conversations.
const MAX_LIST_PAGES: usize = 10;

/// A Microsoft account.
pub struct GraphBackend {
    client: GraphClient,
    /// The roles of the well-known folders by folder id, once asked.
    roles: tokio::sync::Mutex<Option<BTreeMap<String, MailboxRole>>>,
}

/// The delta state of one folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FolderDelta {
    /// Where the next round starts: the delta link, or the next page of an
    /// unfinished round.
    link: String,
    /// When the round that gave the link started (Unix seconds): newer
    /// messages count as new.
    at: i64,
}

type SyncState = BTreeMap<String, FolderDelta>;

/// What a message to send consists of.
#[derive(Clone)]
enum Payload {
    /// A MIME message small enough for `sendMail`.
    Mime(Vec<u8>),
    /// A larger one: a draft with attachments in upload sessions.
    Large { draft: Box<Draft>, attachments: Vec<MimeAttachment> },
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

impl GraphBackend {
    pub fn new(client: GraphClient) -> Self {
        Self { client, roles: tokio::sync::Mutex::new(None) }
    }

    /// The Graph client, for calendars, contacts and settings.
    pub fn client(&self) -> &GraphClient {
        &self.client
    }

    /// The account's name and address at Microsoft, to check a sign-in.
    pub async fn me(&self) -> Result<(Option<String>, Option<String>)> {
        let me: Value = self.client.get("me?$select=displayName,mail,userPrincipalName").await?;
        let address = me["mail"].as_str().or(me["userPrincipalName"].as_str()).map(str::to_owned);
        Ok((me["displayName"].as_str().map(str::to_owned), address))
    }

    /// The roles of the well-known folders, by folder id.
    async fn roles(&self) -> Result<BTreeMap<String, MailboxRole>> {
        let mut cached = self.roles.lock().await;
        if let Some(roles) = cached.as_ref() {
            return Ok(roles.clone());
        }
        let requests =
            WELL_KNOWN.iter().map(|(name, _)| BatchRequest::get(format!("me/mailFolders/{name}?$select=id"))).collect();
        let answers = self.client.batch(requests).await?;
        let mut roles = BTreeMap::new();
        for ((_, role), answer) in WELL_KNOWN.iter().zip(answers) {
            // Not every mailbox has every folder (an archive, say).
            if let Some(id) = answer.is_success().then(|| answer.body["id"].as_str().map(str::to_owned)).flatten() {
                roles.insert(id, *role);
            }
        }
        *cached = Some(roles.clone());
        Ok(roles)
    }

    /// Summaries of messages, by a path that lists them.
    async fn summaries(&self, path: &str) -> Result<Vec<GraphMessage>> {
        self.client.get_all(path).await
    }

    /// Whole messages: summary and MIME for each id. Missing ones are left out.
    async fn full_messages(&self, ids: &[String]) -> Result<Vec<Email>> {
        let requests =
            ids.iter().map(|id| BatchRequest::get(format!("me/messages/{}?$select={SUMMARY}", id_path(id)))).collect();
        let mut summaries = Vec::new();
        for answer in self.client.batch(requests).await? {
            match answer.into_result() {
                Ok(body) => summaries.push(serde_json::from_value::<GraphMessage>(body)?),
                Err(error) if is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.with_bodies(summaries).await
    }

    /// The MIME source of each message, parsed.
    async fn with_bodies(&self, summaries: Vec<GraphMessage>) -> Result<Vec<Email>> {
        let fetches =
            summaries.iter().map(|m| self.client.get_bytes_owned(format!("me/messages/{}/$value", id_path(&m.id))));
        let raws = futures_util::future::join_all(fetches).await;
        let mut emails = Vec::new();
        for (summary, raw) in summaries.iter().zip(raws) {
            match raw {
                Ok(raw) => emails.push(summary.to_email_with_body(&raw)),
                Err(error) if is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(emails)
    }

    /// The messages of a conversation, oldest first.
    async fn conversation(&self, thread_id: &str) -> Result<Vec<GraphMessage>> {
        if let Some(id) = thread_id.strip_prefix('<') {
            let message: Result<GraphMessage> =
                self.client.get(&format!("me/messages/{}?$select={SUMMARY}", id_path(id))).await;
            return match message {
                Ok(message) => Ok(vec![message]),
                Err(error) if is_not_found(&error) => Ok(Vec::new()),
                Err(error) => Err(error),
            };
        }
        // Graph refuses to sort by another property than the filter's.
        let path =
            format!("me/messages?$filter=conversationId eq {}&$select={SUMMARY}&$top=100", odata_string(thread_id));
        let mut messages = self.summaries(&path).await?;
        messages.sort_by(|a, b| a.received_date_time.cmp(&b.received_date_time));
        Ok(messages)
    }

    /// Runs the same change on many messages; messages that are gone are
    /// skipped.
    async fn for_each(&self, requests: Vec<BatchRequest>) -> Result<()> {
        for answer in self.client.batch(requests).await? {
            match answer.into_result() {
                Ok(_) => {}
                Err(error) if is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Takes back the requests for read receipts of messages that are about
    /// to be marked as read: Exchange would send the receipts by itself, and
    /// the user would not even know. See [`MailBackend::send_receipt`].
    async fn want_no_receipts_for(&self, ids: &[String]) -> Result<()> {
        let path = |id: &String| format!("me/messages/{}?$select=id,isRead,isReadReceiptRequested", id_path(id));
        let mut asking = Vec::new();
        for (id, answer) in
            ids.iter().zip(self.client.batch(ids.iter().map(|id| BatchRequest::get(path(id))).collect()).await?)
        {
            match answer.into_result() {
                Ok(message) if message["isReadReceiptRequested"] == true && message["isRead"] != true => {
                    asking.push(id.as_str())
                }
                Ok(_) => {}
                Err(error) if is_not_found(&error) => {}
                // Better unread than a receipt nobody agreed to.
                Err(error) => return Err(error),
            }
        }
        self.want_no_receipts(asking.into_iter()).await
    }

    async fn want_no_receipts(&self, ids: impl Iterator<Item = &str>) -> Result<()> {
        let patch = |id| {
            let body = json!({"isReadReceiptRequested": false});
            BatchRequest::new(Method::PATCH, format!("me/messages/{}", id_path(id)), Some(body))
        };
        self.for_each(ids.map(patch).collect()).await
    }

    /// The draft as a message to send: MIME with Bcc (Graph takes the
    /// recipients from the headers and leaves Bcc out of what it
    /// delivers), or the parts of a large one.
    async fn payload(&self, draft: &Draft) -> Result<Payload> {
        let attachments = super::attachment_data(self, draft).await?;
        let envelope = draft.mime_envelope();
        let content = Content { text: draft.body.clone(), html: draft.html.clone(), attachments: attachments.clone() };
        let bcc: Vec<_> = draft.bcc.iter().map(|a| MimeMailbox::new(a.name.as_deref(), &a.email)).collect();
        let raw = pgp_mime::build_plain(&envelope, &content, &bcc)?;
        if raw.len() <= MIME_LIMIT {
            Ok(Payload::Mime(raw))
        } else {
            Ok(Payload::Large { draft: Box::new(draft.clone()), attachments })
        }
    }

    /// Saves a message in drafts in place of the saved draft and returns its
    /// id.
    async fn save_copy(&self, payload: &Payload, draft: &Draft) -> Result<String> {
        let id = save_draft_copy(&self.client, payload).await?;
        if let Some(old) = &draft.saved_as {
            delete_message(&self.client, old).await;
        }
        Ok(id)
    }

    /// Sends a message now, in place of the saved draft.
    async fn send_now(&self, payload: &Payload, draft: &Draft) -> Result<SentMessage> {
        match payload {
            Payload::Mime(raw) => {
                self.client.post_mime("me/sendMail", raw).await?;
            }
            Payload::Large { draft, attachments } => {
                let id = large_draft(&self.client, draft, attachments).await?;
                self.send_copy(&id).await?;
            }
        }
        if let Some(old) = &draft.saved_as {
            delete_message(&self.client, old).await;
        }
        let submission_id = format!("graph:{}", uuid::Uuid::new_v4());
        Ok(SentMessage { email_id: String::new(), submission_id, send_at: None })
    }

    /// Sends a draft as it is, which moves it to sent items.
    async fn send_copy(&self, id: &str) -> Result<()> {
        self.client.post(&format!("me/messages/{}/send", id_path(id)), Value::Null).await?;
        Ok(())
    }

    /// Follows the delta of one folder from `link`, at most `max` messages.
    /// `None` if Graph no longer knows the state.
    async fn folder_delta(&self, link: &str, max: u64) -> Result<Option<(Page<GraphMessage>, Vec<GraphMessage>)>> {
        let mut messages = Vec::new();
        let mut next = link.to_owned();
        loop {
            let page: Page<GraphMessage> = match self.client.get_page(&next, Some(DELTA_PAGE)).await {
                Ok(page) => page,
                Err(Error::Graph { code, .. })
                    if matches!(code.as_str(), "SyncStateNotFound" | "SyncStateInvalid" | "HTTP 410")
                        || code.starts_with("ErrorInvalidSyncState") =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            let done = page.delta_link.is_some();
            let more = page.next_link.clone();
            let Page { value, next_link, delta_link, count } = page;
            messages.extend(value);
            if done || more.is_none() || messages.len() as u64 >= max {
                return Ok(Some((Page { value: Vec::new(), next_link, delta_link, count }, messages)));
            }
            next = more.expect("checked");
        }
    }

    /// The delta link of a folder from now on, without the messages that
    /// are there already.
    async fn start_delta(&self, folder: &str) -> Result<FolderDelta> {
        let since = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24 * DELTA_DAYS);
        let since = since.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut link = format!(
            "me/mailFolders/{}/messages/delta?$select={SUMMARY}&$filter=receivedDateTime ge {since}",
            id_path(folder)
        );
        let at = now();
        loop {
            let page: Page<Value> = self.client.get_page(&link, Some(DELTA_PAGE)).await?;
            match (page.delta_link, page.next_link) {
                (Some(delta), _) => return Ok(FolderDelta { link: delta, at }),
                (None, Some(next)) => link = next,
                (None, None) => {
                    return Err(Error::Graph {
                        code: "noDeltaLink".into(),
                        message: "delta ended without a link".into(),
                    });
                }
            }
        }
    }

    /// The folders whose changes are followed.
    async fn tracked(&self) -> Result<Vec<String>> {
        Ok(self.roles().await?.into_iter().filter(|(_, role)| TRACKED.contains(role)).map(|(id, _)| id).collect())
    }
}

impl GraphClient {
    /// [`GraphClient::get_bytes`] with an owned path, for joining many.
    async fn get_bytes_owned(&self, path: String) -> Result<Vec<u8>> {
        self.get_bytes(&path).await
    }
}

/// Deletes a message, saying nothing if it is gone already.
async fn delete_message(client: &GraphClient, id: &str) {
    if let Err(error) = client.delete(&format!("me/messages/{}", id_path(id))).await
        && !is_not_found(&error)
    {
        tracing::warn!("deleting the old draft failed: {error}");
    }
}

/// Saves a message in drafts and returns its id.
async fn save_draft_copy(client: &GraphClient, payload: &Payload) -> Result<String> {
    let created = match payload {
        Payload::Mime(raw) => client.post_mime("me/messages", raw).await?,
        Payload::Large { draft, attachments } => return large_draft(client, draft, attachments).await,
    };
    created["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Graph { code: "noId".into(), message: "the draft came back without an id".into() })
}

/// A draft too large for MIME: the message as JSON, each attachment
/// added on its own, large ones through an upload session.
async fn large_draft(client: &GraphClient, draft: &Draft, attachments: &[MimeAttachment]) -> Result<String> {
    let recipients = |list: &[Address]| list.iter().map(convert::recipient).collect::<Vec<_>>();
    let mut message = json!({
        "subject": draft.subject,
        "body": match &draft.html {
            Some(html) => json!({"contentType": "html", "content": html}),
            None => json!({"contentType": "text", "content": draft.body}),
        },
        "toRecipients": recipients(&draft.to),
        "ccRecipients": recipients(&draft.cc),
        "bccRecipients": recipients(&draft.bcc),
        "replyTo": recipients(&draft.reply_to),
        "isReadReceiptRequested": draft.request_receipt,
    });
    if let Some(from) = &draft.from {
        message["from"] = convert::recipient(from);
    }
    let created = client.post("me/messages", message).await?;
    let id = created["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Graph { code: "noId".into(), message: "the draft came back without an id".into() })?;
    let base = format!("me/messages/{}/attachments", id_path(&id));
    let shown = draft.html.as_deref().map(crate::html::embedded_ids).unwrap_or_default();
    for attachment in attachments {
        let cid = attachment.cid.as_deref().filter(|cid| shown.contains(&content_id(cid)));
        // An image in the text also says which one it is.
        let embedded = |mut item: Value| {
            if let Some(cid) = cid {
                item["isInline"] = json!(true);
                item["contentId"] = json!(cid);
            }
            item
        };
        if attachment.data.len() <= INLINE_ATTACHMENT {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.encode(&attachment.data);
            client
                .post(
                    &base,
                    embedded(json!({
                        "@odata.type": "#microsoft.graph.fileAttachment",
                        "name": attachment.name,
                        "contentType": attachment.media_type,
                        "contentBytes": bytes,
                    })),
                )
                .await?;
        } else {
            let session = client
                .post(
                    &format!("{base}/createUploadSession"),
                    json!({"AttachmentItem": embedded(json!({
                        "attachmentType": "file",
                        "name": attachment.name,
                        "contentType": attachment.media_type,
                        "size": attachment.data.len(),
                    }))}),
                )
                .await?;
            let url = session["uploadUrl"].as_str().ok_or_else(|| Error::Graph {
                code: "noUploadUrl".into(),
                message: "Graph gave no upload session".into(),
            })?;
            client.upload_session(url, &attachment.data).await?;
        }
    }
    Ok(id)
}

/// A message built elsewhere (signed or encrypted), if Graph can take it.
fn mime_payload(raw: Vec<u8>, draft: &Draft) -> Result<Payload> {
    let raw = with_bcc(raw, &draft.bcc);
    if raw.len() > MIME_LIMIT {
        // It must stay as it is, and Graph takes MIME only up to this size.
        return Err(Error::Graph {
            code: "tooLarge".into(),
            message: format!(
                "signed or encrypted messages to Microsoft accounts may have at most {} MB",
                MIME_LIMIT / (1024 * 1024)
            ),
        });
    }
    Ok(Payload::Mime(raw))
}

/// Puts the Bcc recipients into a message built elsewhere (signed or
/// encrypted): Graph only knows the recipients from the headers.
fn with_bcc(raw: Vec<u8>, bcc: &[Address]) -> Vec<u8> {
    let header_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let has_bcc =
        raw[..header_end].split(|&b| b == b'\n').any(|line| line.len() >= 4 && line[..4].eq_ignore_ascii_case(b"bcc:"));
    if bcc.is_empty() || has_bcc {
        return raw;
    }
    let list: Vec<String> = bcc.iter().map(|a| a.email.clone()).collect();
    let mut out = format!("Bcc: {}\r\n", list.join(", ")).into_bytes();
    out.extend(raw);
    out
}

/// Keeps the newest message of each conversation (if `grouped`), at most
/// `limit`, from messages sorted newest first.
fn group(emails: Vec<Email>, limit: usize, grouped: bool, total: Option<u64>) -> EmailPage {
    let mut thread_sizes = BTreeMap::new();
    let mut listed = Vec::new();
    for email in emails {
        let size = thread_sizes.entry(email.thread_id.clone()).or_insert(0usize);
        *size += 1;
        if (!grouped || *size == 1) && listed.len() < limit {
            listed.push(email);
        }
    }
    thread_sizes.retain(|thread, _| listed.iter().any(|e: &Email| &e.thread_id == thread));
    if !grouped {
        thread_sizes = listed.iter().map(|e| (e.thread_id.clone(), 1)).collect();
    }
    EmailPage { emails: listed, thread_sizes, position: 0, total, query_state: String::new() }
}

fn list_filter(filter: QuickFilter) -> &'static str {
    // Graph sorts by a property only if the filter names it first.
    match filter {
        QuickFilter::All => "",
        QuickFilter::Unread => "&$filter=receivedDateTime ge 1900-01-01T00:00:00Z and isRead eq false",
        QuickFilter::Flagged => "&$filter=receivedDateTime ge 1900-01-01T00:00:00Z and flag/flagStatus eq 'flagged'",
        QuickFilter::Pinned => "&$filter=receivedDateTime ge 1900-01-01T00:00:00Z and categories/any(c:c eq 'Pinned')",
    }
}

impl MailBackend for GraphBackend {
    fn capabilities(&self) -> Capabilities {
        // No push: Graph only notifies public webhooks. Undo send is held
        // back in Kastell.
        Capabilities { vacation: true, calendars: true, contacts: true, ..Capabilities::default() }
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        async move {
            let roles = self.roles().await?;
            let top: Vec<GraphFolder> =
                self.client.get_all(&format!("me/mailFolders?$top=250&$select={FOLDER}")).await?;
            // Depth first, so that subfolders follow their parent.
            let mut folders = Vec::new();
            let mut stack: Vec<GraphFolder> = top.into_iter().rev().collect();
            while let Some(folder) = stack.pop() {
                if folder.child_folder_count > 0 && !folder.is_hidden {
                    let children: Vec<GraphFolder> = self
                        .client
                        .get_all(&format!(
                            "me/mailFolders/{}/childFolders?$top=250&$select={FOLDER}",
                            id_path(&folder.id)
                        ))
                        .await?;
                    stack.extend(children.into_iter().rev());
                }
                folders.push(folder);
            }
            Ok(convert::mailboxes(&folders, &roles))
        }
        .boxed()
    }

    fn create_mailbox<'a>(&'a self, name: &'a str, parent_id: Option<&'a str>) -> BoxFuture<'a, Result<String>> {
        async move {
            let path = match parent_id {
                Some(parent) => format!("me/mailFolders/{}/childFolders", id_path(parent)),
                None => "me/mailFolders".to_owned(),
            };
            let created = self.client.post(&path, json!({"displayName": name})).await?;
            created["id"].as_str().map(str::to_owned).ok_or_else(|| Error::Graph {
                code: "noId".into(),
                message: "the folder came back without an id".into(),
            })
        }
        .boxed()
    }

    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        async move {
            self.client.patch(&format!("me/mailFolders/{}", id_path(id)), json!({"displayName": name})).await?;
            Ok(RenamedMailboxes::new())
        }
        .boxed()
    }

    /// Graph has no place for the order of folders.
    fn move_mailbox<'a>(&'a self, change: MailboxMove<'a>) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        async move {
            let Some((_, to)) = change.parent else { return Ok(RenamedMailboxes::new()) };
            let path = format!("me/mailFolders/{}/move", id_path(change.id));
            let moved = self.client.post(&path, json!({"destinationId": to.unwrap_or("msgfolderroot")})).await?;
            let new = moved["id"].as_str().filter(|id| *id != change.id);
            Ok(new.map(|new| (change.id.to_owned(), new.to_owned())).into_iter().collect())
        }
        .boxed()
    }

    /// Graph moves a deleted folder with its messages to deleted items
    /// itself.
    fn delete_mailbox<'a>(&'a self, id: &'a str, _trash: &'a str) -> BoxFuture<'a, Result<()>> {
        async move { self.client.delete(&format!("me/mailFolders/{}", id_path(id))).await }.boxed()
    }

    fn mark_mailbox_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<String>>> {
        async move {
            let unread: Vec<GraphMessage> = self
                .summaries(&format!(
                    "me/mailFolders/{}/messages?$filter=isRead eq false&$select=id,isReadReceiptRequested&$top=500",
                    id_path(id)
                ))
                .await?;
            let asking = unread.iter().filter(|m| m.is_read_receipt_requested == Some(true)).map(|m| m.id.as_str());
            self.want_no_receipts(asking).await?;
            let ids: Vec<String> = unread.into_iter().map(|m| m.id).collect();
            let requests = ids
                .iter()
                .map(|id| {
                    BatchRequest::new(
                        Method::PATCH,
                        format!("me/messages/{}", id_path(id)),
                        Some(json!({"isRead": true})),
                    )
                })
                .collect();
            self.for_each(requests).await?;
            Ok(ids)
        }
        .boxed()
    }

    fn list<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>> {
        async move {
            let top = if options.grouped { 100 } else { limit.clamp(1, 1000) };
            let mut link = Some(format!(
                "me/mailFolders/{}/messages?$select={SUMMARY}&$orderby=receivedDateTime desc&$top={top}&$count=true{}",
                id_path(mailbox_id),
                list_filter(options.filter)
            ));
            let mut emails: Vec<Email> = Vec::new();
            let mut total = None;
            let mut pages = 0;
            while let Some(next) = link {
                let page: Page<GraphMessage> = self.client.get_page(&next, None).await?;
                total = total.or(page.count);
                emails.extend(page.value.iter().map(GraphMessage::to_email));
                pages += 1;
                let conversations: BTreeSet<&str> = emails.iter().map(|e| e.thread_id.as_str()).collect();
                let enough = if options.grouped { conversations.len() > limit } else { emails.len() >= limit };
                link = page.next_link.filter(|_| !enough && pages < MAX_LIST_PAGES);
            }
            Ok(group(emails, limit, options.grouped, total))
        }
        .boxed()
    }

    fn search<'a>(&'a self, text: &'a str, limit: usize) -> BoxFuture<'a, Result<EmailPage>> {
        async move {
            let query = text.replace(['"', '\\'], " ");
            let top = (limit * 2).clamp(25, 250);
            // $search sorts by relevance and takes no $orderby.
            let page: Page<GraphMessage> = self
                .client
                .get_page(&format!("me/messages?$search=\"{}\"&$select={SUMMARY}&$top={top}", query.trim()), None)
                .await?;
            let roles = self.roles().await?;
            let mut emails: Vec<Email> = page
                .value
                .iter()
                .filter(|m| {
                    m.parent_folder_id
                        .as_ref()
                        .and_then(|f| roles.get(f))
                        .is_none_or(|role| !matches!(role, MailboxRole::Trash | MailboxRole::Junk))
                })
                .map(GraphMessage::to_email)
                .collect();
            emails.sort_by(|a, b| b.received_at.cmp(&a.received_at));
            Ok(group(emails, limit, true, None))
        }
        .boxed()
    }

    fn thread<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<Vec<Email>>> {
        async move {
            let messages = self.conversation(thread_id).await?;
            self.with_bodies(messages).await
        }
        .boxed()
    }

    fn emails_with_bodies<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        async move { self.full_messages(ids).await }.boxed()
    }

    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        async move {
            let mut emails = Vec::new();
            for thread in thread_ids {
                emails.extend(self.conversation(thread).await?.iter().map(GraphMessage::to_email));
            }
            Ok(emails)
        }
        .boxed()
    }

    fn set_keyword<'a>(&'a self, ids: &'a [String], keyword: &'a str, value: bool) -> BoxFuture<'a, Result<()>> {
        async move {
            if let Some(patch) = convert::keyword_patch(keyword, value) {
                if value && keyword == crate::model::keyword::SEEN {
                    self.want_no_receipts_for(ids).await?;
                }
                let requests = ids
                    .iter()
                    .map(|id| {
                        BatchRequest::new(Method::PATCH, format!("me/messages/{}", id_path(id)), Some(patch.clone()))
                    })
                    .collect();
                return self.for_each(requests).await;
            }
            // Answered, forwarded and the spam marks have no place in Graph.
            let Some(keyword) = convert::category_for_keyword(keyword) else { return Ok(()) };
            let keyword = keyword.as_str();
            // Categories: read each message's list, then write it back.
            let reads = ids
                .iter()
                .map(|id| BatchRequest::get(format!("me/messages/{}?$select=id,categories", id_path(id))))
                .collect();
            let mut writes = Vec::new();
            for (id, answer) in ids.iter().zip(self.client.batch(reads).await?) {
                let Ok(body) = answer.into_result() else { continue };
                let mut categories: Vec<String> =
                    serde_json::from_value(body["categories"].clone()).unwrap_or_default();
                let had = categories.iter().any(|c| c.eq_ignore_ascii_case(keyword));
                match (value, had) {
                    (true, false) => categories.push(keyword.to_owned()),
                    (false, true) => categories.retain(|c| !c.eq_ignore_ascii_case(keyword)),
                    _ => continue,
                }
                writes.push(BatchRequest::new(
                    Method::PATCH,
                    format!("me/messages/{}", id_path(id)),
                    Some(json!({"categories": categories})),
                ));
            }
            self.for_each(writes).await
        }
        .boxed()
    }

    fn move_emails<'a>(&'a self, emails: &'a [Email], from: &'a str, to: &'a str) -> BoxFuture<'a, Result<()>> {
        async move {
            if from == to {
                return Ok(());
            }
            let requests = emails
                .iter()
                .filter(|e| e.is_in(from))
                .map(|e| {
                    BatchRequest::new(
                        Method::POST,
                        format!("me/messages/{}/move", id_path(&e.id)),
                        Some(json!({"destinationId": to})),
                    )
                })
                .collect();
            self.for_each(requests).await
        }
        .boxed()
    }

    /// Graph v1.0 has no spam reporting: the messages only move, and
    /// Outlook learns from that.
    fn mark_junk<'a>(
        &'a self,
        emails: &'a [Email],
        from: &'a str,
        to: &'a str,
        _junk: bool,
    ) -> BoxFuture<'a, Result<()>> {
        self.move_emails(emails, from, to)
    }

    fn destroy_emails<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>> {
        async move {
            let requests = ids
                .iter()
                .map(|id| BatchRequest::new(Method::DELETE, format!("me/messages/{}", id_path(id)), None))
                .collect();
            self.for_each(requests).await
        }
        .boxed()
    }

    fn mail_state(&self) -> BoxFuture<'_, Result<String>> {
        async move {
            let mut state = SyncState::new();
            for folder in self.tracked().await? {
                let delta = self.start_delta(&folder).await?;
                state.insert(folder, delta);
            }
            Ok(serde_json::to_string(&state)?)
        }
        .boxed()
    }

    fn mail_changes<'a>(&'a self, state: &'a str, max: u64) -> BoxFuture<'a, Result<Option<EmailChanges>>> {
        async move {
            let Ok(since) = serde_json::from_str::<SyncState>(state) else { return Ok(None) };
            let tracked = self.tracked().await?;
            if tracked.iter().any(|folder| !since.contains_key(folder)) {
                return Ok(None);
            }
            let started = now();
            let mut new_state = SyncState::new();
            let mut changes = EmailChanges {
                new_state: String::new(),
                has_more: false,
                changed: Vec::new(),
                created: Vec::new(),
                destroyed: Vec::new(),
            };
            for folder in tracked {
                let old = &since[&folder];
                let left = max.saturating_sub(changes.changed.len() as u64).max(1);
                let Some((end, messages)) = self.folder_delta(&old.link, left).await? else { return Ok(None) };
                for message in messages {
                    if message.removed.is_some() {
                        changes.destroyed.push(message.id);
                        continue;
                    }
                    let email = message.to_email();
                    let new = email
                        .received_at
                        .parse::<jiff::Timestamp>()
                        .ok()
                        .is_some_and(|received| received.as_second() >= old.at - 120);
                    if new && email.is_unread() {
                        changes.created.push(email.id.clone());
                    }
                    changes.changed.push(email);
                }
                let delta = match (end.delta_link, end.next_link) {
                    (Some(link), _) => FolderDelta { link, at: started },
                    (None, Some(link)) => {
                        changes.has_more = true;
                        FolderDelta { link, at: old.at }
                    }
                    (None, None) => old.clone(),
                };
                new_state.insert(folder, delta);
            }
            // A message that moved between two followed folders keeps its
            // id: it was removed from one and added to the other.
            let kept: BTreeSet<String> = changes.changed.iter().map(|e| e.id.clone()).collect();
            changes.destroyed.retain(|id| !kept.contains(id));
            changes.new_state = serde_json::to_string(&new_state)?;
            Ok(Some(changes))
        }
        .boxed()
    }

    fn download<'a>(
        &'a self,
        blob_id: &'a str,
        _media_type: &'a str,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        if is_only_here(blob_id) {
            return async move { Err(Error::Graph { code: "uploadGone".into(), message: format!("{blob_id} is gone") }) }.boxed();
        }
        async move {
            let (email_id, part) = parse_blob_id(blob_id);
            let raw = self.client.get_bytes(&format!("me/messages/{}/$value", id_path(email_id))).await?;
            match part {
                None => Ok(raw),
                Some(part) => part_content(&raw, part).ok_or_else(|| Error::Graph {
                    code: "noPart".into(),
                    message: format!("no part {part} in {email_id}"),
                }),
            }
        }
        .boxed()
    }

    /// Graph keeps new messages in drafts by itself.
    fn save_draft<'a>(&'a self, draft: &'a Draft, _drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async move { self.save_copy(&self.payload(draft).await?, draft).await }.boxed()
    }

    fn save_raw_draft<'a>(&'a self, raw: Vec<u8>, draft: &'a Draft, _drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        async move { self.save_copy(&mime_payload(raw, draft)?, draft).await }.boxed()
    }

    /// Graph keeps the copy in sent items by itself.
    fn send<'a>(
        &'a self,
        draft: &'a Draft,
        _drafts: &'a str,
        _sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move {
            let payload = self.payload(draft).await?;
            self.send_now(&payload, draft).await
        }
        .boxed()
    }

    fn send_raw<'a>(
        &'a self,
        raw: Vec<u8>,
        draft: &'a Draft,
        _drafts: &'a str,
        _sent: &'a str,
        _hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        async move { self.send_now(&mime_payload(raw, draft)?, draft).await }.boxed()
    }

    /// Exchange sends the receipt by itself when a message that asks for
    /// one is marked as read, in its own words.
    fn send_receipt<'a>(&'a self, receipt: &'a OutgoingReceipt, _drafts: &'a str) -> BoxFuture<'a, Result<()>> {
        async move {
            let message = format!("me/messages/{}", id_path(&receipt.email_id));
            let now: Value = self.client.get(&format!("{message}?$select=id,isRead,isReadReceiptRequested")).await?;
            if now["isRead"] == true || now["isReadReceiptRequested"] != true {
                // Read elsewhere in the meantime: Exchange would send nothing.
                return Err(Error::ChangedElsewhere);
            }
            self.client.patch(&message, json!({"isRead": true})).await?;
            Ok(())
        }
        .boxed()
    }

    fn hold<'a>(
        &'a self,
        raw: Option<Vec<u8>>,
        draft: &'a Draft,
        _drafts: &'a str,
    ) -> BoxFuture<'a, Result<HeldMessage>> {
        async move {
            let payload = match raw {
                Some(raw) => mime_payload(raw, draft)?,
                None => self.payload(draft).await?,
            };
            let copy = self.save_copy(&payload, draft).await?;
            let raw = match payload {
                Payload::Mime(raw) => Some(raw),
                Payload::Large { .. } => None,
            };
            Ok(HeldMessage { copy, envelope: String::new(), raw })
        }
        .boxed()
    }

    fn deliver<'a>(&'a self, held: &'a HeldMessage, _sent: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>> {
        async move {
            let sent = match &held.raw {
                Some(raw) => self.client.post_mime("me/sendMail", raw).await.map(|_| ()),
                None => self.send_copy(&held.copy).await,
            };
            sent.map_err(|error| match error {
                Error::Http(http) if http.is_connect() => DeliveryError::NotReached(Error::Http(http)),
                Error::Http(http) => DeliveryError::Unclear(Error::Http(http)),
                other => DeliveryError::Refused(other),
            })?;
            if held.raw.is_some() {
                delete_message(&self.client, &held.copy).await;
            }
            Ok(())
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests;
