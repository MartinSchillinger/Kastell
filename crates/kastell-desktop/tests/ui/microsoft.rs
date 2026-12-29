//! A stand-in for Microsoft Graph, for tests that need a server with mail.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kastell_core::account::{Account, EmailAddress};
use kastell_core::microsoft::MicrosoftOAuth;
use kastell_core::oauth::Tokens;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;

pub const INBOX: &str = "inbox-id";
pub const TRASH: &str = "trash-id";

/// What every message says.
const MIME: &str = "From: Grace <grace@kastell.test>\r\nTo: ada@kastell.test\r\nSubject: Hi\r\n\r\nHi Ada\r\n";

/// A message on the stand-in for Microsoft Graph.
pub struct Message {
    pub id: String,
    pub folder: String,
    pub received: String,
    pub read: bool,
    /// Its sender wants a read receipt.
    pub asks: bool,
    /// Where it is going, and when it gets there.
    moving: Option<(String, Instant)>,
}

#[derive(Default)]
pub struct Mailbox {
    pub messages: Vec<Message>,
    /// How long moving this message takes.
    pub slow: Option<(&'static str, Duration)>,
    /// Everything fails, as if the server had trouble.
    pub broken: bool,
    /// Where the server is reached, for its links.
    uri: String,
    /// Messages cannot be changed.
    pub refused: bool,
    /// The receipts the server sent: like Exchange, once a message that asks
    /// for one is read.
    pub receipts: Vec<String>,
}

impl Mailbox {
    pub fn arrive(&mut self) {
        for message in &mut self.messages {
            if let Some((to, _)) = message.moving.take_if(|(_, at)| *at <= Instant::now()) {
                message.folder = to;
            }
        }
    }

    fn list(&self, wanted: impl Fn(&Message) -> bool) -> Vec<Value> {
        let list = self.messages.iter().filter(|m| wanted(m)).map(|m| {
            json!({"id": m.id, "conversationId": m.id, "parentFolderId": m.folder, "isRead": m.read,
                   "isReadReceiptRequested": m.asks,
                   "receivedDateTime": m.received, "subject": m.id,
                   "from": {"emailAddress": {"name": "Grace", "address": "grace@kastell.test"}}})
        });
        list.collect()
    }

    /// Reads or changes one message.
    fn message(&mut self, method: &str, id: &str, change: &Value) -> Option<Value> {
        let message = self.messages.iter_mut().find(|m| m.id == id)?;
        if method == "PATCH" {
            message.asks = change["isReadReceiptRequested"].as_bool().unwrap_or(message.asks);
            let read = change["isRead"].as_bool().unwrap_or(message.read);
            if read && !message.read && message.asks {
                self.receipts.push(message.id.clone());
            }
            message.read = read;
        }
        self.list(|m| m.id == id).pop()
    }

    /// Answers one request of a batch, and how long that takes.
    fn answer(&mut self, request: &Value) -> (u16, Value, Duration) {
        let url = request["url"].as_str().unwrap();
        let folder = match url {
            "/me/mailFolders/inbox?$select=id" => Some(INBOX),
            "/me/mailFolders/deleteditems?$select=id" => Some(TRASH),
            _ => None,
        };
        if let Some(folder) = folder {
            return (200, json!({"id": folder}), Duration::ZERO);
        }
        if self.refused {
            return (403, json!({"error": {"code": "ErrorAccessDenied"}}), Duration::ZERO);
        }
        if request["method"] == "DELETE" {
            let id = url.strip_prefix("/me/messages/");
            self.messages.retain(|m| Some(m.id.as_str()) != id);
            return (204, Value::Null, Duration::ZERO);
        }
        let one = url.strip_prefix("/me/messages/").map(|rest| rest.split('?').next().unwrap_or_default());
        // Texts are not loaded ahead here: a search would find them.
        let about_receipt = url.ends_with("$select=id,isRead,isReadReceiptRequested") || request["method"] == "PATCH";
        if let (Some(id), Some(method), true) = (one, request["method"].as_str(), about_receipt)
            && let Some(message) = self.message(method, id, &request["body"])
        {
            return (200, message, Duration::ZERO);
        }
        let id = url.strip_prefix("/me/messages/").and_then(|rest| rest.strip_suffix("/move"));
        let Some(message) = self.messages.iter_mut().find(|m| Some(m.id.as_str()) == id) else {
            return (404, json!({"error": {"code": "ErrorItemNotFound"}}), Duration::ZERO);
        };
        let time = self.slow.filter(|(id, _)| *id == message.id).map_or(Duration::ZERO, |(_, time)| time);
        let to = request["body"]["destinationId"].as_str().unwrap();
        message.moving = Some((to.to_owned(), Instant::now() + time));
        (201, json!({}), time)
    }
}

/// A Microsoft account with the messages `ids` in the inbox, the newest
/// first, and its server.
pub fn microsoft(ids: &[&str]) -> (AppState, Account, Arc<Mutex<Mailbox>>, MockServer) {
    let state = AppState::in_memory();
    let messages: Vec<(String, String)> =
        ids.iter().enumerate().map(|(i, id)| ((*id).to_owned(), format!("2026-12-24T1{}:00:00Z", 9 - i))).collect();
    let (account, mailbox, server) = add_microsoft(&state, "ada@outlook.com", messages);
    (state, account, mailbox, server)
}

/// Adds a Microsoft account with a server of its own. The messages are in
/// the inbox, each given as its id and when it was received.
pub fn add_microsoft(
    state: &AppState,
    email: &str,
    messages: Vec<(String, String)>,
) -> (Account, Arc<Mutex<Mailbox>>, MockServer) {
    let messages = messages.into_iter().map(|(id, received)| Message {
        id,
        folder: INBOX.into(),
        received,
        read: true,
        asks: false,
        moving: None,
    });
    let mailbox = Arc::new(Mutex::new(Mailbox { messages: messages.collect(), ..Mailbox::default() }));
    let core = state.core.clone();
    let email = EmailAddress::parse(email).unwrap();
    let (account, server) = futures_block_on(state.run({
        let mailbox = mailbox.clone();
        async move {
            let server = MockServer::start().await;
            mailbox.lock().unwrap().uri = server.uri();
            let respond = |answer: fn(&mut Mailbox, &Request) -> (Value, Duration)| {
                let mailbox = mailbox.clone();
                move |request: &Request| {
                    let mut mailbox = mailbox.lock().unwrap();
                    if mailbox.broken {
                        return ResponseTemplate::new(500);
                    }
                    mailbox.arrive();
                    let (body, time) = answer(&mut mailbox, request);
                    ResponseTemplate::new(200).set_body_json(body).set_delay(time)
                }
            };
            Mock::given(path("/v1.0/me"))
                .respond_with(respond(|_, _| (json!({}), Duration::ZERO)))
                .mount(&server)
                .await;
            Mock::given(path("/v1.0/me/mailFolders"))
                .respond_with(respond(|_, _| {
                    let folders = json!([{"id": INBOX, "displayName": "Posteingang", "parentFolderId": "root"},
                                         {"id": TRASH, "displayName": "Papierkorb", "parentFolderId": "root"}]);
                    (json!({"value": folders}), Duration::ZERO)
                }))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/v1.0/me/mailFolders/[^/]+/messages$"))
                .respond_with(respond(|mailbox, request| {
                    let folder = request.url.path().split('/').nth(4).unwrap().to_owned();
                    let query =
                        |key: &str| request.url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
                    let pinned = query("$filter").is_some_and(|filter| filter.contains("categories"));
                    let number = |key: &str| query(key).and_then(|value| value.parse::<usize>().ok());
                    let list = mailbox.list(|m| m.folder == folder && !pinned);
                    let count = list.len();
                    let end = number("$skip").unwrap_or(0) + number("$top").unwrap_or(count);
                    let page: Vec<Value> = list.into_iter().take(end).skip(number("$skip").unwrap_or(0)).collect();
                    let mut answer = json!({"value": page, "@odata.count": count});
                    if end < count {
                        let mut next = url::Url::parse(&mailbox.uri).unwrap();
                        next.set_path(request.url.path());
                        let others = request.url.query_pairs().filter(|(key, _)| key != "$skip");
                        next.query_pairs_mut().extend_pairs(others).append_pair("$skip", &end.to_string());
                        answer["@odata.nextLink"] = json!(next.as_str());
                    }
                    (answer, Duration::ZERO)
                }))
                .mount(&server)
                .await;
            // Nothing changes on this server behind Kastell's back.
            Mock::given(path_regex("/messages/delta$"))
                .respond_with(respond(|mailbox, request| {
                    let link = format!("{}{}?$deltatoken=1", mailbox.uri, request.url.path());
                    (json!({"value": [], "@odata.deltaLink": link}), Duration::ZERO)
                }))
                .mount(&server)
                .await;
            Mock::given(path_regex(r"/messages/[^/]+/\$value$"))
                .respond_with(ResponseTemplate::new(200).set_body_raw(MIME, "message/rfc822"))
                .mount(&server)
                .await;
            Mock::given(path_regex("^/v1.0/me/messages/[^/]+$"))
                .respond_with(respond(|mailbox, request| {
                    let id = request.url.path().rsplit('/').next().unwrap();
                    let change = request.body_json().unwrap_or_default();
                    (mailbox.message(request.method.as_str(), id, &change).unwrap(), Duration::ZERO)
                }))
                .mount(&server)
                .await;
            // The messages of one conversation, or those a search finds.
            Mock::given(path("/v1.0/me/messages"))
                .respond_with(respond(|mailbox, request| {
                    let (key, text) =
                        request.url.query_pairs().find(|(k, _)| k == "$filter" || k == "$search").unwrap();
                    let list = mailbox.list(|m| match &*key {
                        "$filter" => text == format!("conversationId eq '{}'", m.id),
                        _ => m.id.contains(text.trim_matches('"')),
                    });
                    (json!({"value": list}), Duration::ZERO)
                }))
                .mount(&server)
                .await;
            Mock::given(path("/v1.0/$batch"))
                .respond_with(respond(|mailbox, request| {
                    let body: Value = request.body_json().unwrap();
                    let mut longest = Duration::ZERO;
                    let answers: Vec<Value> = body["requests"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|request| {
                            let (status, body, time) = mailbox.answer(request);
                            longest = longest.max(time);
                            json!({"id": request["id"], "status": status, "body": body})
                        })
                        .collect();
                    (json!({"responses": answers}), longest)
                }))
                .mount(&server)
                .await;
            let base = url::Url::parse(&server.uri()).unwrap();
            let microsoft = MicrosoftOAuth { graph: base.join("/v1.0/").unwrap(), ..MicrosoftOAuth::new("app-1") };
            let tokens = Tokens { access_token: "at-1".into(), refresh_token: None, expires_at: None };
            let account = core.finish_microsoft_account(email, &microsoft, tokens).await.unwrap();
            (account, server)
        }
    }));
    (account, mailbox, server)
}
