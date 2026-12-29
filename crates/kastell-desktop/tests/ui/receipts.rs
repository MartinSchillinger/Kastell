//! Read receipts: asking for them, and the question about sending one.

use std::sync::{Arc, Mutex};

use kastell_core::account::Account;
use kastell_core::model::{Email, EmailPage, Mailbox as Folder, keyword};
use kastell_core::receipt::ReceiptPolicy;
use kastell_desktop::mail_view::{MailView, ReceiptState};
use serde_json::json;
use wiremock::MockServer;

use super::compose::write_offline;
use super::microsoft::{Mailbox, microsoft};
use super::server_settings::has;
use super::setting_saved::click;
use super::*;

type Handle = WindowHandle<Root>;

const QUESTION: &str = "Grace bittet um eine Lesebestätigung.";

fn label(cx: &mut TestAppContext, window: Handle, id: &'static str) -> Option<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id)?.label().map(str::to_owned)
    })
    .unwrap()
}

fn open(cx: &mut TestAppContext, state: AppState, thread: &str) -> (Handle, Entity<MailView>) {
    let (window, main) = open_main_window_with(cx, state);
    let view = cx.update(|cx| main.read(cx).mail_view().unwrap().clone());
    wait_until(cx, |cx| cx.update(|cx| !view.read(cx).listing().is_empty()));
    cx.update(|cx| view.update(cx, |view, cx| view.select_thread(thread.into(), cx)));
    (window, view)
}

fn state(cx: &mut TestAppContext, view: &Entity<MailView>) -> Option<ReceiptState> {
    view.read_with(cx, |view, _| view.receipt(0).map(|receipt| receipt.state))
}

/// An account without a connection, with a message by Grace that wants a
/// receipt sent to this address.
fn offline(to: &str, receipts: ReceiptPolicy) -> (AppState, Account) {
    let account = Account { receipts, ..offline_imap_account() };
    let folders: Vec<Folder> =
        serde_json::from_value(json!([{"id": "INBOX", "name": "Inbox", "role": "inbox"}])).unwrap();
    let emails: Vec<Email> = serde_json::from_value(json!([{
        "id": "m", "threadId": "t", "mailboxIds": {"INBOX": true}, "keywords": {}, "messageId": ["m@kastell.test"],
        "from": [{"name": "Grace", "email": "grace@kastell.test"}], "subject": "Frage",
        "receivedAt": "2026-12-24T12:00:00Z", "header:Return-Path:asRaw": "<grace@kastell.test>",
        "header:Disposition-Notification-To:asAddresses": [{"name": null, "email": to}],
        "textBody": [{"partId": "t", "type": "text/plain"}], "bodyValues": {"t": {"value": "Kommst du?"}}
    }]))
    .unwrap();
    let page = EmailPage {
        emails: emails.clone(),
        thread_sizes: Default::default(),
        position: 0,
        total: None,
        query_state: String::new(),
    };
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
        store.save_page(account.id, "INBOX", &page).unwrap();
        store.save_emails(account.id, &emails, true).unwrap();
    });
    (state, account)
}

#[gpui_kit::test]
fn an_open_question_can_be_declined_offline(cx: &mut TestAppContext) {
    let (app, account) = offline("grace@kastell.test", ReceiptPolicy::Ask);
    let core = app.core.clone();
    let (window, view) = open(cx, app, "t");
    wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Asked));
    assert_eq!(label(cx, window, "receipt-0").as_deref(), Some(QUESTION));
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(content_accessibility_problems(window, "a question"), [""; 0]);
    })
    .unwrap();
    click(cx, window, "receipt-decline-0");
    wait_until(cx, |cx| state(cx, &view).is_none());
    assert!(!has(cx, window, "receipt-0"));
    let emails = core.cached_thread(account.id, "t").unwrap();
    assert!(core.receipt_requests(&account, &emails).unwrap().is_empty(), "it does not come back");
}

/// What could not be sent is said, and can be sent again.
#[gpui_kit::test]
fn a_receipt_that_was_not_sent_stays_open(cx: &mut TestAppContext) {
    // Without a question, and after a click.
    for policy in [ReceiptPolicy::Send, ReceiptPolicy::Ask] {
        let (app, _) = offline("grace@kastell.test", policy);
        let (window, view) = open(cx, app, "t");
        if policy == ReceiptPolicy::Ask {
            wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Asked));
            click(cx, window, "receipt-send-0");
        }
        wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Failed));
        assert!(label(cx, window, "receipt-0").unwrap().starts_with("Das hat nicht geklappt."));
        // The other one is about the missing connection.
        wait_until(cx, |cx| toast_count(cx, window) == 2);
        assert!(has(cx, window, "receipt-send-0") && has(cx, window, "receipt-decline-0"));
    }
}

/// Otherwise anyone could have receipts sent to someone else.
#[gpui_kit::test]
fn a_receipt_to_someone_else_is_never_sent_without_asking(cx: &mut TestAppContext) {
    let (app, _) = offline("opfer@example.org", ReceiptPolicy::Send);
    let (window, view) = open(cx, app, "t");
    wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Asked));
    let text = format!("{QUESTION} Sie geht an opfer@example.org.");
    assert_eq!(label(cx, window, "receipt-0"), Some(text));
}

fn asked_by_exchange(cx: &mut TestAppContext) -> (Handle, Entity<MailView>, Arc<Mutex<Mailbox>>, MockServer) {
    let (app, _, mailbox, server) = microsoft(&["Frage"]);
    {
        let mut mailbox = mailbox.lock().unwrap();
        (mailbox.messages[0].read, mailbox.messages[0].asks) = (false, true);
    }
    let (window, view) = open(cx, app, "Frage");
    wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Asked));
    (window, view, mailbox, server)
}

fn unread(cx: &mut TestAppContext, view: &Entity<MailView>) -> bool {
    view.read_with(cx, |view, _| view.listing()[0].email.is_unread())
}

/// Exchange sends the receipt as soon as the message is read, so it stays
/// unread until the user has answered.
#[gpui_kit::test]
fn a_message_on_exchange_waits_for_the_answer(cx: &mut TestAppContext) {
    let (window, view, mailbox, _server) = asked_by_exchange(cx);
    let waits = format!("{QUESTION} Die Nachricht bleibt ungelesen, bis du antwortest.");
    assert_eq!(label(cx, window, "receipt-0"), Some(waits));
    assert!(unread(cx, &view) && !mailbox.lock().unwrap().messages[0].read);
    click(cx, window, "receipt-send-0");
    wait_until(cx, |cx| state(cx, &view) == Some(ReceiptState::Sent));
    assert_eq!(label(cx, window, "receipt-0").as_deref(), Some("Lesebestätigung gesendet."));
    assert!(!has(cx, window, "receipt-send-0"));
    assert!(!unread(cx, &view));
    assert_eq!(mailbox.lock().unwrap().receipts, ["Frage"]);

    let (window, view, mailbox, _server) = asked_by_exchange(cx);
    click(cx, window, "receipt-decline-0");
    wait_until(cx, |cx| state(cx, &view).is_none());
    assert!(!unread(cx, &view) && mailbox.lock().unwrap().messages[0].read);
    assert!(mailbox.lock().unwrap().receipts.is_empty());
}

/// Marking the message as read answers the question: nothing is sent, and
/// Kastell does not offer what it can no longer do.
#[gpui_kit::test]
fn marking_a_message_as_read_sends_no_receipt(cx: &mut TestAppContext) {
    let (_window, view, mailbox, _server) = asked_by_exchange(cx);
    cx.update(|cx| view.update(cx, |view, cx| view.set_open_thread_keyword(keyword::SEEN, true, cx)));
    wait_until(cx, |cx| state(cx, &view).is_none());
    assert!(mailbox.lock().unwrap().messages[0].read);
    assert!(mailbox.lock().unwrap().receipts.is_empty());
}

#[gpui_kit::test]
fn a_message_read_elsewhere_ends_the_question(cx: &mut TestAppContext) {
    let (window, view, mailbox, _server) = asked_by_exchange(cx);
    mailbox.lock().unwrap().messages[0].read = true;
    click(cx, window, "receipt-send-0");
    wait_until(cx, |cx| state(cx, &view).is_none());
    assert_eq!(toast_count(cx, window), 1, "Kastell says that it sent none");
    assert!(mailbox.lock().unwrap().receipts.is_empty());
}

#[gpui_kit::test]
fn a_new_message_can_ask_for_a_receipt(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    let view = cx.update(|cx| main.read(cx).compose_view().unwrap().clone());
    let asks = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.draft().request_receipt);
    assert!(!asks(cx), "only if the user wants to");
    click(cx, window, "compose-receipt");
    assert!(asks(cx));
    assert_eq!(label(cx, window, "compose-receipt").as_deref(), Some("Lesebestätigung"));
    click(cx, window, "compose-receipt");
    assert!(!asks(cx));
}
