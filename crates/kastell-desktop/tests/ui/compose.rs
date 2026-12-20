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
        assert_eq!(window.find("compose-status").label(), Some("Entwurf gespeichert"));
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
