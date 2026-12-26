//! Writing, sending and saving messages.

use super::*;

#[gpui_kit::test]
fn compose_needs_an_account(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-button").disabled(), Some(true));
        assert_eq!(
            window.within("new-button").find("popup").disabled(),
            Some(true),
            "nothing to create without an account"
        );
    })
    .unwrap();
}

/// "New" writes a message on a click; its menu also creates a contact or
/// an event, in their own section.
#[gpui_kit::test]
fn new_button_creates_a_message_contact_or_event(cx: &mut TestAppContext) {
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    let menu_label = "Neue Nachricht, neuer Kontakt oder neuer Termin";
    let choose = |label: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.within("new-button").click("popup", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("popup-menu").label(), Some(menu_label));
            let item = window.within("popup-menu").find_by_label(label);
            assert_ne!(item.disabled(), Some(true), "{label} can be created");
            let id = item.path().last().cloned().unwrap();
            window.within("popup-menu").click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-button").label(), Some("Neue Nachricht"));
        assert_eq!(window.within("new-button").find("popup").label(), Some(menu_label));
    })
    .unwrap();

    choose("Neue Nachricht", cx);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).compose_view().is_some()));

    choose("Neuer Kontakt", cx);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).contacts_view().is_some_and(|v| v.read(cx).editor().is_some())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(main.read(cx).compose_view().is_none());
        assert_eq!(window.find("contact-editor").label(), Some("Neuer Kontakt"));
        window.click("nav-mail", cx);
    })
    .unwrap();

    choose("Neuer Termin", cx);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| v.read(cx).editor().is_some())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-editor").label(), Some("Neuer Termin"));
    })
    .unwrap();
}

/// Writes a message, checks the validation, sends it to oneself, undoes
/// sending and finally discards the restored draft.
#[gpui_kit::test]
fn composes_sends_and_undoes(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Rückgängig {tag}");
    let (window, main) = open_main_window_with(cx, state.clone());

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.find("compose-button").disabled(), Some(true));
        window.click("compose-button", cx);
    })
    .unwrap();
    let editing = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    };
    wait_until(cx, editing);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-send", cx);
        window.render_frame(cx);
        assert_eq!(window.find("compose-error").label(), Some("Bitte gib mindestens einen Empfänger an."));

        window.click("compose-to", cx);
        window.input("kaputt", cx);
        window.click("compose-send", cx);
        window.render_frame(cx);
        assert_eq!(window.find("compose-error").label(), Some("Diese Adressen sind ungültig: kaputt"));

        window.press("cmd-a", cx);
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
        window.input(&format!("Ich <{}>", account.email), cx);
        window.click("compose-subject", cx);
        window.input(&subject, cx);
        window.click("compose-body", cx);
        window.input("Hallo Welt", cx);
        window.render_frame(cx);
        assert_eq!(window.find("compose").label(), Some(subject.as_str()), "the subject becomes the title");
        window.click("compose-send", cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| main.read(cx).toast().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("compose").is_none(), "the pane closes after sending");
        assert_eq!(window.find("toast").label(), Some("Nachricht wird gesendet …"));
        window.click("undo-send", cx);
    })
    .unwrap();

    // Undo reopens the message, which is back in the drafts on the server.
    wait_until(cx, editing);
    let draft_id = cx.update(|cx| {
        let view = main.read(cx).compose_view().unwrap().read(cx);
        let draft = view.current_draft(cx);
        assert_eq!(draft.subject, subject);
        assert_eq!(draft.to[0].email, account.email.to_string());
        assert!(draft.body.starts_with("Hallo Welt"));
        draft.saved_as.clone().expect("the restored message is a saved draft")
    });
    let core = state.core.clone();
    let in_drafts = {
        let (account, draft_id) = (account.clone(), draft_id.clone());
        move |core: std::sync::Arc<kastell_core::service::Kastell>| async move {
            let drafts = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Drafts).await.unwrap();
            core.sync_listing(&account, &drafts, 200).await.unwrap().iter().any(|e| e.email.id == draft_id)
        }
    };
    assert!(futures_block_on(state.run(in_drafts.clone()(core.clone()))));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("toast").is_none());
        window.click("compose-discard", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(main.read(cx).compose_view().is_none()));
    let mut gone = false;
    for _ in 0..40 {
        if !futures_block_on(state.run(in_drafts.clone()(core.clone()))) {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(gone, "discarding deletes the draft");
}

/// Missing keys show once the typing stops, not after every letter, and
/// sending looks again in any case.
#[gpui_kit::test]
fn looks_for_keys_after_typing(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let state = AppState::in_memory();
    futures_block_on(state.run({
        let (core, account) = (state.core.clone(), account.clone());
        async move {
            core.save_account_settings(&account)?;
            core.create_openpgp_key(&account).await
        }
    }))
    .unwrap();
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-button", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    let compose = cx.update(|cx| main.read(cx).compose_view().cloned().unwrap());
    let missing = |cx: &mut TestAppContext| cx.update(|cx| compose.read(cx).missing_keys().to_vec());
    let add = |text: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("compose-to", cx);
            window.press("end", cx);
            window.input(text, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    add("bea@kastell.test", cx);
    cx.update(|cx| compose.update(cx, |view, cx| view.set_encrypt(true, cx)));
    assert_eq!(missing(cx), ["bea@kastell.test"], "at once after turning encryption on");

    add(", cleo@kastell.test", cx);
    assert_eq!(missing(cx), ["bea@kastell.test"], "not while typing");
    cx.executor().advance_clock(compose_view::KEY_CHECK_DELAY);
    cx.run_until_parked();
    assert_eq!(missing(cx), ["bea@kastell.test", "cleo@kastell.test"]);

    add(", dora@kastell.test", cx);
    cx.update(|cx| compose.update(cx, |view, cx| view.send(cx)));
    assert_eq!(missing(cx).last().map(String::as_str), Some("dora@kastell.test"));
    cx.update(|cx| assert_eq!(*compose.read(cx).status(), compose_view::Status::Editing, "nothing was sent"));
}

/// Drafts are saved on the server a few seconds after the last change.
#[gpui_kit::test]
fn saves_drafts_automatically(cx: &mut TestAppContext) {
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-button", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-subject", cx);
        window.input("Entwurf", cx);
    })
    .unwrap();
    cx.update(|cx| assert!(main.read(cx).compose_view().unwrap().read(cx).draft().saved_as.is_none()));
    cx.executor().advance_clock(compose_view::AUTOSAVE_DELAY);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).draft().saved_as.is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-body-text-status").label(), Some("Entwurf gespeichert"));
        window.click("compose-discard", cx);
    })
    .unwrap();
}

/// A `mailto:` link, handed over by a second start, opens a new message.
#[gpui_kit::test]
fn mailto_links_open_a_new_message(cx: &mut TestAppContext) {
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let args =
            vec!["mailto:ada@example.org?cc=bob@example.org&subject=Hallo%20Ada&body=Wie%20geht%27s%3F".to_owned()];
        main.update(cx, |main, cx| main.handle_launch(&args, window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!(draft.to[0].email, "ada@example.org");
        assert_eq!(draft.cc[0].email, "bob@example.org");
        assert_eq!(draft.subject, "Hallo Ada");
        assert!(draft.body.starts_with("Wie geht's?"), "{:?}", draft.body);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-discard", cx);
    })
    .unwrap();
}

/// Opens the compose pane on an account whose server cannot be reached and
/// types a subject.
pub(crate) fn write_offline(
    cx: &mut TestAppContext,
    subject: &str,
) -> (AppState, WindowHandle<Root>, Entity<MainWindow>) {
    let state = AppState::in_memory_with_accounts(&[offline_gmail_account()]);
    let (window, main) = write_with(cx, state.clone(), subject);
    (state, window, main)
}

fn write_with(cx: &mut TestAppContext, state: AppState, subject: &str) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-button", cx);
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    if !subject.is_empty() {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("compose-subject", cx);
            window.input(subject, cx);
        })
        .unwrap();
    }
    (window, main)
}

pub(crate) fn is_editing(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> bool {
    cx.update(|cx| main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing))
}

/// Going to another part of the app must not lose what was typed, not even
/// without a connection: the draft stays on this device and opens again.
#[gpui_kit::test]
fn leaving_the_compose_pane_keeps_the_draft(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;
    use kastell_desktop::main_window::SettingsPage;
    type Leave = fn(&mut MainWindow, &mut Window, &mut gpui_kit::Context<MainWindow>);
    let ways: [(&str, Leave); 5] = [
        ("calendar", |main, _, cx| main.show_calendar(cx)),
        ("contacts", |main, window, cx| main.show_contacts(window, cx)),
        ("settings", |main, window, cx| main.show_settings(SettingsPage::About, window, cx)),
        ("another message", |main, window, cx| main.compose(compose_view::ComposeMode::New, window, cx)),
        ("close", |main, _, cx| main.compose_view().unwrap().clone().update(cx, |view, cx| view.close(cx))),
    ];
    for (way, leave) in ways {
        let (_state, window, main) = write_offline(cx, "Angebot");
        cx.update_window(window.into(), |_, window, cx| main.update(cx, |main, cx| leave(main, window, cx))).unwrap();
        wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let bar = window.find("kept-drafts");
            assert!(bar.label().unwrap().starts_with("Ein Entwurf ist nur auf diesem Gerät gespeichert."), "{way}");
            // Without a connection there are messages in the corner, too.
            // They must not cover the button.
            let messages = &cx.theme().notification;
            let covered_from = window.viewport_size().width - messages.margins.right - messages.width;
            assert!(window.find("open-kept-draft").bounds().right() <= covered_from, "{way}");
            window.click("open-kept-draft", cx);
        })
        .unwrap();
        wait_until(cx, |cx| is_editing(&main, cx));
        cx.update(|cx| {
            let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
            assert_eq!(draft.subject, "Angebot", "{way}");
            assert!(main.read(cx).kept_drafts().is_empty(), "the pane shows it now");
        });
    }
}

/// The bar opens the draft also while Kastell tries to save it on the server.
#[gpui_kit::test]
fn a_kept_draft_opens_while_it_is_being_saved(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    cx.update(|cx| main.update(cx, |main, cx| main.leave_compose(cx)));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
    let key = cx.update(|cx| main.read(cx).kept_drafts()[0].key.clone());
    let account = state.core.accounts().unwrap().remove(0);
    // Counts as under way until it is dropped.
    let _saving = state.core.upload_draft(&account, &key);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-kept-draft", cx);
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!(draft.subject, "Angebot");
    });
}

/// An attachment stays in memory only while a pane needs it. Without a
/// connection it waits in the database and comes back with its draft.
#[gpui_kit::test]
fn attachments_leave_memory_with_the_pane(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("angebot.pdf");
    std::fs::write(&path, [7; 1000]).unwrap();
    let in_memory = || state.core.attachments_in_memory();
    let compose = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).compose_view().unwrap().clone());
    compose(cx).update(cx, |view, cx| view.attach(vec![path], cx));
    wait_until(cx, |cx| compose(cx).read_with(cx, |view, _| view.draft().attachments.len() == 1));
    assert_eq!(in_memory(), 1000);

    cx.update(|cx| main.update(cx, |main, cx| main.leave_compose(cx)));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
    wait_until(cx, |_| in_memory() == 0);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-kept-draft", cx);
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    compose(cx).read_with(cx, |view, _| {
        assert_eq!(view.draft().attachments[0].file.content(), Some(&[7; 1000][..]));
    });
    // Messages in the corner may cover the button.
    compose(cx).update(cx, |view, cx| view.discard(cx));
    wait_until(cx, |_| in_memory() == 0);
}

/// Every action sits in the bar on top, and what belongs to the message above
/// its text: below the text there is nothing.
#[gpui_kit::test]
fn all_actions_are_above_the_text(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("angebot.pdf");
    std::fs::write(&path, [7; 1000]).unwrap();
    let view = cx.update(|cx| main.read(cx).compose_view().unwrap().clone());
    view.update(cx, |view, cx| view.attach(vec![path], cx));
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.draft().attachments.len() == 1));
    cx.executor().advance_clock(compose_view::AUTOSAVE_DELAY);
    let status = "compose-body-text-status";
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(status).is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, _| {
        let bar = window.find("compose-actions").bounds();
        let row =
            ["compose-send", "compose-attach", "compose-sign", "compose-encrypt", "compose-discard", "compose-close"]
                .map(|id| (id, window.find(id).bounds()));
        for (id, bounds) in &row {
            assert!(bounds.top() >= bar.top() && bounds.bottom() <= bar.bottom(), "{id}");
        }
        for pair in row.windows(2) {
            assert!(pair[0].1.right() <= pair[1].1.left(), "{} comes before {}", pair[0].0, pair[1].0);
        }
        assert_eq!(window.find("compose-close").label(), Some("Schließen"), "it has only an icon");

        let subject = window.find("compose-subject").bounds();
        let attachments = window.find("compose-attachments").bounds();
        let body = window.find("compose-body").bounds();
        let text = window.find("compose-body-text").bounds();
        let status = window.find(status).bounds();
        assert!(bar.bottom() <= subject.top());
        assert!(subject.bottom() <= attachments.top());
        assert!(attachments.bottom() <= body.top());
        assert!(status.top() >= body.top() && status.bottom() <= text.top());
        let pane = window.find("compose").bounds();
        assert!(pane.bottom() - text.bottom() < px(24.), "the text reaches down to the edge");
    })
    .unwrap();
}

/// In the smallest window the names fit in one row, whatever the language.
#[gpui_kit::test]
fn the_actions_fit_in_the_smallest_window(cx: &mut TestAppContext) {
    use kastell_desktop::language_settings::{LanguageChoice, set_language};
    let state = AppState::in_memory_with_accounts(&[offline_gmail_account()]);
    let (window, main) = open_main_window_sized(cx, state, kastell_desktop::layout::MIN_WINDOW);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-button", cx);
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    for language in kastell_desktop::i18n::LANGUAGES.iter().map(|language| language.id) {
        cx.update(|cx| set_language(LanguageChoice::parse(language), cx));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("compose").bounds();
            let send = window.find("compose-send").bounds();
            let encrypt = window.find("compose-encrypt").bounds();
            let discard = window.find("compose-discard").bounds();
            let close = window.find("compose-close").bounds();
            assert_eq!(send.top(), encrypt.top(), "{language}");
            assert!(encrypt.right() <= discard.left(), "{language}");
            assert!(close.right() <= pane.right(), "{language}");
        })
        .unwrap();
    }
}

/// Looking at an empty message and leaving it makes no draft.
#[gpui_kit::test]
fn an_untouched_message_is_not_kept(cx: &mut TestAppContext) {
    let (state, _, main) = write_offline(cx, "");
    cx.run_until_parked();
    cx.update(|cx| main.update(cx, |main, cx| main.show_calendar(cx)));
    cx.run_until_parked();
    assert!(!state.core.drafts_busy());
    assert!(state.core.kept_drafts().unwrap().is_empty());
}

/// Without a connection the pane says where the draft is, and a discarded
/// one does not come back.
#[gpui_kit::test]
fn autosave_without_a_connection_stays_on_this_device(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    cx.executor().advance_clock(compose_view::AUTOSAVE_DELAY);
    let status = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("compose-body-text-status").and_then(|s| s.label().map(str::to_owned))
        })
        .unwrap()
    };
    wait_until(cx, |cx| status(cx).as_deref() == Some("Entwurf nur auf diesem Gerät gespeichert"));
    cx.update(|cx| {
        let view = main.read(cx).compose_view().unwrap().clone();
        view.update(cx, |view, cx| view.discard(cx));
    });
    wait_until(cx, |_| !state.core.drafts_busy());
    assert!(state.core.kept_drafts().unwrap().is_empty());
    cx.update(|cx| assert!(main.read(cx).compose_view().is_none()));
}

/// Keeps the core from beginning any work until the result is dropped.
pub(crate) fn hold_core(state: &AppState) -> Vec<std::sync::mpsc::Sender<()>> {
    let runtime = state.runtime();
    let (started, all_started) = std::sync::mpsc::channel();
    let workers = runtime.metrics().num_workers();
    let held = (0..workers)
        .map(|_| {
            let (release, released) = std::sync::mpsc::channel::<()>();
            let started = started.clone();
            runtime.spawn(async move {
                started.send(()).unwrap();
                released.recv().ok();
            });
            release
        })
        .collect();
    (0..workers).for_each(|_| all_started.recv().unwrap());
    held
}

fn closes(window: WindowHandle<Root>, cx: &mut TestAppContext) -> bool {
    gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close()
}

/// Closing the window right after "Send" does not end Kastell before the
/// message is sent. Here it cannot be: the user hears of it at the next
/// start, because the pane goes with Kastell.
#[gpui_kit::test]
fn closing_right_after_send_waits_for_the_message(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    let held = hold_core(&state);
    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-to", cx);
        window.input("ada@example.org", cx);
        window.click("compose-send", cx);
        assert_eq!(*main.read(cx).compose_view().unwrap().read(cx).status(), compose_view::Status::Sending);
    })
    .unwrap();
    assert!(!closes(window, cx), "Kastell still has something to do");
    cx.run_until_parked();
    drop(held);
    wait_until(cx, |_| !state.core.outbox().is_busy());
    let unsent = state.core.outbox().take_undelivered().unwrap();
    assert_eq!(unsent.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(), ["Angebot"]);
}

/// The same for "Discard", or the draft is back at the next start.
#[gpui_kit::test]
fn closing_right_after_discard_waits_for_it(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    let held = hold_core(&state);
    cx.update(|cx| {
        let view = main.read(cx).compose_view().unwrap().clone();
        view.update(cx, |view, cx| view.keep(cx)).unwrap();
        view.update(cx, |view, cx| view.discard(cx));
    });
    assert!(!closes(window, cx), "Kastell still has something to do");
    drop(held);
    wait_until(cx, |_| !state.core.drafts_busy());
    assert!(state.core.kept_drafts().unwrap().is_empty());
    assert!(closes(window, cx));
}

/// A message that cannot be sent stays in the pane, which comes back if the
/// user went elsewhere meanwhile.
#[gpui_kit::test]
fn a_failed_send_brings_the_message_back(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-to", cx);
        window.input("ada@example.org", cx);
        let view = main.read(cx).compose_view().unwrap().clone();
        view.update(cx, |view, cx| view.send(cx));
        main.update(cx, |main, cx| main.show_calendar(cx));
        assert!(main.read(cx).compose_view().is_none());
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    cx.update(|cx| {
        let view = main.read(cx).compose_view().unwrap().read(cx);
        assert_eq!(view.current_draft(cx).subject, "Angebot");
        assert!(view.error().is_some());
    });
}

/// Kastell runs on in the tray while a message is being sent. If that
/// fails, no pane is left to say so: a notification does, and the draft is
/// offered again once the window is back.
#[gpui_kit::test]
fn a_send_that_fails_without_a_window_is_announced(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    cx.update(|cx| {
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-to", cx);
        window.input("ada@example.org", cx);
        let view = main.read(cx).compose_view().unwrap().clone();
        view.update(cx, |view, cx| view.send(cx));
        main.update(cx, |main, cx| main.leave_compose(cx));
        window.remove_window();
        // What the tray does when the last window closes.
        kastell_desktop::background::start(cx);
    })
    .unwrap();
    drop(main);
    // The window lets go of the pane when an update ends, before anything else.
    cx.update(|_| {});
    let told = |cx: &mut TestAppContext| {
        cx.shown_system_notifications()
            .iter()
            .any(|n| n.title == "Nachricht nicht gesendet" && n.body.contains("Angebot"))
    };
    assert!(wait_for(cx, std::time::Duration::from_secs(10), told), "nobody says that it was not sent");
    let kept = state.core.kept_drafts().unwrap();
    assert_eq!(kept.iter().map(|kept| kept.draft.subject.as_str()).collect::<Vec<_>>(), ["Angebot"]);
    assert!(state.core.outbox().take_undelivered().unwrap().is_empty(), "it is said once");
}

/// A JMAP server keeps the senders of an account. Writing and going on with
/// a draft also work while it cannot be reached.
#[gpui_kit::test]
fn writes_without_a_jmap_server(cx: &mut TestAppContext) {
    use kastell_core::account::{Account, AuthMethod, EmailAddress};
    let account = Account::jmap(
        EmailAddress::parse("ada@example.org").unwrap(),
        "http://127.0.0.1:1/jmap/session".parse().unwrap(),
        AuthMethod::Password { username: "ada".into() },
    );
    let (window, main) = write_with(cx, AppState::in_memory_with_accounts(&[account]), "Angebot");
    let written =
        |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx));
    assert_eq!(written(cx).from.unwrap().email, "ada@example.org");
    cx.update(|cx| main.update(cx, |main, cx| main.leave_compose(cx)));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-kept-draft", cx);
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    assert_eq!(written(cx).subject, "Angebot");
}

/// If the keys cannot be read, the message might go out unencrypted though
/// it should not.
#[gpui_kit::test]
fn does_not_send_before_the_keys_are_known(cx: &mut TestAppContext) {
    let (_dir, state, database) = window::breakable_state(&[offline_gmail_account()]);
    database.execute_batch("ALTER TABLE openpgp_secret_keys RENAME TO elsewhere").unwrap();
    let (window, main) = write_with(cx, state, "Angebot");
    let send = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = main.read(cx).compose_view().unwrap().clone();
            view.update(cx, |view, cx| view.send(cx));
            view.read(cx).status().clone()
        })
    };
    let error = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).error().unwrap_or_default().to_string())
    };
    assert!(error(cx).contains("Schlüssel"), "{}", error(cx));
    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-to", cx);
        window.input("bea@example.org", cx);
    })
    .unwrap();
    assert_eq!(send(cx), compose_view::Status::Editing);
    assert!(error(cx).contains("Schlüssel"), "{}", error(cx));
    database.execute_batch("ALTER TABLE elsewhere RENAME TO openpgp_secret_keys").unwrap();
    assert_eq!(send(cx), compose_view::Status::Sending);
}
