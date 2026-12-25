//! The dialog that searches everything.

use gpui_kit::SharedString;
use kastell_core::account::Account;
use kastell_core::model::{Calendar, Contact, Event, FileNode, Mailbox, OnExists};
use kastell_desktop::clock::TestClock;
use kastell_desktop::global_search::{GlobalSearchView, Kind, LOCAL_DELAY, PER_GROUP, SERVER_DELAY, Stage};
use kastell_desktop::main_window::Section;
use serde_json::{Value, json};

use super::*;

/// Two accounts nobody answers for. The second one has the only event and
/// more messages than a group shows.
fn two_accounts() -> (AppState, Account, Account) {
    let (first, second) = (offline_imap_account(), offline_gmail_account());
    let state = AppState::in_memory_with_store(|store| {
        for (account, mails) in [(&first, 1), (&second, PER_GROUP + 2)] {
            store.save_account(account).unwrap();
            let folders = json!([
                {"id": "INBOX", "name": "Inbox", "role": "inbox"}, {"id": "Projekte", "name": "Projekte"},
            ]);
            store.replace_mailboxes(account.id, &serde_json::from_value::<Vec<Mailbox>>(folders).unwrap()).unwrap();
            let emails: Vec<Value> = (0..mails)
                .map(|n| {
                    json!({
                        "id": format!("m{n}"), "threadId": format!("m{n}"), "mailboxIds": {"Projekte": true},
                        "keywords": {"$seen": true}, "from": [{"name": "Jürgen Groß", "email": "j@example.org"}],
                        "subject": format!("Angebot Müller {n}"), "preview": "Anbei das Angebot",
                        "textBody": [{"partId": "1", "type": "text/plain"}],
                        "bodyValues": {"1": {"value": "Anbei das Angebot"}},
                        "receivedAt": format!("2026-12-{:02}T08:00:00Z", 20 - n),
                    })
                })
                .collect();
            store.save_emails(account.id, &serde_json::from_value::<Vec<_>>(emails.into()).unwrap(), true).unwrap();
            let contacts = json!([
                {"id": "c1", "name": {"full": "Eva Müller"}, "emails": {"1": {"address": "eva@example.org"}}},
                {"id": "c2", "name": {"full": "Adam Adler"}},
            ]);
            store.save_contacts(account.id, &serde_json::from_value::<Vec<Contact>>(contacts).unwrap()).unwrap();
        }
        let calendars = json!([{"id": "k", "name": "Privat"}]);
        store.replace_calendars(second.id, "", &serde_json::from_value::<Vec<Calendar>>(calendars).unwrap()).unwrap();
        let event = json!({"id": "e", "title": "Essen mit Müller", "calendarIds": {"k": true},
            "start": "2027-02-03T12:00:00", "duration": "PT1H", "timeZone": "Etc/UTC"});
        store.save_events(second.id, &[serde_json::from_value::<Event>(event).unwrap()]).unwrap();
    });
    (state, first, second)
}

fn set_clock(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(TestClock("2026-12-24T12:00:00Z".parse().unwrap())));
}

/// Wide enough that the messages in the corner, about accounts nobody
/// answers for, do not cover the dialog.
fn open_wide(cx: &mut TestAppContext, state: AppState) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_sized(cx, state, size(px(1700.), px(800.)))
}

fn dialog(main: &Entity<MainWindow>, cx: &gpui_kit::App) -> Entity<GlobalSearchView> {
    main.read(cx).global_search().cloned().expect("the search is open")
}

fn stage(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Stage {
    cx.update(|cx| dialog(main, cx).read(cx).stage())
}

/// Lets the search run until it has reached `until`.
fn wait_for_stage(cx: &mut TestAppContext, main: &Entity<MainWindow>, until: &[Stage]) {
    cx.run_until_parked();
    cx.executor().advance_clock(LOCAL_DELAY);
    wait_until(cx, |cx| {
        let stage = stage(main, cx);
        if stage == Stage::Servers && !until.contains(&stage) {
            cx.executor().advance_clock(SERVER_DELAY);
        }
        until.contains(&stage)
    });
}

fn draw(window: WindowHandle<Root>, cx: &mut TestAppContext, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        act(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn open_and_type(window: WindowHandle<Root>, main: &Entity<MainWindow>, text: &str, cx: &mut TestAppContext) {
    draw(window, cx, |window, cx| {
        window.click("nav-search", cx);
        window.render_frame(cx);
        window.input(text, cx);
    });
    wait_for_stage(cx, main, &[Stage::Servers, Stage::Done]);
}

/// The kinds and ids of the results on screen.
fn shown(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let shown = dialog(main, cx).read(cx).shown();
        shown.iter().map(|hit| format!("{} {}", hit.kind.as_str(), hit.id)).collect()
    })
}

fn choose_scope(window: WindowHandle<Root>, main: &Entity<MainWindow>, name: &str, cx: &mut TestAppContext) {
    draw(window, cx, |window, cx| window.click("everywhere-scope", cx));
    draw(window, cx, |window, cx| {
        let id = window.within("popup-menu").find_by_label(name).path().last().cloned().unwrap();
        window.within("popup-menu").click(id, cx);
    });
    wait_for_stage(cx, main, &[Stage::Servers, Stage::Done]);
}

/// The search starts in the selected account, groups what it finds, and can
/// be narrowed to a kind and widened to all accounts.
#[gpui_kit::test]
fn searches_everything_by_account_and_kind(cx: &mut TestAppContext) {
    let (state, first, second) = two_accounts();
    set_clock(cx);
    let (window, main) = open_wide(cx, state);
    draw(window, cx, |window, cx| {
        assert_eq!(window.find("nav-search").label(), Some("Suche"));
        window.click("nav-search", cx);
        window.render_frame(cx);
        assert_eq!(window.find("everywhere").role(), Some(Role::Dialog));
        assert!(window.find("everywhere-nothing").label().unwrap().starts_with("Gib ein"));
        assert!(window.try_find("everywhere-kind-files").is_none(), "no account keeps files");
        // The field has the focus at once.
        window.input("muller", cx);
    });
    cx.update(|cx| assert_eq!(dialog(&main, cx).read(cx).scope(), Some(first.id)));
    wait_for_stage(cx, &main, &[Stage::Servers]);
    assert_eq!(shown(&main, cx), ["mail m0", "contacts c1"]);
    draw(window, cx, |window, _| {
        let mail = window.find(SharedString::from(format!("everywhere-mail-{}-m0", first.id)));
        assert_eq!(mail.label(), Some("Angebot Müller 0, Jürgen Groß · Anbei das Angebot, So."));
        assert_eq!(mail.selected(), Some(true), "Enter opens the first one");
        assert!(window.try_find("everywhere-more-mail").is_none());
        let mut problems = accessibility_problems(window, "search");
        problems.retain(|problem| problem.contains("everywhere"));
        assert!(problems.is_empty(), "{problems:#?}");
    });

    // The server cannot be reached: the results stay, and the dialog says so.
    wait_for_stage(cx, &main, &[Stage::Done]);
    assert_eq!(shown(&main, cx), ["mail m0", "contacts c1"]);
    draw(window, cx, |window, _| {
        let problem = window.find(SharedString::from(format!("everywhere-problem-{}", first.id)));
        assert!(problem.label().unwrap().contains("Es fehlen vielleicht Treffer vom Server."));
    });

    choose_scope(window, &main, "Alle Konten", cx);
    let all = shown(&main, cx);
    assert_eq!(all.len(), PER_GROUP + 2 + 1, "{all:?}");
    assert_eq!(all.last().unwrap(), "events e");
    draw(window, cx, |window, cx| {
        let event = window.find(SharedString::from(format!("everywhere-events-{}-e", second.id)));
        let label = event.label().unwrap().to_owned();
        assert!(label.starts_with("Essen mit Müller, Privat, 03.02.2027, "), "{label}");
        assert!(label.ends_with(&second.display_name), "the account, as there are several: {label}");
        assert_eq!(window.find("everywhere-more-mail").label(), Some("Alle anzeigen: E-Mails"));
        window.click("everywhere-more-mail", cx);
    });
    cx.update(|cx| assert_eq!(dialog(&main, cx).read(cx).kind(), Some(Kind::Mail)));
    assert_eq!(shown(&main, cx).len(), PER_GROUP + 3);
    draw(window, cx, |window, cx| window.click("everywhere-kind-contacts", cx));
    assert_eq!(shown(&main, cx), ["contacts c1", "contacts c1"]);

    // The choice of the account outlasts the choice of the kind.
    choose_scope(window, &main, &first.display_name, cx);
    assert_eq!(shown(&main, cx), ["contacts c1"]);
    draw(window, cx, |window, cx| window.click("everywhere-kind-events", cx));
    wait_for_stage(cx, &main, &[Stage::Done]);
    draw(window, cx, |window, cx| {
        assert!(window.find("everywhere-nothing").label().unwrap().starts_with("In „"));
        assert!(window.find("everywhere-other-kinds").visible());
        window.click("everywhere-widen", cx);
    });
    wait_for_stage(cx, &main, &[Stage::Servers, Stage::Done]);
    assert_eq!(shown(&main, cx), ["events e"]);
}

/// Without a hit nothing is said to be missing before the servers have
/// answered, and results of an older text do not come back.
#[gpui_kit::test]
fn says_nothing_was_found_only_at_the_end(cx: &mut TestAppContext) {
    let (state, ..) = two_accounts();
    let (window, main) = open_wide(cx, state);
    open_and_type(window, &main, "nirgends", cx);
    assert_eq!(stage(&main, cx), Stage::Servers);
    draw(window, cx, |window, _| {
        assert_eq!(window.find("everywhere-nothing").label(), Some("Suche läuft …"));
    });
    wait_for_stage(cx, &main, &[Stage::Done]);
    draw(window, cx, |window, _| {
        assert!(window.find("everywhere-nothing").label().unwrap().ends_with("gibt es keine Treffer."));
    });

    // Cleared while the next search is about to start.
    draw(window, cx, |window, cx| {
        for _ in 0.."nirgends".len() {
            window.press("backspace", cx);
        }
        window.input("m", cx);
        window.press("backspace", cx);
    });
    cx.executor().advance_clock(LOCAL_DELAY + SERVER_DELAY);
    cx.run_until_parked();
    assert_eq!(stage(&main, cx), Stage::Idle);
    assert!(shown(&main, cx).is_empty());
}

/// The arrow keys move through the results, Enter opens one, and each opens
/// in its account.
#[gpui_kit::test]
fn opens_results_where_they_belong(cx: &mut TestAppContext) {
    let (state, first, second) = two_accounts();
    set_clock(cx);
    let (window, main) = open_wide(cx, state);

    // A message, in the folder it is in.
    open_and_type(window, &main, "angebot", cx);
    draw(window, cx, |window, cx| window.press("enter", cx));
    cx.update(|cx| {
        assert!(main.read(cx).global_search().is_none());
        let view = mail_view(&main, cx);
        let view = view.read(cx);
        assert_eq!((view.account().id, view.mailbox_id()), (first.id, "Projekte"));
        assert_eq!(view.opening().or(view.open_thread().map(|t| t.thread_id.as_str())), Some("m0"));
    });

    // A contact of the other account, with the keyboard.
    open_and_type(window, &main, "müller", cx);
    choose_scope(window, &main, "Alle Konten", cx);
    draw(window, cx, |window, cx| {
        window.press("up", cx);
        for _ in 0..PER_GROUP + 1 {
            window.press("down", cx);
        }
    });
    let marked = cx.update(|cx| dialog(&main, cx).read(cx).marked().unwrap());
    assert_eq!(marked.kind, Kind::Contacts);
    let owner = marked.account;
    draw(window, cx, |window, cx| window.press("enter", cx));
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), Section::Contacts);
        let contacts = main.read(cx).contacts_view().unwrap().read(cx);
        assert_eq!(contacts.account().id, owner);
        assert_eq!(contacts.selected().unwrap().display_name(), "Eva Müller");
    });

    // An event: its day and its form.
    let open_event = |cx: &mut TestAppContext| {
        open_and_type(window, &main, "essen", cx);
        choose_scope(window, &main, "Alle Konten", cx);
        let row = SharedString::from(format!("everywhere-events-{}-e", second.id));
        draw(window, cx, |window, cx| window.click(row, cx));
    };
    open_event(cx);
    let calendar = cx.update(|cx| {
        assert_eq!(main.read(cx).section(), Section::Calendar);
        main.read(cx).calendar_view().unwrap().clone()
    });
    cx.update(|cx| {
        assert_eq!(calendar.read(cx).focus().to_string(), "2027-02-03");
        assert!(calendar.read(cx).editor().is_some());
    });

    // What is typed into the form stays when another result is opened.
    draw(window, cx, |window, cx| {
        window.click("calendar-title", cx);
        window.input("!", cx);
    });
    let title = |cx: &mut TestAppContext| {
        cx.update(|cx| calendar.read(cx).editor().unwrap().title.read(cx).value().to_string())
    };
    let typed = title(cx);
    assert!(typed.contains('!'));
    draw(window, cx, |window, cx| window.click("nav-mail", cx));
    let toasts = toast_count(cx, window);
    open_event(cx);
    assert_eq!(title(cx), typed);
    assert!(toast_count(cx, window) > toasts, "the user hears why");
    cx.update(|cx| assert_eq!(main.read(cx).section(), Section::Calendar));
}

/// Escape and the button close the dialog. While it is open, shortcuts do
/// not reach the message behind it.
#[gpui_kit::test]
fn the_dialog_keeps_the_keyboard(cx: &mut TestAppContext) {
    let (state, ..) = two_accounts();
    let (window, main) = open_wide(cx, state);
    let primary = |key: &str| if cfg!(target_os = "macos") { format!("cmd-{key}") } else { format!("ctrl-{key}") };
    let is_open = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).global_search().is_some());
    draw(window, cx, |window, cx| window.press(&primary("shift-f"), cx));
    assert!(is_open(cx));
    draw(window, cx, |window, cx| {
        window.press(&primary("2"), cx);
        window.press(&primary("n"), cx);
    });
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), Section::Mail);
        assert!(main.read(cx).compose_view().is_none());
    });
    draw(window, cx, |window, cx| window.press("escape", cx));
    assert!(!is_open(cx));
    draw(window, cx, |window, cx| window.press(&primary("shift-f"), cx));
    draw(window, cx, |window, cx| window.press(&primary("w"), cx));
    assert!(!is_open(cx), "the shortcut that closes what is on top");
    draw(window, cx, |window, cx| window.press(&primary("2"), cx));
    cx.update(|cx| assert_eq!(main.read(cx).section(), Section::Contacts, "the shortcuts are back"));
    draw(window, cx, |window, cx| window.click("nav-search", cx));
    draw(window, cx, |window, cx| window.click("everywhere-close", cx));
    assert!(!is_open(cx));
}

/// The server adds messages this device does not know, and files by their
/// name.
#[gpui_kit::test]
fn the_server_completes_the_results(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("q{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let (window, main) = open_main_window_with(cx, state.clone());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).has_files(account.id) && main.read(cx).mail_view().is_some_and(|v| !v.read(cx).is_loading())
        })
    });
    let core = state.core.clone();
    let inbox = cx.update(|cx| mail_view(&main, cx).read(cx).mailbox_id().to_owned());
    let file: FileNode = futures_block_on(state.run({
        let (core, account, name) = (core.clone(), account.clone(), format!("{tag}.txt"));
        async move { core.upload_file(&account, None, &name, b"text".to_vec(), OnExists::Fail).await.unwrap() }
    }));
    deliver(&state, &account, &inbox, &format!("Betreff {tag}"));

    open_and_type(window, &main, &tag, cx);
    wait_for_stage(cx, &main, &[Stage::Done]);
    let found = cx.update(|cx| dialog(&main, cx).read(cx).found().clone());
    assert_eq!(found.mails.len(), 1);
    assert_eq!(found.files.len(), 1);
    let row = SharedString::from(format!("everywhere-files-{}-{}", account.id, file.id));
    draw(window, cx, |window, cx| {
        assert!(window.try_find("everywhere-kind-files").is_some());
        assert!(window.try_find(SharedString::from(format!("everywhere-problem-{}", account.id))).is_none());
        window.click(row, cx);
    });
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), Section::Files);
        assert_eq!(main.read(cx).files_view().unwrap().read(cx).selected(), Some(file.id.as_str()));
    });

    open_and_type(window, &main, &tag, cx);
    draw(window, cx, |window, cx| window.press("enter", cx));
    let thread = found.mails[0].entry.email.thread_id.clone();
    wait_until(cx, |cx| {
        cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some_and(|t| t.thread_id == thread))
    });
    let email = found.mails[0].entry.email.clone();
    futures_block_on(state.run(async move {
        core.delete_files(&account, &[file.id]).await.unwrap();
        core.delete_threads(&account, &[email.thread_id], &inbox).await.unwrap();
    }));
}

/// Messages in folders the user hid are found as well. They open there,
/// unless they are also in a folder that shows.
#[gpui_kit::test]
fn finds_messages_in_hidden_folders(cx: &mut TestAppContext) {
    use kastell_desktop::sidebar_settings::update_sidebar_settings;
    let account = offline_imap_account();
    let id = account.id;
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        let folders = json!([
            {"id": "INBOX", "name": "Inbox", "role": "inbox"},
            {"id": "Alpha", "name": "Alpha"}, {"id": "Zeta", "name": "Zeta"},
        ]);
        store.replace_mailboxes(id, &serde_json::from_value::<Vec<Mailbox>>(folders).unwrap()).unwrap();
        let email = |id: &str, folders: Value| {
            json!({"id": id, "threadId": id, "mailboxIds": folders, "keywords": {"$seen": true}, "subject": id,
                "receivedAt": "2026-12-20T08:00:00Z"})
        };
        let emails =
            json!([email("hidden", json!({"Alpha": true})), email("both", json!({"Alpha": true, "Zeta": true}))]);
        store.save_emails(id, &serde_json::from_value::<Vec<_>>(emails).unwrap(), false).unwrap();
    });
    set_clock(cx);
    let (window, main) = open_wide(cx, state);
    cx.update(|cx| update_sidebar_settings(cx, |settings| settings.set_hidden(id, "Alpha", true)));
    let line = SharedString::from(format!("hidden-folders-{id}"));
    for (text, folder) in [("both", "Zeta"), ("hidden", "Alpha")] {
        open_and_type(window, &main, text, cx);
        assert_eq!(shown(&main, cx), [format!("mail {text}")]);
        draw(window, cx, |window, cx| window.press("enter", cx));
        cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).mailbox_id(), folder));
        // The sidebar says where that is.
        draw(window, cx, |window, _| assert_eq!(window.find(line.clone()).selected() == Some(true), folder == "Alpha"));
    }
}
