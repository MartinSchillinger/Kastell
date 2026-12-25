//! Putting messages aside until a chosen time.

use std::time::Duration;

use gpui_kit::component::WindowExt;
use gpui_kit::{SharedString, VisualTestContext};
use jiff::{ToSpan, ZonedDateTime, civil::DateTime};
use kastell_core::account::Account;
use kastell_desktop::{background, notifications};

use super::deleting::{delete, open_folder, open_inbox, shown, wait_for_notice};
use super::microsoft::{INBOX, add_microsoft, microsoft};
use super::*;

const PRIMARY: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: impl Into<SharedString>) {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(keys, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, window: WindowHandle<Root>, id: impl Into<SharedString>) -> Option<String> {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_string())
    })
    .unwrap()
}

/// The rows of the list as the ids of their messages.
fn rows(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| mail_view(main, cx).read(cx).rows().into_iter().map(|(e, _)| e.email.id.clone()).collect())
}

/// Opens a message, which can take a request to the server. Until then a
/// shortcut has nothing to work on.
fn open(cx: &mut TestAppContext, window: WindowHandle<Root>, main: &Entity<MainWindow>, id: &str) {
    click(cx, window, format!("thread-{id}"));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(main, cx).read(cx);
            view.opening().is_none() && view.open_thread().is_some()
        })
    });
}

/// Opens a message and snoozes it with the shortcut until tomorrow.
fn snooze(cx: &mut TestAppContext, window: WindowHandle<Root>, main: &Entity<MainWindow>, id: &str) {
    open(cx, window, main, id);
    press(cx, window, &format!("{PRIMARY}-shift-h"));
    click(cx, window, "snooze-tomorrow");
}

fn now() -> DateTime {
    ZonedDateTime::now().datetime()
}

/// Types a date and time into the open dialog and confirms it.
fn type_time(cx: &mut TestAppContext, window: WindowHandle<Root>, date: &str, time: &str) {
    for (field, text) in [("snooze-date", date), ("snooze-time", time)] {
        click(cx, window, field);
        press(cx, window, &format!("{PRIMARY}-a"));
        cx.update_window(window.into(), |_, window, cx| window.input(text, cx)).unwrap();
    }
    press(cx, window, "enter");
}

#[gpui_kit::test]
fn a_snoozed_message_leaves_the_inbox_and_can_be_brought_back(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["a", "b", "c"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    assert_eq!(label(cx, window, "snoozed"), None, "nothing is snoozed");

    open(cx, window, &main, "b");
    press(cx, window, &format!("{PRIMARY}-shift-h"));
    assert_eq!(label(cx, window, "snooze-dialog").as_deref(), Some("Zurückstellen bis …"));
    // Kastell has to run for it.
    assert!(label(cx, window, "snooze-hint").unwrap().contains("beim nächsten Start"));
    assert!(label(cx, window, "snooze-tomorrow").unwrap().starts_with("Morgen, "));
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(content_accessibility_problems(window, "snooze dialog"), Vec::<String>::new());
    })
    .unwrap();
    press(cx, window, "escape");
    assert_eq!((label(cx, window, "snooze-dialog"), rows(&main, cx).len()), (None, 3));

    snooze(cx, window, &main, "b");
    assert_eq!(rows(&main, cx), ["a", "c"]);
    wait_until(cx, |cx| label(cx, window, "snoozed-notice").is_some_and(|text| text.contains("Morgen, 08:00")));
    cx.update(|cx| assert!(!mail_view(&main, cx).read(cx).has_open_thread()));
    assert_eq!(label(cx, window, "snoozed-count").as_deref(), Some("1 zurückgestellt"));
    // Another look at the server does not bring it back.
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.refresh(cx)));
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    wait_until(cx, |_| state.core.snoozed(account.id).unwrap().len() == 1);
    std::thread::sleep(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(rows(&main, cx), ["a", "c"]);
    assert!(mailbox.lock().unwrap().messages.iter().all(|message| message.folder == INBOX), "nor touches it");

    press(cx, window, &format!("{PRIMARY}-z"));
    wait_until(cx, |cx| rows(&main, cx) == ["a", "b", "c"]);
    assert!(state.core.snoozed(account.id).unwrap().is_empty());
    assert_eq!((label(cx, window, "snoozed-notice"), label(cx, window, "snoozed")), (None, None));
}

/// The list of what is snoozed says when it comes back, and there the time
/// can be changed or given up.
#[gpui_kit::test]
fn the_time_can_be_seen_and_changed(cx: &mut TestAppContext) {
    let (state, account, _, _server) = microsoft(&["a", "b", "c"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    snooze(cx, window, &main, "b");
    wait_until(cx, |cx| label(cx, window, "snoozed").is_some());
    snooze(cx, window, &main, "a");
    wait_until(cx, |cx| label(cx, window, "snoozed-count").as_deref() == Some("2 zurückgestellt"));

    click(cx, window, "snoozed");
    assert_eq!(label(cx, window, "list-title").as_deref(), Some("Zurückgestellt"));
    assert_eq!(rows(&main, cx).len(), 2);
    let key = |id: &str| format!("{}/{id}", account.id);
    assert_eq!(label(cx, window, "snoozed-a").as_deref(), Some("Kommt zurück: Morgen, 08:00"));
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("snoozed").selected(), Some(true));
        assert_eq!(content_accessibility_problems(window, "snoozed"), Vec::<String>::new());
    })
    .unwrap();

    // The one that comes back next is first.
    open(cx, window, &main, &key("a"));
    click(cx, window, "thread-snooze");
    assert_eq!(label(cx, window, "snooze-dialog").as_deref(), Some("Neuer Zeitpunkt"));
    type_time(cx, window, "1.1.2020", "8:00");
    assert_eq!(label(cx, window, "snooze-error").as_deref(), Some("Dieser Zeitpunkt ist schon vorbei."));
    type_time(cx, window, "2.1.2099", "99:00");
    assert!(label(cx, window, "snooze-error").unwrap().starts_with("Bitte gib Datum"));
    type_time(cx, window, "2.1.2099", "9:30");
    assert_eq!(label(cx, window, "snooze-dialog"), None);
    wait_until(cx, |cx| rows(&main, cx) == ["b", "a"]);
    assert_eq!(label(cx, window, "snoozed-a").as_deref(), Some("Kommt zurück: 02.01.99, 09:30"));
    // Undoing goes back to the time before.
    click(cx, window, "undo-snooze");
    wait_until(cx, |cx| label(cx, window, "snoozed-a").as_deref() == Some("Kommt zurück: Morgen, 08:00"));

    open(cx, window, &main, &key("b"));
    click(cx, window, "thread-snooze");
    click(cx, window, "snooze-return-now");
    wait_until(cx, |cx| rows(&main, cx) == ["a"]);
    // It is the latest message of the inbox now, and says why.
    open_folder(cx, window, &account, INBOX);
    wait_until(cx, |cx| rows(&main, cx) == ["b", "c"]);
    assert!(label(cx, window, "snoozed-b").unwrap().starts_with("War zurückgestellt bis: Morgen"));
    assert_eq!(label(cx, window, "list-group-today").as_deref(), Some("Heute"));
}

/// Several at once, from the inboxes of two accounts. What is archived or
/// deleted there is not snoozed any more.
#[gpui_kit::test]
fn messages_of_several_accounts_are_snoozed_together(cx: &mut TestAppContext) {
    let state = AppState::in_memory();
    let mail = |id: &str| vec![(id.to_owned(), "2026-12-24T10:00:00Z".to_owned())];
    let (work, _, _work_server) = add_microsoft(&state, "ada@work.test", mail("a"));
    let (home, _, _home_server) = add_microsoft(&state, "ada@home.test", mail("b"));
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1500.), px(900.)));
    click(cx, window, "all-inboxes");
    wait_until(cx, |cx| rows(&main, cx).len() == 2);
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_all(cx)));
    click(cx, window, "bulk-snooze");
    click(cx, window, "snooze-tomorrow");
    assert!(rows(&main, cx).is_empty());
    wait_until(cx, |cx| label(cx, window, "snoozed-count").as_deref() == Some("2 zurückgestellt"));

    click(cx, window, "snoozed");
    assert_eq!(rows(&main, cx).len(), 2);
    delete(cx, window, &format!("{}/b", home.id));
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    wait_until(cx, |cx| label(cx, window, "snoozed-count").as_deref() == Some("1 zurückgestellt"));
    assert_eq!(rows(&main, cx), ["a"]);
    assert!(state.core.snoozed(home.id).unwrap().is_empty() && state.core.snoozed(work.id).unwrap().len() == 1);
}

/// Only what is in the inbox can come back there.
#[gpui_kit::test]
fn only_messages_of_the_inbox_can_be_snoozed(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["a"]);
    mailbox.lock().unwrap().messages[0].folder = super::microsoft::TRASH.into();
    let (window, main) = open_main_window_with(cx, state);
    open_folder(cx, window, &account, super::microsoft::TRASH);
    wait_until(cx, |cx| shown(&main, cx) == ["a"]);
    click(cx, window, "thread-a");
    wait_until(cx, |cx| label(cx, window, "thread-delete").is_some());
    assert_eq!(label(cx, window, "thread-snooze"), None);
    press(cx, window, &format!("{PRIMARY}-shift-h"));
    assert_eq!((label(cx, window, "snooze-dialog"), toast_count(cx, window)), (None, 1));
}

/// Nothing is promised that is not saved: the message shows again, and the
/// user hears why.
#[gpui_kit::test]
fn a_message_stays_if_it_cannot_be_saved(cx: &mut TestAppContext) {
    let (_dir, state, database) = super::window::breakable_state(&[]);
    let messages = ["b", "a"].map(|id| (id.to_owned(), "2026-12-24T10:00:00Z".to_owned()));
    let (account, _, _server) = add_microsoft(&state, "ada@outlook.com", messages.into());
    let (window, main) = open_inbox(cx, &state, &account, 2);
    let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON snoozed BEGIN SELECT RAISE(ABORT, 'no'); END";
    database.execute_batch(refuse).unwrap();
    snooze(cx, window, &main, "a");
    wait_until(cx, |cx| toast_count(cx, window) > 0);
    wait_until(cx, |cx| rows(&main, cx).len() == 2);
    assert_eq!((label(cx, window, "snoozed-notice"), label(cx, window, "snoozed")), (None, None));
}

fn snooze_shortly(state: &AppState, account: &Account, id: &str) {
    let until = now().checked_add(2.seconds()).unwrap();
    state.core.snooze(account, &[id.to_owned()], until).unwrap();
}

/// When its time has come, it is on top of the inbox and announced: with the
/// window in the background by the system.
#[gpui_kit::test]
fn a_message_comes_back_at_its_time(cx: &mut TestAppContext) {
    let (state, account, _, _server) = microsoft(&["a", "b", "c"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    VisualTestContext::from_window(window.into(), cx).deactivate_window();
    snooze_shortly(&state, &account, "c");
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.refresh(cx)));
    wait_until(cx, |cx| rows(&main, cx) == ["a", "b"]);
    wait_until(cx, |cx| rows(&main, cx) == ["c", "a", "b"]);
    wait_until(cx, |cx| cx.shown_system_notifications().len() == 1);
    let shown = cx.shown_system_notifications().remove(0);
    assert_eq!((shown.title.as_ref(), shown.body.as_ref()), ("Wieder da: Grace", "c"));

    // In front, Kastell says so itself.
    VisualTestContext::from_window(window.into(), cx).update(|window, _| window.activate_window());
    snooze_shortly(&state, &account, "b");
    wait_until(cx, |cx| toast_count(cx, window) == 1);
    wait_until(cx, |cx| rows(&main, cx) == ["b", "c", "a"]);
    assert_eq!(cx.shown_system_notifications().len(), 1);

    // Without a window, in the tray.
    cx.update_window(window.into(), |_, window, cx| {
        window.clear_notifications(cx);
        window.remove_window();
    })
    .unwrap();
    drop(main);
    cx.update(background::start);
    snooze_shortly(&state, &account, "a");
    wait_until(cx, |cx| cx.shown_system_notifications().len() == 2);
    let tag = cx.shown_system_notifications().remove(1).tag;
    assert_eq!(tag, notifications::tag(account.id, "a"));
}

/// A list that has more on the server goes on where it ended, although
/// messages between are snoozed.
#[gpui_kit::test]
fn older_messages_follow_without_a_gap(cx: &mut TestAppContext) {
    let state = AppState::in_memory();
    let many = (0..150).map(|i| (format!("m{i}"), format!("2026-12-23T{:02}:{:02}:00Z", 23 - i / 60, 59 - i % 60)));
    let (account, _, _server) = add_microsoft(&state, "busy@kastell.test", many.collect());
    let (_window, main) = open_inbox(cx, &state, &account, 100);
    let threads: Vec<String> = (10..30).map(|i| format!("m{i}")).collect();
    state.core.snooze(&account, &threads, now().checked_add(1.day()).unwrap()).unwrap();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.refresh(cx)));
    wait_until(cx, |cx| rows(&main, cx).last().map(String::as_str) == Some("m119"));
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.load_older(cx)));
    wait_until(cx, |cx| rows(&main, cx).len() == 130);
    let expected: Vec<String> = (0..10).chain(30..150).map(|i| format!("m{i}")).collect();
    assert_eq!(rows(&main, cx), expected);
}
