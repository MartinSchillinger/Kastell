//! Putting the accounts in another order, in the sidebar and in the
//! settings.

use gpui_kit::component::WindowExt;
use gpui_kit::{App, Pixels, Point, SharedString, point};
use kastell_core::account::{Account, AccountId, AuthMethod, DavServers, EmailAddress, Server};
use kastell_core::model::Mailbox;
use kastell_desktop::sidebar_settings::sidebar_settings;

use super::folders::{let_go, move_to, take_at};
use super::*;

/// Three accounts with ten folders each, and one with only calendars, which
/// the sidebar leaves out.
fn accounts() -> (AppState, [AccountId; 4]) {
    let mail = |address: &str| {
        let gmail = offline_gmail_account();
        Account::new(EmailAddress::parse(address).unwrap(), gmail.server, gmail.auth)
    };
    let dav = Account::new(
        EmailAddress::parse("d@example.org").unwrap(),
        Server::Dav(DavServers {
            calendars: Some(url::Url::parse("https://127.0.0.1:9/dav/").unwrap()),
            contacts: None,
        }),
        AuthMethod::Password { username: "d".into() },
    );
    let accounts = [mail("a@example.org"), mail("b@example.org"), dav, mail("c@example.org")];
    let folders: Vec<_> =
        (0..10).map(|i| serde_json::json!({"id": format!("F{i}"), "name": format!("F{i}")})).collect();
    let folders: Vec<Mailbox> = serde_json::from_value(folders.into()).unwrap();
    let state = AppState::in_memory_with_store(|store| {
        for account in &accounts {
            store.save_account(account).unwrap();
            if account.has_mail() {
                store.replace_mailboxes(account.id, &folders).unwrap();
            }
        }
    });
    let [a, b, d, c] = accounts.map(|account| account.id);
    (state, [a, b, c, d])
}

fn header(id: AccountId) -> SharedString {
    format!("account-{id}").into()
}

fn settings_header(id: AccountId) -> SharedString {
    format!("settings-account-{id}").into()
}

/// The point at `height` (0 to 1) of an account's row.
fn on(window: &mut Window, row: SharedString, height: f32) -> Point<Pixels> {
    let bounds = window.find(row).bounds();
    point(bounds.center().x, bounds.top() + bounds.size.height * height)
}

/// The rows from top to bottom.
fn order(window: &mut Window, ids: &[AccountId], row: fn(AccountId) -> SharedString) -> Vec<AccountId> {
    let mut rows: Vec<_> = ids.iter().map(|id| (window.find(row(*id)).bounds().top(), *id)).collect();
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    rows.into_iter().map(|(_, id)| id).collect()
}

fn shows_folder(window: &mut Window, id: AccountId) -> bool {
    window.try_find(SharedString::from(format!("mailbox-{id}-F1"))).is_some()
}

/// All accounts fold while one is dragged, which stays under the pointer.
/// Afterwards they are open as before, and the order lasts.
#[gpui_kit::test]
fn accounts_change_their_order_by_dragging(cx: &mut TestAppContext) {
    let (state, [a, b, c, d]) = accounts();
    let core = state.core.clone();
    let saved = || core.accounts().unwrap().iter().map(|account| account.id).collect::<Vec<_>>();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1600.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(header(b), cx);
        window.render_frame(cx);
        let folded = |cx: &App| [a, b, c].map(|id| sidebar_settings(cx).is_collapsed(id));
        assert_eq!(folded(cx), [false, true, false]);

        let before = on(window, header(c), 0.5);
        take_at(window, before, cx);
        assert!([a, b, c].iter().all(|id| !shows_folder(window, *id)), "all are folded");
        let now = on(window, header(c), 0.5);
        assert!((now.y - before.y).abs() < px(1.), "it stays under the pointer: {now:?}, {before:?}");
        assert!(now.y - on(window, header(a), 0.5).y < px(80.), "the others are close by");
        let target = on(window, header(a), 0.2);
        let_go(window, target, cx);
        assert_eq!(order(window, &[a, b, c], header), [c, a, b]);
        assert_eq!(saved(), [c, a, b, d]);
        assert!(shows_folder(window, a) && !shows_folder(window, b) && shows_folder(window, c), "open as before");
        assert_eq!(folded(cx), [false, true, false], "nothing of that is remembered");

        // Let go beside the list or on itself, nothing changes.
        for away in [true, false] {
            let start = on(window, header(a), 0.5);
            take_at(window, start, cx);
            let target = on(window, header(c), 0.2);
            move_to(window, target, cx);
            let end = if away { point(px(900.), px(400.)) } else { on(window, header(a), 0.6) };
            let_go(window, end, cx);
            assert_eq!(order(window, &[a, b, c], header), [c, a, b]);
            assert_eq!(folded(cx), [false, true, false], "that was no click");
        }
        assert_eq!(saved(), [c, a, b, d]);

        // A folder dragged next does not fold the accounts.
        let folder = on(window, format!("mailbox-{a}-F1").into(), 0.5);
        take_at(window, folder, cx);
        assert!(shows_folder(window, a));
        let_go(window, point(px(900.), px(400.)), cx);
        assert_eq!(main.read(cx).accounts().iter().map(|e| e.account.id).collect::<Vec<_>>(), [c, a, b, d]);
    })
    .unwrap();
}

/// Between the folders of the others an account can end up far away. The
/// sidebar scrolls to it.
#[gpui_kit::test]
fn a_moved_account_stays_on_the_screen(cx: &mut TestAppContext) {
    let (state, [a, b, c, _]) = accounts();
    let (window, _) = open_main_window_sized(cx, state, size(px(1100.), px(700.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let start = on(window, header(a), 0.5);
        take_at(window, start, cx);
        let target = on(window, header(c), 0.9);
        let_go(window, target, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(order(window, &[a, b, c], header), [b, c, a]);
        let (row, above) = (window.find(header(a)).bounds(), window.find("compose-button").bounds());
        assert!(row.top() > above.bottom() && row.bottom() < px(700.), "{row:?} below {above:?}");
    })
    .unwrap();
}

/// The settings list all accounts, also those that the sidebar leaves out.
#[gpui_kit::test]
fn accounts_can_be_dragged_in_the_settings(cx: &mut TestAppContext) {
    let (state, [a, b, c, d]) = accounts();
    let core = state.core.clone();
    let (window, _) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        window.click(settings_header(a), cx);
        window.render_frame(cx);
        let page = SharedString::from(format!("settings-nav-{a}-connection"));
        assert!(window.try_find(page.clone()).is_some());

        let start = on(window, settings_header(d), 0.5);
        take_at(window, start, cx);
        assert!(window.try_find(page.clone()).is_none(), "folded meanwhile");
        let now = on(window, settings_header(d), 0.5);
        assert!((now.y - start.y).abs() < px(1.), "it stays under the pointer: {now:?}, {start:?}");
        let target = on(window, settings_header(a), 0.2);
        let_go(window, target, cx);
        assert_eq!(order(window, &[a, b, c, d], settings_header), [d, a, b, c]);
        assert!(window.try_find(page).is_some());
        assert_eq!(core.accounts().unwrap()[0].id, d);
    })
    .unwrap();
}

/// The context menu does the same for the keyboard. What cannot be saved
/// does not look as if it was.
#[gpui_kit::test]
fn the_account_menu_moves_accounts(cx: &mut TestAppContext) {
    let (state, [a, b, c, _]) = accounts();
    let core = state.core.clone();
    let (window, _) = open_main_window_sized(cx, state, size(px(1100.), px(1600.)));
    let open_menu = |cx: &mut TestAppContext, id| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(header(id), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let choose = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let entry = window.within("popup-menu").find_by_label(label).path().last().unwrap().clone();
            window.click(entry, cx);
            window.render_frame(cx);
            order(window, &[a, b, c], header)
        })
        .unwrap()
    };
    open_menu(cx, c);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find_by_label("Nach unten verschieben").disabled(), Some(true), "it is the last one");
    })
    .unwrap();
    // The account without mail in between does not count here.
    assert_eq!(choose(cx, "Nach oben verschieben"), [a, c, b]);
    open_menu(cx, a);
    assert_eq!(choose(cx, "Nach unten verschieben"), [c, a, b]);

    // The offline accounts have messages of their own. Between here and the
    // click nothing else runs that could show another one.
    let messages = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap()
    };
    core.remove_account(b).unwrap();
    open_menu(cx, b);
    let before = messages(cx);
    assert_eq!(choose(cx, "Nach oben verschieben"), [c, a, b], "it stays where it was");
    assert_eq!(messages(cx), before + 1, "the user hears about it");
}
