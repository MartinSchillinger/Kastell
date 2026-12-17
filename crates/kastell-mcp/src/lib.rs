//! Kastell's MCP server: lets AI assistants such as Claude read mail,
//! search, and write drafts in the accounts the user opened to them.
//!
//! The rules come from the user's settings in Kastell (see
//! [`kastell_core::mcp`]): each account is off, read-only (the default) or
//! open for drafts. Sending and deleting always wait for the user to
//! confirm the request in the Kastell window.

use std::sync::Arc;
use std::time::Duration;

use kastell_core::account::Account;
use kastell_core::compose::{Draft, QuoteTexts, parse_addresses};
use kastell_core::jmap::{Address, Email, Mailbox, MailboxRole, format_addresses};
use kastell_core::mcp::{Access, Action, REQUEST_TIMEOUT, RequestStatus};
use kastell_core::service::Kastell;
use kastell_core::store::ListingEntry;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Most messages a single list or search returns.
const MAX_LIMIT: usize = 100;
const DEFAULT_LIMIT: usize = 25;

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

#[derive(Debug, Serialize, JsonSchema)]
pub struct AccountInfo {
    pub id: String,
    pub email: String,
    pub name: String,
    /// "read", or "draft" when drafts may be written and sending and
    /// deleting may be requested.
    pub access: String,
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
    /// File names of attachments.
    pub attachments: Vec<String>,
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

#[derive(Debug, Serialize, JsonSchema)]
pub struct Done {
    /// What happened, for the user.
    pub result: String,
}

#[tool_router]
impl KastellMcp {
    pub fn new(core: Arc<Kastell>) -> Self {
        Self::with_confirm_timeout(core, REQUEST_TIMEOUT)
    }

    /// How long send and delete wait for the user; shorter in tests.
    pub fn with_confirm_timeout(core: Arc<Kastell>, confirm_timeout: Duration) -> Self {
        Self { core, confirm_timeout, tool_router: Self::tool_router() }
    }

    #[tool(description = "List the mail accounts the user opened to assistants in Kastell.")]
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
        Ok(Json(Thread { thread_id: args.thread_id, messages: emails.iter().map(full_message).collect() }))
    }

    #[tool(description = "Save a new message or a reply in the drafts folder. Needs draft access. \
        Nothing is sent: the user can review the draft in Kastell, or you can ask to send it with send_draft.")]
    async fn create_draft(&self, Parameters(args): Parameters<DraftArgs>) -> Result<Json<DraftCreated>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let identities = self.core.identities(&account).await.map_err(error)?;
        let own = account.email.to_string().to_ascii_lowercase();
        let identity = identities
            .iter()
            .find(|i| i.email.to_ascii_lowercase() == own)
            .or_else(|| identities.first())
            .ok_or("The account has no sender identity.")?;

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
        draft.body = format!("{}{}", args.body.trim_end(), draft.body);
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

    #[tool(description = "Ask to send a saved draft. Needs draft access. The user must confirm in the Kastell \
        window; this waits up to five minutes for the answer.")]
    async fn send_draft(&self, Parameters(args): Parameters<SendArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let drafts = self.core.mailbox_with_role(&account, MailboxRole::Drafts).await.map_err(error)?;
        let email = self
            .core
            .email(&account, &args.draft_id)
            .await
            .map_err(error)?
            .filter(|e| e.is_in(&drafts))
            .ok_or_else(|| format!("There is no draft {}.", args.draft_id))?;
        let identities = self.core.identities(&account).await.map_err(error)?;
        let draft = Draft::from_saved(&email, &identities).ok_or("The account has no sender identity.")?;
        if !draft.has_recipients() {
            return Err("The draft has no recipients.".into());
        }
        let action = Action::Send {
            draft_id: args.draft_id,
            to: draft.recipients().map(|a| a.email.clone()).collect(),
            subject: draft.subject.clone(),
        };
        self.confirmed(&account, action).await?;
        self.core.send(&account, &draft, 0).await.map_err(error)?;
        Ok(Json(Done { result: format!("Sent \"{}\" to {}.", draft.subject, format_addresses(&draft.to)) }))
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
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KastellMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("kastell", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Kastell gives access to the user's email accounts. Start with list_accounts. \
                 Reading is always allowed for listed accounts. Drafts need draft access. \
                 Sending and deleting need draft access and the user's confirmation in the Kastell window.",
            )
    }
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
        attachments: email.attachments.iter().filter_map(|a| a.name.clone()).collect(),
    }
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
