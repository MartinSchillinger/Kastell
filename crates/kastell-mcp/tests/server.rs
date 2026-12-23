//! The MCP protocol and Kastell's access rules, without a mail server.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Session;
use kastell_core::account::{Account, AuthMethod, EmailAddress};
use kastell_core::http::{self, HttpOptions};
use kastell_core::mcp::Access;
use kastell_core::secrets::MemoryStore;
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use serde_json::json;
use url::Url;

fn account(store: &Store, email: &str) -> Account {
    let account = Account::jmap(
        EmailAddress::parse(email).unwrap(),
        // Nothing listens there, so a test that reaches the network fails fast.
        Url::parse("http://127.0.0.1:9/jmap/session").unwrap(),
        AuthMethod::Password { username: email.into() },
    );
    store.save_account(&account).unwrap();
    account
}

/// Three accounts: read-only, draft and off (the default).
fn core() -> (Arc<Kastell>, [Account; 3]) {
    let store = Store::open_in_memory().unwrap();
    let read = account(&store, "read@example.com");
    let draft = account(&store, "draft@example.com");
    let off = account(&store, "off@example.com");
    store.set_mcp_access(draft.id, Access::Draft).unwrap();
    store.set_mcp_access(read.id, Access::Read).unwrap();
    let core = Kastell::new(http::client(&HttpOptions::default()).unwrap(), store, Arc::new(MemoryStore::default()));
    (Arc::new(core), [read, draft, off])
}

#[tokio::test]
async fn offers_the_mail_calendar_contact_and_file_tools() {
    let (core, _) = core();
    let session = Session::start(core, Duration::from_secs(1)).await;
    let info = session.client.peer_info().expect("server info");
    assert_eq!(info.server_info.as_ref().map(|i| i.name.as_str()), Some("kastell"));
    assert!(info.instructions.as_deref().unwrap_or_default().contains("confirmation"));

    let tools = session.client.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "answer_invitation",
            "attach_file",
            "cancel_send",
            "create_contact",
            "create_draft",
            "create_event",
            "create_folder",
            "create_mailbox",
            "delete_contact",
            "delete_event",
            "delete_files",
            "delete_mailbox",
            "delete_thread",
            "discard_draft",
            "forward_message",
            "get_vacation",
            "list_accounts",
            "list_calendars",
            "list_events",
            "list_files",
            "list_filters",
            "list_mailboxes",
            "list_messages",
            "mark_junk",
            "mark_threads",
            "move_event",
            "move_files",
            "move_threads",
            "read_attachment",
            "read_file",
            "read_invitation",
            "read_thread",
            "rename_file",
            "rename_mailbox",
            "save_attachment",
            "search",
            "search_contacts",
            "search_files",
            "send_draft",
            "set_filters",
            "set_vacation",
            "update_contact",
            "update_event",
            "upload_file",
        ]
    );
    for tool in &tools {
        assert!(tool.description.as_deref().is_some_and(|d| !d.is_empty()), "{} needs a description", tool.name);
        assert!(tool.output_schema.is_some(), "{} returns structured results", tool.name);
    }
    let draft = tools.iter().find(|t| t.name == "create_draft").unwrap();
    let required = draft.input_schema.get("required").unwrap();
    assert!(required.as_array().unwrap().contains(&json!("body")));
}

#[tokio::test]
async fn lists_only_accounts_that_are_not_off() {
    let (core, [read, draft, _]) = core();
    let session = Session::start(core, Duration::from_secs(1)).await;
    let listed = session.call("list_accounts", json!({})).await.unwrap();
    let mut accounts: Vec<(String, String)> = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["email"].as_str().unwrap().to_owned(), a["access"].as_str().unwrap().to_owned()))
        .collect();
    accounts.sort();
    assert_eq!(accounts, [(draft.email.to_string(), "draft".to_owned()), (read.email.to_string(), "read".to_owned())]);
}

#[tokio::test]
async fn hides_accounts_that_are_off() {
    let (core, [_, _, off]) = core();
    let session = Session::start(core, Duration::from_secs(1)).await;
    for key in [off.email.to_string(), off.id.to_string(), "nobody@example.com".into()] {
        let error = session.call("list_mailboxes", json!({ "account": key })).await.unwrap_err();
        assert!(error.starts_with("There is no account"), "{error}");
    }
}

#[tokio::test]
async fn read_only_accounts_refuse_every_change() {
    let (core, [read, _, _]) = core();
    let session = Session::start(core.clone(), Duration::from_secs(1)).await;
    let account = read.email.to_string();
    let calls = [
        ("create_draft", json!({ "account": account, "to": "a@example.com", "body": "Hi" })),
        ("send_draft", json!({ "account": account, "draft_id": "x" })),
        ("delete_thread", json!({ "account": account, "thread_id": "x" })),
        ("create_event", json!({ "account": account, "title": "T", "start": "2027-01-01" })),
        ("delete_event", json!({ "account": account, "event_id": "x" })),
        ("mark_threads", json!({ "account": account, "thread_ids": ["x"], "read": true })),
        ("move_threads", json!({ "account": account, "thread_ids": ["x"], "to": "archive" })),
        ("mark_junk", json!({ "account": account, "thread_ids": ["x"] })),
        ("create_mailbox", json!({ "account": account, "name": "N" })),
        ("rename_mailbox", json!({ "account": account, "mailbox": "x", "name": "N" })),
        ("delete_mailbox", json!({ "account": account, "mailbox": "x" })),
        ("forward_message", json!({ "account": account, "message_id": "x", "to": "a@example.com" })),
        ("save_attachment", json!({ "account": account, "message_id": "x", "attachment": "0" })),
        ("discard_draft", json!({ "account": account, "draft_id": "x" })),
        ("cancel_send", json!({ "account": account, "email_id": "x", "submission_id": "y" })),
        ("update_event", json!({ "account": account, "event_id": "x", "title": "T" })),
        ("move_event", json!({ "account": account, "event_id": "x", "calendar": "c" })),
        ("answer_invitation", json!({ "account": account, "message_id": "x", "answer": "accepted" })),
        ("create_contact", json!({ "account": account, "given": "Ada" })),
        ("update_contact", json!({ "account": account, "contact_id": "x", "given": "Ada" })),
        ("delete_contact", json!({ "account": account, "contact_id": "x" })),
        ("set_vacation", json!({ "account": account, "enabled": false })),
        ("set_filters", json!({ "account": account, "rules": [] })),
        ("create_folder", json!({ "account": account, "name": "N" })),
        ("upload_file", json!({ "account": account, "name": "a.txt", "text": "x" })),
        ("rename_file", json!({ "account": account, "file": "x", "name": "N" })),
        ("move_files", json!({ "account": account, "files": ["x"] })),
        ("delete_files", json!({ "account": account, "files": ["x"] })),
    ];
    for (tool, args) in calls {
        let error = session.call(tool, args).await.unwrap_err();
        assert!(error.contains("read-only"), "{tool}: {error}");
    }
    assert!(core.pending_mcp_requests().unwrap().is_empty(), "nothing was asked");
}

#[tokio::test]
async fn reports_server_errors_as_tool_errors() {
    let (core, [_, draft, _]) = core();
    let session = Session::start(core, Duration::from_secs(1)).await;
    // No password is stored for the account, so the sign-in fails.
    let error = session.call("list_mailboxes", json!({ "account": draft.email.to_string() })).await.unwrap_err();
    assert_eq!(error, "authentication failed");
    let error = session.call("search", json!({ "account": draft.email.to_string(), "query": "  " })).await.unwrap_err();
    assert_eq!(error, "The search query is empty.");
}

#[tokio::test]
async fn checks_arguments_before_asking_the_server() {
    let (core, [_, draft, _]) = core();
    let session = Session::start(core.clone(), Duration::from_secs(1)).await;
    let account = draft.email.to_string();
    let calls = [
        ("mark_threads", json!({ "account": account, "thread_ids": [], "read": true }), "at least one"),
        ("mark_threads", json!({ "account": account, "thread_ids": ["t"] }), "read, flagged"),
        ("send_draft", json!({ "account": account, "draft_id": "d", "delay_minutes": 5000 }), "at most 1440"),
        ("answer_invitation", json!({ "account": account, "message_id": "m", "answer": "perhaps" }), "not an answer"),
        ("create_contact", json!({ "account": account, "emails": ["a@example.com"] }), "needs a name"),
        ("create_contact", json!({ "account": account, "given": "Ada", "emails": ["kein"] }), "Invalid email"),
        ("set_vacation", json!({ "account": account, "enabled": true }), "needs a text"),
        (
            "set_vacation",
            json!({ "account": account, "enabled": true, "text": "Weg", "first_day": "2027-02-02", "last_day": "2027-02-01" }),
            "before the first",
        ),
        ("upload_file", json!({ "account": account, "name": "a/b.txt", "text": "x" }), "without slashes"),
    ];
    for (tool, args, expected) in calls {
        let error = session.call(tool, args).await.unwrap_err();
        assert!(error.contains(expected), "{tool}: {error}");
    }
    assert!(core.pending_mcp_requests().unwrap().is_empty(), "nothing was asked");
}

#[tokio::test]
async fn says_when_entries_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kastell.db");
    let store = Store::open(&path).unwrap();
    let good = account(&store, "good@example.com");
    let broken = account(&store, "broken@example.com");
    store.set_mcp_access(good.id, Access::Read).unwrap();
    let core = Kastell::new(http::client(&HttpOptions::default()).unwrap(), store, Arc::new(MemoryStore::default()));
    let session = Session::start(Arc::new(core), Duration::from_secs(1)).await;
    let list = async || {
        let params = rmcp::model::CallToolRequestParams::new("list_accounts");
        serde_json::to_value(session.client.call_tool(params).await.unwrap()).unwrap()
    };
    assert_eq!(list().await["content"].as_array().unwrap().len(), 1, "nothing to say");

    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE accounts SET data = '{}' WHERE id = ?1", [broken.id.to_string()])
        .unwrap();
    let answer = list().await;
    assert_eq!(answer["structuredContent"]["accounts"].as_array().unwrap().len(), 1, "the other one still works");
    let note = answer["content"][1]["text"].as_str().unwrap();
    assert!(note.contains("may be incomplete. Affected: accounts."), "{note}");
}
