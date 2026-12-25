//! Deleting several conversations quickly, and bringing them back.

use std::time::Duration;

use kastell_core::account::Account;

use super::microsoft::{INBOX, TRASH, microsoft};
use super::*;

pub fn shown(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| mail_view(main, cx).read(cx).listing().iter().map(|e| e.email.id.clone()).collect())
}

/// Opens the inbox and waits until it shows `count` messages.
pub fn open_inbox(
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

pub fn open_folder(cx: &mut TestAppContext, window: WindowHandle<Root>, account: &Account, folder: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{folder}", account.id)), cx);
    })
    .unwrap();
}

/// Deletes a message with the quick action of its row.
pub fn delete(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.hover(gpui_kit::SharedString::from(format!("thread-{id}")), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("quick-delete-{id}")), cx);
    })
    .unwrap();
}

pub fn undo(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("undo-delete", cx);
    })
    .unwrap();
}

/// What the notice at the bottom says, and whether it has a button.
pub fn notice(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Option<(String, bool)> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let text = window.try_find("deleted-notice")?.label().unwrap_or_default().to_string();
        Some((text, window.try_find("undo-delete").is_some()))
    })
    .unwrap()
}

pub fn wait_for_notice(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str, button: bool) {
    let expected = Some((text.to_owned(), button));
    if !wait_for(cx, Duration::from_secs(20), |cx| notice(cx, window) == expected) {
        panic!("{:?} instead of {expected:?}", notice(cx, window));
    }
}

pub fn toasts(cx: &mut TestAppContext, window: WindowHandle<Root>) -> usize {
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

/// What the question before deleting for good says.
fn question(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Option<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        Some(window.try_find("delete-question")?.label().unwrap_or_default().to_string())
    })
    .unwrap()
}

fn answer(cx: &mut TestAppContext, window: WindowHandle<Root>, button: &'static str) {
    cx.update_window(window.into(), |_, window, cx| window.click(button, cx)).unwrap();
}

fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(keys, cx);
    })
    .unwrap();
}

/// What is deleted from the trash is gone: Kastell asks first, and there is
/// nothing to undo.
#[gpui_kit::test]
fn deleting_for_good_asks_first(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second", "third"]);
    for message in &mut mailbox.lock().unwrap().messages[..2] {
        message.folder = TRASH.into();
    }
    let (window, main) = open_inbox(cx, &state, &account, 1);
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| shown(&main, cx) == ["first", "second"]);

    delete(cx, window, "first");
    let asked = question(cx, window).expect("a question");
    assert!(asked.contains("first") && asked.contains("endgültig löschen?"), "{asked}");
    answer(cx, window, "delete-question-cancel");
    assert_eq!(question(cx, window), None);
    assert_eq!(shown(&main, cx), ["first", "second"]);

    // With the keyboard: Enter is on the harmless button.
    for (keys, asks) in [("ctrl-a", false), ("delete", true), ("enter", false), ("delete", true), ("escape", false)] {
        let keys = if keys == "ctrl-a" && cfg!(target_os = "macos") { "cmd-a" } else { keys };
        press(cx, window, keys);
        let expected = asks.then(|| "2 Unterhaltungen endgültig löschen?".to_owned());
        assert_eq!(question(cx, window), expected, "after {keys}");
    }
    assert_eq!(cx.update(|cx| mail_view(&main, cx).read(cx).checked().len()), 2, "they stay chosen");
    assert_eq!(mailbox.lock().unwrap().messages.len(), 3);

    press(cx, window, "delete");
    assert!(question(cx, window).is_some());
    answer(cx, window, "delete-question-confirm");
    assert!(shown(&main, cx).is_empty());
    wait_for_notice(cx, window, "2 E-Mails endgültig gelöscht.", false);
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
