//! What the settings of an account say when something is saved, taking it
//! back, and what happens to something that is not saved yet.

use std::time::Duration;

use gpui_kit::SharedString;
use kastell_core::account::{Account, EmailAddress, SyncSettings};
use kastell_core::mcp::Access;
use kastell_core::receipt::ReceiptPolicy;
use serde_json::{Value, json};
use wiremock::MockServer;

use super::microsoft::microsoft;
use super::server_settings::{NEWS, Settings, Shared, account_with_rules, click, has, open_page, type_into};
use super::setting_saved::{notice, says};
use super::*;

const SAVED: &str = "Einstellungen gespeichert.";
const UNDONE: &str = "Änderung rückgängig gemacht.";
const CHANGED: &str = "Die Einstellung wurde inzwischen noch einmal geändert. Sie bleibt, wie sie ist.";

type Handle = WindowHandle<Root>;

/// Something an account keeps on its server, and how to change it.
struct Case {
    page: &'static str,
    save: &'static str,
    change: fn(&mut TestAppContext, Handle),
    /// Another device changes it.
    elsewhere: fn(&mut Settings),
}

const CASES: [Case; 3] = [
    Case {
        page: "identities",
        save: "identity-save-0",
        change: |cx, window| type_into(cx, window, "identity-name-0", "Ada Lovelace"),
        elsewhere: |settings| settings.identities[0]["name"] = json!("Countess"),
    },
    Case {
        page: "vacation",
        save: "vacation-save",
        change: |cx, window| click(cx, window, "vacation-enabled"),
        elsewhere: |settings| settings.vacation["subject"] = json!("Bei Oma"),
    },
    Case {
        page: "filters",
        save: "filters-save",
        change: |cx, window| click(cx, window, "filter-flag-0"),
        elsewhere: |settings| settings.script = settings.script.replace("news@", "shop@"),
    },
];

/// What the server has, without what it adds itself.
fn on_server(settings: &Shared) -> Value {
    let settings = settings.lock().unwrap();
    let rules = settings.script.lines().find(|line| line.starts_with("# kastell-rules:")).unwrap();
    let texts = ["name", "email", "textSignature"];
    let identities: Vec<Value> =
        settings.identities.iter().map(|identity| texts.iter().map(|key| identity[key].clone()).collect()).collect();
    let vacation: Value = ["isEnabled", "subject", "textBody"].map(|key| settings.vacation[key].clone()).into();
    json!([rules, settings.other_active, vacation, identities])
}

fn open(cx: &mut TestAppContext) -> (Account, Shared, MockServer, Handle, Entity<MainWindow>) {
    let (state, account, settings, server) = account_with_rules();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    (account, settings, server, window, main)
}

fn open_case(cx: &mut TestAppContext, window: Handle, account: &Account, case: &Case) {
    open_page(cx, window, account, case.page);
    wait_until(cx, |cx| has(cx, window, case.save));
}

fn enabled(cx: &mut TestAppContext, window: Handle, id: &'static str) -> bool {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(id).disabled() != Some(true)
    })
    .unwrap()
}

/// What a control or a menu entry is called.
fn label(cx: &mut TestAppContext, window: Handle, id: impl Into<SharedString>) -> Option<String> {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).and_then(|found| found.label().map(str::to_owned))
    })
    .unwrap()
}

fn value(cx: &mut TestAppContext, window: Handle, id: &'static str) -> Option<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(id).value().map(str::to_owned)
    })
    .unwrap()
}

/// Clicks something outside the pages of an account.
fn click_outside(cx: &mut TestAppContext, window: Handle, id: impl Into<SharedString>) {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn undo(cx: &mut TestAppContext, window: Handle) {
    click_outside(cx, window, "undo-setting");
}

fn wait_for_notice(cx: &mut TestAppContext, window: Handle, text: &str, button: bool) {
    let mut last = None;
    let came = wait_for(cx, Duration::from_secs(20), |cx| {
        last = notice(cx, window);
        last == says(text, button)
    });
    assert!(came, "expected {text:?}, but the notice was {last:?}");
}

fn clear_toasts(cx: &mut TestAppContext, window: Handle) {
    use gpui_kit::component::WindowExt;
    cx.update_window(window.into(), |_, window, cx| window.clear_notifications(cx)).unwrap();
    // They count until they have moved out.
    cx.executor().advance_clock(Duration::from_millis(300));
    assert_eq!(toast_count(cx, window), 0);
}

/// The pages of the account the menu marks as not saved.
fn marked(cx: &mut TestAppContext, window: Handle, account: &Account) -> Vec<&'static str> {
    let pages = ["identities", "connection", "vacation", "filters", "account"];
    pages
        .into_iter()
        .filter(|page| {
            let label = label(cx, window, format!("settings-nav-{}-{page}", account.id));
            label.is_some_and(|label| label.ends_with(", nicht gespeichert"))
        })
        .collect()
}

#[gpui_kit::test]
fn what_the_server_saved_can_be_undone(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    for case in &CASES {
        let before = on_server(&settings);
        open_case(cx, window, &account, case);
        assert!(!enabled(cx, window, case.save), "{}: nothing to save yet", case.page);
        assert_eq!(marked(cx, window, &account), [""; 0]);

        (case.change)(cx, window);
        assert_eq!(notice(cx, window), None, "{}: typing says nothing", case.page);
        assert_eq!(marked(cx, window, &account), [case.page]);
        click(cx, window, case.save);
        wait_for_notice(cx, window, SAVED, true);
        assert_ne!(on_server(&settings), before);
        assert_eq!(marked(cx, window, &account), [""; 0]);
        assert!(!enabled(cx, window, case.save));

        undo(cx, window);
        wait_for_notice(cx, window, UNDONE, false);
        assert_eq!(on_server(&settings), before);
        assert_eq!(marked(cx, window, &account), [""; 0], "{}: the form went back as well", case.page);

        // The form knows the server's version: the same change works again.
        (case.change)(cx, window);
        click(cx, window, case.save);
        wait_for_notice(cx, window, SAVED, true);
        undo(cx, window);
        wait_for_notice(cx, window, UNDONE, false);
        assert_eq!(on_server(&settings), before);
        cx.executor().advance_clock(Duration::from_secs(61));
    }
}

#[gpui_kit::test]
fn undo_leaves_alone_what_another_device_changed(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    for case in &CASES {
        open_case(cx, window, &account, case);
        (case.change)(cx, window);
        click(cx, window, case.save);
        wait_for_notice(cx, window, SAVED, true);
        settings.lock().unwrap().change(case.elsewhere);
        let theirs = on_server(&settings);
        undo(cx, window);
        wait_for_notice(cx, window, CHANGED, false);
        assert_eq!(on_server(&settings), theirs);
        cx.executor().advance_clock(Duration::from_secs(61));
    }
}

/// Saving and "Undo" while the server refuses changes or has trouble.
#[gpui_kit::test]
fn a_change_the_server_does_not_take_is_not_lost(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    let troubles: [fn(&mut Settings, bool); 2] = [|s, on| s.refuses = on, |s, on| s.broken = on];
    for case in &CASES {
        for trouble in troubles {
            let before = on_server(&settings);
            open_case(cx, window, &account, case);
            (case.change)(cx, window);
            trouble(&mut settings.lock().unwrap(), true);
            clear_toasts(cx, window);
            click(cx, window, case.save);
            wait_until(cx, |cx| toast_count(cx, window) > 0);
            assert_eq!(notice(cx, window), None, "{}: nothing is saved", case.page);
            assert_eq!(on_server(&settings), before);
            assert_eq!(marked(cx, window, &account), [case.page], "what was typed is still there");

            trouble(&mut settings.lock().unwrap(), false);
            click(cx, window, case.save);
            wait_for_notice(cx, window, SAVED, true);
            let changed = on_server(&settings);
            assert_ne!(changed, before);

            trouble(&mut settings.lock().unwrap(), true);
            clear_toasts(cx, window);
            undo(cx, window);
            wait_until(cx, |cx| toast_count(cx, window) > 0);
            wait_for_notice(cx, window, SAVED, true);
            assert_eq!(on_server(&settings), changed);

            // It can be tried again for a while.
            cx.executor().advance_clock(Duration::from_secs(30));
            trouble(&mut settings.lock().unwrap(), false);
            undo(cx, window);
            wait_for_notice(cx, window, UNDONE, false);
            assert_eq!(on_server(&settings), before);
            cx.executor().advance_clock(Duration::from_secs(61));
        }
    }
}

#[gpui_kit::test]
fn offline_nothing_is_saved_and_nothing_is_lost(cx: &mut TestAppContext) {
    let (account, _settings, server, window, _main) = open(cx);
    for case in &CASES {
        open_case(cx, window, &account, case);
        (case.change)(cx, window);
    }
    drop(server);
    for case in &CASES {
        open_case(cx, window, &account, case);
        clear_toasts(cx, window);
        click(cx, window, case.save);
        wait_until(cx, |cx| toast_count(cx, window) > 0);
        assert_eq!(notice(cx, window), None);
    }
    assert_eq!(marked(cx, window, &account), ["identities", "vacation", "filters"]);
}

/// The server takes its time: nothing is promised before it answered, also
/// if the user is somewhere else by then.
#[gpui_kit::test]
fn the_notice_waits_for_the_server(cx: &mut TestAppContext) {
    let (account, settings, _server, window, main) = open(cx);
    let case = &CASES[1];
    let before = on_server(&settings);
    open_case(cx, window, &account, case);
    (case.change)(cx, window);
    settings.lock().unwrap().delay = Duration::from_millis(700);
    click(cx, window, case.save);
    assert_eq!(notice(cx, window), None);
    assert!(!enabled(cx, window, case.save), "once is enough");
    // Quitting now could lose it.
    let asks = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.quit(window, cx));
            window.render_frame(cx);
            window.find("leave-dialog").visible()
        })
        .unwrap()
    };
    assert!(asks(cx));
    click_outside(cx, window, "leave-go-on");
    click_outside(cx, window, "nav-mail");
    assert_eq!(notice(cx, window), None);
    wait_for_notice(cx, window, SAVED, true);
    assert_ne!(on_server(&settings), before);

    undo(cx, window);
    assert_eq!(notice(cx, window), says("Wird rückgängig gemacht …", false));
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(on_server(&settings), before);
}

/// The reason only shows on the page, and the user is not there any more.
#[gpui_kit::test]
fn a_conflict_is_told_after_leaving_the_page(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    for case in &CASES {
        open_case(cx, window, &account, case);
        (case.change)(cx, window);
        settings.lock().unwrap().change(case.elsewhere);
        settings.lock().unwrap().held = true;
        click(cx, window, case.save);
        clear_toasts(cx, window);
        click_outside(cx, window, "nav-mail");
        settings.lock().unwrap().held = false;
        wait_until(cx, |cx| toast_count(cx, window) > 0);
        assert_eq!(notice(cx, window), None);
    }
}

#[gpui_kit::test]
fn a_deleted_sender_comes_back_with_everything(cx: &mut TestAppContext) {
    let (account, settings, _server, window, main) = open(cx);
    settings.lock().unwrap().identities = vec![
        json!({"id": "t", "name": "Team", "email": "team@example.org", "textSignature": "Euer Team",
               "htmlSignature": "<b>Euer Team</b>", "replyTo": [{"name": null, "email": "answers@example.org"}],
               "bcc": [{"name": null, "email": "archive@example.org"}], "mayDelete": true}),
        json!({"id": "i", "name": "Ada", "email": "ada@example.org", "textSignature": "Ada"}),
    ];
    let shown = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = main.read(cx).account_settings(account.id).unwrap().read(cx);
            view.identities().iter().map(|identity| identity.name.clone()).collect::<Vec<_>>()
        })
    };
    let kept = |settings: &Shared| {
        let mut identities = settings.lock().unwrap().identities.clone();
        for identity in &mut identities {
            identity.as_object_mut().unwrap().remove("id");
        }
        identities
    };
    let before = kept(&settings);
    open_page(cx, window, &account, "identities");
    wait_until(cx, |cx| has(cx, window, "identity-delete-0"));
    click(cx, window, "identity-delete-0");
    wait_for_notice(cx, window, "Absender gelöscht.", true);
    assert_eq!(kept(&settings), before[1..]);
    assert_eq!(shown(cx), ["Ada"]);
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(shown(cx), ["Team", "Ada"], "at its old place");
    let back = kept(&settings);
    assert_eq!(back.len(), 2);
    for (key, value) in before[0].as_object().unwrap() {
        assert_eq!(&back[1][key], value, "{key}");
    }

    // What another device changed is not deleted unseen.
    settings.lock().unwrap().change(|settings| settings.identities[1]["name"] = json!("Team Nord"));
    click(cx, window, "identity-delete-0");
    wait_until(cx, |cx| has(cx, window, "identity-load-current-0"));
    assert_eq!(kept(&settings).len(), 2);

    // A new one can simply be deleted again.
    type_into(cx, window, "new-identity-email", "neu@example.org");
    click(cx, window, "add-identity");
    wait_for_notice(cx, window, SAVED, false);
    assert_eq!(kept(&settings).len(), 3);
}

/// Saving Kastell's rules switched off the script of another program.
#[gpui_kit::test]
fn undoing_filters_switches_the_other_script_on_again(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    settings.lock().unwrap().other_active = true;
    let case = &CASES[2];
    open_case(cx, window, &account, case);
    (case.change)(cx, window);
    click(cx, window, case.save);
    wait_for_notice(cx, window, SAVED, true);
    assert!(!settings.lock().unwrap().other_active);
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert!(settings.lock().unwrap().other_active);
    assert!(settings.lock().unwrap().script.contains(NEWS));
}

/// A script that cannot run together with the reply is named, and "Undo"
/// switches it on again.
#[gpui_kit::test]
fn the_reply_says_which_script_it_switched_off(cx: &mut TestAppContext) {
    let (account, settings, _server, window, _main) = open(cx);
    {
        let mut settings = settings.lock().unwrap();
        (settings.other_active, settings.replies_alone) = (true, true);
    }
    let case = &CASES[1];
    assert_eq!(case.page, "vacation");
    open_case(cx, window, &account, case);
    assert!(!has(cx, window, "vacation-switched-off"));
    (case.change)(cx, window);
    click(cx, window, case.save);
    wait_for_notice(cx, window, SAVED, true);
    let find = |window: &mut Window| window.find("vacation-switched-off").label().unwrap().to_owned();
    let text = cx.update_window(window.into(), |_, window, _| find(window)).unwrap();
    assert!(text.contains("„other“ ist jetzt aus"), "{text}");
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert!(settings.lock().unwrap().other_active);
    assert!(!has(cx, window, "vacation-switched-off"));
}

/// Accounts without senders on the server keep them on this device.
#[gpui_kit::test]
fn senders_kept_on_the_device_can_be_undone(cx: &mut TestAppContext) {
    let imap = offline_imap_account();
    let imap_state = AppState::in_memory_with_accounts(std::slice::from_ref(&imap));
    let (graph_state, graph, _mailbox, _server) = microsoft(&[]);
    for (state, account) in [(imap_state, imap), (graph_state, graph)] {
        let core = state.core.clone();
        let names = || {
            let (core, account) = (core.clone(), account.clone());
            let identities = futures_block_on(state.run(async move { core.identities(&account).await }));
            identities.unwrap().into_iter().map(|identity| identity.name).collect::<Vec<_>>()
        };
        let before = names();
        let (window, _main) = open_main_window_sized(cx, state.clone(), size(px(1100.), px(1400.)));
        open_page(cx, window, &account, "identities");
        wait_until(cx, |cx| has(cx, window, "identity-save-0"));
        type_into(cx, window, "identity-name-0", "Ada Lovelace");
        click(cx, window, "identity-save-0");
        wait_for_notice(cx, window, SAVED, true);
        assert_eq!(names()[0], "Ada Lovelace");
        undo(cx, window);
        wait_for_notice(cx, window, UNDONE, false);
        assert_eq!(names(), before);
    }
}

/// The account's name, what assistants may do and how often to check are
/// saved at once.
#[gpui_kit::test]
fn choices_on_the_device_are_saved_at_once(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let core = state.core.clone();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1600.)));
    let stored = || core.accounts().unwrap()[0].clone();
    // Only the active window notices when a field is left.
    cx.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();

    open_page(cx, window, &account, "account");
    type_into(cx, window, "account-name", "Arbeit");
    assert_eq!(notice(cx, window), None, "typing says nothing");
    assert_eq!(stored().display_name, account.display_name);
    click_outside(cx, window, format!("settings-nav-{}-assistants", account.id));
    assert_eq!(notice(cx, window), says(SAVED, true));
    assert_eq!(stored().display_name, "Arbeit");
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(stored().display_name, account.display_name);
    cx.update(|cx| assert_eq!(main.read(cx).accounts()[0].account.display_name, account.display_name));

    // Several clicks in a row are undone together.
    for access in ["mcp-access-read", "mcp-access-draft"] {
        click(cx, window, access);
        assert_eq!(notice(cx, window), says(SAVED, true));
    }
    assert_eq!(core.mcp_access(account.id).unwrap(), Access::Draft);
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(core.mcp_access(account.id).unwrap(), Access::Off);
    assert!(!has(cx, window, "mcp-config"), "the page shows it");

    open_page(cx, window, &account, "connection");
    click(cx, window, "connection-poll-5");
    assert_eq!(notice(cx, window), says(SAVED, true));
    assert_eq!(stored().sync.poll_minutes, 5);
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(stored().sync, account.sync);

    // Another Kastell changes it before "Undo".
    click(cx, window, "connection-poll-5");
    let theirs = SyncSettings { push: account.sync.push, poll_minutes: 60 };
    core.set_sync(account.id, theirs, stored().sync).unwrap();
    undo(cx, window);
    wait_for_notice(cx, window, CHANGED, false);
    assert_eq!(stored().sync, theirs);
}

/// Whether to send read receipts: Kastell asks unless the user says
/// otherwise, and the change can be taken back.
#[gpui_kit::test]
fn chooses_whether_to_send_read_receipts(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) = microsoft(&["Hallo"]);
    let core = state.core.clone();
    let stored = || core.accounts().unwrap().remove(0).receipts;
    let (window, _) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    open_page(cx, window, &account, "account");
    assert_eq!(stored(), ReceiptPolicy::Ask);
    let asks = "Kastell fragt dich bei jeder solchen Nachricht.";
    assert_eq!(label(cx, window, "receipts-description").as_deref(), Some(asks));

    click(cx, window, "receipts-never");
    assert_eq!(notice(cx, window), says(SAVED, true));
    assert_eq!(stored(), ReceiptPolicy::Never);
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert_eq!(stored(), ReceiptPolicy::Ask);
    assert_eq!(label(cx, window, "receipts-description").as_deref(), Some(asks));

    // Another Kastell changed it: the page shows that.
    core.set_receipts(account.id, ReceiptPolicy::Never, ReceiptPolicy::Ask).unwrap();
    click(cx, window, "receipts-send");
    assert_eq!(stored(), ReceiptPolicy::Never);
    let never = "Kastell sendet nie eine Lesebestätigung und fragt auch nicht.";
    assert_eq!(label(cx, window, "receipts-description").as_deref(), Some(never));
}

/// What was typed waits while the user is at another account or somewhere
/// else, only passwords do not.
#[gpui_kit::test]
fn typed_text_stays_until_it_is_saved_or_discarded(cx: &mut TestAppContext) {
    let (state, account, settings, server) = account_with_rules();
    let core = state.core.clone();
    let url = format!("{}/session", server.uri()).parse().unwrap();
    let bea = EmailAddress::parse("bea@example.org").unwrap();
    let password = uuid::Uuid::new_v4().to_string();
    let other =
        futures_block_on(state.run(async move { core.add_password_account(bea, url, "ada".into(), password).await }));
    let other = other.unwrap();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    let before = on_server(&settings);

    open_page(cx, window, &account, "connection");
    type_into(cx, window, "connection-password", "geheim");
    assert_eq!(marked(cx, window, &account), ["connection"]);
    click_outside(cx, window, "nav-mail");
    open_page(cx, window, &account, "connection");
    assert_eq!(marked(cx, window, &account), [""; 0], "passwords do not wait");

    type_into(cx, window, "connection-username", "ada2");
    open_page(cx, window, &account, "identities");
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    type_into(cx, window, "identity-name-0", "Ada Lovelace");
    assert_eq!(marked(cx, window, &account), ["identities", "connection"]);

    open_page(cx, window, &other, "identities");
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    assert_eq!(value(cx, window, "identity-name-0").as_deref(), Some("Ada"), "the other account's");
    assert_eq!(marked(cx, window, &account), ["identities", "connection"]);
    assert_eq!(label(cx, window, "unsaved-notice"), None, "still in the settings");

    click_outside(cx, window, "nav-mail");
    let text = label(cx, window, "unsaved-notice").expect("a notice with the way back");
    assert!(text.contains("Absender") && text.contains("ada@example.org"), "{text}");
    super::access_keys::alt(cx, window);
    let key = ('A'..='Z').find(|key| {
        label(cx, window, format!("access-key-{key}")).is_some_and(|label| label == format!("{key}: Zurück"))
    });
    super::access_keys::type_keys(cx, window, &key.expect("an access key").to_string());
    assert_eq!(value(cx, window, "identity-name-0").as_deref(), Some("Ada Lovelace"));
    assert_eq!(label(cx, window, "unsaved-notice"), None);
    open_page(cx, window, &account, "connection");
    assert_eq!(value(cx, window, "connection-username").as_deref(), Some("ada2"));

    // Closing the window would lose it.
    click_outside(cx, window, "nav-mail");
    cx.executor().advance_clock(Duration::from_secs(11));
    assert_eq!(label(cx, window, "unsaved-notice"), None);
    let closes = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| kastell_desktop::closing::should_close(main, window, cx))
        })
        .unwrap()
    };
    assert!(!closes(cx));
    assert!(has(cx, window, "leave-dialog"));
    assert_eq!(value(cx, window, "identity-name-0").as_deref(), Some("Ada Lovelace"), "it shows what");
    click_outside(cx, window, "leave-go-on");
    assert_eq!(marked(cx, window, &account), ["identities", "connection"]);
    assert_eq!(on_server(&settings), before);
}

/// Someone else's key is gone with one click, and comes back with where it
/// came from.
#[gpui_kit::test]
fn a_removed_key_comes_back(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let core = state.core.clone();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1600.)));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bea.asc");
    let key = kastell_core::crypto::openpgp::SecretKey::generate("Bea", "bea@kastell.test", "x").unwrap();
    std::fs::write(&file, key.certificate().armored().unwrap()).unwrap();
    open_page(cx, window, &account, "encryption");
    cx.update(|cx| {
        let view = main.read(cx).settings_view().unwrap().read(cx).encryption_view().unwrap().clone();
        view.update(cx, |view, cx| view.import_certificates_from(vec![file], cx));
    });
    wait_until(cx, |cx| has(cx, window, "certificate-remove-0"));
    let keys = || format!("{:?}", core.certificates().unwrap());
    let before = keys();
    click(cx, window, "certificate-remove-0");
    let text = notice(cx, window).expect("a notice").0;
    assert!(!has(cx, window, "certificate-0"));
    assert_ne!(keys(), before);
    assert_ne!(text, SAVED, "it says what happened");
    undo(cx, window);
    wait_for_notice(cx, window, UNDONE, false);
    assert!(has(cx, window, "certificate-0"));
    assert_eq!(keys(), before);
}
