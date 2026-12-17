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
