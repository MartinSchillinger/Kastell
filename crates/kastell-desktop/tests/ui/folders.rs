//! Moving folders in the sidebar: dragging, the context menu, and what
//! happens when it does not work.

use gpui_kit::{App, InputEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, point};
use kastell_core::account::{Account, AccountId};
use kastell_core::model::Mailbox;
use kastell_desktop::language_settings::{LanguageChoice, set_language};
use kastell_desktop::main_window::folder_moves::{self, OPEN_AFTER};
use kastell_desktop::sidebar_settings::{sidebar_settings, update_sidebar_settings};

use super::*;

/// An IMAP account nobody answers for, with some folders: only the order can
/// change without a connection.
fn offline_folders() -> (AppState, Account) {
    let account = offline_imap_account();
    let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
        {"id": "INBOX", "name": "Inbox", "role": "inbox"},
        {"id": "Trash", "name": "Trash", "role": "trash"},
        {"id": "Alpha", "name": "Alpha"},
        {"id": "Alpha/Beta", "name": "Beta", "parentId": "Alpha"},
        {"id": "Alpha/Clients", "name": "Clients", "parentId": "Alpha"},
        {"id": "Zeta", "name": "Zeta"},
    ]))
    .unwrap();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
    });
    (state, account)
}

fn row(account: AccountId, folder: &str) -> gpui_kit::SharedString {
    format!("mailbox-{account}-{folder}").into()
}

/// The rows of the account's tree from top to bottom.
fn rows(window: &mut Window, cx: &mut App, account: AccountId, folders: &[&str]) -> Vec<String> {
    window.render_frame(cx);
    let shown = folders.iter().filter_map(|f| Some((window.try_find(row(account, f))?.bounds().top(), *f)));
    let mut shown: Vec<_> = shown.collect();
    shown.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    shown.into_iter().map(|(_, folder)| folder.to_owned()).collect()
}

/// The point at `height` (0 to 1) of a folder's row.
fn on(window: &mut Window, account: AccountId, folder: &str, height: f32) -> Point<Pixels> {
    let bounds = window.find(row(account, folder)).bounds();
    point(bounds.center().x, bounds.top() + bounds.size.height * height)
}

pub(super) fn move_to(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    let pressed_button = Some(MouseButton::Left);
    let event = MouseMoveEvent { position, pressed_button, modifiers: Default::default() };
    window.dispatch_event(event.to_platform_input(), cx);
    window.render_frame(cx);
}

/// Takes a folder with the mouse and does not let go of it yet.
fn take(window: &mut Window, account: AccountId, folder: &str, cx: &mut App) {
    window.render_frame(cx);
    let position = on(window, account, folder, 0.5);
    take_at(window, position, cx);
}

/// Takes what is at `position` with the mouse and does not let go of it yet.
pub(super) fn take_at(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    let event = MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(event.to_platform_input(), cx);
    move_to(window, position + point(px(12.), px(2.)), cx);
    assert!(cx.has_active_drag());
}

pub(super) fn let_go(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    move_to(window, position, cx);
    let event = MouseUpEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count: 1 };
    window.dispatch_event(event.to_platform_input(), cx);
    window.render_frame(cx);
}

/// Dropped at the edge of another row, a folder goes next to it. IMAP keeps
/// no order, so this works offline and lasts.
#[gpui_kit::test]
fn folders_change_their_order_by_dragging(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let core = state.core.clone();
    let (window, _) = open_main_window_with(cx, state);
    let top = ["INBOX", "Trash", "Alpha", "Zeta"];
    let drag = |cx: &mut TestAppContext, folder: &str, to: &str, height: f32| {
        cx.update_window(window.into(), |_, window, cx| {
            take(window, id, folder, cx);
            let target = on(window, id, to, height);
            let_go(window, target, cx);
            rows(window, cx, id, &top)
        })
        .unwrap()
    };
    let saved = |ids: &[&str]| {
        let folders = core.cached_mailboxes(id).unwrap();
        folders.iter().filter(|m| m.parent_id.is_none()).map(|m| m.id.as_str()).collect::<Vec<_>>() == ids
    };
    assert_eq!(drag(cx, "Zeta", "Trash", 0.1), ["INBOX", "Zeta", "Trash", "Alpha"], "at once");
    wait_until(cx, |_| saved(&["INBOX", "Zeta", "Trash", "Alpha"]));
    // Nothing goes into the trash, so the lower half of its row is below it.
    assert_eq!(drag(cx, "INBOX", "Trash", 0.6), ["Zeta", "Trash", "INBOX", "Alpha"], "system folders, too");
    wait_until(cx, |_| saved(&["Zeta", "Trash", "INBOX", "Alpha"]));
    // Two in a row do not wait for each other.
    drag(cx, "Alpha", "Zeta", 0.1);
    assert_eq!(drag(cx, "Trash", "Alpha", 0.1), ["Trash", "Alpha", "Zeta", "INBOX"]);
    wait_until(cx, |_| saved(&["Trash", "Alpha", "Zeta", "INBOX"]));
    // Let go somewhere else, or on itself, nothing changes.
    assert_eq!(drag(cx, "Zeta", "Zeta", 0.9), ["Trash", "Alpha", "Zeta", "INBOX"]);
    cx.update_window(window.into(), |_, window, cx| {
        take(window, id, "Zeta", cx);
        let target = on(window, id, "Trash", 0.1);
        move_to(window, target, cx);
        let_go(window, point(px(900.), px(400.)), cx);
        assert_eq!(rows(window, cx, id, &top), ["Trash", "Alpha", "Zeta", "INBOX"]);
    })
    .unwrap();
}

/// A folded folder opens while another one is held over it, but not when
/// it only passes by.
#[gpui_kit::test]
fn a_folder_opens_when_another_one_waits_on_it(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let core = state.core.clone();
    let (window, _) = open_main_window_with(cx, state);
    let is_open = |cx: &mut TestAppContext| cx.update(|cx| sidebar_settings(cx).is_expanded(id, "Alpha"));
    let hold = |cx: &mut TestAppContext, folder: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            let target = on(window, id, folder, 0.5);
            move_to(window, target, cx);
        })
        .unwrap();
    };
    cx.update_window(window.into(), |_, window, cx| take(window, id, "Zeta", cx)).unwrap();
    hold(cx, "Alpha");
    cx.executor().advance_clock(OPEN_AFTER / 2);
    hold(cx, "Trash");
    cx.executor().advance_clock(OPEN_AFTER * 2);
    cx.run_until_parked();
    assert!(!is_open(cx), "it only passed by");
    hold(cx, "Alpha");
    cx.executor().advance_clock(OPEN_AFTER / 2);
    cx.run_until_parked();
    assert!(!is_open(cx), "not at once");
    cx.executor().advance_clock(OPEN_AFTER);
    cx.run_until_parked();
    assert!(is_open(cx));

    // Now the subfolders can be reached; a system folder may not go there.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let outside = point(px(900.), px(400.));
        let_go(window, outside, cx);
        take(window, id, "INBOX", cx);
        let target = on(window, id, "Alpha/Beta", 0.1);
        let_go(window, target, cx);
        // Inside a folder the order changes as well.
        take(window, id, "Alpha/Clients", cx);
        let target = on(window, id, "Alpha/Beta", 0.1);
        let_go(window, target, cx);
        let all = ["INBOX", "Trash", "Alpha", "Alpha/Beta", "Alpha/Clients", "Zeta"];
        assert_eq!(rows(window, cx, id, &all), ["INBOX", "Trash", "Alpha", "Alpha/Clients", "Alpha/Beta", "Zeta"]);
    })
    .unwrap();
    wait_until(cx, |_| core.cached_mailboxes(id).unwrap()[3].id == "Alpha/Clients");
}

/// Without a connection a folder cannot go into another one. It goes back,
/// and the user hears why.
#[gpui_kit::test]
fn a_folder_goes_back_when_the_server_cannot_move_it(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let (window, main) = open_main_window_with(cx, state);
    let into = |main: &Entity<MainWindow>, cx: &App| {
        let main = main.read(cx);
        let entry = main.accounts()[0].clone();
        main.shown_mailboxes(&entry).iter().find(|m| m.id == "Zeta").unwrap().parent_id.clone()
    };
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    // The offline account cannot sign in.
    wait_until(cx, |cx| toast_count(cx, window) == 1);
    cx.update_window(window.into(), |_, window, cx| {
        take(window, id, "Zeta", cx);
        let target = on(window, id, "Alpha", 0.5);
        let_go(window, target, cx);
        assert_eq!(into(&main, cx).as_deref(), Some("Alpha"), "shown there at once");
        assert!(window.try_find(row(id, "Zeta")).is_none(), "in the folded folder");
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| into(&main, cx).is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(rows(window, cx, id, &["Alpha", "Zeta"]), ["Alpha", "Zeta"]);
    })
    .unwrap();
    wait_until(cx, |cx| toast_count(cx, window) == 2);
}

/// Everything the mouse can do is in the context menu, too.
#[gpui_kit::test]
fn the_folder_menu_moves_folders(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let core = state.core.clone();
    let (window, _) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(row(id, "Zeta"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find_by_label("Nach unten verschieben").disabled(), Some(true), "it is the last one");
        assert!(menu.try_find_by_label("In Ordner verschieben").is_some());
        let up = menu.find_by_label("Nach oben verschieben").path().last().unwrap().clone();
        window.click(up, cx);
        assert_eq!(rows(window, cx, id, &["INBOX", "Trash", "Alpha", "Zeta"]), ["INBOX", "Trash", "Zeta", "Alpha"]);
    })
    .unwrap();
    wait_until(cx, |_| core.cached_mailboxes(id).unwrap()[2].id == "Zeta");
}

/// On a real server: into another folder and out again below the last row,
/// where there is no other folder at the top.
#[gpui_kit::test]
fn folders_go_into_others_and_out_again(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let id = account.id;
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let make = |name: String, parent: Option<String>| {
        let (core, account) = (state.core.clone(), account.clone());
        futures_block_on(
            state.run(async move { core.create_mailbox(&account, &name, parent.as_deref()).await.unwrap().0 }),
        )
    };
    // The last ones in the sidebar, by their names.
    let inner = make(format!("Zz1 {tag}"), None);
    let outer = make(format!("Zz2 {tag}"), None);
    let child = make("Kind".into(), Some(outer.clone()));
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1100.), px(2400.)));
    cx.update(|cx| update_sidebar_settings(cx, |settings| settings.toggle_favorite(id, &inner)));
    let parent = |main: &Entity<MainWindow>, cx: &App| {
        let entry = &main.read(cx).accounts()[0];
        entry.mailboxes.iter().find(|m| m.id == inner).and_then(|m| m.parent_id.clone())
    };
    let server_parent = || {
        let (core, account, inner) = (state.core.clone(), account.clone(), inner.clone());
        futures_block_on(state.run(async move {
            let folders = core.connect(&account).await.unwrap().mailboxes().await.unwrap();
            folders.into_iter().find(|m| m.id == inner).unwrap().parent_id
        }))
    };
    cx.update_window(window.into(), |_, window, cx| {
        take(window, id, &inner, cx);
        let target = on(window, id, &outer, 0.5);
        let_go(window, target, cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| parent(&main, cx).as_ref() == Some(&outer)));
    assert_eq!(server_parent().as_ref(), Some(&outer));

    cx.update_window(window.into(), |_, window, cx| {
        update_sidebar_settings(cx, |settings| settings.toggle_expanded(id, &outer));
        window.render_frame(cx);
        take(window, id, &inner, cx);
        let target = on(window, id, &child, 0.5);
        move_to(window, target, cx);
        let end = window.find(gpui_kit::SharedString::from(format!("folders-end-{id}"))).bounds().center();
        let_go(window, end, cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| parent(&main, cx).is_none()));
    assert_eq!(server_parent(), None);
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(rows(window, cx, id, &[&inner, &outer, &child]), [&*outer, &*child, &*inner], "at the end");
        assert!(sidebar_settings(cx).is_favorite(id, &inner));
    })
    .unwrap();
    for folder in [inner.clone(), child, outer] {
        let (core, account) = (state.core.clone(), account.clone());
        futures_block_on(state.run(async move { core.delete_mailbox(&account, &folder).await.unwrap() }));
    }
}

/// The sidebar shows a move as done at once, so quitting waits for it.
#[gpui_kit::test]
fn quitting_finishes_moves(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let core = state.core.clone();
    let (window, _) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        for folder in ["Zeta", "Alpha"] {
            take(window, id, folder, cx);
            let target = on(window, id, "INBOX", 0.1);
            let_go(window, target, cx);
        }
        assert!(folder_moves::is_working(cx));
        kastell_desktop::closing::quit(cx);
    })
    .unwrap();
    // The second one waits for the first, and quitting for both.
    let finished = cx.update(|cx| cx.spawn(async move |cx| folder_moves::finished(cx).await));
    wait_until(cx, |cx| !cx.update(|cx| folder_moves::is_working(cx)));
    cx.run_until_parked();
    assert!(finished.is_ready());
    let folders = core.cached_mailboxes(id).unwrap();
    let top: Vec<_> = folders.iter().filter(|m| m.parent_id.is_none()).map(|m| m.id.as_str()).collect();
    assert_eq!(top, ["Zeta", "Alpha", "INBOX", "Trash"]);
}

/// The standard folders are called the same whatever the server calls them,
/// in the sidebar and above the list, and follow the language.
#[gpui_kit::test]
fn standard_folders_are_named_in_the_language_of_kastell(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
        {"id": "INBOX", "name": "INBOX", "role": "inbox"},
        {"id": "Deleted", "name": "Deleted Items", "role": "trash"},
        {"id": "Alpha", "name": "Alpha"},
    ]))
    .unwrap();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
    });
    let core = state.core.clone();
    let (window, _) = open_main_window_with(cx, state);
    let id = account.id;
    let star = |folder: &str| gpui_kit::SharedString::from(format!("mailbox-star-{id}-{folder}"));
    cx.update(|cx| update_sidebar_settings(cx, |settings| settings.toggle_favorite(id, "Deleted")));
    let names = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.click(row(id, "Deleted"), cx);
            window.render_frame(cx);
            let favorite = gpui_kit::SharedString::from(format!("favorite-{id}-Deleted"));
            let ids = [row(id, "INBOX"), row(id, "Deleted"), row(id, "Alpha"), favorite, star("Deleted")];
            let mut names = ids.map(|id| window.find(id).label().unwrap().to_string()).to_vec();
            names.push(window.find("list-title").label().unwrap().to_string());
            names
        })
        .unwrap()
    };
    let german = names(cx);
    assert_eq!(german[..3], ["Posteingang", "Papierkorb", "Alpha"]);
    assert!(german[3..].iter().all(|name| name.contains("Papierkorb")), "{german:?}");
    cx.update(|cx| set_language(LanguageChoice::parse("en"), cx));
    let english = names(cx);
    assert_eq!(english[..3], ["Inbox", "Trash", "Alpha"]);
    assert!(english[3..].iter().all(|name| name.contains("Trash")), "{english:?}");
    // The server still has its own names.
    let stored = core.cached_mailboxes(id).unwrap();
    assert!(stored.iter().any(|m| m.name == "Deleted Items"));
}

/// A folder that is also a favorite is highlighted where it was opened, and
/// only there; folded away, the nearest entry stands in for it.
#[gpui_kit::test]
fn one_entry_shows_which_folder_is_open(cx: &mut TestAppContext) {
    let (state, account) = offline_folders();
    let id = account.id;
    let (window, main) = open_main_window_with(cx, state);
    let favorite = |folder: &str| gpui_kit::SharedString::from(format!("favorite-{id}-{folder}"));
    let header = gpui_kit::SharedString::from(format!("account-{id}"));
    cx.update(|cx| {
        update_sidebar_settings(cx, |settings| {
            settings.toggle_favorite(id, "INBOX");
            settings.toggle_favorite(id, "Zeta");
            settings.toggle_expanded(id, "Alpha");
        })
    });
    let all = ["INBOX", "Trash", "Alpha", "Alpha/Beta", "Alpha/Clients", "Zeta"];
    let mut entries: Vec<_> = all.iter().map(|folder| row(id, folder)).collect();
    entries.extend([favorite("INBOX"), favorite("Zeta"), header.clone()]);
    let selected = |window: &mut Window, cx: &mut App| {
        window.render_frame(cx);
        let shown =
            entries.iter().filter(|e| window.try_find((*e).clone()).is_some_and(|e| e.selected() == Some(true)));
        shown.cloned().collect::<Vec<_>>()
    };
    let click = |cx: &mut TestAppContext, entry: gpui_kit::SharedString| {
        cx.update_window(window.into(), |_, window, cx| {
            window.click(entry, cx);
            selected(window, cx)
        })
        .unwrap()
    };
    let shown =
        |cx: &mut TestAppContext| cx.update_window(window.into(), |_, window, cx| selected(window, cx)).unwrap();
    assert_eq!(shown(cx), [row(id, "INBOX")], "at the start");
    assert_eq!(click(cx, favorite("Zeta")), [favorite("Zeta")]);
    assert_eq!(click(cx, row(id, "Zeta")), [row(id, "Zeta")]);
    // With the account folded, the favorite stands in, or its heading.
    assert_eq!(click(cx, header.clone()), [favorite("Zeta")]);
    assert_eq!(click(cx, header.clone()), [row(id, "Zeta")]);
    click(cx, row(id, "Alpha/Beta"));
    assert_eq!(click(cx, header.clone()), std::slice::from_ref(&header));
    click(cx, header.clone());
    let fold = gpui_kit::SharedString::from(format!("mailbox-fold-{id}-Alpha"));
    assert_eq!(click(cx, fold), [row(id, "Alpha")]);
    // Without its star, the folder is highlighted in the tree.
    click(cx, favorite("INBOX"));
    cx.update(|cx| main.update(cx, |main, cx| main.toggle_favorite(id, "INBOX", cx)));
    assert_eq!(shown(cx), [row(id, "INBOX")]);
    cx.update(|cx| main.update(cx, |main, cx| main.toggle_favorite(id, "INBOX", cx)));
    assert_eq!(shown(cx), [row(id, "INBOX")]);
    // Opened from somewhere else, such as a notification, the tree goes first.
    click(cx, favorite("INBOX"));
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.open_notification(&format!("mail:{id}:"), window, cx))
    })
    .unwrap();
    assert_eq!(shown(cx), [row(id, "INBOX")]);
}

/// A folder hidden from its menu goes to the line below the others together
/// with its subfolders. That line says that there is unread mail, opens the
/// folders, and brings them back.
#[gpui_kit::test]
fn folders_can_be_hidden_and_brought_back(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let id = account.id;
    let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
        {"id": "INBOX", "name": "Inbox", "role": "inbox", "unreadEmails": 1},
        {"id": "Alpha", "name": "Alpha", "unreadEmails": 2},
        {"id": "Alpha/Beta", "name": "Beta", "parentId": "Alpha", "unreadEmails": 3},
        {"id": "Alpha/Beta/Old", "name": "Old", "parentId": "Alpha/Beta", "unreadEmails": 4},
        {"id": "Zeta", "name": "Zeta"},
    ]))
    .unwrap();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
    });
    let (window, main) = open_main_window_with(cx, state);
    let all = ["INBOX", "Alpha", "Alpha/Beta", "Alpha/Beta/Old", "Zeta"];
    let line = gpui_kit::SharedString::from(format!("hidden-folders-{id}"));
    // Right click on a folder, and the item with this name.
    let choose = |cx: &mut TestAppContext, folder: &str, item: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(row(id, folder), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let item = window.within("popup-menu").find_by_label(item);
            let disabled = item.disabled() == Some(true);
            let item = item.path().last().unwrap().clone();
            window.click(item, cx);
            window.render_frame(cx);
            disabled
        })
        .unwrap()
    };
    assert!(choose(cx, "INBOX", "Ordner ausblenden"), "the inbox cannot be hidden");
    cx.update_window(window.into(), |_, window, cx| {
        window.press("escape", cx);
        update_sidebar_settings(cx, |settings| settings.toggle_expanded(id, "Alpha"));
        window.render_frame(cx);
        assert!(window.try_find(line.clone()).is_none(), "nothing is hidden yet");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(row(id, "Alpha/Beta"), cx);
    })
    .unwrap();
    assert!(!choose(cx, "Alpha/Beta", "Ordner ausblenden"));
    let shown = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            let rows = rows(window, cx, id, &all);
            let line = window.try_find(line.clone());
            (rows, line.map(|line| (line.label().unwrap().to_string(), line.selected() == Some(true))))
        })
        .unwrap()
    };
    let text = |text: &str, selected| Some((text.to_owned(), selected));
    // The hidden folder is open, so its line is highlighted.
    let hidden = text("1 ausgeblendeter Ordner, 7 ungelesen", true);
    assert_eq!(shown(cx), (["INBOX", "Alpha", "Zeta"].map(String::from).to_vec(), hidden));
    cx.update(|cx| assert!(main.read(cx).mail_view().is_some_and(|view| view.read(cx).mailbox_id() == "Alpha/Beta")));

    cx.update_window(window.into(), |_, window, cx| {
        window.click(line.clone(), cx);
        assert_eq!(rows(window, cx, id, &all), ["INBOX", "Alpha", "Zeta", "Alpha/Beta"]);
        let hidden = window.find(row(id, "Alpha/Beta"));
        assert_eq!((hidden.label().unwrap(), hidden.selected()), ("Alpha / Beta", Some(true)));
        assert_eq!(content_accessibility_problems(window, "hidden folders"), Vec::<String>::new());
        // It can only come back together with the folder it is in.
        window.click(gpui_kit::SharedString::from(format!("mailbox-fold-{id}-Alpha/Beta")), cx);
        assert_eq!(rows(window, cx, id, &all).last().unwrap(), "Alpha/Beta/Old");
    })
    .unwrap();
    assert!(choose(cx, "Alpha/Beta/Old", "Ordner ausblenden"));
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx)).unwrap();
    assert!(!choose(cx, "Alpha/Beta", "Ordner wieder einblenden"));
    assert_eq!(shown(cx), (all.map(String::from).to_vec(), None));
    // The next one is hidden out of sight again.
    choose(cx, "Alpha", "Ordner ausblenden");
    assert_eq!(shown(cx), (vec!["INBOX".into(), "Zeta".into()], text("1 ausgeblendeter Ordner, 9 ungelesen", true)));
}
