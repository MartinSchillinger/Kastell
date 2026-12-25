//! Kastell's MCP server: lets AI assistants such as Claude read, sort and
//! answer mail, plan events, keep contacts, set the vacation reply and
//! filters and manage the files kept on the server, in the accounts the user
//! opened to them.
//!
//! The rules come from the user's settings in Kastell (see
//! [`kastell_core::mcp`]): each account is off, read-only (the default) or
//! open for drafts and changes. Sending, deleting, event changes and the
//! vacation reply or filters always wait for the user to confirm the request
//! in the Kastell window.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use kastell_core::account::Account;
use kastell_core::compose::{Draft, QuoteTexts, parse_addresses};
use kastell_core::mcp::{Access, Action, REQUEST_TIMEOUT, RequestStatus};
use kastell_core::model::{
    Address, AddressBook, Calendar, Contact, Email, EventDraft, FileNode, Identity, Mailbox, MailboxRole, Repeat,
    default_calendar, file_path, format_addresses, sort_files,
};
use kastell_core::service::Kastell;
use kastell_core::store::{DataKind, ListingEntry};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ContentBlock, Implementation, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod calendar;
mod contacts;
mod files;
mod mail;
mod rules;

/// Most messages a single list or search returns.
const MAX_LIMIT: usize = 100;
const DEFAULT_LIMIT: usize = 25;
/// Largest file read_file returns the text of.
const READ_LIMIT: u64 = 512 * 1024;

/// The MCP server over one Kastell core.
#[derive(Clone)]
pub struct KastellMcp {
    core: Arc<Kastell>,
    confirm_timeout: Duration,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AccountArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListMessagesArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Mailbox id from list_mailboxes, or a role such as "inbox", "sent",
    /// "drafts", "junk", "trash" or "archive". Defaults to the inbox.
    #[serde(default)]
    pub mailbox: Option<String>,
    /// How many conversations, newest first (1 to 100, default 25).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Words to look for in senders, recipients, subjects and bodies.
    pub query: String,
    /// How many results, newest first (1 to 100, default 25).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ThreadArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The thread_id of a message from list_messages or search.
    pub thread_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DraftArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Recipients, comma separated, e.g. "Ada <ada@example.com>, bob@example.com".
    /// For a reply, leave empty to answer the sender.
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub cc: Option<String>,
    #[serde(default)]
    pub bcc: Option<String>,
    /// Subject. For a reply, leave empty to use "Re: " and the original subject.
    #[serde(default)]
    pub subject: Option<String>,
    /// Plain text body. The account's signature is added below it.
    pub body: String,
    /// Message id to reply to; the draft then joins its conversation and
    /// quotes it.
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The draft_id returned by create_draft, or the id of a message in drafts.
    pub draft_id: String,
    /// Minutes the server holds the message back before sending it (1 to
    /// 1440); until then cancel_send can stop it. Only for JMAP accounts.
    #[serde(default)]
    pub delay_minutes: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The thread_id of the conversation.
    pub thread_id: String,
    /// Mailbox id or role the conversation is in, as in list_messages.
    /// Defaults to the inbox.
    #[serde(default)]
    pub mailbox: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EventsArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// First day, as YYYY-MM-DD.
    pub from: String,
    /// Last day (included), as YYYY-MM-DD. Defaults to `from`. At most a
    /// year after `from`.
    #[serde(default)]
    pub to: Option<String>,
    /// Only this calendar: an id from list_calendars.
    #[serde(default)]
    pub calendar: Option<String>,
    /// Only events whose title, place or description contain this text.
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateEventArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    pub title: String,
    /// Local start as YYYY-MM-DDTHH:MM, or YYYY-MM-DD for an all-day event.
    pub start: String,
    /// Local end as YYYY-MM-DDTHH:MM, or the last day YYYY-MM-DD for an
    /// all-day event. Defaults to one hour after the start (or the same day).
    #[serde(default)]
    pub end: Option<String>,
    /// A calendar id from list_calendars; defaults to the account's default
    /// calendar.
    #[serde(default)]
    pub calendar: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// IANA time zone such as "Europe/Berlin"; defaults to the computer's.
    #[serde(default)]
    pub time_zone: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EventArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of an event from list_events.
    pub event_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ContactSearchArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Part of a name, address, company or phone number. Empty lists all.
    #[serde(default)]
    pub query: String,
    /// How many contacts (1 to 100, default 25).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    /// Who shares the calendar with the user; empty for the user's own.
    pub shared_by: String,
    /// Whether events may be added, changed and deleted.
    pub writable: bool,
    /// Whether the user shows the calendar in Kastell.
    pub shown: bool,
    /// Where new events go when no calendar is named.
    pub default: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Calendars {
    pub calendars: Vec<CalendarInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EventInfo {
    pub id: String,
    pub calendar_id: String,
    pub calendar: String,
    pub title: String,
    /// RFC 3339 with offset; for all-day events the date.
    pub start: String,
    /// RFC 3339 with offset; for all-day events the day after the last one.
    pub end: String,
    pub all_day: bool,
    pub location: String,
    pub description: String,
    /// Part of a series that repeats.
    pub recurring: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Events {
    /// Each occurrence in the span, by start.
    pub events: Vec<EventInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactInfo {
    pub id: String,
    pub name: String,
    pub organization: String,
    pub emails: Vec<String>,
    pub phones: Vec<String>,
    /// Who shares the address book the contact is in; empty for the user's own.
    pub shared_by: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Contacts {
    pub contacts: Vec<ContactInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EventCreated {
    pub event_id: String,
    pub calendar: String,
    pub title: String,
    pub start: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AccountInfo {
    pub id: String,
    pub email: String,
    pub name: String,
    /// "read", or "draft" when drafts may be written and sending and
    /// deleting may be requested.
    pub access: String,
    /// False for accounts with only calendars and contacts: the mail tools
    /// do not apply to them.
    pub mail: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Accounts {
    pub accounts: Vec<AccountInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailboxInfo {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub parent_id: Option<String>,
    pub total: u64,
    pub unread: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Mailboxes {
    pub mailboxes: Vec<MailboxInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MessageSummary {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    /// RFC 3339 time the message arrived.
    pub received_at: String,
    pub preview: String,
    pub unread: bool,
    pub flagged: bool,
    pub has_attachment: bool,
    /// Messages in the conversation.
    pub thread_size: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Messages {
    pub messages: Vec<MessageSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FullMessage {
    pub id: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub received_at: String,
    /// Plain text; HTML messages are converted to text.
    pub text: String,
    /// Attachments; read_attachment and save_attachment take their index or name.
    pub attachments: Vec<AttachmentInfo>,
    /// Whether the message was encrypted (Kastell decrypted it for you).
    pub encrypted: bool,
    /// For signed messages: "valid", "untrusted" (S/MIME certificate not
    /// trusted), "unknown key" or "bad". Absent when unsigned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AttachmentInfo {
    /// Position in the message, from 0.
    pub index: usize,
    pub name: String,
    pub media_type: String,
    pub size: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Thread {
    pub thread_id: String,
    /// Oldest first.
    pub messages: Vec<FullMessage>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DraftCreated {
    pub draft_id: String,
    pub to: String,
    pub subject: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFilesArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Folder id from list_files or search_files, or a path such as
    /// "Projects/2026". Defaults to the top folder.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileSearchArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Words to look for in file names and contents.
    pub query: String,
    /// How many results (1 to 100, default 25).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// File id from list_files or search_files, or its path such as
    /// "Projects/2026/plan.txt".
    pub file: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AttachFileArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The draft_id returned by create_draft, or the id of a message in drafts.
    pub draft_id: String,
    /// File id from list_files or search_files, or its path.
    pub file: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FileInfo {
    pub id: String,
    pub name: String,
    /// Where it is, as folder names from the top, e.g. "Projects/2026".
    /// Empty at the top.
    pub folder: String,
    /// "file" or "folder".
    pub kind: String,
    /// Size in bytes; 0 for folders.
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Files {
    pub files: Vec<FileInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FileContent {
    pub file: FileInfo,
    /// The text of the file, when it is text and not too large.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Why there is no text, if there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Done {
    /// What happened, for the user.
    pub result: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Sent {
    /// What happened, for the user.
    pub result: String,
    /// With email_id, what cancel_send needs while the server still holds
    /// the message.
    pub submission_id: String,
    pub email_id: String,
    /// When the server sends it (RFC 3339), for a delayed message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_at: Option<String>,
}

#[tool_router]
impl KastellMcp {
    pub fn new(core: Arc<Kastell>) -> Self {
        Self::with_confirm_timeout(core, REQUEST_TIMEOUT)
    }

    /// How long send and delete wait for the user; shorter in tests.
    pub fn with_confirm_timeout(core: Arc<Kastell>, confirm_timeout: Duration) -> Self {
        let tool_router = Self::tool_router()
            + Self::mail_router()
            + Self::calendar_router()
            + Self::contact_router()
            + Self::rule_router()
            + Self::file_router();
        Self { core, confirm_timeout, tool_router }
    }

    #[tool(
        description = "List the accounts the user opened to assistants in Kastell. Accounts with mail false have only calendars and contacts."
    )]
    async fn list_accounts(&self) -> Result<Json<Accounts>, String> {
        let mut accounts = Vec::new();
        for account in self.core.accounts().map_err(error)? {
            let access = self.core.mcp_access(account.id).map_err(error)?;
            if access.can_read() {
                accounts.push(AccountInfo {
                    id: account.id.to_string(),
                    email: account.email.to_string(),
                    name: account.display_name.clone(),
                    access: access.as_str().to_owned(),
                    mail: account.has_mail(),
                });
            }
        }
        Ok(Json(Accounts { accounts }))
    }

    #[tool(description = "List the mailboxes (folders) of an account with message counts.")]
    async fn list_mailboxes(&self, Parameters(args): Parameters<AccountArgs>) -> Result<Json<Mailboxes>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let mut mailboxes = self.core.sync_mailboxes(&account).await.map_err(error)?;
        mailboxes.sort_by_key(|m| (m.role.as_ref().map_or(u8::MAX, |r| r.sort_rank()), m.sort_order, m.name.clone()));
        Ok(Json(Mailboxes { mailboxes: mailboxes.iter().map(mailbox_info).collect() }))
    }

    #[tool(
        description = "List the newest conversations in a mailbox. Each entry is the latest message of a conversation."
    )]
    async fn list_messages(&self, Parameters(args): Parameters<ListMessagesArgs>) -> Result<Json<Messages>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let mailbox = self.mailbox(&account, args.mailbox.as_deref()).await?;
        let listing = self.core.sync_listing(&account, &mailbox, limit(args.limit)).await.map_err(error)?;
        Ok(Json(Messages { messages: listing.into_iter().map(summary).collect() }))
    }

    #[tool(description = "Search all mailboxes of an account by text, newest first.")]
    async fn search(&self, Parameters(args): Parameters<SearchArgs>) -> Result<Json<Messages>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let query = args.query.trim();
        if query.is_empty() {
            return Err("The search query is empty.".into());
        }
        let found = self.core.search(&account, query, limit(args.limit)).await.map_err(error)?;
        Ok(Json(Messages { messages: found.into_iter().map(summary).collect() }))
    }

    #[tool(description = "Read every message of a conversation as plain text, oldest first.")]
    async fn read_thread(&self, Parameters(args): Parameters<ThreadArgs>) -> Result<Json<Thread>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let emails = self.core.open_thread(&account, &args.thread_id).await.map_err(error)?;
        if emails.is_empty() {
            return Err(format!("There is no conversation {}.", args.thread_id));
        }
        let mut messages = Vec::with_capacity(emails.len());
        for email in &emails {
            messages.push(self.full_message(&account, email).await);
        }
        Ok(Json(Thread { thread_id: args.thread_id, messages }))
    }

    #[tool(description = "Save a new message or a reply in the drafts folder. Needs draft access. \
        Nothing is sent: the user can review the draft in Kastell, or you can ask to send it with send_draft.")]
    async fn create_draft(&self, Parameters(args): Parameters<DraftArgs>) -> Result<Json<DraftCreated>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let identities = self.core.identities(&account).await.map_err(error)?;
        let identity = own_identity(&account, &identities)?;

        let mut draft = match &args.reply_to_message_id {
            Some(id) => {
                let original = self
                    .core
                    .email(&account, id)
                    .await
                    .map_err(error)?
                    .ok_or_else(|| format!("There is no message {id}."))?;
                let date = original.received_at.get(..10).unwrap_or_default().to_owned();
                let texts =
                    QuoteTexts { reply_header: "On {date}, {name} wrote:".into(), forward_header: String::new() };
                Draft::reply(&original, identity, false, &texts, &date)
            }
            None => Draft::new(identity),
        };
        draft.prepend_text(&args.body);
        if let Some(to) = nonempty(&args.to) {
            draft.to = addresses(to)?;
        }
        if let Some(cc) = nonempty(&args.cc) {
            draft.cc = addresses(cc)?;
        }
        if let Some(bcc) = nonempty(&args.bcc) {
            draft.bcc.extend(addresses(bcc)?);
        }
        if let Some(subject) = nonempty(&args.subject) {
            draft.subject = subject.to_owned();
        }
        let draft_id = self.core.save_draft(&account, &draft).await.map_err(error)?;
        Ok(Json(DraftCreated { draft_id, to: format_addresses(&draft.to), subject: draft.subject }))
    }

    #[tool(description = "Ask to send a saved draft, now or after a delay. Needs draft access. The user must \
        confirm in the Kastell window; this waits up to five minutes for the answer.")]
    async fn send_draft(&self, Parameters(args): Parameters<SendArgs>) -> Result<Json<Sent>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let delay = args.delay_minutes.unwrap_or(0);
        if delay > 1440 {
            return Err("Delay sending by at most 1440 minutes (a day).".into());
        }
        if delay > 0 && !account.is_jmap() {
            return Err("Only JMAP accounts can hold a message back on the server.".into());
        }
        let email = self.draft_email(&account, &args.draft_id).await?;
        let identities = self.core.identities(&account).await.map_err(error)?;
        let draft = Draft::from_saved(&email, &identities).ok_or("The account has no sender identity.")?;
        if !draft.has_recipients() {
            return Err("The draft has no recipients.".into());
        }
        let action = Action::Send {
            draft_id: args.draft_id,
            to: draft.recipients().map(|a| a.email.clone()).collect(),
            subject: draft.subject.clone(),
            text: Some(draft.readable_text()),
            attachments: draft.attachments.iter().map(|a| a.name.clone()).collect(),
        };
        self.confirmed(&account, action).await?;
        let sent = self.core.send(&account, &draft, delay * 60).await.map_err(error)?;
        let to = format_addresses(&draft.to);
        let result = match (&sent.send_at, delay) {
            (_, 0) => format!("Sent \"{}\" to {to}.", draft.subject),
            (Some(at), _) => format!("\"{}\" goes to {to} at {at}.", draft.subject),
            (None, _) => format!("\"{}\" goes to {to} in {delay} minutes.", draft.subject),
        };
        Ok(Json(Sent { result, submission_id: sent.submission_id, email_id: sent.email_id, send_at: sent.send_at }))
    }

    #[tool(description = "Ask to move a conversation to the trash (or delete it for good when it is in the \
        trash). Needs draft access. The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn delete_thread(&self, Parameters(args): Parameters<DeleteArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let mailbox = self.mailbox(&account, args.mailbox.as_deref()).await?;
        let emails = self.core.open_thread(&account, &args.thread_id).await.map_err(error)?;
        let in_mailbox: Vec<&Email> = emails.iter().filter(|e| e.is_in(&mailbox)).collect();
        let Some(latest) = in_mailbox.last() else {
            return Err(format!("The conversation {} is not in that mailbox.", args.thread_id));
        };
        let subject = latest.subject.clone().unwrap_or_default();
        let action = Action::Delete { thread_id: args.thread_id.clone(), mailbox_id: mailbox.clone(), subject };
        self.confirmed(&account, action).await?;
        self.core.delete_threads(&account, &[args.thread_id], &mailbox).await.map_err(error)?;
        Ok(Json(Done { result: format!("Deleted {} message(s).", in_mailbox.len()) }))
    }

    #[tool(description = "List the calendars of an account, the user's own and those others share with them.")]
    async fn list_calendars(&self, Parameters(args): Parameters<AccountArgs>) -> Result<Json<Calendars>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let calendars = self.calendars(&account).await?;
        let default = default_calendar(&own(&calendars)).map(|c| c.id.clone());
        let calendars = calendars
            .iter()
            .map(|c| CalendarInfo {
                id: owned_key(&c.owner, &c.id),
                name: c.name.clone(),
                shared_by: c.owner_name.clone(),
                writable: c.may_write(),
                shown: c.shows_events(),
                default: c.owner.is_empty() && default.as_deref() == Some(c.id.as_str()),
            })
            .collect();
        Ok(Json(Calendars { calendars }))
    }

    #[tool(description = "List the events between two days, recurring ones once per occurrence, by start. \
        Calendars the user switched off in Kastell are left out unless named.")]
    async fn list_events(&self, Parameters(args): Parameters<EventsArgs>) -> Result<Json<Events>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let first = day(&args.from)?;
        let last = args.to.as_deref().map(day).transpose()?.unwrap_or(first);
        if last < first {
            return Err("The last day is before the first one.".into());
        }
        if first.checked_add(366.days()).is_ok_and(|limit| last > limit) {
            return Err("Ask for at most a year at a time.".into());
        }
        let calendars = self.calendars(&account).await?;
        let wanted = nonempty(&args.calendar);
        if let Some(key) = wanted
            && !calendars.iter().any(|c| owned_key(&c.owner, &c.id) == key)
        {
            return Err(format!("There is no calendar {key}. Use list_calendars."));
        }
        let query = args.query.as_deref().unwrap_or_default().trim().to_lowercase();
        let zone = TimeZone::system();
        let start_of =
            |date: Date| date.to_zoned_datetime(zone.clone()).map(|z| z.timestamp()).map_err(|e| e.to_string());
        let (from, to) = (start_of(first)?, start_of(last.tomorrow().map_err(|e| e.to_string())?)?);
        let mut events = Vec::new();
        for event in self.core.cached_events(account.id).map_err(error)? {
            let key = owned_key(&event.owner, &event.calendar_id());
            let calendar = calendars.iter().find(|c| owned_key(&c.owner, &c.id) == key);
            match wanted {
                Some(wanted) if wanted != key => continue,
                None if calendar.is_some_and(|c| !c.shows_events()) => continue,
                _ => {}
            }
            let (title, location, description) = (event.title(), event.location(), event.description_text());
            let text = format!("{title}\n{location}\n{description}").to_lowercase();
            if !query.is_empty() && !text.contains(&query) {
                continue;
            }
            let recurring = event.repeat() != Repeat::Never;
            for occurrence in event.occurrences(from, to, &zone) {
                events.push((
                    occurrence.start,
                    EventInfo {
                        id: owned_key(&event.owner, &event.id),
                        calendar_id: key.clone(),
                        calendar: calendar.map(|c| c.name.clone()).unwrap_or_default(),
                        title: title.clone(),
                        start: moment(occurrence.start, occurrence.all_day, &zone),
                        end: moment(occurrence.end, occurrence.all_day, &zone),
                        all_day: occurrence.all_day,
                        location: location.clone(),
                        description: description.clone(),
                        recurring,
                    },
                ));
            }
        }
        events.sort_by_key(|(start, _)| *start);
        Ok(Json(Events { events: events.into_iter().map(|(_, e)| e).collect() }))
    }

    #[tool(description = "Find contacts of an account by name, address, company or phone number.")]
    async fn search_contacts(&self, Parameters(args): Parameters<ContactSearchArgs>) -> Result<Json<Contacts>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        self.core.sync_contacts(&account).await.map_err(error)?;
        let books = self.core.cached_address_books(account.id).map_err(error)?;
        let query = args.query.trim();
        let contacts = self
            .core
            .cached_contacts(account.id)
            .map_err(error)?
            .iter()
            .filter(|c| query.is_empty() || c.matches(query))
            .take(limit(args.limit))
            .map(|c| contact_info(c, &books))
            .collect();
        Ok(Json(Contacts { contacts }))
    }

    #[tool(description = "Ask to add an event to a calendar. Needs draft access. The user must confirm in the \
        Kastell window; this waits up to five minutes. Invites nobody.")]
    async fn create_event(&self, Parameters(args): Parameters<CreateEventArgs>) -> Result<Json<EventCreated>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let title = args.title.trim().to_owned();
        if title.is_empty() {
            return Err("The event needs a title.".into());
        }
        let calendars = self.calendars(&account).await?;
        let calendar = match nonempty(&args.calendar) {
            Some(key) => calendars
                .iter()
                .find(|c| owned_key(&c.owner, &c.id) == key)
                .ok_or_else(|| format!("There is no calendar {key}. Use list_calendars."))?,
            None => {
                let own = own(&calendars);
                let id =
                    default_calendar(&own).map(|c| c.id.clone()).ok_or("The account has no calendar to add to.")?;
                calendars.iter().find(|c| c.owner.is_empty() && c.id == id).ok_or("The default calendar is gone.")?
            }
        };
        if !calendar.may_write() {
            return Err(format!("The calendar {} is shared for viewing only.", calendar.name));
        }
        let (all_day, start) = when(&args.start)?;
        let end = match nonempty(&args.end) {
            Some(text) => {
                let (end_all_day, end) = when(text)?;
                if end_all_day != all_day {
                    return Err("Start and end must both be days, or both times.".into());
                }
                end
            }
            None if all_day => start,
            None => start.checked_add(1.hour()).map_err(|e| e.to_string())?,
        };
        if end < start || (!all_day && end == start) {
            return Err("The event ends before it starts.".into());
        }
        let time_zone = match nonempty(&args.time_zone) {
            Some(name) => {
                TimeZone::get(name).map_err(|_| format!("Unknown time zone {name}."))?;
                Some(name.to_owned())
            }
            None => TimeZone::system().iana_name().map(str::to_owned),
        };
        let draft = EventDraft {
            title: title.clone(),
            calendar_id: calendar.id.clone(),
            all_day,
            start,
            end,
            time_zone: if all_day { None } else { time_zone },
            location: args.location.unwrap_or_default().trim().to_owned(),
            description: args.description.unwrap_or_default().trim().to_owned(),
            description_html: None,
            repeat: Repeat::Never,
        };
        let shown = if all_day { start.date().to_string() } else { start.strftime("%Y-%m-%d %H:%M").to_string() };
        let action = Action::CreateEvent { calendar: calendar.name.clone(), title: title.clone(), when: shown.clone() };
        self.confirmed(&account, action).await?;
        let event = self.core.save_event_in(&account, &calendar.owner, None, &draft).await.map_err(error)?;
        Ok(Json(EventCreated {
            event_id: owned_key(&event.owner, &event.id),
            calendar: calendar.name.clone(),
            title,
            start: shown,
        }))
    }

    #[tool(description = "Ask to delete an event; for a recurring one, the whole series. Needs draft access. \
        The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn delete_event(&self, Parameters(args): Parameters<EventArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let calendars = self.calendars(&account).await?;
        let (owner, id) = split_key(args.event_id.trim());
        let event = self
            .core
            .cached_events(account.id)
            .map_err(error)?
            .into_iter()
            .find(|e| e.owner == owner && e.id == id)
            .ok_or_else(|| format!("There is no event {}. Use list_events.", args.event_id))?;
        let key = owned_key(&event.owner, &event.calendar_id());
        if calendars.iter().find(|c| owned_key(&c.owner, &c.id) == key).is_some_and(|c| !c.may_write()) {
            return Err("The event is in a calendar shared for viewing only.".into());
        }
        let title = event.title();
        let shown = event
            .local_start()
            .map(|s| if event.is_all_day() { s.date().to_string() } else { s.strftime("%Y-%m-%d %H:%M").to_string() })
            .unwrap_or_default();
        let action = Action::DeleteEvent { event_id: args.event_id.clone(), title: title.clone(), when: shown };
        self.confirmed(&account, action).await?;
        self.core.delete_event_in(&account, owner, id).await.map_err(error)?;
        Ok(Json(Done { result: format!("Deleted the event \"{title}\".") }))
    }

    #[tool(description = "List the files and folders in a folder of the account's file storage on the server, \
        folders first. Not every account has one.")]
    async fn list_files(&self, Parameters(args): Parameters<ListFilesArgs>) -> Result<Json<Files>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let files = self.files(&account).await?;
        let folder = match nonempty(&args.folder) {
            Some(key) => {
                let node = find_file(&files, key)?;
                if !node.is_folder() {
                    return Err(format!("{key} is a file, not a folder. Use read_file."));
                }
                Some(node.id.clone())
            }
            None => None,
        };
        let mut listed: Vec<FileNode> = files.iter().filter(|f| f.parent_id == folder).cloned().collect();
        sort_files(&mut listed);
        Ok(Json(Files { files: listed.iter().map(|f| file_info(&files, f)).collect() }))
    }

    #[tool(description = "Search the account's file storage by name and content. The server looks into the \
        files, so words from inside documents are found too.")]
    async fn search_files(&self, Parameters(args): Parameters<FileSearchArgs>) -> Result<Json<Files>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let files = self.files(&account).await?;
        let found = self.core.search_files(&account, &args.query, limit(args.limit)).await.map_err(error)?;
        Ok(Json(Files { files: found.iter().map(|f| file_info(&files, f)).collect() }))
    }

    #[tool(description = "Read a file of the account's file storage. Text files up to 512 KB come back as \
        text; for other files only what is known about them.")]
    async fn read_file(&self, Parameters(args): Parameters<FileArgs>) -> Result<Json<FileContent>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let files = self.files(&account).await?;
        let file = find_file(&files, &args.file)?;
        let info = file_info(&files, file);
        if file.is_folder() {
            return Err(format!("{} is a folder. Use list_files.", args.file));
        }
        if file.size > READ_LIMIT {
            let note = format!("The file has {} bytes, more than read_file returns.", file.size);
            return Ok(Json(FileContent { file: info, text: None, note: Some(note) }));
        }
        if !maybe_text(file.media_type()) {
            let note = format!("The file is not text ({}).", file.media_type());
            return Ok(Json(FileContent { file: info, text: None, note: Some(note) }));
        }
        let bytes = self.core.file_content(&account, file).await.map_err(error)?;
        Ok(Json(match String::from_utf8(bytes) {
            Ok(text) => FileContent { file: info, text: Some(text), note: None },
            Err(_) => FileContent { file: info, text: None, note: Some("The file is not UTF-8 text.".into()) },
        }))
    }

    #[tool(description = "Attach a file of the account's file storage to a saved draft. Needs draft access. \
        The file is not downloaded; the draft gets a new draft_id.")]
    async fn attach_file(&self, Parameters(args): Parameters<AttachFileArgs>) -> Result<Json<DraftCreated>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let files = self.files(&account).await?;
        let file = find_file(&files, &args.file)?;
        if file.is_folder() {
            return Err(format!("{} is a folder; only files can be attached.", args.file));
        }
        let attachment = self.core.file_as_attachment(file).map_err(error)?;
        let email = self.draft_email(&account, &args.draft_id).await?;
        let identities = self.core.identities(&account).await.map_err(error)?;
        let mut draft = Draft::from_saved(&email, &identities).ok_or("The account has no sender identity.")?;
        draft.attachments.push(attachment);
        let draft_id = self.core.save_draft(&account, &draft).await.map_err(error)?;
        Ok(Json(DraftCreated { draft_id, to: format_addresses(&draft.to), subject: draft.subject }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KastellMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("kastell", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Kastell gives access to the user's email accounts, calendars, contacts and the files some \
                 accounts keep on their server. Start with list_accounts. Reading is always allowed for \
                 listed accounts. Every change (drafts, marking, moving, folders, contacts, files) needs \
                 draft access. Sending, deleting, discarding drafts, adding, changing or answering events \
                 and changing the vacation reply or filters also need the user's confirmation in the \
                 Kastell window.",
            )
    }

    /// Like the generated one, but says when a list may be incomplete.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let mut response = self.tool_router.call(ToolCallContext::new(self, request, context)).await?;
        let unreadable = self.core.unreadable().borrow().clone();
        if !unreadable.is_empty()
            && let CallToolResponse::Complete(result) = &mut response
        {
            result.content.push(ContentBlock::text(incomplete(&unreadable)));
        }
        Ok(response)
    }
}

/// Tells the assistant that something is missing, so that it does not
/// report as gone what is only unreadable.
fn incomplete(kinds: &BTreeSet<DataKind>) -> String {
    let names: Vec<&str> = kinds
        .iter()
        .map(|kind| match kind {
            DataKind::Accounts => "accounts",
            DataKind::Drafts => "drafts",
            DataKind::Requests => "requests",
            DataKind::Certificates => "certificates",
            DataKind::Snoozed => "times of snoozed messages",
            DataKind::Folders => "mailboxes",
            DataKind::Messages => "messages",
            DataKind::Contacts => "contacts and address books",
            DataKind::Calendars => "calendars and events",
            DataKind::Files => "files",
        })
        .collect();
    format!(
        "Note: Kastell cannot read some entries of its database, so results may be incomplete. Affected: {}. \
         Do not tell the user that such an entry does not exist; opening Kastell shows more.",
        names.join(", ")
    )
}

impl KastellMcp {
    /// Finds an account by id or address and checks that it is open far enough.
    fn account(&self, key: &str, needed: Access) -> Result<(Account, Access), String> {
        let key = key.trim();
        let account = self
            .core
            .accounts()
            .map_err(error)?
            .into_iter()
            .find(|a| a.id.to_string() == key || a.email.to_string().eq_ignore_ascii_case(key))
            .ok_or_else(|| format!("There is no account {key}. Use list_accounts."))?;
        let access = self.core.mcp_access(account.id).map_err(error)?;
        if !access.can_read() {
            // Off accounts look the same as missing ones.
            return Err(format!("There is no account {key}. Use list_accounts."));
        }
        if needed.can_write() && !access.can_write() {
            return Err(format!(
                "The account {} is read-only for assistants. The user can allow drafts in Kastell's account settings.",
                account.email
            ));
        }
        Ok((account, access))
    }

    /// A mailbox id from an id or a role name; the inbox by default.
    async fn mailbox(&self, account: &Account, key: Option<&str>) -> Result<String, String> {
        let key = key.map(str::trim).filter(|k| !k.is_empty()).unwrap_or("inbox");
        let mut mailboxes = self.core.cached_mailboxes(account.id).map_err(error)?;
        if !mailboxes.iter().any(|m| matches(m, key)) {
            mailboxes = self.core.sync_mailboxes(account).await.map_err(error)?;
        }
        mailboxes
            .iter()
            .find(|m| matches(m, key))
            .map(|m| m.id.clone())
            .ok_or_else(|| format!("There is no mailbox {key}. Use list_mailboxes."))
    }

    /// The account's calendars, brought up to date with the server.
    async fn calendars(&self, account: &Account) -> Result<Vec<Calendar>, String> {
        self.core.sync_calendars(account).await.map_err(error)?;
        self.core.cached_calendars(account.id).map_err(error)
    }

    /// The account's files and folders, brought up to date with the server.
    async fn files(&self, account: &Account) -> Result<Vec<FileNode>, String> {
        if !self.core.has_files(account).await.map_err(error)? {
            return Err(format!("The account {} keeps no files on its server.", account.email));
        }
        self.core.sync_files(account).await.map_err(error)?;
        self.core.cached_files(account.id).map_err(error)
    }

    /// A saved draft of the account.
    async fn draft_email(&self, account: &Account, id: &str) -> Result<Email, String> {
        let drafts = self.core.mailbox_with_role(account, MailboxRole::Drafts).await.map_err(error)?;
        let draft = self
            .core
            .email(account, id)
            .await
            .map_err(error)?
            .filter(|e| e.is_in(&drafts))
            .ok_or_else(|| format!("There is no draft {id}."))?;
        // It would go out, or be saved again, without its text.
        if kastell_core::crypto::hides_content(&draft) {
            return Err("This draft is encrypted. The user can finish it in Kastell.".into());
        }
        Ok(draft)
    }

    /// A message of the account by id.
    async fn message(&self, account: &Account, id: &str) -> Result<Email, String> {
        self.core.email(account, id.trim()).await.map_err(error)?.ok_or_else(|| format!("There is no message {id}."))
    }

    /// A message for an assistant, decrypted and with its signature checked
    /// when it is protected. Decrypted content is not stored.
    async fn full_message(&self, account: &Account, email: &Email) -> FullMessage {
        let mut message = full_message(email);
        match self.core.open_protected(account, email).await {
            Ok(None) => {}
            Ok(Some(opened)) => {
                message.encrypted = opened.encrypted;
                message.signature = signature(&opened.signature);
                if let Some(subject) = opened.subject {
                    message.subject = subject;
                }
                message.text = opened
                    .text
                    .or_else(|| opened.html.map(|html| kastell_core::html::to_text(&html)))
                    .unwrap_or_default();
                message.attachments = opened
                    .attachments
                    .iter()
                    .enumerate()
                    .map(|(index, a)| AttachmentInfo {
                        index,
                        name: a.name.clone(),
                        media_type: a.media_type.clone(),
                        size: a.data.len() as u64,
                    })
                    .collect();
            }
            Err(e) => {
                message.encrypted = kastell_core::crypto::looks_protected(email);
                message.text = format!("[Kastell could not open this protected message: {e}]");
            }
        }
        message
    }

    /// Asks the user and turns anything but approval into an error.
    async fn confirmed(&self, account: &Account, action: Action) -> Result<(), String> {
        match self.core.confirm(account.id, action, self.confirm_timeout).await.map_err(error)? {
            RequestStatus::Approved => Ok(()),
            RequestStatus::Denied => Err("The user declined this in Kastell.".into()),
            RequestStatus::Expired | RequestStatus::Pending => {
                Err("Nobody confirmed this in Kastell in time. Is the Kastell window open?".into())
            }
        }
    }
}

fn matches(mailbox: &Mailbox, key: &str) -> bool {
    mailbox.id == key || role_name(mailbox.role.as_ref()).is_some_and(|r| r.eq_ignore_ascii_case(key))
}

fn role_name(role: Option<&MailboxRole>) -> Option<String> {
    let value = serde_json::to_value(role?).ok()?;
    value.as_str().map(str::to_owned)
}

fn mailbox_info(mailbox: &Mailbox) -> MailboxInfo {
    MailboxInfo {
        id: mailbox.id.clone(),
        name: mailbox.name.clone(),
        role: role_name(mailbox.role.as_ref()),
        parent_id: mailbox.parent_id.clone(),
        total: mailbox.total_emails,
        unread: mailbox.unread_emails,
    }
}

fn summary(entry: ListingEntry) -> MessageSummary {
    let email = entry.email;
    MessageSummary {
        from: list(&email.from),
        to: list(&email.to),
        subject: email.subject.clone().unwrap_or_default(),
        unread: email.is_unread(),
        flagged: email.is_flagged(),
        has_attachment: email.has_attachment,
        thread_size: entry.thread_size,
        id: email.id,
        thread_id: email.thread_id,
        received_at: email.received_at,
        preview: email.preview,
    }
}

fn full_message(email: &Email) -> FullMessage {
    let text = email
        .text()
        .or_else(|| email.html().map(|html| kastell_core::html::to_text(&html)))
        .unwrap_or_else(|| email.preview.clone());
    FullMessage {
        id: email.id.clone(),
        from: list(&email.from),
        to: list(&email.to),
        cc: list(&email.cc),
        subject: email.subject.clone().unwrap_or_default(),
        received_at: email.received_at.clone(),
        text,
        attachments: email
            .attachments
            .iter()
            .enumerate()
            .map(|(index, part)| AttachmentInfo {
                index,
                name: part.name.clone().unwrap_or_else(|| "attachment".into()),
                media_type: part.media_type.clone(),
                size: part.size,
            })
            .collect(),
        encrypted: false,
        signature: None,
    }
}

fn signature(status: &kastell_core::crypto::SignatureStatus) -> Option<String> {
    use kastell_core::crypto::SignatureStatus;
    let emails =
        |emails: &[String]| if emails.is_empty() { String::new() } else { format!(" ({})", emails.join(", ")) };
    match status {
        SignatureStatus::Unsigned => None,
        SignatureStatus::Valid { emails: e, .. } => Some(format!("valid{}", emails(e))),
        SignatureStatus::Unverified { emails: e, .. } => {
            Some(format!("valid, but nobody checked that the key belongs to the sender{}", emails(e)))
        }
        SignatureStatus::ChangedKey { emails: e, .. } => {
            Some(format!("made with a different key than the one known for the sender{}", emails(e)))
        }
        SignatureStatus::RevokedKey { emails: e, .. } => {
            Some(format!("made with a key its owner has revoked; someone else may have made it{}", emails(e)))
        }
        SignatureStatus::OtherSigner { emails: e, .. } => {
            Some(format!("made by someone other than the sender{}", emails(e)))
        }
        SignatureStatus::Untrusted { emails: e, .. } => Some(format!("untrusted{}", emails(e))),
        SignatureStatus::UnknownKey { .. } => Some("unknown key".into()),
        SignatureStatus::Bad => Some("bad".into()),
    }
}

/// The identity whose address is the account's, else the first.
fn own_identity<'a>(account: &Account, identities: &'a [Identity]) -> Result<&'a Identity, String> {
    let own = account.email.to_string().to_ascii_lowercase();
    identities
        .iter()
        .find(|i| i.email.to_ascii_lowercase() == own)
        .or_else(|| identities.first())
        .ok_or_else(|| "The account has no sender identity.".to_owned())
}

/// A file or folder by id, or by its path from the top ("a/b/c.txt").
fn find_file<'a>(files: &'a [FileNode], key: &str) -> Result<&'a FileNode, String> {
    let key = key.trim();
    if let Some(file) = files.iter().find(|f| f.id == key) {
        return Ok(file);
    }
    let mut parent: Option<&str> = None;
    let mut found = None;
    for name in key.split('/').map(str::trim).filter(|n| !n.is_empty()) {
        let node = files
            .iter()
            .find(|f| f.parent_id.as_deref() == parent && f.name == name)
            .or_else(|| files.iter().find(|f| f.parent_id.as_deref() == parent && f.name.eq_ignore_ascii_case(name)))
            .ok_or_else(|| format!("There is no file or folder {key}. Use list_files or search_files."))?;
        parent = Some(&node.id);
        found = Some(node);
    }
    found.ok_or_else(|| format!("There is no file or folder {key}. Use list_files or search_files."))
}

fn file_info(files: &[FileNode], file: &FileNode) -> FileInfo {
    let folder = file
        .parent_id
        .as_deref()
        .map(|parent| file_path(files, parent).iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join("/"))
        .unwrap_or_default();
    FileInfo {
        id: file.id.clone(),
        name: file.name.clone(),
        folder,
        kind: if file.is_folder() { "folder" } else { "file" }.into(),
        size: file.size,
        media_type: (!file.is_folder()).then(|| file.media_type().to_owned()),
        modified: file.modified.clone(),
    }
}

/// Whether a file of this type may hold text worth reading.
fn maybe_text(media_type: &str) -> bool {
    let media_type = media_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    media_type.starts_with("text/")
        || media_type.ends_with("+json")
        || media_type.ends_with("+xml")
        || matches!(
            media_type.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-yaml"
                | "application/yaml"
                | "application/toml"
                | "application/sql"
                | "application/x-sh"
                | "application/octet-stream"
        )
}

fn list(addresses: &Option<Vec<Address>>) -> String {
    format_addresses(addresses.as_deref().unwrap_or_default())
}

fn limit(requested: Option<usize>) -> usize {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

fn nonempty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

fn addresses(input: &str) -> Result<Vec<Address>, String> {
    parse_addresses(input).map_err(|bad| format!("Invalid email address: {}", bad.join(", ")))
}

fn error(error: kastell_core::Error) -> String {
    error.to_string()
}

/// How tools name calendars, events and contacts: the id, after the
/// owner's for those someone shares with the user (ids repeat across owners).
fn owned_key(owner: &str, id: &str) -> String {
    if owner.is_empty() { id.to_owned() } else { format!("{owner}/{id}") }
}

fn split_key(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or(("", key))
}

fn own(calendars: &[Calendar]) -> Vec<Calendar> {
    calendars.iter().filter(|c| c.owner.is_empty() && c.is_subscribed).cloned().collect()
}

fn day(text: &str) -> Result<Date, String> {
    let text = text.trim();
    if text.len() != 10 {
        return Err(format!("{text} is not a day like 2027-01-31."));
    }
    text.parse().map_err(|_| format!("{text} is not a day like 2027-01-31."))
}

/// A start or end: a day (all day) or a local date and time.
fn when(text: &str) -> Result<(bool, DateTime), String> {
    let text = text.trim();
    // A date-time also reads as a date, so only plain days count as all day.
    if text.len() == 10
        && let Ok(date) = text.parse::<Date>()
    {
        return Ok((true, date.to_datetime(jiff::civil::Time::midnight())));
    }
    text.parse::<DateTime>()
        .map(|t| (false, t))
        .map_err(|_| format!("{text} is not like 2027-01-31T09:30 or 2027-01-31."))
}

/// A moment as RFC 3339 in `zone`, or only the date for all-day events.
fn moment(at: Timestamp, all_day: bool, zone: &TimeZone) -> String {
    let local = at.to_zoned_datetime(zone.clone());
    if all_day { local.date().to_string() } else { local.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string() }
}

fn contact_info(contact: &Contact, books: &[AddressBook]) -> ContactInfo {
    let shared_by = books
        .iter()
        .find(|b| b.owner == contact.owner && !b.owner.is_empty())
        .map(|b| b.owner_name.clone())
        .unwrap_or_default();
    ContactInfo {
        id: owned_key(&contact.owner, &contact.id),
        name: contact.display_name(),
        organization: contact.organization().unwrap_or_default(),
        emails: contact.emails().into_iter().map(|e| e.address).collect(),
        phones: contact.phones().into_iter().map(|p| p.number).collect(),
        shared_by,
    }
}
