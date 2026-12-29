use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

use std::collections::{BTreeMap, BTreeSet};

use super::{Email, EmailPage, Mailbox, Session, Thread, capability, mailbox::sort_for_display};
use crate::backend::MailboxMove;
use crate::http::{HttpClient, LARGE, SMALL, read_within};
use crate::{Error, Result};

/// Email properties fetched for list entries.
const SUMMARY_PROPERTIES: &[&str] = &[
    "id",
    "blobId",
    "threadId",
    "mailboxIds",
    "keywords",
    "size",
    "receivedAt",
    "sentAt",
    "messageId",
    "inReplyTo",
    "references",
    "from",
    "to",
    "cc",
    "replyTo",
    "subject",
    "preview",
    "hasAttachment",
];

/// Additional properties fetched when a message is opened.
const BODY_PROPERTIES: &[&str] = &[
    "bcc",
    "textBody",
    "htmlBody",
    "attachments",
    "bodyValues",
    "header:Autocrypt:asText",
    "header:Disposition-Notification-To:asAddresses",
    "header:Return-Path:asRaw",
];

/// Credentials sent with every JMAP request.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Basic { username: String, password: String },
    Bearer(String),
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print secrets.
        match self {
            Self::Basic { username, .. } => f.debug_struct("Basic").field("username", username).finish_non_exhaustive(),
            Self::Bearer(_) => f.write_str("Bearer(..)"),
        }
    }
}

/// Checks that credentials may go to `url`: only over TLS, except to the
/// same machine (test servers, local proxies).
pub(crate) fn require_secure(url: &Url) -> Result<()> {
    let local = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if matches!(url.scheme(), "https" | "wss") || (local && matches!(url.scheme(), "http" | "ws")) {
        Ok(())
    } else {
        Err(Error::Insecure(url.host_str().unwrap_or_default().to_owned()))
    }
}

impl Credentials {
    pub(crate) fn apply(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            Self::Basic { username, password } => request.basic_auth(username, Some(password)),
            Self::Bearer(token) => request.bearer_auth(token),
        }
    }
}

/// One method call inside a JMAP request: `[name, arguments, callId]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodCall(pub String, pub Value, pub String);

/// One method response: `[name, arguments, callId]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodResponse(pub String, pub Value, pub String);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    using: &'a [&'a str],
    method_calls: &'a [MethodCall],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    method_responses: Vec<MethodResponse>,
    #[serde(default)]
    session_state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GetResponse<T> {
    #[serde(default = "Vec::new")]
    pub(super) list: Vec<T>,
    #[serde(default)]
    pub(super) state: String,
}

/// Changes to emails since a known state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailChanges {
    pub new_state: String,
    pub has_more: bool,
    /// Created and updated emails, as summaries.
    pub changed: Vec<Email>,
    /// The ids of the created ones among them.
    pub created: Vec<String>,
    pub destroyed: Vec<String>,
}

/// An authenticated connection to one JMAP server.
#[derive(Debug, Clone)]
pub struct JmapClient {
    http: HttpClient,
    credentials: Credentials,
    session: Session,
    api_url: Url,
    /// The JMAP account calendar and contact calls go to instead of the
    /// primary one, for what other users share (see [`JmapClient::owned_by`]).
    pub(crate) shared_owner: Option<String>,
    /// Set once a response reports a newer session, for example after
    /// someone shared a calendar with the user; shared by every clone.
    stale: Arc<AtomicBool>,
}

impl JmapClient {
    /// Fetches the session resource and checks that the credentials work.
    pub async fn connect(http: impl Into<HttpClient>, session_url: &Url, credentials: Credentials) -> Result<Self> {
        let http = http.into();
        let session = fetch_session(&http, session_url, Some(&credentials)).await?;
        if !session.is_authenticated() {
            return Err(Error::Unauthorized);
        }
        let api_url = resolve_server_url(session_url, &session.api_url)?;
        Ok(Self { http, credentials, session, api_url, shared_owner: None, stale: Arc::default() })
    }

    /// Whether the server's session changed since this client fetched it
    /// (new accounts shared with the user, for example): connect again.
    pub fn session_is_stale(&self) -> bool {
        self.stale.load(Ordering::Relaxed)
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub(super) fn http(&self) -> &HttpClient {
        &self.http
    }

    pub(super) fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// Resolves a URL announced in the session.
    pub(super) fn resolve(&self, announced: &str) -> Result<Url> {
        resolve_server_url(&self.api_url, announced)
    }

    /// The upload URL of the session for an account (RFC 8620, section 6.1).
    pub(super) fn upload_url(&self, account_id: &str) -> Result<Url> {
        let template = self.session.upload_url.replace("{accountId}", account_id);
        resolve_server_url(&self.api_url, &template)
    }

    /// The download URL of the session for a blob (RFC 8620, section 6.2).
    pub(super) fn download_url(&self, account_id: &str, blob_id: &str, media_type: &str, name: &str) -> Result<Url> {
        let encode =
            |value: &str| percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string();
        let template = self
            .session
            .download_url
            .replace("{accountId}", &encode(account_id))
            .replace("{blobId}", &encode(blob_id))
            .replace("{type}", &encode(media_type))
            .replace("{name}", &encode(name));
        resolve_server_url(&self.api_url, &template)
    }

    /// Sends a batch of method calls and returns their responses in order.
    ///
    /// A method-level `error` response is turned into [`Error::Jmap`].
    pub async fn call(&self, using: &[&str], calls: &[MethodCall]) -> Result<Vec<MethodResponse>> {
        let body = Request { using, method_calls: calls };
        let response =
            send_with_retry(|| self.credentials.apply(self.http.post(self.api_url.clone()).json(&body))).await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            // RFC 8620 section 3.6.1: request-level errors are problem details.
            let url = response.url().to_string();
            let body: Value = read_within(response, SMALL).await?.json().await.unwrap_or(Value::Null);
            return match body.get("type").and_then(Value::as_str) {
                Some(kind) => Err(Error::Jmap {
                    kind: kind.to_owned(),
                    description: body["detail"].as_str().unwrap_or_default().to_owned(),
                }),
                None => Err(Error::from_status(status.as_u16(), url)),
            };
        }
        let response: Response = read_within(response, LARGE).await?.json().await?;
        if !response.session_state.is_empty()
            && !self.session.state.is_empty()
            && response.session_state != self.session.state
        {
            self.stale.store(true, Ordering::Relaxed);
        }
        for MethodResponse(name, args, _) in &response.method_responses {
            if name == "error" {
                return Err(Error::Jmap {
                    kind: args["type"].as_str().unwrap_or("unknown").to_owned(),
                    description: args["description"].as_str().unwrap_or_default().to_owned(),
                });
            }
        }
        Ok(response.method_responses)
    }

    /// Calls a single `Foo/get` method and returns the `list`.
    pub(super) async fn get_all<T: DeserializeOwned>(
        &self,
        using: &[&str],
        method: &str,
        account_id: &str,
    ) -> Result<Vec<T>> {
        let call = MethodCall(method.to_owned(), json!({ "accountId": account_id, "ids": null }), "0".into());
        let mut responses = self.call(using, &[call]).await?;
        let MethodResponse(_, args, _) = responses.pop().ok_or_else(|| Error::Jmap {
            kind: "serverFail".into(),
            description: format!("no response to {method}"),
        })?;
        let response: GetResponse<T> = serde_json::from_value(args)?;
        Ok(response.list)
    }

    /// Calls `Foo/get` with `args` for `ids`, in as many requests as the
    /// server's limit needs.
    pub(super) async fn get_by_ids<T: DeserializeOwned>(
        &self,
        using: &[&str],
        method: &str,
        args: &Value,
        ids: &[String],
    ) -> Result<Vec<T>> {
        let mut list = Vec::with_capacity(ids.len());
        for block in ids.chunks(self.session.max_objects_in_get()) {
            let mut args = args.clone();
            args["ids"] = json!(block);
            let responses = self.call(using, &[MethodCall(method.to_owned(), args, "g".into())]).await?;
            let got: GetResponse<T> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
            list.extend(got.list);
        }
        Ok(list)
    }

    /// Every object of a type (`Foo` in `Foo/get`) and the state to ask for
    /// changes from. With more objects than one request may ask for, some
    /// servers refuse and others leave the rest out without a word.
    pub(super) async fn get_everything<T: DeserializeOwned>(
        &self,
        using: &[&str],
        data_type: &str,
        args: &Value,
    ) -> Result<(String, Vec<T>)> {
        let get = format!("{data_type}/get");
        let get_with = |ids: Value| {
            let mut args = args.clone();
            args["ids"] = ids;
            [MethodCall(get.clone(), args, "g".into())]
        };
        let everything = async {
            let responses = self.call(using, &get_with(Value::Null)).await?;
            Ok(serde_json::from_value::<GetResponse<T>>(response_args(&responses, "g")?.clone())?)
        };
        match everything.await {
            Ok(got) if got.list.len() < self.session.max_objects_in_get() => return Ok((got.state, got.list)),
            Ok(_) => {}
            Err(error) if is_too_large(&error) => {}
            Err(error) => return Err(error),
        }
        // The state comes first, so that nothing that changes meanwhile is
        // missed.
        let responses = self.call(using, &get_with(json!([]))).await?;
        let state = response_args(&responses, "g")?["state"].as_str().unwrap_or_default().to_owned();
        let ids = self.query_ids(using, &format!("{data_type}/query"), json!({"accountId": args["accountId"]})).await?;
        Ok((state, self.get_by_ids(using, &get, args, &ids).await?))
    }

    /// Every id a `Foo/query` with `args` finds, in as many requests as the
    /// server needs.
    pub(super) async fn query_ids(&self, using: &[&str], method: &str, mut args: Value) -> Result<Vec<String>> {
        const PAGE: u64 = 500;
        let mut ids: Vec<String> = Vec::new();
        loop {
            args["position"] = json!(ids.len());
            args["limit"] = json!(PAGE);
            let responses = self.call(using, &[MethodCall(method.to_owned(), args.clone(), "q".into())]).await?;
            let answer = response_args(&responses, "q")?;
            let page: Vec<String> = serde_json::from_value(answer["ids"].clone())?;
            // The server says so if it allows less than was asked for.
            let limit = answer["limit"].as_u64().map_or(PAGE, |limit| limit.min(PAGE));
            let done = page.is_empty() || (page.len() as u64) < limit;
            ids.extend(page);
            if done {
                return Ok(ids);
            }
        }
    }

    /// Changes or deletes objects with `Foo/set`, in as many requests as the
    /// server's limit needs. If only some of them worked, the error is
    /// [`Error::PartlyDone`].
    pub(super) async fn set_in_blocks(&self, using: &[&str], method: &str, args: &Value, change: Change) -> Result<()> {
        let (refused, mut waiting) = match change {
            Change::Update(patches) => ("notUpdated", patches),
            Change::Destroy(ids) => ("notDestroyed", ids.into_iter().map(|id| (id, Value::Null)).collect()),
        };
        let total = waiting.len();
        let mut done = 0;
        let mut first_error = None;
        while !waiting.is_empty() {
            let rest = waiting.split_off(waiting.len().min(self.session.max_objects_in_set()));
            let block = std::mem::replace(&mut waiting, rest);
            let size = block.len();
            let mut args = args.clone();
            if refused == "notUpdated" {
                args["update"] = block.into_iter().collect::<serde_json::Map<_, _>>().into();
            } else {
                args["destroy"] = block.into_iter().map(|(id, _)| id).collect();
            }
            let answer = async {
                let responses = self.call(using, &[MethodCall(method.to_owned(), args, "s".into())]).await?;
                Ok(response_args(&responses, "s")?.clone())
            };
            let answer = match answer.await {
                Ok(answer) => answer,
                // The next blocks would hardly do better.
                Err(error) => {
                    first_error.get_or_insert(error);
                    break;
                }
            };
            done += size - answer[refused].as_object().map_or(0, |errors| errors.len().min(size));
            if let Err(error) = check_set_errors(&answer, refused) {
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            None => Ok(()),
            Some(error) if done == 0 => Err(error),
            Some(error) => Err(Error::PartlyDone { done, total, source: Box::new(error) }),
        }
    }

    /// The id of the primary mail account.
    pub fn mail_account_id(&self) -> Result<String> {
        if let Some(owner) = &self.shared_owner {
            return Ok(owner.clone());
        }
        self.session
            .primary_account(capability::MAIL)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::MAIL.into()))
    }

    /// All mailboxes of the primary mail account, sorted for display.
    pub async fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        let account_id = self.mail_account_id()?;
        // With the sharing capability the server also says whom folders are shared with.
        let using: &[&str] = if self.session.has_capability(capability::MAIL_SHARE) {
            &[capability::CORE, capability::MAIL, capability::MAIL_SHARE]
        } else {
            &[capability::CORE, capability::MAIL]
        };
        let mut list: Vec<Mailbox> = self.get_all(using, "Mailbox/get", &account_id).await?;
        // 0 is what folders have that nobody gave a place.
        list.iter_mut().for_each(|m| m.placed = Some(m.sort_order).filter(|order| *order > 0));
        sort_for_display(&mut list);
        Ok(list)
    }
}

impl JmapClient {
    /// One page of a mailbox, one entry per conversation, newest first.
    pub async fn mailbox_page(&self, mailbox_id: &str, position: u64, limit: u64) -> Result<EmailPage> {
        self.query_page(json!({"inMailbox": mailbox_id}), position, limit).await
    }

    /// Searches all mailboxes, or one, for text in headers and bodies.
    /// Results are grouped by conversation, newest first.
    pub async fn search_page(&self, text: &str, mailbox_id: Option<&str>, limit: u64) -> Result<EmailPage> {
        let mut filter = json!({"text": text});
        if let Some(mailbox) = mailbox_id {
            filter["inMailbox"] = json!(mailbox);
        }
        self.query_page(filter, 0, limit).await
    }

    /// One page of an `Email/query` with the given filter (RFC 8621, 4.4.1).
    pub async fn query_page(&self, filter: Value, position: u64, limit: u64) -> Result<EmailPage> {
        self.query_page_with(filter, position, limit, true).await
    }

    /// Like [`Self::query_page`]; `collapse_threads` false lists every
    /// message instead of one per conversation.
    pub async fn query_page_with(
        &self,
        filter: Value,
        position: u64,
        limit: u64,
        collapse_threads: bool,
    ) -> Result<EmailPage> {
        // Every email of a page is fetched in the same request.
        let most = self.session.max_objects_in_get() as u64;
        let mut page = self.query_page_part(&filter, position, limit.min(most), collapse_threads).await?;
        let mut asked = limit.min(most);
        let mut found = page.found;
        while found == asked && asked < limit {
            let next =
                self.query_page_part(&filter, position + asked, (limit - asked).min(most), collapse_threads).await?;
            asked += (limit - asked).min(most);
            found += next.found;
            // Mail that arrives meanwhile moves the rest down.
            let known: std::collections::HashSet<&str> = page.page.emails.iter().map(|e| e.id.as_str()).collect();
            let new: Vec<Email> = next.page.emails.into_iter().filter(|e| !known.contains(e.id.as_str())).collect();
            page.page.emails.extend(new);
            page.page.thread_sizes.extend(next.page.thread_sizes);
        }
        Ok(page.page)
    }

    /// One request of [`Self::query_page_with`].
    async fn query_page_part(
        &self,
        filter: &Value,
        position: u64,
        limit: u64,
        collapse_threads: bool,
    ) -> Result<PagePart> {
        let account = self.mail_account_id()?;
        let calls = [
            MethodCall(
                "Email/query".into(),
                json!({
                    "accountId": account,
                    "filter": filter,
                    "sort": [{"property": "receivedAt", "isAscending": false}],
                    "collapseThreads": collapse_threads,
                    "position": position,
                    "limit": limit,
                    "calculateTotal": true
                }),
                "q".into(),
            ),
            MethodCall(
                "Email/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "q", "name": "Email/query", "path": "/ids"},
                    "properties": SUMMARY_PROPERTIES
                }),
                "g".into(),
            ),
            MethodCall(
                "Thread/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "g", "name": "Email/get", "path": "/list/*/threadId"}
                }),
                "t".into(),
            ),
        ];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        let query = response_args(&responses, "q")?;
        let ids: Vec<String> = serde_json::from_value(query["ids"].clone())?;
        let emails: GetResponse<Email> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        let threads: GetResponse<Thread> = serde_json::from_value(response_args(&responses, "t")?.clone())?;
        let page = EmailPage {
            emails: order_by_ids(emails.list, &ids),
            thread_sizes: threads.list.into_iter().map(|t| (t.id, t.email_ids.len())).collect(),
            position: query["position"].as_u64().unwrap_or(position),
            total: query["total"].as_u64(),
            query_state: query["queryState"].as_str().unwrap_or_default().to_owned(),
        };
        Ok(PagePart { page, found: ids.len() as u64 })
    }

    /// All emails of a conversation with their bodies, oldest first.
    pub async fn thread_emails(&self, thread_id: &str) -> Result<Vec<Email>> {
        let account = self.mail_account_id()?;
        let (threads, emails) = self.emails_of_threads(&[thread_id.to_owned()], &with_bodies(&account)).await?;
        let order = threads.into_iter().next().map(|t| t.email_ids).unwrap_or_default();
        Ok(order_by_ids(emails, &order))
    }

    /// Conversations and their emails, fetched with `Email/get` and `args`.
    async fn emails_of_threads(&self, thread_ids: &[String], args: &Value) -> Result<(Vec<Thread>, Vec<Email>)> {
        const USING: &[&str] = &[capability::CORE, capability::MAIL];
        let thread_args = json!({"accountId": args["accountId"]});
        if thread_ids.len() <= self.session.max_objects_in_get() {
            let (mut threads, mut emails) = (thread_args.clone(), args.clone());
            threads["ids"] = json!(thread_ids);
            emails["#ids"] = json!({"resultOf": "t", "name": "Thread/get", "path": "/list/*/emailIds"});
            let calls = [
                MethodCall("Thread/get".into(), threads, "t".into()),
                MethodCall("Email/get".into(), emails, "g".into()),
            ];
            match self.call(USING, &calls).await {
                Ok(responses) => {
                    let threads: GetResponse<Thread> = serde_json::from_value(response_args(&responses, "t")?.clone())?;
                    let emails: GetResponse<Email> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
                    return Ok((threads.list, emails.list));
                }
                // The conversations hold more emails than one request may ask for.
                Err(error) if is_too_large(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let threads: Vec<Thread> = self.get_by_ids(USING, "Thread/get", &thread_args, thread_ids).await?;
        let ids: Vec<String> = threads.iter().flat_map(|t| t.email_ids.iter().cloned()).collect();
        let emails = self.get_by_ids(USING, "Email/get", args, &ids).await?;
        Ok((threads, emails))
    }

    /// The current `Email` state, to start delta sync from.
    pub async fn email_state(&self) -> Result<String> {
        let account = self.mail_account_id()?;
        let calls = [MethodCall("Email/get".into(), json!({"accountId": account, "ids": []}), "g".into())];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        Ok(response_args(&responses, "g")?["state"].as_str().unwrap_or_default().to_owned())
    }

    /// What changed since a state (RFC 8620, 5.2), with the summaries of
    /// created and updated emails.
    pub async fn email_changes(&self, since_state: &str, max_changes: u64) -> Result<EmailChanges> {
        let max_changes = self.max_changes(max_changes);
        let account = self.mail_account_id()?;
        let calls = [
            MethodCall(
                "Email/changes".into(),
                json!({"accountId": account, "sinceState": since_state, "maxChanges": max_changes}),
                "c".into(),
            ),
            MethodCall(
                "Email/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "Email/changes", "path": "/created"},
                    "properties": SUMMARY_PROPERTIES
                }),
                "n".into(),
            ),
            MethodCall(
                "Email/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "Email/changes", "path": "/updated"},
                    "properties": SUMMARY_PROPERTIES
                }),
                "u".into(),
            ),
        ];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        let changes = response_args(&responses, "c")?;
        let created: GetResponse<Email> = serde_json::from_value(response_args(&responses, "n")?.clone())?;
        let updated: GetResponse<Email> = serde_json::from_value(response_args(&responses, "u")?.clone())?;
        let created_ids = created.list.iter().map(|e| e.id.clone()).collect();
        Ok(EmailChanges {
            created: created_ids,
            new_state: changes["newState"].as_str().unwrap_or_default().to_owned(),
            has_more: changes["hasMoreChanges"].as_bool().unwrap_or(false),
            changed: created.list.into_iter().chain(updated.list).collect(),
            destroyed: serde_json::from_value(changes["destroyed"].clone()).unwrap_or_default(),
        })
    }

    /// The ids and mailboxes of all emails in some conversations.
    pub async fn thread_members(&self, thread_ids: &[String]) -> Result<Vec<Email>> {
        let account = self.mail_account_id()?;
        let args = json!({"accountId": account, "properties": ["id", "threadId", "mailboxIds", "keywords"]});
        Ok(self.emails_of_threads(thread_ids, &args).await?.1)
    }

    /// Applies `Email/set` patches, for example to move emails or change
    /// keywords. Each entry maps an email id to its patch object.
    pub async fn update_emails(&self, patches: serde_json::Map<String, Value>) -> Result<()> {
        let args = json!({"accountId": self.mail_account_id()?});
        let change = Change::Update(patches.into_iter().collect());
        self.set_in_blocks(&[capability::CORE, capability::MAIL], "Email/set", &args, change).await
    }

    /// Emails with their bodies, in the order of `ids`.
    pub async fn emails_with_bodies(&self, ids: &[String]) -> Result<Vec<Email>> {
        let account = self.mail_account_id()?;
        let using = [capability::CORE, capability::MAIL];
        let emails = self.get_by_ids(&using, "Email/get", &with_bodies(&account), ids).await?;
        Ok(order_by_ids(emails, ids))
    }

    /// The ids of all emails matching a filter, in pages.
    pub async fn email_ids(&self, filter: Value) -> Result<Vec<String>> {
        let args = json!({"accountId": self.mail_account_id()?, "filter": filter});
        self.query_ids(&[capability::CORE, capability::MAIL], "Email/query", args).await
    }

    /// Creates a mailbox, at the top or inside another one, and returns its id.
    pub async fn create_mailbox(&self, name: &str, parent_id: Option<&str>) -> Result<String> {
        let account = self.mail_account_id()?;
        let create = json!({"accountId": account, "create": {"m": {"name": name, "parentId": parent_id}}});
        let responses = self
            .call(&[capability::CORE, capability::MAIL], &[MethodCall("Mailbox/set".into(), create, "m".into())])
            .await?;
        let result = response_args(&responses, "m")?;
        check_set_errors(result, "notCreated")?;
        super::submission::created_id(result, "m")
    }

    pub async fn rename_mailbox(&self, id: &str, name: &str) -> Result<()> {
        let account = self.mail_account_id()?;
        let update = json!({"accountId": account, "update": {id: {"name": name}}});
        let responses = self
            .call(&[capability::CORE, capability::MAIL], &[MethodCall("Mailbox/set".into(), update, "m".into())])
            .await?;
        check_set_errors(response_args(&responses, "m")?, "notUpdated")
    }

    /// Moves a folder into another one or to the top, and gives folders
    /// their places. Refuses if the folder was moved elsewhere meanwhile.
    pub async fn move_mailbox(&self, change: MailboxMove<'_>) -> Result<()> {
        /// Mail that arrives changes the folders' state as well.
        const ATTEMPTS: usize = 5;
        let account = self.mail_account_id()?;
        let using = [capability::CORE, capability::MAIL];
        let mut attempt = 1;
        let ids: BTreeSet<&str> =
            change.order.iter().map(|(id, _)| id.as_str()).chain(std::iter::once(change.id)).collect();
        loop {
            let get = json!({"accountId": account, "ids": ids, "properties": ["id", "parentId", "sortOrder"]});
            let responses = self.call(&using, &[MethodCall("Mailbox/get".into(), get, "g".into())]).await?;
            let now = response_args(&responses, "g")?;
            let find = |id: &str| now["list"].as_array()?.iter().find(|m| m["id"] == id);
            let folder = find(change.id).ok_or_else(|| Error::MissingMailbox(change.id.to_owned()))?;
            let mut patches = serde_json::Map::new();
            if let Some((from, to)) = change.parent {
                if folder["parentId"].as_str() != from {
                    return Err(Error::ChangedElsewhere);
                }
                patches.insert(change.id.to_owned(), json!({"parentId": to}));
            }
            for (id, place) in change.order {
                let place = place.unwrap_or(0);
                // Folders that are gone need no place.
                if find(id).is_some_and(|m| m["sortOrder"].as_u64().unwrap_or(0) != u64::from(place)) {
                    patches.entry(id.clone()).or_insert_with(|| json!({}))["sortOrder"] = json!(place);
                }
            }
            if patches.is_empty() {
                return Ok(());
            }
            let update = json!({"accountId": account, "ifInState": now["state"], "update": patches});
            match self.call(&using, &[MethodCall("Mailbox/set".into(), update, "m".into())]).await {
                Ok(responses) => return check_set_errors(response_args(&responses, "m")?, "notUpdated"),
                Err(Error::Jmap { kind, .. }) if kind == "stateMismatch" && attempt < ATTEMPTS => attempt += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// Shares a folder with a principal, changes their rights, or stops
    /// sharing with `None` (RFC 9670).
    pub async fn share_mailbox(&self, id: &str, principal: &str, rights: Option<super::MailboxShare>) -> Result<()> {
        let account = self.mail_account_id()?;
        let value = rights.map_or(Value::Null, super::MailboxShare::to_json);
        let path = format!("shareWith/{}", principal.replace('~', "~0").replace('/', "~1"));
        let update = json!({"accountId": account, "update": {id: {path: value}}});
        let using = [capability::CORE, capability::MAIL, capability::MAIL_SHARE];
        let responses = self.call(&using, &[MethodCall("Mailbox/set".into(), update, "m".into())]).await?;
        check_set_errors(response_args(&responses, "m")?, "notUpdated")
    }

    /// Deletes an empty mailbox; the server refuses one with emails or children.
    pub async fn destroy_mailbox(&self, id: &str) -> Result<()> {
        let account = self.mail_account_id()?;
        let destroy = json!({"accountId": account, "destroy": [id], "onDestroyRemoveEmails": false});
        let responses = self
            .call(&[capability::CORE, capability::MAIL], &[MethodCall("Mailbox/set".into(), destroy, "m".into())])
            .await?;
        check_set_errors(response_args(&responses, "m")?, "notDestroyed")
    }

    /// Sets or clears a keyword such as `$seen` on several emails.
    pub async fn set_keyword(&self, email_ids: &[String], keyword: &str, value: bool) -> Result<()> {
        let patch = if value { Value::Bool(true) } else { Value::Null };
        self.update_emails(
            email_ids.iter().map(|id| (id.clone(), json!({ format!("keywords/{keyword}"): patch }))).collect(),
        )
        .await
    }

    /// How many changes to ask for at once: the created and the updated
    /// objects are fetched in the same request.
    pub(super) fn max_changes(&self, wanted: u64) -> u64 {
        wanted.min(self.session.max_objects_in_get() as u64)
    }
}

/// What [`JmapClient::set_in_blocks`] does to objects.
pub(super) enum Change {
    /// Patches by id.
    Update(Vec<(String, Value)>),
    Destroy(Vec<String>),
}

/// A part of a page, and how many entries the query found for it.
struct PagePart {
    page: EmailPage,
    found: u64,
}

/// Whether one request asked for more than the server allows.
fn is_too_large(error: &Error) -> bool {
    matches!(error, Error::Jmap { kind, .. } if kind == "requestTooLarge")
}

/// The arguments of an `Email/get` for whole messages.
fn with_bodies(account: &str) -> Value {
    let properties: Vec<&str> = SUMMARY_PROPERTIES.iter().chain(BODY_PROPERTIES).copied().collect();
    json!({
        "accountId": account,
        "properties": properties,
        "fetchTextBodyValues": true,
        "fetchHTMLBodyValues": true,
        "maxBodyValueBytes": MAX_BODY_BYTES
    })
}

/// Bodies larger than this are truncated by the server.
const MAX_BODY_BYTES: u64 = 2_000_000;

pub(super) fn response_args<'a>(responses: &'a [MethodResponse], call_id: &str) -> Result<&'a Value> {
    responses.iter().find(|r| r.2 == call_id).map(|r| &r.1).ok_or_else(|| Error::Jmap {
        kind: "serverFail".into(),
        description: format!("no response for call {call_id}"),
    })
}

/// Runs a change again that the server refused only because something else of
/// its kind changed meanwhile (`ifInState`). `change` reads the current
/// version each time, and gives up if that is not the one it expects.
pub(super) async fn retry_when_outdated<T, F: Future<Output = Result<T>>>(change: impl Fn() -> F) -> Result<T> {
    const ATTEMPTS: usize = 5;
    let mut attempt = 1;
    loop {
        match change().await {
            Err(Error::Jmap { kind, .. }) if kind == "stateMismatch" && attempt < ATTEMPTS => attempt += 1,
            result => return result,
        }
    }
}

/// What was read back after a change that led to `new_state`, or `None` if
/// it cannot be told whether it is only this change. The caller then goes on
/// with what it sent: at worst the next change is refused as "changed
/// elsewhere", while the other way round it would wipe something unseen.
pub(super) fn as_stored<T>(read: Result<(T, Value)>, new_state: &Value) -> Option<T> {
    match read {
        Ok((stored, state)) => (state == *new_state && !state.is_null()).then_some(stored),
        Err(error) => {
            tracing::warn!(%error, "saved, but the result could not be read back");
            None
        }
    }
}

/// Reports the first entry of `notCreated`, `notUpdated` or `notDestroyed`.
pub(super) fn check_set_errors(args: &Value, field: &str) -> Result<()> {
    if let Some((_, error)) = args.get(field).and_then(Value::as_object).and_then(|m| m.iter().next()) {
        return Err(Error::Jmap {
            kind: error["type"].as_str().unwrap_or("unknown").to_owned(),
            description: error["description"].as_str().unwrap_or_default().to_owned(),
        });
    }
    Ok(())
}

/// Puts `items` into the order of `ids`. Servers may return `/get` results
/// in any order; unknown ids are skipped.
fn order_by_ids(items: Vec<Email>, ids: &[String]) -> Vec<Email> {
    let mut by_id: BTreeMap<String, Email> = items.into_iter().map(|e| (e.id.clone(), e)).collect();
    ids.iter().filter_map(|id| by_id.remove(id)).collect()
}

/// Fetches a JMAP session resource, with or without credentials.
pub(crate) async fn fetch_session(
    http: &reqwest::Client,
    session_url: &Url,
    credentials: Option<&Credentials>,
) -> Result<Session> {
    if credentials.is_some() {
        require_secure(session_url)?;
    }
    let response = send_with_retry(|| {
        let request = http.get(session_url.clone()).header("Accept", "application/json");
        match credentials {
            Some(credentials) => credentials.apply(request),
            None => request,
        }
    })
    .await?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(Error::Unauthorized);
    }
    if !status.is_success() {
        return Err(Error::from_status(status.as_u16(), response.url().to_string()));
    }
    Ok(read_within(response, SMALL).await?.json().await?)
}

/// Sends a request, waiting and retrying when the server answers
/// 429 Too Many Requests (at most three times, honouring `Retry-After`).
pub(crate) async fn send_with_retry(
    build: impl Fn() -> reqwest::RequestBuilder,
) -> std::result::Result<reqwest::Response, reqwest::Error> {
    let mut attempt = 0;
    loop {
        let response = build().send().await?;
        if response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS || attempt == 3 {
            return Ok(response);
        }
        attempt += 1;
        tokio::time::sleep(retry_delay(response.headers().get("retry-after"), attempt)).await;
    }
}

/// The pause before retry number `attempt`: the server's `Retry-After`
/// seconds if given, else growing steps; never more than ten seconds.
fn retry_delay(header: Option<&reqwest::header::HeaderValue>, attempt: u32) -> std::time::Duration {
    let seconds = header.and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let delay = seconds
        .map(std::time::Duration::from_secs)
        .unwrap_or(std::time::Duration::from_millis(500 * 2u64.pow(attempt)));
    delay.min(std::time::Duration::from_secs(10))
}

/// Resolves a URL announced in the session against the session URL.
///
/// Relative URLs are allowed by RFC 8620. Absolute URLs pointing to a
/// different host are kept, because some servers run the API elsewhere.
/// A URL the session announces, which is always called with credentials.
fn resolve_server_url(session_url: &Url, announced: &str) -> Result<Url> {
    let url = session_url.join(announced)?;
    require_secure(&url)?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_secrets() {
        let basic = Credentials::Basic { username: "martin".into(), password: "hunter2".into() };
        let bearer = Credentials::Bearer("tok3n".into());
        let printed = format!("{basic:?} {bearer:?}");
        assert!(printed.contains("martin"));
        assert!(!printed.contains("hunter2"));
        assert!(!printed.contains("tok3n"));
    }

    #[test]
    fn credentials_only_go_over_tls_or_to_this_machine() {
        let check = |url: &str| require_secure(&Url::parse(url).unwrap()).is_ok();
        assert!(check("https://mail.example.org/jmap"));
        assert!(check("wss://mail.example.org/jmap/ws"));
        assert!(check("http://localhost:8080/jmap"));
        assert!(check("http://127.0.0.1:8080/jmap"));
        assert!(check("http://[::1]/jmap"));
        assert!(!check("http://mail.example.org/jmap"));
        assert!(!check("ws://mail.example.org/jmap/ws"));
        assert!(!check("ftp://localhost/jmap"));
        let session = Url::parse("https://mail.example.org/.well-known/jmap").unwrap();
        assert!(matches!(resolve_server_url(&session, "http://api.example.org/jmap/"), Err(Error::Insecure(_))));
    }

    #[test]
    fn resolves_relative_and_absolute_api_urls() {
        let session = Url::parse("https://mail.example.org/jmap/session").unwrap();
        assert_eq!(resolve_server_url(&session, "/jmap/").unwrap().as_str(), "https://mail.example.org/jmap/");
        assert_eq!(
            resolve_server_url(&session, "https://api.example.org/jmap/").unwrap().as_str(),
            "https://api.example.org/jmap/"
        );
    }

    #[test]
    fn orders_get_results_by_ids_and_skips_missing() {
        let email = |id: &str| -> Email { serde_json::from_value(json!({"id": id})).unwrap() };
        let ordered = order_by_ids(vec![email("b"), email("a"), email("c")], &["c".into(), "x".into(), "a".into()]);
        let ids: Vec<_> = ordered.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["c", "a"]);
    }

    #[test]
    fn retry_delay_follows_retry_after_with_a_cap() {
        let header = |v: &str| reqwest::header::HeaderValue::from_str(v).unwrap();
        assert_eq!(retry_delay(Some(&header("2")), 1), std::time::Duration::from_secs(2));
        assert_eq!(retry_delay(Some(&header("3600")), 1), std::time::Duration::from_secs(10));
        assert_eq!(retry_delay(None, 1), std::time::Duration::from_secs(1));
        assert_eq!(retry_delay(Some(&header("bald")), 2), std::time::Duration::from_secs(2));
    }

    #[test]
    fn reports_set_errors() {
        assert!(check_set_errors(&json!({"updated": {"a": null}}), "notUpdated").is_ok());
        let err = check_set_errors(&json!({"notUpdated": {"a": {"type": "notFound"}}}), "notUpdated").unwrap_err();
        assert!(matches!(err, Error::Jmap { kind, .. } if kind == "notFound"));
    }

    #[test]
    fn serialises_request_in_rfc_shape() {
        let calls = [MethodCall("Mailbox/get".into(), json!({"accountId": "b"}), "0".into())];
        let request = Request { using: &[capability::CORE, capability::MAIL], method_calls: &calls };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            json!({
                "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
                "methodCalls": [["Mailbox/get", {"accountId": "b"}, "0"]]
            })
        );
    }
}
