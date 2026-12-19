//! The MCP tools against a real Stalwart server, through an MCP client.
//!
//! Start the server with `scripts/stalwart-test-server.sh` and export the
//! variables it prints. Without them the tests are skipped.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Session;
use kastell_core::account::{Account, EmailAddress};
use kastell_core::http::{self, HttpOptions};
use kastell_core::mcp::{Access, Action};
use kastell_core::secrets::MemoryStore;
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use serde_json::{Value, json};
use url::Url;

async fn signed_in() -> Option<(Arc<Kastell>, Account)> {
    let get = |name| std::env::var(name).ok();
    let Some(url) = get("KASTELL_TEST_JMAP_URL") else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping Stalwart integration test");
        return None;
    };
    let email = get("KASTELL_TEST_EMAIL").expect("KASTELL_TEST_EMAIL");
    let password = get("KASTELL_TEST_PASSWORD").expect("KASTELL_TEST_PASSWORD");
    // The test server uses a self-signed certificate.
    let http = http::client(&HttpOptions { accept_invalid_certs: true }).unwrap();
    let core = Kastell::new(http, Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let account = core
        .add_password_account(EmailAddress::parse(&email).unwrap(), Url::parse(&url).unwrap(), email.clone(), password)
        .await
        .unwrap();
    Some((Arc::new(core), account))
}

fn tag() -> String {
    format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

/// Plays the user in the Kastell window: waits for the next request and
/// answers it. Returns what was asked.
fn answer_next(core: &Arc<Kastell>, approve: bool) -> tokio::task::JoinHandle<Action> {
    let core = core.clone();
    tokio::spawn(async move {
        for _ in 0..100 {
            if let Some(request) = core.pending_mcp_requests().unwrap().into_iter().next() {
                assert!(core.decide_mcp_request(&request.id, approve).unwrap());
                return request.action;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no confirmation request arrived");
    })
}

/// Searches until a message with the subject is found.
async fn find(session: &Session, account: &str, subject: &str) -> Value {
    for _ in 0..40 {
        let found = session.call("search", json!({ "account": account, "query": subject })).await.unwrap();
        let hit = found["messages"].as_array().unwrap().iter().find(|m| m["subject"] == subject).cloned();
        if let Some(message) = hit {
            return message;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("{subject:?} was not found");
}

fn subjects(listing: &Value) -> Vec<String> {
    listing["messages"].as_array().unwrap().iter().map(|m| m["subject"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn reads_mailboxes_and_refuses_drafts_by_default() {
    let Some((core, account)) = signed_in().await else { return };
    let session = Session::start(core, Duration::from_secs(5)).await;
    let email = account.email.to_string();

    let accounts = session.call("list_accounts", json!({})).await.unwrap();
    assert_eq!(accounts["accounts"][0]["access"], "read");

    let mailboxes = session.call("list_mailboxes", json!({ "account": email })).await.unwrap();
    let roles: Vec<&str> =
        mailboxes["mailboxes"].as_array().unwrap().iter().filter_map(|m| m["role"].as_str()).collect();
    assert_eq!(roles.first(), Some(&"inbox"), "inbox comes first: {roles:?}");
    for role in ["drafts", "sent", "trash"] {
        assert!(roles.contains(&role), "{role} in {roles:?}");
    }
    session.call("list_messages", json!({ "account": email, "mailbox": "sent", "limit": 5 })).await.unwrap();
    let error = session.call("list_messages", json!({ "account": email, "mailbox": "nope" })).await.unwrap_err();
    assert!(error.contains("no mailbox"), "{error}");

    let error = session.call("create_draft", json!({ "account": email, "to": email, "body": "Hi" })).await.unwrap_err();
    assert!(error.contains("read-only"), "{error}");
}

#[tokio::test]
async fn drafts_are_sent_and_deleted_only_after_confirmation() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let subject = format!("MCP {}", tag());

    // The draft lands in drafts and nothing is sent yet.
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": subject, "body": "Hallo von Claude" }))
        .await
        .unwrap();
    let draft_id = created["draft_id"].as_str().unwrap().to_owned();
    let drafts = session.call("list_messages", json!({ "account": email, "mailbox": "drafts", "limit": 50 })).await;
    assert!(subjects(&drafts.unwrap()).contains(&subject));

    // The user says no: the draft stays.
    let user = answer_next(&core, false);
    let error = session.call("send_draft", json!({ "account": email, "draft_id": draft_id })).await.unwrap_err();
    assert!(error.contains("declined"), "{error}");
    let Action::Send { to, subject: asked, .. } = user.await.unwrap() else { panic!("a send request") };
    assert_eq!((to, asked), (vec![email.clone()], subject.clone()));

    // The user agrees: it arrives.
    let user = answer_next(&core, true);
    session.call("send_draft", json!({ "account": email, "draft_id": draft_id })).await.unwrap();
    user.await.unwrap();
    let received = find(&session, &email, &subject).await;
    let thread_id = received["thread_id"].as_str().unwrap().to_owned();

    let thread = session.call("read_thread", json!({ "account": email, "thread_id": thread_id })).await.unwrap();
    let text = thread["messages"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Hallo von Claude"), "{text}");

    // A reply joins the conversation.
    let reply = session
        .call("create_draft", json!({ "account": email, "body": "Danke!", "reply_to_message_id": received["id"] }))
        .await
        .unwrap();
    assert_eq!(reply["subject"], format!("Re: {subject}"));
    assert!(reply["to"].as_str().unwrap().contains(&email));

    // Deleting needs a yes as well.
    let user = answer_next(&core, true);
    session
        .call("delete_thread", json!({ "account": email, "thread_id": thread_id, "mailbox": "inbox" }))
        .await
        .unwrap();
    let Action::Delete { subject: asked, .. } = user.await.unwrap() else { panic!("a delete request") };
    assert_eq!(asked, subject);
    let inbox = session.call("list_messages", json!({ "account": email, "limit": 100 })).await.unwrap();
    assert!(!subjects(&inbox).contains(&subject));
}

#[tokio::test]
async fn unanswered_requests_expire() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_millis(500)).await;
    let email = account.email.to_string();
    let subject = format!("MCP timeout {}", tag());
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": subject, "body": "Später" }))
        .await
        .unwrap();

    let error = session.call("send_draft", json!({ "account": email, "draft_id": created["draft_id"] })).await;
    assert!(error.unwrap_err().contains("in time"));
    assert!(core.pending_mcp_requests().unwrap().is_empty(), "the request expired");
    let drafts = session.call("list_messages", json!({ "account": email, "mailbox": "drafts", "limit": 50 })).await;
    assert!(subjects(&drafts.unwrap()).contains(&subject), "the draft is still there");
}

/// Calendar and contacts: an event is added and deleted only after the
/// user agrees, shows in list_events, and contacts are found by name.
#[tokio::test]
async fn plans_events_and_finds_contacts() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let title = format!("MCP Termin {}", tag());

    let calendars = session.call("list_calendars", json!({ "account": email })).await.unwrap();
    let list = calendars["calendars"].as_array().unwrap();
    assert!(list.iter().any(|c| c["default"] == true && c["writable"] == true), "{calendars}");

    let error = session
        .call(
            "create_event",
            json!({ "account": email, "title": title, "start": "2027-08-10T10:00", "end": "2027-08-10T09:00" }),
        )
        .await
        .unwrap_err();
    assert!(error.contains("ends before"), "{error}");

    // The user says no: nothing is added.
    let user = answer_next(&core, false);
    let args = json!({ "account": email, "title": title, "start": "2027-08-10T10:00", "location": "Büro",
        "time_zone": "Europe/Berlin" });
    let error = session.call("create_event", args.clone()).await.unwrap_err();
    assert!(error.contains("declined"), "{error}");
    let Action::CreateEvent { title: asked, when, .. } = user.await.unwrap() else { panic!("an event request") };
    assert_eq!((asked.as_str(), when.as_str()), (title.as_str(), "2027-08-10 10:00"));

    // The user agrees: the event is there for an hour.
    let user = answer_next(&core, true);
    let created = session.call("create_event", args).await.unwrap();
    user.await.unwrap();
    let event_id = created["event_id"].as_str().unwrap().to_owned();
    let events = session
        .call(
            "list_events",
            json!({ "account": email, "from": "2027-08-09", "to": "2027-08-11", "query": "mcp termin" }),
        )
        .await
        .unwrap();
    let found = events["events"].as_array().unwrap().iter().find(|e| e["id"] == event_id).cloned().expect("listed");
    assert_eq!(found["title"], title.as_str());
    // Times come in the computer's zone; the moment is what counts.
    let at = |value: &Value| value.as_str().unwrap().parse::<jiff::Timestamp>().unwrap();
    assert_eq!(at(&found["start"]), "2027-08-10T10:00:00+02:00".parse().unwrap());
    assert_eq!(at(&found["end"]), "2027-08-10T11:00:00+02:00".parse().unwrap());
    assert_eq!(found["location"], "Büro");
    let error = session
        .call("list_events", json!({ "account": email, "from": "2027-01-01", "to": "2029-01-01" }))
        .await
        .unwrap_err();
    assert!(error.contains("a year"), "{error}");

    let user = answer_next(&core, true);
    session.call("delete_event", json!({ "account": email, "event_id": event_id })).await.unwrap();
    let Action::DeleteEvent { title: asked, .. } = user.await.unwrap() else { panic!("a delete request") };
    assert_eq!(asked, title);
    let events = session
        .call("list_events", json!({ "account": email, "from": "2027-08-10", "query": "mcp termin" }))
        .await
        .unwrap();
    assert!(events["events"].as_array().unwrap().iter().all(|e| e["id"] != event_id));

    // Contacts.
    let surname = format!("Hopper{}", tag());
    let draft = kastell_core::model::ContactDraft {
        given: "Grace".into(),
        surname: surname.clone(),
        emails: vec![kastell_core::model::ContactEmail {
            address: "grace@example.org".into(),
            label: kastell_core::model::Label::Work,
        }],
        ..Default::default()
    };
    let contact = core.save_contact(&account, None, &draft).await.unwrap();
    let found = session.call("search_contacts", json!({ "account": email, "query": surname })).await.unwrap();
    let contacts = found["contacts"].as_array().unwrap();
    assert_eq!(contacts.len(), 1, "{found}");
    assert_eq!(contacts[0]["name"], format!("Grace {surname}"));
    assert_eq!(contacts[0]["emails"], json!(["grace@example.org"]));
    core.delete_contact(&account, &contact.id).await.unwrap();
}

#[tokio::test]
async fn reads_files_and_attaches_them_to_drafts() {
    let Some((core, account)) = signed_in().await else { return };
    let session = Session::start(core.clone(), Duration::from_secs(5)).await;
    let email = account.email.to_string();
    let tag = tag();
    let folder_name = format!("MCP {tag}");
    let folder = core.create_file_folder(&account, None, &folder_name).await.unwrap();
    let on_exists = kastell_core::model::OnExists::Fail;
    let text = format!("Angebot {tag}: 1200 Euro");
    core.upload_file(&account, Some(&folder.id), "angebot.txt", text.clone().into_bytes(), on_exists).await.unwrap();
    core.upload_file(&account, Some(&folder.id), "bild.png", vec![0x89, b'P', b'N', b'G', 0, 1, 2], on_exists)
        .await
        .unwrap();

    // The top lists the folder; the folder by path lists its files.
    let top = session.call("list_files", json!({ "account": email })).await.unwrap();
    assert!(top["files"].as_array().unwrap().iter().any(|f| f["name"] == folder_name && f["kind"] == "folder"));
    let listed = session.call("list_files", json!({ "account": email, "folder": folder_name })).await.unwrap();
    let names: Vec<&str> = listed["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["angebot.txt", "bild.png"]);
    assert_eq!(listed["files"][0]["folder"], folder_name.as_str());

    // Text comes back as text, the picture only as what it is.
    let path = format!("{folder_name}/angebot.txt");
    let read = session.call("read_file", json!({ "account": email, "file": path })).await.unwrap();
    assert_eq!(read["text"], text.as_str());
    let picture = session.call("read_file", json!({ "account": email, "file": format!("{folder_name}/bild.png") }));
    let picture = picture.await.unwrap();
    assert!(picture["text"].is_null());
    assert!(picture["note"].as_str().unwrap().contains("image/png"), "{picture}");
    let error = session.call("read_file", json!({ "account": email, "file": "nope/nothing.txt" })).await.unwrap_err();
    assert!(error.contains("no file"), "{error}");

    // The server finds it by its content.
    let mut found = false;
    for _ in 0..40 {
        let hits = session.call("search_files", json!({ "account": email, "query": tag })).await.unwrap();
        if hits["files"].as_array().unwrap().iter().any(|f| f["name"] == "angebot.txt") {
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(found, "search_files finds the file by its content");

    // Attaching needs draft access.
    let error =
        session.call("attach_file", json!({ "account": email, "draft_id": "x", "file": path })).await.unwrap_err();
    assert!(error.contains("read-only"), "{error}");
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let subject = format!("Angebot {tag}");
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": subject, "body": "Anbei" }))
        .await
        .unwrap();
    let attached = session
        .call("attach_file", json!({ "account": email, "draft_id": created["draft_id"], "file": path }))
        .await
        .unwrap();
    assert_eq!(attached["subject"], subject.as_str());
    let draft_id = attached["draft_id"].as_str().unwrap().to_owned();
    let draft = core.email(&account, &draft_id).await.unwrap().expect("the new draft");
    let names: Vec<_> = draft.attachments.iter().filter_map(|a| a.name.clone()).collect();
    assert_eq!(names, ["angebot.txt"]);
    let drafts = session.call("list_messages", json!({ "account": email, "mailbox": "drafts", "limit": 100 })).await;
    let count = subjects(&drafts.unwrap()).iter().filter(|s| **s == subject).count();
    assert_eq!(count, 1, "the old draft is replaced");

    core.discard_draft(&account, &draft_id).await.unwrap();
    core.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
}
