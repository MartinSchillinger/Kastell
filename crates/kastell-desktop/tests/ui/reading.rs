//! Reading messages.

use kastell_core::model::{Email, EmailPage, Mailbox};
use kastell_desktop::mail_view::MailView;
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

fn open_conversation(cx: &mut TestAppContext, state: AppState) -> (WindowHandle<Root>, Entity<MailView>) {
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

fn search_for(cx: &mut TestAppContext, window: WindowHandle<Root>, view: &Entity<MailView>, text: &str) {
    cx.update_window(window.into(), |_, window, cx| view.update(cx, |view, cx| view.search_for(text, window, cx)))
        .unwrap();
}

/// A large mailbox takes a while to search, and the window goes on
/// meanwhile. What another search has replaced does not come back.
#[gpui_kit::test]
fn the_window_does_not_wait_for_a_search(cx: &mut TestAppContext) {
    let (window, view) = open_conversation(cx, with_messages(&["<p>Winter coat</p>"]));
    let found = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).listing().len());
    assert_eq!(found(cx), 1);
    search_for(cx, window, &view, "nowhere");
    assert_eq!(found(cx), 1, "the list waits for the results");
    search_for(cx, window, &view, "coat");
    let done = |cx: &mut TestAppContext| cx.update(|cx| !view.read(cx).is_loading());
    wait_until(cx, done);
    assert_eq!(found(cx), 1);
    search_for(cx, window, &view, "nowhere");
    wait_until(cx, done);
    assert_eq!(found(cx), 0);
}

/// Conversations chosen while the results are on their way are not in the
/// list any more afterwards, so they must not stay chosen.
#[gpui_kit::test]
fn results_of_a_search_take_the_choice_with_them(cx: &mut TestAppContext) {
    let (window, view) = open_conversation(cx, with_messages(&["<p>Winter coat</p>"]));
    search_for(cx, window, &view, "nowhere");
    cx.update(|cx| view.update(cx, |view, cx| view.select_all(cx)));
    assert_eq!(cx.update(|cx| view.read(cx).checked().len()), 1);
    wait_until(cx, |cx| cx.update(|cx| !view.read(cx).is_loading()));
    assert_eq!(cx.update(|cx| view.read(cx).checked().len()), 0);
}
