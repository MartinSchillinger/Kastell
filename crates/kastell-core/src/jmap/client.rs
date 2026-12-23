use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

use std::collections::BTreeMap;

use super::{Email, EmailPage, Mailbox, Session, Thread, capability, mailbox::sort_for_display};
use crate::http::HttpClient;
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
const BODY_PROPERTIES: &[&str] =
    &["bcc", "textBody", "htmlBody", "attachments", "bodyValues", "header:Autocrypt:asText"];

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
            let body: Value = response.json().await.unwrap_or(Value::Null);
            return match body.get("type").and_then(Value::as_str) {
                Some(kind) => Err(Error::Jmap {
                    kind: kind.to_owned(),
                    description: body["detail"].as_str().unwrap_or_default().to_owned(),
                }),
                None => Err(Error::from_status(status.as_u16(), url)),
            };
        }
        let response: Response = response.json().await?;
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
        Ok(EmailPage {
            emails: order_by_ids(emails.list, &ids),
            thread_sizes: threads.list.into_iter().map(|t| (t.id, t.email_ids.len())).collect(),
            position: query["position"].as_u64().unwrap_or(position),
            total: query["total"].as_u64(),
            query_state: query["queryState"].as_str().unwrap_or_default().to_owned(),
        })
    }

    /// All emails of a conversation with their bodies, oldest first.
    pub async fn thread_emails(&self, thread_id: &str) -> Result<Vec<Email>> {
        let account = self.mail_account_id()?;
        let properties: Vec<&str> = SUMMARY_PROPERTIES.iter().chain(BODY_PROPERTIES).copied().collect();
        let calls = [
            MethodCall("Thread/get".into(), json!({"accountId": account, "ids": [thread_id]}), "t".into()),
            MethodCall(
                "Email/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "t", "name": "Thread/get", "path": "/list/*/emailIds"},
                    "properties": properties,
                    "fetchTextBodyValues": true,
                    "fetchHTMLBodyValues": true,
                    "maxBodyValueBytes": MAX_BODY_BYTES
                }),
                "g".into(),
            ),
        ];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        let threads: GetResponse<Thread> = serde_json::from_value(response_args(&responses, "t")?.clone())?;
        let order = threads.list.into_iter().next().map(|t| t.email_ids).unwrap_or_default();
        let emails: GetResponse<Email> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(order_by_ids(emails.list, &order))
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
        let calls = [
            MethodCall("Thread/get".into(), json!({"accountId": account, "ids": thread_ids}), "t".into()),
            MethodCall(
                "Email/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "t", "name": "Thread/get", "path": "/list/*/emailIds"},
                    "properties": ["id", "threadId", "mailboxIds", "keywords"]
                }),
                "g".into(),
            ),
        ];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        let emails: GetResponse<Email> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(emails.list)
    }

    /// Applies `Email/set` patches, for example to move emails or change
    /// keywords. Each entry maps an email id to its patch object.
    pub async fn update_emails(&self, patches: serde_json::Map<String, Value>) -> Result<()> {
        if patches.is_empty() {
            return Ok(());
        }
        let account = self.mail_account_id()?;
        let calls = [MethodCall("Email/set".into(), json!({"accountId": account, "update": patches}), "s".into())];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        check_set_errors(response_args(&responses, "s")?, "notUpdated")
    }

    /// Emails with their bodies, in the order of `ids`.
    pub async fn emails_with_bodies(&self, ids: &[String]) -> Result<Vec<Email>> {
        let account = self.mail_account_id()?;
        let properties: Vec<&str> = SUMMARY_PROPERTIES.iter().chain(BODY_PROPERTIES).copied().collect();
        let calls = [MethodCall(
            "Email/get".into(),
            json!({
                "accountId": account,
                "ids": ids,
                "properties": properties,
                "fetchTextBodyValues": true,
                "fetchHTMLBodyValues": true,
                "maxBodyValueBytes": MAX_BODY_BYTES
            }),
            "g".into(),
        )];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        let emails: GetResponse<Email> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(order_by_ids(emails.list, ids))
    }

    /// The ids of all emails matching a filter, in pages.
    pub async fn email_ids(&self, filter: Value) -> Result<Vec<String>> {
        const PAGE: u64 = 500;
        let account = self.mail_account_id()?;
        let mut ids = Vec::new();
        loop {
            let call = MethodCall(
                "Email/query".into(),
                json!({"accountId": account, "filter": filter, "position": ids.len(), "limit": PAGE}),
                "q".into(),
            );
            let responses = self.call(&[capability::CORE, capability::MAIL], &[call]).await?;
            let page: Vec<String> = serde_json::from_value(response_args(&responses, "q")?["ids"].clone())?;
            let done = (page.len() as u64) < PAGE;
            ids.extend(page);
            if done {
                return Ok(ids);
            }
        }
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
        let account = self.mail_account_id()?;
        let patch = if value { Value::Bool(true) } else { Value::Null };
        let update: serde_json::Map<String, Value> =
            email_ids.iter().map(|id| (id.clone(), json!({ format!("keywords/{keyword}"): patch }))).collect();
        let calls = [MethodCall("Email/set".into(), json!({"accountId": account, "update": update}), "s".into())];
        let responses = self.call(&[capability::CORE, capability::MAIL], &calls).await?;
        check_set_errors(response_args(&responses, "s")?, "notUpdated")
    }
}

/// Bodies larger than this are truncated by the server.
const MAX_BODY_BYTES: u64 = 2_000_000;

pub(super) fn response_args<'a>(responses: &'a [MethodResponse], call_id: &str) -> Result<&'a Value> {
    responses.iter().find(|r| r.2 == call_id).map(|r| &r.1).ok_or_else(|| Error::Jmap {
        kind: "serverFail".into(),
        description: format!("no response for call {call_id}"),
    })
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
    Ok(response.json().await?)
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
