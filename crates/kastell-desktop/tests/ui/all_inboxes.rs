//! The inboxes of all accounts in one list.

use std::sync::{Arc, Mutex};

use gpui_kit::SharedString;
use kastell_core::account::{Account, AccountId};
use kastell_core::store::ListingEntry;
use kastell_desktop::mail_view::Older;
use wiremock::MockServer;

use super::deleting::{delete, toasts, undo, wait_for_notice};
use super::global_search::open_and_type;
use super::microsoft::{INBOX, Mailbox, TRASH, add_microsoft};
use super::*;

/// Two accounts whose servers use the same ids, as JMAP servers do.
struct Accounts {
    state: AppState,
    work: (Account, Arc<Mutex<Mailbox>>, MockServer),
    home: (Account, Arc<Mutex<Mailbox>>, MockServer),
}

fn mail(id: &str, received: &str) -> (String, String) {
    (id.to_owned(), format!("2026-12-24T{received}:00Z"))
}

fn accounts() -> Accounts {
    accounts_in(AppState::in_memory())
}

fn accounts_in(state: AppState) -> Accounts {
    let mut work = add_microsoft(&state, "ada@work.test", vec![mail("a", "12:00"), mail("b", "10:00")]);
    let mut home = add_microsoft(&state, "ada@home.test", vec![mail("a", "11:00"), mail("c", "09:00")]);
    for (account, name) in [(&mut work.0, "Arbeit"), (&mut home.0, "Privat")] {
        account.display_name = name.to_owned();
        state.core.rename_account(account.id, name).unwrap();
    }
    Accounts { state, work, home }
}

impl Accounts {
    fn key(&self, account: &Account, id: &str) -> String {
        format!("{}/{id}", account.id)
    }

    /// Opens the window with all inboxes.
    fn open(&self, cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
        let (window, main) = open_main_window_sized(cx, self.state.clone(), size(px(1500.), px(900.)));
        click(cx, window, "all-inboxes");
        (window, main)
    }

    /// Opens all inboxes and waits for the four messages.
    fn open_loaded(&self, cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
        let (window, main) = self.open(cx);
        wait_for_rows(cx, &main, &["Arbeit a", "Privat a", "Arbeit b", "Privat c"]);
        (window, main)
    }
}

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: impl Into<SharedString>) {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

/// The rows of the list, each as the name of its account and its subject.
fn rows(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let view = mail_view(main, cx).read(cx);
        let row = |(account, entry): (&Account, &ListingEntry)| format!("{} {}", account.display_name, entry.email.id);
        view.rows_by_account().into_iter().map(row).collect()
    })
}

/// Waits for the list to show exactly these rows.
#[track_caller]
fn wait_for_rows(cx: &mut TestAppContext, main: &Entity<MainWindow>, expected: &[&str]) {
    if !wait_for(cx, std::time::Duration::from_secs(20), |cx| rows(main, cx) == expected) {
        panic!("{:?} instead of {expected:?}", rows(main, cx));
    }
}

fn label(cx: &mut TestAppContext, window: WindowHandle<Root>, id: impl Into<SharedString>) -> Option<String> {
    let id = id.into();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).and_then(|found| Some(found.label()?.to_string()))
    })
    .unwrap()
}

#[gpui_kit::test]
fn all_inboxes_are_one_list(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    let (work, home) = (&accounts.work.0, &accounts.home.0);
    let thread = |account: &Account, id: &str| accounts.key(account, id);
    assert_eq!(label(cx, window, "list-title").as_deref(), Some("Alle Posteingänge"));
    // A screen reader says whose message it is.
    assert_eq!(label(cx, window, format!("thread-{}", thread(home, "a"))).as_deref(), Some("a, Privat"));

    // Only the message that was clicked opens, not the one of the other
    // account with the same id.
    click(cx, window, format!("thread-{}", thread(home, "a")));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(mail_view(&main, cx).read(cx).open_thread().unwrap().account.id, home.id);
        let selected = |id: String, window: &Window| window.find(SharedString::from(id)).selected();
        assert_eq!(selected(format!("thread-{}", thread(home, "a")), window), Some(true));
        assert_eq!(selected(format!("thread-{}", thread(work, "a")), window), Some(false));
        assert_eq!(selected("all-inboxes".into(), window), Some(true));
        assert_eq!(selected(format!("mailbox-{}-{INBOX}", work.id), window), Some(false));
        assert_eq!(content_accessibility_problems(window, "all inboxes"), Vec::<String>::new());
    })
    .unwrap();

    // The answer comes from the account the message is in.
    click(cx, window, "reply-0");
    cx.update(|cx| {
        let compose = main.read(cx).compose_view().expect("the answer is being written").clone();
        assert_eq!(compose.read(cx).account().id, home.id);
    });
}

/// The keyboard goes through the list across the accounts.
#[gpui_kit::test]
fn the_next_message_may_be_in_another_account(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    let mut opened = Vec::new();
    for _ in 0..3 {
        cx.update_window(window.into(), |_, window, cx| window.press("alt-down", cx)).unwrap();
        wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).opening().is_none()));
        opened.push(cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            let thread = view.open_thread().unwrap();
            format!("{} {}", thread.account.display_name, thread.thread_id)
        }));
    }
    assert_eq!(opened, ["Arbeit a", "Privat a", "Arbeit b"]);
}

/// Messages of both accounts are deleted on both servers, and come back to
/// where they were.
#[gpui_kit::test]
fn deleting_works_in_every_account(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    let in_trash = |mailbox: &Mutex<Mailbox>| -> Vec<String> {
        let mut mailbox = mailbox.lock().unwrap();
        mailbox.arrive();
        mailbox.messages.iter().filter(|m| m.folder == TRASH).map(|m| m.id.clone()).collect()
    };
    delete(cx, window, &accounts.key(&accounts.home.0, "a"));
    assert_eq!(rows(&main, cx), ["Arbeit a", "Arbeit b", "Privat c"]);
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    assert_eq!((in_trash(&accounts.work.1), in_trash(&accounts.home.1)), (vec![], vec!["a".into()]));

    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_all(cx)));
    click(cx, window, "bulk-delete");
    assert!(rows(&main, cx).is_empty());
    wait_for_notice(cx, window, "4 E-Mails gelöscht.", true);
    undo(cx, window);
    wait_for_notice(cx, window, "4 E-Mails wiederhergestellt.", false);
    wait_for_rows(cx, &main, &["Arbeit a", "Privat a", "Arbeit b", "Privat c"]);
}

/// The dialog the keyboard opens moves messages of both accounts, each to
/// the folder of its account.
#[gpui_kit::test]
fn the_move_dialog_works_for_several_accounts(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    let primary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_all(cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&format!("{primary}-shift-v"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(label(cx, window, "move-dialog").as_deref(), Some("Verschieben nach …"));
    // The only folder both have that the messages are not in is the trash.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(rows(&main, cx).is_empty());
    for mailbox in [&accounts.work.1, &accounts.home.1] {
        wait_until(cx, |_| {
            let mut mailbox = mailbox.lock().unwrap();
            mailbox.arrive();
            mailbox.messages.iter().all(|m| m.folder == TRASH)
        });
    }
}

/// The search over everything starts with all accounts, and opens a message
/// of an inbox in this list.
#[gpui_kit::test]
fn the_global_search_opens_messages_in_this_list(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    // All four are from Grace. The second newest has the same id as the
    // newest, but in the other account.
    open_and_type(window, &main, "grace", cx);
    cx.update(|cx| assert_eq!(main.read(cx).global_search().unwrap().read(cx).scope(), None));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update(|cx| {
        assert!(main.read(cx).shows_all_inboxes(cx));
        let view = mail_view(&main, cx).read(cx);
        let thread = view.open_thread().unwrap();
        assert_eq!((thread.account.id, thread.thread_id.as_str()), (accounts.home.0.id, "a"));
    });
}

/// "Move to" offers the folders all of the chosen messages can go to, and
/// each goes to the one of its account.
#[gpui_kit::test]
fn messages_move_to_the_folder_of_their_account(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::DraggedThreads;
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    let (work, home) = (accounts.work.0.id, accounts.home.0.id);

    // Both have a trash with the same id. A message can only be dropped on
    // that of its own account, and a mix of both on none.
    let of_home = accounts.key(&accounts.home.0, "a");
    let mut drop_on = |from: Option<AccountId>, threads: &[&String], on: AccountId| {
        let threads = threads.iter().map(|key| (*key).clone()).collect();
        let dragged = DraggedThreads { account: from, threads, label: "a".into() };
        cx.update(|cx| main.update(cx, |main, cx| main.drop_threads(&dragged, on, TRASH.into(), cx)));
        rows(&main, cx).len()
    };
    assert_eq!(drop_on(Some(home), &[&of_home], work), 4);
    assert_eq!(drop_on(None, &[&of_home, &accounts.key(&accounts.work.0, "a")], home), 4);
    assert_eq!(drop_on(Some(home), &[&of_home], home), 3);

    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_all(cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("selection-move-to-inbox").is_none(), "they are all there");
    })
    .unwrap();
    click(cx, window, "selection-move-to-trash");
    assert!(rows(&main, cx).is_empty());
    wait_until(cx, |_| !accounts.state.core.mail_changes_busy());
    for (_, mailbox, _) in [&accounts.work, &accounts.home] {
        let mut mailbox = mailbox.lock().unwrap();
        mailbox.arrive();
        assert!(mailbox.messages.iter().all(|m| m.folder == TRASH));
    }
}

/// One account refuses: its messages come back, those of the other are
/// gone, and the user hears of it.
#[gpui_kit::test]
fn one_account_can_refuse_what_the_other_does(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    accounts.home.1.lock().unwrap().refused = true;
    let before = toasts(cx, window);
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_all(cx)));
    click(cx, window, "bulk-delete");
    wait_until(cx, |cx| toasts(cx, window) > before);
    wait_for_rows(cx, &main, &["Privat a", "Privat c"]);
    wait_for_notice(cx, window, "2 E-Mails gelöscht.", true);
}

/// An account without a connection must not look empty: its messages from
/// the last time stay, and the list says that it is missing.
#[gpui_kit::test]
fn an_account_that_fails_is_named(cx: &mut TestAppContext) {
    let accounts = accounts();
    accounts.home.1.lock().unwrap().broken = true;
    let (window, main) = accounts.open(cx);
    wait_for_rows(cx, &main, &["Arbeit a", "Arbeit b"]);
    wait_until(cx, |cx| label(cx, window, "load-error").is_some_and(|text| text.starts_with("Privat: ")));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(content_accessibility_problems(window, "all inboxes"), Vec::<String>::new());
    })
    .unwrap();

    accounts.home.1.lock().unwrap().broken = false;
    click(cx, window, "sync-now");
    wait_for_rows(cx, &main, &["Arbeit a", "Privat a", "Arbeit b", "Privat c"]);
    wait_until(cx, |cx| label(cx, window, "load-error").is_none());
}

/// An account whose folders were never loaded is named, too.
#[gpui_kit::test]
fn an_account_that_was_never_loaded_is_named(cx: &mut TestAppContext) {
    let accounts =
        accounts_in(AppState::in_memory_with_store(|store| store.save_account(&offline_imap_account()).unwrap()));
    let (window, main) = accounts.open_loaded(cx);
    wait_until(cx, |cx| label(cx, window, "load-error").is_some_and(|text| text.starts_with("ada@example.org: ")));
    assert_eq!(rows(&main, cx).len(), 4);
}

/// Kastell starts with all inboxes if they were open last, and shows what
/// it knows without a connection.
#[gpui_kit::test]
fn all_inboxes_open_again_without_a_connection(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    for (_, mailbox, _) in [&accounts.work, &accounts.home] {
        mailbox.lock().unwrap().broken = true;
    }
    cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    drop(main);
    let mut content = None;
    let window = cx.open_window(size(px(1500.), px(900.)), |window: &mut Window, cx: &mut Context<Root>| {
        let view = cx.new(|cx| MainWindow::new(window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    let main = content.unwrap();
    assert_eq!(rows(&main, cx), ["Arbeit a", "Privat a", "Arbeit b", "Privat c"]);
    // Both fail in the same way, which is said once.
    wait_until(cx, |cx| label(cx, window, "load-error").is_some());
    wait_until(cx, |cx| {
        label(cx, window, "load-error").is_some_and(|text| !text.contains("Arbeit") && text.lines().count() == 1)
    });
    assert_eq!(rows(&main, cx).len(), 4);

    // A folder the user opens is what counts from then on.
    click(cx, window, format!("mailbox-{}-{INBOX}", accounts.home.0.id));
    cx.update(|cx| {
        assert!(!main.read(cx).shows_all_inboxes(cx));
        assert!(!kastell_desktop::sidebar_settings::sidebar_settings(cx).all_inboxes);
    });
}

/// Older messages of a quiet account show only once the busy account has
/// loaded as far back. Otherwise others would appear between them later.
#[gpui_kit::test]
fn the_list_ends_where_an_account_has_more(cx: &mut TestAppContext) {
    let state = AppState::in_memory();
    let busy: Vec<(String, String)> =
        (0..150).map(|i| (format!("m{i}"), format!("2026-12-23T{:02}:{:02}:00Z", 23 - i / 60, 59 - i % 60))).collect();
    let (busy, _, _busy_server) = add_microsoft(&state, "busy@kastell.test", busy);
    let old = ("old".to_owned(), "2026-12-01T10:00:00Z".to_owned());
    let (quiet, _, _quiet_server) = add_microsoft(&state, "quiet@kastell.test", vec![mail("new", "10:00"), old]);
    state.core.rename_account(busy.id, "Viel").unwrap();
    state.core.rename_account(quiet.id, "Wenig").unwrap();
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, "all-inboxes");
    wait_for(cx, std::time::Duration::from_secs(5), |cx| rows(&main, cx).len() == 101);
    let shown = rows(&main, cx);
    assert_eq!(shown.len(), 101, "{shown:?}");
    assert_eq!((shown[0].as_str(), shown[100].as_str()), ("Wenig new", "Viel m99"));
    cx.update(|cx| {
        mail_view(&main, cx).update(cx, |view, cx| {
            assert_eq!(view.older(), Older::Maybe);
            view.load_older(cx);
        });
    });
    wait_until(cx, |cx| rows(&main, cx).len() == 152);
    let shown = rows(&main, cx);
    assert_eq!((shown[150].as_str(), shown[151].as_str()), ("Viel m149", "Wenig old"));
    assert_eq!(cx.update(|cx| mail_view(&main, cx).read(cx).older()), Older::None);
}

/// A search runs in every account.
#[gpui_kit::test]
fn a_search_finds_messages_of_all_accounts(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    cx.update_window(window.into(), |_, window, cx| {
        mail_view(&main, cx).update(cx, |view, cx| view.search_for("a", window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    assert_eq!(rows(&main, cx), ["Arbeit a", "Privat a"]);
    delete(cx, window, &accounts.key(&accounts.work.0, "a"));
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    let mut mailbox = accounts.work.1.lock().unwrap();
    mailbox.arrive();
    assert_eq!(mailbox.messages[0].folder, TRASH);
}

/// A search in one account offers the others that have something as well.
#[gpui_kit::test]
fn a_search_offers_the_other_accounts(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    click(cx, window, format!("mailbox-{}-{INBOX}", accounts.work.0.id));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        mail_view(&main, cx).update(cx, |view, cx| view.search_for("a", window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    let home = accounts.home.0.id;
    click(cx, window, format!("search-in-{home}"));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            view.is_searching() && !view.is_loading() && view.accounts().all(|account| account.id == home)
        })
    });
    assert_eq!(cx.update(|cx| mail_view(&main, cx).read(cx).listing().len()), 1);
}

/// With one account left there is nothing to put together.
#[gpui_kit::test]
fn a_single_account_has_only_its_own_inbox(cx: &mut TestAppContext) {
    let accounts = accounts();
    let (window, main) = accounts.open_loaded(cx);
    cx.update(|cx| main.update(cx, |main, cx| main.remove_account(accounts.work.0.id, cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("all-inboxes").is_none());
    })
    .unwrap();
    wait_for_rows(cx, &main, &["Privat a", "Privat c"]);
    assert_eq!(label(cx, window, "list-title").as_deref(), Some("Posteingang"));
}
