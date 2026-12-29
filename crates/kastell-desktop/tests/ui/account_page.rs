//! The settings of an account on one page: what is on the server loads when
//! its section comes into view, and nothing moves under the user's hands.

use std::time::Duration;

use gpui_kit::{ScrollDelta, SharedString, point};
use kastell_core::account::{Account, AuthMethod, DavServers, EmailAddress, Server, SharedMail};
use kastell_desktop::account_settings::AccountPage;
use kastell_desktop::mail_rules::Status;
use kastell_desktop::main_window::SettingsPage;
use serde_json::json;

use super::server_settings::{Shared, account_with_rules, click, has, open_page, view};
use super::*;

/// A look at the page after it stood still for a moment.
fn look<T>(cx: &mut TestAppContext, window: WindowHandle<Root>, f: impl FnOnce(&mut Window) -> T) -> T {
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
    };
    frame(cx);
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    frame(cx);
    cx.update_window(window.into(), |_, window, _| f(window)).unwrap()
}

/// Turns the wheel, without a rest afterwards.
fn wheel(cx: &mut TestAppContext, window: WindowHandle<Root>, over: &'static str, by: f32) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.scroll(over, ScrollDelta::Pixels(point(px(0.), px(-by))), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// How far below the top of the page a section is.
fn top(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> f32 {
    look(cx, window, |window| f32::from(window.find(id).bounds().top() - window.find("page-scroll").bounds().top()))
}

fn page(cx: &mut TestAppContext, main: &Entity<MainWindow>) -> Option<SettingsPage> {
    cx.update(|cx| main.read(cx).settings_page())
}

/// How often the server was asked for the senders, the vacation reply and
/// the filters.
fn asked(settings: &Shared) -> [usize; 3] {
    let settings = settings.lock().unwrap();
    ["Identity/get", "VacationResponse/get", "SieveScript/get"]
        .map(|method| settings.asked.iter().filter(|asked| *asked == method).count())
}

fn select(cx: &mut TestAppContext, window: WindowHandle<Root>, account: &Account, page: AccountPage) {
    let id = SharedString::from(format!("settings-nav-{}-{}", account.id, page.id()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn only_what_is_in_view_asks_the_server(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, settings, _server) = account_with_rules();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    let before = asked(&settings);
    let since = |settings: &Shared| {
        let now = asked(settings);
        [0, 1, 2].map(|i| now[i] - before[i])
    };
    open_page(cx, window, &account, "account");
    look(cx, window, |window| assert!(window.find("account-details").visible()));
    assert_eq!(since(&settings), [0, 0, 0]);

    // The wheel runs past everything, up to the top and back.
    for by in [-900., -900., -900., -900., -900., 900., 900., 900., 900., 900.] {
        wheel(cx, window, "page-scroll", by);
    }
    look(cx, window, |_| {});
    assert_eq!(since(&settings), [0, 0, 0], "nothing was looked at");

    select(cx, window, &account, AccountPage::Filters);
    wait_until(cx, |cx| has(cx, window, "filters-save"));
    assert_eq!(since(&settings), [0, 0, 1]);

    // It loads by scrolling, too, after a short rest.
    for _ in 0..20 {
        if look(cx, window, |window| window.find("vacation-section").bounds().top() > px(80.)) {
            break;
        }
        wheel(cx, window, "page-scroll", -100.);
    }
    wait_until(cx, |cx| has(cx, window, "vacation-save"));
    assert_eq!(page(cx, &main), Some(SettingsPage::Account(account.id, AccountPage::Vacation)));

    select(cx, window, &account, AccountPage::Identities);
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    // Everything was seen now, and stays.
    for section in AccountPage::of(&account) {
        select(cx, window, &account, section);
        look(cx, window, |_| {});
        assert_eq!(page(cx, &main), Some(SettingsPage::Account(account.id, section)));
    }
    assert_eq!(since(&settings), [1, 1, 1]);
}

#[gpui_kit::test]
fn a_slow_section_above_moves_nothing(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, settings, _server) = account_with_rules();
    settings.lock().unwrap().change(|settings| {
        settings.identities = (0..10)
            .map(|i| json!({"id": format!("i{i}"), "name": "Ada", "email": format!("ada{i}@example.org")}))
            .collect();
        settings.slow = Some("Identity");
        // Everything up to "still loading" has to happen before the answer
        // comes, also on a busy CI runner.
        settings.delay = Duration::from_secs(10);
    });
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    open_page(cx, window, &account, "identities");
    look(cx, window, |_| {});
    let senders = |cx: &mut TestAppContext| cx.update(|cx| view(&main, cx).read(cx).identities().len());
    // The user goes on reading below, with a part of the section above.
    wheel(cx, window, "page-scroll", 330.);
    let before = top(cx, window, "connection-section");
    assert!((50.0..600.).contains(&before), "{before}");
    // Pressing something there makes it the part that stays.
    click(cx, window, "connection-poll-30");
    let before = top(cx, window, "connection-section");
    assert_eq!(senders(cx), 0, "still loading");
    wait_until(cx, |cx| senders(cx) == 10);
    assert_eq!(top(cx, window, "connection-section"), before);

    // A signature keeps the keyboard while it is far out of view.
    click(cx, window, "identity-signature-9");
    let write = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(window.into(), |_, window, cx| window.input(text, cx)).unwrap();
    };
    write(cx, "Lo");
    wheel(cx, window, "page-scroll", -10_000.);
    look(cx, window, |window| assert!(window.find("identity-save-0").visible()));
    write(cx, "velace");
    settings.lock().unwrap().slow = Some("nothing");
    click(cx, window, "identity-save-9");
    wait_until(cx, |_| settings.lock().unwrap().identities[9]["textSignature"] == "Lovelace");
}

/// The wheel over a signature turns the page, unless the user writes in it.
#[gpui_kit::test]
fn the_wheel_turns_the_page_over_a_signature(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, settings, _server) = account_with_rules();
    settings.lock().unwrap().identities[0]["htmlSignature"] = json!("<p>Ada</p>".repeat(40));
    let (window, _main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    open_page(cx, window, &account, "identities");
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    let start = top(cx, window, "identities-section");
    wheel(cx, window, "identity-signature-0", 40.);
    assert_eq!(top(cx, window, "identities-section"), start - 40.);
    click(cx, window, "identity-signature-0");
    let start = top(cx, window, "identities-section");
    wheel(cx, window, "identity-signature-0", 40.);
    assert_eq!(top(cx, window, "identities-section"), start);
}

/// A section that fails says so and can try again. The others go on.
#[gpui_kit::test]
fn a_section_that_fails_tries_again(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, settings, _server) = account_with_rules();
    let (window, _main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    settings.lock().unwrap().fails = Some("Identity");
    open_page(cx, window, &account, "identities");
    wait_until(cx, |cx| has(cx, window, "identities-error"));
    assert!(!has(cx, window, "add-identity"), "no form without the server's senders");
    settings.lock().unwrap().fails = Some("VacationResponse");
    select(cx, window, &account, AccountPage::Vacation);
    wait_until(cx, |cx| has(cx, window, "vacation-error"));
    select(cx, window, &account, AccountPage::Filters);
    wait_until(cx, |cx| has(cx, window, "filters-save"));

    settings.lock().unwrap().fails = None;
    select(cx, window, &account, AccountPage::Identities);
    look(cx, window, |_| {});
    assert!(has(cx, window, "identities-error"), "until the user asks for it");
    click(cx, window, "identities-retry");
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    assert!(has(cx, window, "vacation-error") && !has(cx, window, "identities-error"));
    click(cx, window, "vacation-retry");
    wait_until(cx, |cx| has(cx, window, "vacation-save"));
    assert_eq!(asked(&settings)[2], 1);
}

/// Offline, every section says so, and what is on this device still works.
#[gpui_kit::test]
fn offline_the_rest_of_the_page_works(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, _settings, server) = account_with_rules();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    drop(server);
    for (section, error) in [
        (AccountPage::Identities, "identities-error"),
        (AccountPage::Vacation, "vacation-error"),
        (AccountPage::Filters, "filters-error"),
    ] {
        if section == AccountPage::Identities {
            open_page(cx, window, &account, section.id());
        } else {
            select(cx, window, &account, section);
        }
        wait_until(cx, |cx| has(cx, window, error));
    }
    select(cx, window, &account, AccountPage::Assistants);
    click(cx, window, "mcp-access-read");
    let access = cx.update(|cx| view(&main, cx).read(cx).mcp_access());
    assert_eq!(access, kastell_core::mcp::Access::Read);
}

/// A server that takes forever holds up its own section only.
#[gpui_kit::test]
fn a_server_that_stops_answering_holds_up_one_section(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, settings, _server) = account_with_rules();
    settings.lock().unwrap().slow = Some("VacationResponse");
    settings.lock().unwrap().delay = Duration::from_secs(600);
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    open_page(cx, window, &account, "vacation");
    look(cx, window, |_| {});
    select(cx, window, &account, AccountPage::Filters);
    wait_until(cx, |cx| has(cx, window, "filters-save"));
    let status = cx.update(|cx| view(&main, cx).read(cx).vacation_view().unwrap().read(cx).status().clone());
    assert_eq!(status, Status::Loading);
    click(cx, window, "filter-remove-0");
    click(cx, window, "filters-save");
    wait_until(cx, |_| !settings.lock().unwrap().script.contains("news@example.org"));
}

/// Accounts that nothing answers for. One has only calendars, one is the
/// mailbox of somebody else.
#[gpui_kit::test]
fn an_account_has_only_the_sections_it_needs(cx: &mut TestAppContext) {
    without_motion(cx);
    let server = "https://127.0.0.1:9/";
    let new = |email: &str, server| {
        Account::new(EmailAddress::parse(email).unwrap(), server, AuthMethod::Password { username: "ada".into() })
    };
    let jmap = Server::Jmap { session_url: server.parse().unwrap() };
    let own = new("ada@example.org", jmap.clone());
    let mut shared = new("ada@example.org", jmap);
    shared.shared = Some(SharedMail { parent: own.id, account_id: "s".into(), owner: "team@example.org".into() });
    shared.set_name("Team");
    let calendars = Some(server.parse().unwrap());
    let dav = new("cal@example.org", Server::Dav(DavServers { calendars, contacts: None }));
    let accounts = [own, shared, dav];
    let state = AppState::in_memory_with_accounts(&accounts);
    let (window, main) = open_main_window_sized(cx, state, size(px(1280.), px(1000.)));
    let sections = |cx: &mut TestAppContext| {
        look(cx, window, |window| {
            let all = AccountPage::ALL.into_iter();
            all.filter(|page| window.try_find(SharedString::from(format!("{}-section", page.id()))).is_some())
                .collect::<Vec<_>>()
        })
    };
    let [own, shared, dav] = &accounts;
    open_page(cx, window, own, "assistants");
    assert_eq!(sections(cx), AccountPage::ALL);

    // Another account leads to the same section, if it has one.
    let choose = |cx: &mut TestAppContext, account: &Account| {
        let id = SharedString::from(format!("settings-account-{}", account.id));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    choose(cx, shared);
    assert_eq!(page(cx, &main), Some(SettingsPage::Account(shared.id, AccountPage::Assistants)));
    assert_eq!(sections(cx), [AccountPage::Assistants, AccountPage::Account]);
    look(cx, window, |window| assert_eq!(window.find("account-heading").label(), Some("Team")));
    choose(cx, dav);
    assert_eq!(page(cx, &main), Some(SettingsPage::Account(dav.id, AccountPage::Assistants)));
    assert_eq!(sections(cx), [AccountPage::Connection, AccountPage::Assistants, AccountPage::Account]);
    // Folding the shown one away leaves its page open.
    choose(cx, dav);
    assert_eq!(page(cx, &main), Some(SettingsPage::Account(dav.id, AccountPage::Assistants)));
    // The shared mailbox, folded and unfolded again, has no connection of
    // its own to go to.
    select(cx, window, own, AccountPage::Connection);
    choose(cx, shared);
    choose(cx, shared);
    assert_eq!(page(cx, &main), Some(SettingsPage::Account(shared.id, AccountPage::Assistants)));
}

/// The buttons of an account's sections have access keys, once they are in
/// view.
#[gpui_kit::test]
fn the_sections_have_keys(cx: &mut TestAppContext) {
    without_motion(cx);
    let (state, account, _settings, _server) = account_with_rules();
    let (window, _main) = open_main_window_sized(cx, state, size(px(1100.), px(820.)));
    open_page(cx, window, &account, "filters");
    wait_until(cx, |cx| has(cx, window, "filters-save"));
    select(cx, window, &account, AccountPage::Account);
    super::access_keys::alt(cx, window);
    let key = ('A'..='Z').find(|key| {
        super::shortcuts::label(cx, window, &format!("access-key-{key}"))
            == Some(format!("{key}: Konto aus Kastell entfernen"))
    });
    super::access_keys::type_keys(cx, window, &key.expect("a key").to_string());
    assert!(has(cx, window, "remove-account-confirm"));
}
