//! Deleting several conversations quickly, and bringing them back.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kastell_core::account::{Account, EmailAddress};
use kastell_core::microsoft::MicrosoftOAuth;
use kastell_core::oauth::Tokens;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;

pub(crate) const INBOX: &str = "inbox-id";
pub(crate) const TRASH: &str = "trash-id";

/// A message on the stand-in for Microsoft Graph.
pub(crate) struct Message {
    pub(crate) id: &'static str,
    pub(crate) folder: String,
    /// Where it is going, and when it gets there.
    moving: Option<(String, Instant)>,
}

#[derive(Default)]
pub(crate) struct Mailbox {
    pub(crate) messages: Vec<Message>,
    /// How long moving this message takes.
    slow: Option<(&'static str, Duration)>,
    /// Everything fails, as if the server had trouble.
    pub(crate) broken: bool,
    /// Messages cannot be moved.
    pub(crate) refused: bool,
}

impl Mailbox {
    pub(crate) fn arrive(&mut self) {
        for message in &mut self.messages {
            if let Some((to, _)) = message.moving.take_if(|(_, at)| *at <= Instant::now()) {
                message.folder = to;
            }
        }
    }

    fn list(&self, wanted: impl Fn(&Message) -> bool) -> Value {
        let list = self.messages.iter().enumerate().filter(|(_, m)| wanted(m)).map(|(i, m)| {
            json!({"id": m.id, "conversationId": m.id, "parentFolderId": m.folder, "isRead": true,
                   "receivedDateTime": format!("2026-12-24T1{}:00:00Z", 9 - i), "subject": m.id})
        });
        json!({"value": list.collect::<Vec<_>>()})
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
            self.messages.retain(|m| Some(m.id) != id);
            return (204, Value::Null, Duration::ZERO);
        }
        let id = url.strip_prefix("/me/messages/").and_then(|rest| rest.strip_suffix("/move"));
        let Some(message) = self.messages.iter_mut().find(|m| Some(m.id) == id) else {
            return (404, json!({"error": {"code": "ErrorItemNotFound"}}), Duration::ZERO);
        };
        let time = self.slow.filter(|(id, _)| *id == message.id).map_or(Duration::ZERO, |(_, time)| time);
        let to = request["body"]["destinationId"].as_str().unwrap();
        message.moving = Some((to.to_owned(), Instant::now() + time));
        (201, json!({}), time)
    }
}

/// A Microsoft account with the messages `ids` in the inbox, and its server.
pub(crate) fn microsoft(ids: &[&'static str]) -> (AppState, Account, Arc<Mutex<Mailbox>>, MockServer) {
    let state = AppState::in_memory();
    let messages = ids.iter().map(|id| Message { id, folder: INBOX.into(), moving: None }).collect();
    let mailbox = Arc::new(Mutex::new(Mailbox { messages, ..Mailbox::default() }));
    let core = state.core.clone();
    let (account, server) = futures_block_on(state.run({
        let mailbox = mailbox.clone();
        async move {
            let server = MockServer::start().await;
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
                    let pinned = request.url.query_pairs().any(|(k, v)| k == "$filter" && v.contains("categories"));
                    (mailbox.list(|m| m.folder == folder && !pinned), Duration::ZERO)
                }))
                .mount(&server)
                .await;
            // The messages of one conversation.
            Mock::given(path("/v1.0/me/messages"))
                .respond_with(respond(|mailbox, request| {
                    let filter = request.url.query_pairs().find(|(k, _)| k == "$filter").unwrap().1;
                    (mailbox.list(|m| filter == format!("conversationId eq '{}'", m.id)), Duration::ZERO)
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
            let email = EmailAddress::parse("ada@outlook.com").unwrap();
            let account = core.finish_microsoft_account(email, &microsoft, tokens).await.unwrap();
            (account, server)
        }
    }));
    (state, account, mailbox, server)
}

pub(crate) fn shown(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| mail_view(main, cx).read(cx).listing().iter().map(|e| e.email.id.clone()).collect())
}

/// Opens the inbox and waits until it shows `count` messages.
pub(crate) fn open_inbox(
    cx: &mut TestAppContext,
    state: &AppState,
    account: &Account,
    count: usize,
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let (window, main) = open_main_window_with(cx, state.clone());
    open_folder(cx, window, account, INBOX);
    wait_until(cx, |cx| shown(&main, cx).len() == count);
    (window, main)
}

pub(crate) fn open_folder(cx: &mut TestAppContext, window: WindowHandle<Root>, account: &Account, folder: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{folder}", account.id)), cx);
    })
    .unwrap();
}

/// Deletes a message with the quick action of its row.
fn delete(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.hover(gpui_kit::SharedString::from(format!("thread-{id}")), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("quick-delete-{id}")), cx);
    })
    .unwrap();
}

fn undo(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("undo-delete", cx);
    })
    .unwrap();
}

/// What the notice at the bottom says, and whether it has a button.
pub(crate) fn notice(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Option<(String, bool)> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let text = window.try_find("deleted-notice")?.label().unwrap_or_default().to_string();
        Some((text, window.try_find("undo-delete").is_some()))
    })
    .unwrap()
}

pub(crate) fn wait_for_notice(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str, button: bool) {
    let expected = Some((text.to_owned(), button));
    if !wait_for(cx, Duration::from_secs(20), |cx| notice(cx, window) == expected) {
        panic!("{:?} instead of {expected:?}", notice(cx, window));
    }
}

pub(crate) fn toasts(cx: &mut TestAppContext, window: WindowHandle<Root>) -> usize {
    use gpui_kit::component::WindowExt;
    cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap()
}

/// While the server still deletes the second message, the list loaded after
/// the first one still has it. It must not flash up again.
#[gpui_kit::test]
fn a_deleted_message_does_not_flash_up_again(cx: &mut TestAppContext) {
    let (state, account, mailbox, server) = microsoft(&["first", "second", "third"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    mailbox.lock().unwrap().slow = Some(("second", Duration::from_secs(2)));
    delete(cx, window, "first");
    delete(cx, window, "second");
    assert_eq!(shown(&main, cx), ["third"]);
    // As a sync does that finds other changes meanwhile.
    std::thread::sleep(Duration::from_millis(300));
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.refresh(cx)));
    let mut seen = Vec::new();
    wait_for(cx, Duration::from_secs(4), |cx| {
        seen.push(shown(&main, cx));
        false
    });
    seen.dedup();
    assert_eq!(seen, [["third"]]);
    let mut mailbox = mailbox.lock().unwrap();
    mailbox.arrive();
    assert!(mailbox.messages[..2].iter().all(|m| m.folder == TRASH), "both are in the trash");
    drop(server);
}

/// Several messages deleted one after another are counted together, and
/// come back together.
#[gpui_kit::test]
fn deleted_messages_can_be_brought_back(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second", "third"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    delete(cx, window, "first");
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    delete(cx, window, "second");
    wait_for_notice(cx, window, "2 E-Mails gelöscht.", true);

    // The user may be somewhere else by now.
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| shown(&main, cx).len() == 2);
    undo(cx, window);
    wait_for_notice(cx, window, "2 E-Mails wiederhergestellt.", false);
    wait_until(cx, |cx| shown(&main, cx).is_empty());
    open_folder(cx, window, &account, INBOX);
    wait_until(cx, |cx| shown(&main, cx) == ["first", "second", "third"]);
    assert!(mailbox.lock().unwrap().messages.iter().all(|m| m.folder == INBOX));

    // The offer ends after a while.
    delete(cx, window, "third");
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    cx.executor().advance_clock(Duration::from_secs(11));
    wait_until(cx, |cx| notice(cx, window).is_none());
}

/// What is deleted from the trash is gone: there is nothing to undo.
#[gpui_kit::test]
fn deleting_for_good_offers_no_undo(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second"]);
    mailbox.lock().unwrap().messages[0].folder = TRASH.into();
    let (window, main) = open_inbox(cx, &state, &account, 1);
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| shown(&main, cx) == ["first"]);
    delete(cx, window, "first");
    wait_for_notice(cx, window, "E-Mail endgültig gelöscht.", false);
    assert_eq!(mailbox.lock().unwrap().messages.len(), 1);
}

/// A server in trouble: the message is back at once, and the user is told.
/// Undoing can be tried again.
#[gpui_kit::test]
fn a_refused_change_is_shown(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second"]);
    let (window, main) = open_inbox(cx, &state, &account, 2);
    delete(cx, window, "first");
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);

    mailbox.lock().unwrap().broken = true;
    let before = toasts(cx, window);
    delete(cx, window, "second");
    assert!(shown(&main, cx).is_empty());
    wait_until(cx, |cx| shown(&main, cx) == ["second"]);
    assert!(toasts(cx, window) > before);
    assert_eq!(notice(cx, window), Some(("E-Mail gelöscht.".into(), true)), "the first one is in the trash");

    let before = toasts(cx, window);
    undo(cx, window);
    wait_until(cx, |cx| toasts(cx, window) > before);
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    mailbox.lock().unwrap().broken = false;
    undo(cx, window);
    wait_for_notice(cx, window, "E-Mail wiederhergestellt.", false);
    wait_until(cx, |cx| shown(&main, cx) == ["first", "second"]);
}

/// The user hears of a refused change even after opening another folder.
#[gpui_kit::test]
fn a_refused_change_is_shown_in_another_folder(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first"]);
    let (window, main) = open_inbox(cx, &state, &account, 1);
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    open_folder(cx, window, &account, INBOX);
    wait_until(cx, |cx| shown(&main, cx) == ["first"]);
    let before = toasts(cx, window);
    mailbox.lock().unwrap().refused = true;
    delete(cx, window, "first");
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| toasts(cx, window) > before);
    assert_eq!(notice(cx, window), None);
}

/// Quitting right after deleting waits until the server has done it.
#[gpui_kit::test]
fn quitting_waits_for_deleting(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second"]);
    let (window, _main) = open_inbox(cx, &state, &account, 2);
    mailbox.lock().unwrap().slow = Some(("first", Duration::from_secs(1)));
    delete(cx, window, "first");
    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    let _quitting = cx.update(|cx| {
        let quit = quit.clone();
        cx.on_app_quit(move |_| {
            quit.set(true);
            async {}
        })
    });
    cx.update(kastell_desktop::closing::quit);
    cx.run_until_parked();
    assert!(state.core.mail_changes_busy() && !quit.get());
    wait_until(cx, |_| !state.core.mail_changes_busy());
    let mut mailbox = mailbox.lock().unwrap();
    mailbox.arrive();
    assert_eq!(mailbox.messages[0].folder, TRASH);
}
