//! Reading messages.

use kastell_core::model::{Email, EmailPage, Mailbox};
use serde_json::json;

use super::*;

/// An account without a connection, with one conversation of HTML messages.
fn with_messages(bodies: &[&str]) -> AppState {
    let account = offline_imap_account();
    let folders: Vec<Mailbox> =
        serde_json::from_value(json!([{"id": "INBOX", "name": "Inbox", "role": "inbox"}])).unwrap();
    let message = |(n, body): (usize, &&str)| {
        json!({
            "id": format!("m{n}"), "threadId": "t", "mailboxIds": {"INBOX": true}, "keywords": {"$seen": true},
            "from": [{"name": "Ada", "email": "ada@example.org"}], "subject": "News",
            "receivedAt": format!("2026-12-24T12:{n:02}:00Z"),
            "htmlBody": [{"partId": "h", "type": "text/html"}], "bodyValues": {"h": {"value": body}}
        })
    };
    let messages: Vec<_> = bodies.iter().enumerate().map(message).collect();
    let emails: Vec<Email> = serde_json::from_value(json!(messages)).unwrap();
    let page = EmailPage {
        emails: emails.clone(),
        thread_sizes: Default::default(),
        position: 0,
        total: None,
        query_state: String::new(),
    };
    AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
        store.save_page(account.id, "INBOX", &page).unwrap();
        store.save_emails(account.id, &emails, true).unwrap();
    })
}

fn open_conversation(
    cx: &mut TestAppContext,
    state: AppState,
) -> (WindowHandle<Root>, Entity<kastell_desktop::mail_view::MailView>) {
    let (window, main) = open_main_window_with(cx, state);
    cx.run_until_parked();
    let view = cx.update(|cx| main.read(cx).mail_view().unwrap().clone());
    cx.update(|cx| view.update(cx, |view, cx| view.select_thread("t".into(), cx)));
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).open_thread().is_some()));
    (window, view)
}

/// The threads of tests have less memory for their calls than the main
/// thread, and without optimization they need more of it.
#[gpui_kit::test]
fn a_deeply_nested_message_opens(cx: &mut TestAppContext) {
    for tag in ["blockquote", "ul><li", "table><tr><td", "b"] {
        let html = format!("<{}>Hello", vec![tag; 1000].join("><"));
        let (window, _) = open_conversation(cx, with_messages(&[&html]));
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    }
}
