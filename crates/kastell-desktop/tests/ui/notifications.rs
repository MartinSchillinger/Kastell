//! The buttons on notifications for new mail, and their settings.

use gpui_kit::component::WindowExt;
use gpui_kit::{SharedString, SystemNotification, SystemNotificationResponse};
use kastell_core::account::Account;
use kastell_core::model::{Email, MailboxRole, keyword};
use kastell_desktop::list_settings::QuickAction;
use kastell_desktop::notifications::{self, Buttons};
use kastell_desktop::{background, closing};

use super::*;

/// Presses the button of `notification` with this label.
#[track_caller]
fn press(cx: &mut TestAppContext, notification: &SystemNotification, label: &str) {
    let action = notification.actions.iter().find(|a| a.label.as_ref() == label);
    let action_id = Some(action.unwrap_or_else(|| panic!("no button {label}: {notification:?}")).id.clone());
    cx.simulate_system_notification_response(SystemNotificationResponse { tag: notification.tag.clone(), action_id });
}

fn labels(notification: &SystemNotification) -> Vec<&str> {
    notification.actions.iter().map(|a| a.label.as_ref()).collect()
}

fn choose(cx: &mut TestAppContext, actions: &[QuickAction]) {
    cx.update(|cx| {
        for action in QuickAction::ALL {
            if closing::notification_actions(cx).contains(action) {
                closing::toggle_notification_action(action, cx);
            }
        }
        for action in actions {
            closing::toggle_notification_action(*action, cx);
        }
    });
}

/// The settings choose up to three buttons, and the test notification has
/// them.
#[gpui_kit::test]
fn buttons_are_chosen_in_the_settings(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::SettingsPage;
    let (window, main) = open_main_window_sized(cx, AppState::in_memory(), size(px(1100.), px(1400.)));
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
    });
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Window, window, cx));
        window.render_frame(cx);
        assert!(window.find("notification-actions").visible());
        window.click("notify-test", cx);
        // Three are chosen: a fourth has to wait until one is taken away.
        window.click("notify-action-reply", cx);
        window.render_frame(cx);
        assert!(!closing::notification_actions(cx).contains(QuickAction::Reply));
        window.click("notify-action-archive", cx);
        window.render_frame(cx);
        window.click("notify-action-reply", cx);
        window.render_frame(cx);
        window.click("notify-test", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(labels(&shown[0]), ["Gelesen", "Archivieren", "Löschen"]);
    assert_eq!(labels(&shown[1]), ["Antworten", "Gelesen", "Löschen"]);

    // The buttons of the test only say that they work.
    press(cx, &shown[1], "Löschen");
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| assert_eq!(window.notifications(cx).len(), 1)).unwrap();
}

/// Where the desktop shows no buttons, notifications come without them and
/// the settings say so. Where Kastell has none yet, there is nothing to choose.
#[gpui_kit::test]
fn no_buttons_where_the_system_has_none(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::SettingsPage;
    let (window, main) = open_main_window_sized(cx, AppState::in_memory(), size(px(1100.), px(1400.)));
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    for (buttons, card) in [(Buttons::NotOnThisDesktop, true), (Buttons::NotYet, false)] {
        cx.update(|cx| cx.set_global(buttons));
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.show_settings(SettingsPage::Window, window, cx));
            window.render_frame(cx);
            assert_eq!(window.try_find("notification-actions").is_some(), card);
            window.click("notify-test", cx);
        })
        .unwrap();
    }
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    assert!(shown.iter().all(|n| n.actions.is_empty()));
}

/// Only single messages get buttons, and only those the account can carry out.
#[gpui_kit::test]
fn buttons_fit_the_account_and_the_message(cx: &mut TestAppContext) {
    let account = offline_gmail_account();
    let _window = open_main_window(cx);
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
    });
    let mailbox = |id: &str, role: &str| -> kastell_core::model::Mailbox {
        serde_json::from_value(serde_json::json!({"id": id, "name": id, "role": role})).unwrap()
    };
    // No archive folder.
    let mailboxes = [mailbox("in", "inbox"), mailbox("tr", "trash")];
    let mail: Vec<Email> = (0..4)
        .map(|n| {
            serde_json::from_value(serde_json::json!({
                "id": format!("m{n}"), "threadId": format!("t{n}"), "mailboxIds": {"in": true},
                "subject": format!("Nr. {n}"), "receivedAt": "2026-12-22T10:00:00Z"
            }))
            .unwrap()
        })
        .collect();
    cx.update(|cx| notifications::announce(&account, &mailboxes, &mail[..1], cx));
    cx.update(|cx| notifications::announce(&account, &mailboxes, &mail, cx));
    let shown = cx.shown_system_notifications();
    assert_eq!(labels(&shown[0]), ["Gelesen", "Löschen"]);
    assert_eq!(shown[1].title.as_ref(), "4 neue Nachrichten");
    assert!(shown[1].actions.is_empty());
}

/// Offline a button changes nothing. Without a window only a new
/// notification can say so; it opens the conversation like the first one.
#[gpui_kit::test]
fn a_button_that_fails_says_so(cx: &mut TestAppContext) {
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let (window, main) = open_main_window_with(cx, state);
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    drop(main);
    cx.run_until_parked();
    let tag: SharedString = notifications::tag(&account, "t1");
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: tag.clone(),
        action_id: Some("delete:m1".into()),
    });
    wait_until(cx, |cx| !cx.shown_system_notifications().is_empty());
    let shown = cx.shown_system_notifications().remove(0);
    assert_eq!(shown.tag, tag);
    assert_eq!(shown.title.as_ref(), "„Löschen“ hat nicht geklappt.");
    assert!(!shown.body.is_empty());
    assert!(cx.update(|cx| cx.windows().is_empty()), "the window stays closed");
}

/// Quitting waits for a pressed button, and takes back the notifications
/// whose buttons would do nothing afterwards.
#[gpui_kit::test]
fn quitting_finishes_buttons_and_takes_back_notifications(cx: &mut TestAppContext) {
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let _window = open_main_window_with(cx, state);
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
        notifications::show_test(cx);
    });
    let tag = notifications::tag(&account, "t1");
    cx.simulate_system_notification_response(SystemNotificationResponse { tag, action_id: Some("read:m1".into()) });
    assert!(cx.update(|cx| notifications::is_working(cx)));
    cx.update(closing::quit);
    wait_until(cx, |cx| !cx.update(|cx| notifications::is_working(cx)));
    assert!(cx.dismissed_system_notifications().iter().any(|tag| tag == notifications::TEST_TAG));
    // The one that says what went wrong stays.
    assert!(cx.update(notifications::withdraw).is_none());
}

/// Delivers a message and returns its notification.
fn announced(cx: &mut TestAppContext, state: &AppState, account: &Account, subject: &str) -> SystemNotification {
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap() }
    }));
    // A message that arrives before the push connection is up is only found
    // by the next poll. So deliver again until one is announced.
    for attempt in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(700));
        let subject = format!("{subject} {attempt}");
        deliver(state, account, &inbox, &subject);
        let shown = |cx: &mut TestAppContext| {
            cx.shown_system_notifications().into_iter().find(|n| n.body.as_ref() == subject.as_str())
        };
        if wait_for(cx, std::time::Duration::from_secs(8), |cx| shown(cx).is_some()) {
            return shown(cx).unwrap();
        }
    }
    panic!("no notification for new mail after five deliveries");
}

/// The message a notification announced, as the server has it now.
fn on_server(state: &AppState, account: &Account, notification: &SystemNotification) -> Email {
    let id = notification.actions[0].id.split_once(':').unwrap().1.to_owned();
    let (core, account) = (state.core.clone(), account.clone());
    futures_block_on(state.run(async move { core.email(&account, &id).await.unwrap().unwrap() }))
}

fn unique(subject: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    format!("{subject} {:x}", now.as_nanos())
}

/// With the window closed, the buttons change the announced message on the
/// server, and the window stays closed.
#[gpui_kit::test]
fn buttons_work_without_a_window(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
    });
    choose(cx, &[QuickAction::Read, QuickAction::Flag, QuickAction::Delete]);
    cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    drop(main);
    cx.run_until_parked();
    cx.update(background::start);

    let notification = announced(cx, &state, &account, &unique("Knopf"));
    assert_eq!(labels(&notification), ["Gelesen", "Markieren", "Löschen"]);
    press(cx, &notification, "Gelesen");
    wait_until(cx, |_| !on_server(&state, &account, &notification).is_unread());
    press(cx, &notification, "Markieren");
    wait_until(cx, |_| on_server(&state, &account, &notification).has_keyword(keyword::FLAGGED));
    press(cx, &notification, "Löschen");
    let trash = futures_block_on(state.run({
        let (core, account) = (state.core.clone(), account.clone());
        async move { core.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap() }
    }));
    wait_until(cx, |_| on_server(&state, &account, &notification).is_in(&trash));

    // It is in the trash now. Pressing again must not delete it for good.
    let before = cx.shown_system_notifications().len();
    press(cx, &notification, "Löschen");
    wait_until(cx, |cx| cx.shown_system_notifications().len() > before);
    let failed = cx.shown_system_notifications().pop().unwrap();
    assert!(failed.body.contains("nicht mehr im Posteingang"), "{}", failed.body);
    assert!(on_server(&state, &account, &notification).is_in(&trash));
    assert!(cx.update(|cx| cx.windows().is_empty()), "the window stays closed");
}

/// "Reply" brings the window back and answers the announced message.
#[gpui_kit::test]
fn reply_opens_the_answer(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
    });
    choose(cx, &[QuickAction::Reply]);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some()));
    gpui_kit::VisualTestContext::from_window(window.into(), cx).deactivate_window();
    let notification = announced(cx, &state, &account, &unique("Frage"));
    press(cx, &notification, "Antworten");
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).compose_view().is_some()));
    cx.update(|cx| {
        let compose = main.read(cx).compose_view().unwrap().read(cx);
        let draft = compose.draft();
        assert_eq!(draft.to[0].email, "grace@kastell.test");
        assert!(draft.subject.contains(notification.body.as_ref()), "{}", draft.subject);
    });
}

/// A subject is text, whatever the notification service makes of markup.
#[gpui_kit::test]
fn subjects_stay_text(cx: &mut TestAppContext) {
    let account = offline_gmail_account();
    let _window = open_main_window(cx);
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    let inbox: kastell_core::model::Mailbox =
        serde_json::from_value(serde_json::json!({"id": "in", "name": "in", "role": "inbox"})).unwrap();
    let subject = "<a href=\"https://evil.example\">Tom & Jerry</a>";
    let mail: Email = serde_json::from_value(serde_json::json!({
        "id": "m", "threadId": "t", "mailboxIds": {"in": true}, "subject": subject,
        "receivedAt": "2026-12-22T10:00:00Z"
    }))
    .unwrap();
    for reads_markup in [true, false] {
        cx.update(|cx| {
            cx.set_global(notifications::ReadsMarkup(reads_markup));
            notifications::announce(&account, std::slice::from_ref(&inbox), std::slice::from_ref(&mail), cx);
        });
    }
    let shown = cx.shown_system_notifications();
    assert_eq!(shown[0].body, "&lt;a href=\"https://evil.example\"&gt;Tom &amp; Jerry&lt;/a&gt;");
    assert_eq!(shown[1].body, subject);
}
