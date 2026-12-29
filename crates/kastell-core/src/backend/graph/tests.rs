//! The Graph backend against a stand-in for Microsoft Graph: there is no
//! Graph test server like Stalwart's, so these mocks answer as Graph does
//! (recorded shapes of its answers: paging, `@removed`, throttling).

use std::sync::{Arc, Mutex as StdMutex};

use base64::Engine;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;
use crate::compose::Attachment;
use crate::model::keyword;

async fn graph() -> (MockServer, GraphBackend) {
    let server = MockServer::start().await;
    let api = url::Url::parse(&format!("{}/v1.0/", server.uri())).unwrap();
    let client = GraphClient::new(reqwest::Client::new(), api, Arc::new("token".to_owned()));
    (server, GraphBackend::new(client))
}

/// Answers `$batch` requests one by one with `answer(method, url, body)`.
async fn batch(server: &MockServer, answer: impl Fn(&str, &str, &Value) -> (u16, Value) + Send + Sync + 'static) {
    Mock::given(method("POST"))
        .and(path("/v1.0/$batch"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let responses: Vec<Value> = body["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    let (status, body) = answer(r["method"].as_str().unwrap(), r["url"].as_str().unwrap(), &r["body"]);
                    json!({"id": r["id"], "status": status, "body": body})
                })
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
        })
        .mount(server)
        .await;
}

/// The well-known folders: inbox, sent, drafts, deleted items; no archive.
async fn well_known(server: &MockServer) {
    batch(server, |_, url, _| match url {
        "/me/mailFolders/inbox?$select=id" => (200, json!({"id": "inbox-id"})),
        "/me/mailFolders/sentitems?$select=id" => (200, json!({"id": "sent-id"})),
        "/me/mailFolders/drafts?$select=id" => (200, json!({"id": "drafts-id"})),
        "/me/mailFolders/deleteditems?$select=id" => (200, json!({"id": "trash-id"})),
        "/me/mailFolders/junkemail?$select=id" => (200, json!({"id": "junk-id"})),
        _ => (404, json!({"error": {"code": "ErrorItemNotFound", "message": "no such folder"}})),
    })
    .await;
}

fn message(id: &str, conversation: &str, folder: &str, received: &str, read: bool) -> Value {
    json!({
        "id": id, "conversationId": conversation, "parentFolderId": folder,
        "receivedDateTime": received, "subject": format!("Betreff {id}"),
        "from": {"emailAddress": {"name": "Bea", "address": "bea@example.org"}},
        "isRead": read, "bodyPreview": "Hallo"
    })
}

#[tokio::test]
async fn folders_come_with_roles_and_subfolders() {
    let (server, graph) = graph().await;
    well_known(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "inbox-id", "displayName": "Posteingang", "parentFolderId": "root", "childFolderCount": 1,
             "unreadItemCount": 3, "totalItemCount": 10},
            {"id": "sent-id", "displayName": "Gesendete Elemente", "parentFolderId": "root"},
            {"id": "hidden", "displayName": "Versteckt", "parentFolderId": "root", "isHidden": true}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders/inbox-id/childFolders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "clients", "displayName": "Kunden", "parentFolderId": "inbox-id"}
        ]})))
        .mount(&server)
        .await;
    let boxes = graph.mailboxes().await.unwrap();
    let names: Vec<(&str, Option<&str>, Option<MailboxRole>)> =
        boxes.iter().map(|m| (m.name.as_str(), m.parent_id.as_deref(), m.role)).collect();
    assert_eq!(
        names,
        [
            ("Posteingang", None, Some(MailboxRole::Inbox)),
            ("Kunden", Some("inbox-id"), None),
            ("Gesendete Elemente", None, Some(MailboxRole::Sent)),
        ]
    );
    assert_eq!(boxes[0].unread_emails, 3);
}

#[tokio::test]
async fn lists_conversations_newest_first() {
    let (server, graph) = graph().await;
    let query = std::sync::Arc::new(StdMutex::new(String::new()));
    let seen = query.clone();
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders/inbox-id/messages"))
        .respond_with(move |request: &Request| {
            *seen.lock().unwrap() = request.url.query().unwrap_or_default().to_owned();
            ResponseTemplate::new(200).set_body_json(json!({"@odata.count": 3, "value": [
                message("m3", "c1", "inbox-id", "2026-12-20T12:00:00Z", false),
                message("m2", "c2", "inbox-id", "2026-12-20T11:00:00Z", true),
                message("m1", "c1", "inbox-id", "2026-12-20T10:00:00Z", true),
            ]}))
        })
        .mount(&server)
        .await;
    let options = ListOptions { filter: QuickFilter::Unread, grouped: true };
    let page = graph.list("inbox-id", &options, 10).await.unwrap();
    let ids: Vec<&str> = page.emails.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["m3", "m2"]);
    assert_eq!(page.thread_sizes["c1"], 2);
    assert_eq!(page.total, Some(3));
    let query = url::form_urlencoded::parse(query.lock().unwrap().as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(query["$orderby"], "receivedDateTime desc");
    assert!(query["$filter"].starts_with("receivedDateTime ge"), "Graph sorts only by a filtered property");
    assert!(query["$filter"].ends_with("isRead eq false"));
}

#[tokio::test]
async fn delta_reports_new_changed_and_removed_mail() {
    let (server, graph) = graph().await;
    well_known(&server).await;
    let base = server.uri();
    // The first round only learns the delta links.
    Mock::given(method("GET"))
        .and(path_regex(r"^/v1\.0/me/mailFolders/[a-z]+-id/messages/delta$"))
        .respond_with(move |request: &Request| {
            let folder = request.url.path().split('/').nth(4).unwrap().to_owned();
            if request.url.query().is_some_and(|q| q.contains("deltatoken")) {
                let value = match folder.as_str() {
                    "inbox-id" => json!([
                        message("new", "c9", "inbox-id", "2099-01-01T00:00:00Z", false),
                        message("moved", "c8", "inbox-id", "2026-01-01T00:00:00Z", true),
                        {"id": "gone", "@removed": {"reason": "deleted"}}
                    ]),
                    "junk-id" => json!([{"id": "moved", "@removed": {"reason": "deleted"}}]),
                    _ => json!([]),
                };
                ResponseTemplate::new(200).set_body_json(json!({
                    "value": value,
                    "@odata.deltaLink": format!("{base}/v1.0/me/mailFolders/{folder}/messages/delta?$deltatoken=2"),
                }))
            } else if request.url.query().is_some_and(|q| q.contains("skiptoken")) {
                ResponseTemplate::new(200).set_body_json(json!({
                    "value": [],
                    "@odata.deltaLink": format!("{base}/v1.0/me/mailFolders/{folder}/messages/delta?$deltatoken=1"),
                }))
            } else {
                assert!(request.url.query().unwrap().contains("receivedDateTime"));
                ResponseTemplate::new(200).set_body_json(json!({
                    "value": [message("old", "c0", &folder, "2026-12-01T00:00:00Z", true)],
                    "@odata.nextLink": format!("{base}/v1.0/me/mailFolders/{folder}/messages/delta?$skiptoken=a"),
                }))
            }
        })
        .mount(&server)
        .await;
    let state = graph.mail_state().await.unwrap();
    let parsed: SyncState = serde_json::from_str(&state).unwrap();
    assert_eq!(parsed.len(), 4, "inbox, sent, drafts and junk are followed");
    assert!(parsed["inbox-id"].link.ends_with("deltatoken=1"));

    let changes = graph.mail_changes(&state, 500).await.unwrap().unwrap();
    let changed: Vec<&str> = changes.changed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(changed, ["new", "moved"]);
    assert_eq!(changes.created, ["new"]);
    assert_eq!(changes.destroyed, ["gone"], "a message moved between followed folders stays");
    assert!(!changes.has_more);
    let next: SyncState = serde_json::from_str(&changes.new_state).unwrap();
    assert!(next["inbox-id"].link.ends_with("deltatoken=2"));
}

#[tokio::test]
async fn a_forgotten_delta_starts_over() {
    let (server, graph) = graph().await;
    well_known(&server).await;
    Mock::given(method("GET"))
        .and(path_regex(r"/messages/delta$"))
        .respond_with(
            ResponseTemplate::new(410)
                .set_body_json(json!({"error": {"code": "SyncStateNotFound", "message": "expired"}})),
        )
        .mount(&server)
        .await;
    let link = |folder: &str| FolderDelta {
        link: format!("{}/v1.0/me/mailFolders/{folder}/messages/delta?$deltatoken=x", server.uri()),
        at: 0,
    };
    let state: SyncState =
        ["inbox-id", "sent-id", "drafts-id", "junk-id"].iter().map(|f| (f.to_string(), link(f))).collect();
    let changes = graph.mail_changes(&serde_json::to_string(&state).unwrap(), 500).await.unwrap();
    assert!(changes.is_none());
    // A folder that was not followed before (a new archive) starts over too.
    let mut partial = state.clone();
    partial.remove("junk-id");
    assert!(graph.mail_changes(&serde_json::to_string(&partial).unwrap(), 500).await.unwrap().is_none());
}

#[tokio::test]
async fn conversations_open_with_their_mime_bodies() {
    let (server, graph) = graph().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(|request: &Request| {
            assert!(
                request.url.query().unwrap().contains("conversationId+eq+%27c1%27")
                    || request.url.query().unwrap().contains("conversationId%20eq%20%27c1%27")
            );
            ResponseTemplate::new(200).set_body_json(json!({"value": [
                message("m2", "c1", "inbox-id", "2026-12-20T11:00:00Z", true),
                message("m1", "c1", "inbox-id", "2026-12-20T10:00:00Z", true),
            ]}))
        })
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/v1\.0/me/messages/m[12]/\$value$"))
        .respond_with(|request: &Request| {
            let id = request.url.path().split('/').nth(4).unwrap();
            ResponseTemplate::new(200)
                .set_body_bytes(format!("From: bea@example.org\r\nSubject: {id}\r\n\r\nText von {id}\r\n"))
        })
        .mount(&server)
        .await;
    let thread = graph.thread("c1").await.unwrap();
    let ids: Vec<&str> = thread.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["m1", "m2"], "oldest first");
    assert!(thread[0].body_values.values().any(|v| v.value.contains("Text von m1")));
    assert_eq!(thread[0].thread_id, "c1");
}

#[tokio::test]
async fn keywords_and_moves_go_out_as_batches() {
    let (server, graph) = graph().await;
    let seen = std::sync::Arc::new(StdMutex::new(Vec::new()));
    let log = seen.clone();
    batch(&server, move |method, url, body| {
        log.lock().unwrap().push((method.to_owned(), url.to_owned(), body.clone()));
        if url.contains("/gone") {
            return (404, json!({"error": {"code": "ErrorItemNotFound", "message": "gone"}}));
        }
        (200, json!({}))
    })
    .await;
    graph.set_keyword(&["a".into(), "gone".into()], keyword::FLAGGED, true).await.unwrap();
    let email = |id: &str, folder: &str| Email { mailbox_ids: [(folder.to_owned(), true)].into(), ..message_email(id) };
    graph.move_emails(&[email("a", "inbox-id"), email("b", "sent-id")], "inbox-id", "archive-id").await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[0], ("PATCH".into(), "/me/messages/a".into(), json!({"flag": {"flagStatus": "flagged"}})));
    assert_eq!(seen[2], ("POST".into(), "/me/messages/a/move".into(), json!({"destinationId": "archive-id"})));
    assert_eq!(seen.len(), 3, "only the message in the source folder moves");
}

/// Exchange sends a receipt when a message that asks for one is marked as
/// read. Kastell takes the request back before that.
#[tokio::test]
async fn marking_as_read_sends_no_receipts() {
    let (server, graph) = graph().await;
    let changes = std::sync::Arc::new(StdMutex::new(Vec::new()));
    let log = changes.clone();
    batch(&server, move |method, url, body| {
        if url.contains("/gone") {
            return (404, json!({"error": {"code": "ErrorItemNotFound", "message": "gone"}}));
        }
        if method == "GET" {
            let asks = url.starts_with("/me/messages/asks");
            return (200, json!({"isRead": false, "isReadReceiptRequested": asks}));
        }
        log.lock().unwrap().push((url.to_owned(), body.clone()));
        (200, json!({}))
    })
    .await;
    let take_back = ("/me/messages/asks".to_owned(), json!({"isReadReceiptRequested": false}));
    let read = |id: &str| (format!("/me/messages/{id}"), json!({"isRead": true}));
    graph.set_keyword(&["plain".into(), "asks".into(), "gone".into()], keyword::SEEN, true).await.unwrap();
    assert_eq!(std::mem::take(&mut *changes.lock().unwrap()), [take_back.clone(), read("plain"), read("asks")]);

    // The whole folder.
    let listed = std::sync::atomic::AtomicBool::new(false);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders/inbox-id/messages"))
        .respond_with(move |_: &Request| {
            let first = !listed.swap(true, std::sync::atomic::Ordering::SeqCst);
            let unread = json!([{"id": "plain"}, {"id": "asks", "isReadReceiptRequested": true}]);
            ResponseTemplate::new(200).set_body_json(json!({"value": if first { unread } else { json!([]) }}))
        })
        .mount(&server)
        .await;
    graph.mark_mailbox_read("inbox-id").await.unwrap();
    assert_eq!(*changes.lock().unwrap(), [take_back, read("plain"), read("asks")]);
}

fn message_email(id: &str) -> Email {
    GraphMessage { id: id.into(), ..GraphMessage::default() }.to_email()
}

fn draft(body: &str) -> Draft {
    Draft {
        identity_id: "imap".into(),
        from: Some(Address { name: Some("Ada".into()), email: "ada@outlook.com".into() }),
        to: vec![Address { name: None, email: "bea@example.org".into() }],
        cc: Vec::new(),
        bcc: vec![Address { name: None, email: "geheim@example.org".into() }],
        reply_to: Vec::new(),
        subject: "Hallo".into(),
        body: body.into(),
        html: None,
        in_reply_to: Vec::new(),
        references: Vec::new(),
        attachments: Vec::new(),
        saved_as: None,
        sign: false,
        encrypt: false,
        smime: false,
        autocrypt: None,
        request_receipt: false,
    }
}

#[tokio::test]
async fn small_messages_go_out_as_mime_with_bcc() {
    let (server, graph) = graph().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/sendMail"))
        .respond_with(|request: &Request| {
            let raw = base64::engine::general_purpose::STANDARD.decode(&request.body).unwrap();
            let raw = String::from_utf8(raw).unwrap();
            assert!(raw.contains("Subject: Hallo"));
            assert!(raw.contains("geheim@example.org"), "Graph needs Bcc in the headers");
            assert!(raw.contains("Disposition-Notification-To: \"Ada\" <ada@outlook.com>"), "{raw}");
            ResponseTemplate::new(202)
        })
        .expect(1)
        .mount(&server)
        .await;
    let asking = Draft { request_receipt: true, ..draft("Wie geht's?") };
    let sent = graph.send(&asking, "drafts-id", "sent-id", 0).await.unwrap();
    assert!(sent.send_at.is_none());

    // A message built elsewhere gets its Bcc too.
    let raw = with_bcc(b"Subject: x\r\n\r\nbody".to_vec(), &draft("").bcc);
    assert!(raw.starts_with(b"Bcc: geheim@example.org\r\n"));
    assert_eq!(with_bcc(raw.clone(), &draft("").bcc), raw, "only once");
}

#[tokio::test]
async fn large_attachments_go_through_an_upload_session() {
    let (server, graph) = graph().await;
    let uploaded = std::sync::Arc::new(StdMutex::new(0usize));
    let counted = uploaded.clone();
    let upload_url = format!("{}/upload/session-1", server.uri());
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages"))
        .respond_with(|request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["bccRecipients"][0]["emailAddress"]["address"], "geheim@example.org");
            assert_eq!(body["isReadReceiptRequested"], true);
            ResponseTemplate::new(201).set_body_json(json!({"id": "draft-1"}))
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/draft-1/attachments/createUploadSession"))
        .respond_with(move |_: &Request| ResponseTemplate::new(201).set_body_json(json!({"uploadUrl": upload_url})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(move |request: &Request| {
            assert!(request.headers.get("authorization").is_none(), "the session URL carries its own rights");
            *counted.lock().unwrap() += request.body.len();
            ResponseTemplate::new(200)
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/draft-1/send"))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(&server)
        .await;
    let data = vec![7u8; MIME_LIMIT + 1024];
    let mut large = Draft { request_receipt: true, ..draft("Anbei") };
    large.attachments.push(Attachment::from_data(data.clone(), "gross.zip", "application/zip"));
    graph.send(&large, "drafts-id", "sent-id", 0).await.unwrap();
    assert_eq!(*uploaded.lock().unwrap(), data.len());
}

/// Beside a large file, an image in the text goes to Graph on its own and
/// has to say where it belongs, whatever its size.
#[tokio::test]
async fn large_messages_keep_images_in_the_text() {
    let (server, graph) = graph().await;
    let attached = Arc::new(StdMutex::new(Vec::new()));
    let upload_url = format!("{}/upload/session-1", server.uri());
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "draft-1"})))
        .mount(&server)
        .await;
    let seen = attached.clone();
    Mock::given(method("POST"))
        .and(path_regex("^/v1.0/me/messages/draft-1/attachments(/createUploadSession)?$"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let item = body.get("AttachmentItem").unwrap_or(&body);
            seen.lock().unwrap().push((
                item["name"].as_str().unwrap().to_owned(),
                item["isInline"].as_bool().unwrap_or_default(),
                item["contentId"].as_str().map(str::to_owned),
            ));
            ResponseTemplate::new(201).set_body_json(json!({"uploadUrl": upload_url}))
        })
        .mount(&server)
        .await;
    Mock::given(method("PUT")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/draft-1/send"))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(&server)
        .await;

    let image = |name: &str, cid: &str, size: usize| Attachment {
        cid: Some(cid.into()),
        ..Attachment::from_data(vec![7u8; size], name, "image/png")
    };
    let mut large = draft("Anbei");
    large.html = Some("<img src=\"cid:klein@kastell\"><img src=\"cid:gross@kastell\">".into());
    large.attachments = vec![
        image("klein.png", "klein@kastell", 10),
        image("gross.png", "gross@kastell", MIME_LIMIT + 1024),
        image("ungenutzt.png", "ungenutzt@kastell", 10),
    ];
    graph.send(&large, "drafts-id", "sent-id", 0).await.unwrap();
    let expected = [
        ("klein.png".to_owned(), true, Some("klein@kastell".to_owned())),
        ("gross.png".to_owned(), true, Some("gross@kastell".to_owned())),
        ("ungenutzt.png".to_owned(), false, None),
    ];
    assert_eq!(*attached.lock().unwrap(), expected);
}

#[tokio::test]
async fn attachments_download_from_the_mime_source() {
    let (server, graph) = graph().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/m1/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(
            "Subject: x\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n\
Text\r\n--b\r\nContent-Type: text/csv\r\nContent-Disposition: attachment; filename=a.csv\r\n\r\na;b\r\n--b--\r\n",
        ))
        .mount(&server)
        .await;
    let summary = GraphMessage { id: "m1".into(), ..GraphMessage::default() };
    let raw = graph.download("m1", "message/rfc822", "").await.unwrap();
    let email = summary.to_email_with_body(&raw);
    let blob = email.attachments[0].blob_id.clone().unwrap();
    assert_eq!(graph.download(&blob, "text/csv", "a.csv").await.unwrap(), b"a;b");
}

#[tokio::test]
async fn moves_folders_into_others_and_to_the_top() {
    let (server, graph) = graph().await;
    let targets = Arc::new(StdMutex::new(Vec::new()));
    let seen = targets.clone();
    Mock::given(method("POST"))
        .and(path("/v1.0/me/mailFolders/work/move"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let mut seen = seen.lock().unwrap();
            seen.push(body["destinationId"].as_str().unwrap().to_owned());
            // The id usually stays; Graph does not promise it.
            let id = if seen.len() == 1 { "work" } else { "work-2" };
            ResponseTemplate::new(200).set_body_json(json!({"id": id, "displayName": "Work"}))
        })
        .mount(&server)
        .await;
    let change = |from, to| MailboxMove { id: "work", parent: Some((from, to)), order: &[] };
    assert!(graph.move_mailbox(change(None, Some("old"))).await.unwrap().is_empty());
    let ids = graph.move_mailbox(change(Some("old"), None)).await.unwrap();
    assert_eq!(ids, [("work".to_owned(), "work-2".to_owned())].into());
    assert_eq!(*targets.lock().unwrap(), ["old", "msgfolderroot"]);
}
