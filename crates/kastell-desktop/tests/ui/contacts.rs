//! Contacts and address books.

use super::*;

/// Contacts: create, find, edit, write to, complete as recipient, delete.
#[gpui_kit::test]
fn manages_contacts_and_suggests_them_as_recipients(cx: &mut TestAppContext) {
    let Some((state, _account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let address = format!("grace-{tag}@kastell.test");
    let (window, main) = open_main_window_with(cx, state);
    let contacts = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).contacts_view().cloned().unwrap();

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("nav-contacts").label(), Some("Kontakte"));
        window.click("nav-contacts", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).contacts_view().is_some_and(|v| !v.read(cx).is_busy())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("nav-contacts").selected(), Some(true));
        assert!(window.try_find("compose-button").is_none(), "no mail sidebar next to the contacts");
        window.click("contact-new", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contact-editor").label(), Some("Neuer Kontakt"));
        // The form opens as a dialog over the contacts, as for events.
        assert_eq!(window.find("contact-editor-dialog").role(), Some(Role::Dialog));

        // An empty form is not saved.
        window.click("contact-save", cx);
        window.render_frame(cx);
        assert!(window.find("contact-error").label().unwrap().starts_with("Bitte gib mindestens"));

        window.click("contact-given", cx);
        window.input("Grace", cx);
        window.click("contact-surname", cx);
        window.input(&format!("Hopper {tag}"), cx);
        window.click("contact-email-0", cx);
        window.input(&address, cx);
        assert_eq!(window.find("contact-email-label-0").label(), Some("Privat"));
        window.click("contact-email-label-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contact-email-label-0").label(), Some("Arbeit"));
        window.click("contact-phone-0", cx);
        window.input("+1 555 0100", cx);
        window.click("contact-save", cx);
    })
    .unwrap();

    let name = format!("Grace Hopper {tag}");
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = contacts(&main, cx);
            let view = view.read(cx);
            view.editor().is_none() && view.selected().is_some_and(|c| c.display_name() == name)
        })
    });
    let id = cx.update(|cx| {
        let view = contacts(&main, cx);
        let contact = view.read(cx).selected().unwrap().clone();
        assert_eq!(contact.emails()[0].label, kastell_core::model::Label::Work);
        assert_eq!(contact.phones()[0].number, "+1 555 0100");
        contact.id
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("contact-card").label(), Some(name.as_str()));
        window.click("contact-search", cx);
        window.input(&tag, cx);
        window.render_frame(cx);
        assert!(window.find(gpui_kit::SharedString::from(format!("contact-{id}"))).visible());
        window.click("contact-edit", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contact-editor").label(), Some("Kontakt bearbeiten"));
        window.click("contact-organization", cx);
        window.input("Navy", cx);
        window.click("contact-save", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = contacts(&main, cx);
        assert_eq!(view.read(cx).visible(cx).len(), 1, "the search finds only the new contact");
    });
    wait_until(cx, |cx| {
        cx.update(|cx| contacts(&main, cx).read(cx).selected().is_some_and(|c| c.organization().is_some()))
    });

    // "Write" opens a new message to the address.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("contact-write-0", cx);
    })
    .unwrap();
    let editing = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    };
    wait_until(cx, editing);
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!(draft.to[0].email, address);
        assert_eq!(draft.to[0].name.as_deref(), Some(name.as_str()));
    });

    // Typing part of the name in a recipient field suggests the contact.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-to", cx);
        // The first Backspace goes to the pill, the second removes it.
        window.press("backspace", cx);
        window.press("backspace", cx);
        window.input(&format!("hopper {tag}"), cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("suggestions").role(), Some(Role::List));
        window.click("suggestion-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("suggestions").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!(draft.to.len(), 1);
        assert_eq!(draft.to[0].email, address);
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-discard", cx);
        window.render_frame(cx);
        window.click("nav-contacts", cx);
        window.render_frame(cx);
        window.click("contact-delete", cx);
        window.render_frame(cx);
        window.click("contact-delete-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| contacts(&main, cx).read(cx).contacts().iter().all(|c| c.id != id)));
}

/// Contacts: choose several with the checkboxes and Shift, write to all of
/// them, delete them together.
#[gpui_kit::test]
fn chooses_several_contacts_and_acts_on_all(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let mut ids = Vec::new();
    for name in ["Ada", "Bea", "Cleo"] {
        let draft = kastell_core::model::ContactDraft {
            given: name.into(),
            surname: format!("Auswahl {tag}"),
            emails: vec![kastell_core::model::ContactEmail {
                address: format!("{}-{tag}@kastell.test", name.to_lowercase()),
                label: kastell_core::model::Label::Home,
            }],
            ..Default::default()
        };
        let contact = futures_block_on(state.run({
            let (core, account) = (state.core.clone(), account.clone());
            async move { core.save_contact(&account, None, &draft).await }
        }))
        .unwrap();
        ids.push(contact.id);
    }
    let (window, main) = open_main_window_with(cx, state);
    let contacts = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).contacts_view().cloned().unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-contacts", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).contacts_view().is_some_and(|v| {
                let v = v.read(cx);
                !v.is_busy() && ids.iter().all(|id| v.contacts().iter().any(|c| &c.id == id))
            })
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("contact-search", cx);
        window.input(&format!("Auswahl {tag}"), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("contact-check-{}", ids[0])), cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("1 Kontakt ausgewählt"));
        window.click(gpui_kit::SharedString::from(format!("contact-check-{}", ids[1])), cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("2 Kontakte ausgewählt"));

        // While contacts are chosen, a click on a row adds the contact or
        // takes it out, on its text and beside its checkbox.
        let row = |id: &str| gpui_kit::SharedString::from(format!("contact-{id}"));
        let edge = gpui_kit::point(gpui_kit::px(4.), gpui_kit::px(4.));
        window.click(row(&ids[2]), cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("3 Kontakte ausgewählt"));
        window.click_at(row(&ids[2]), edge, cx);
        window.click_at(row(&ids[1]), edge, cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("1 Kontakt ausgewählt"));

        // Shift on a checkbox chooses everything in between.
        let check = |id: &str| gpui_kit::SharedString::from(format!("contact-check-{id}"));
        window.press("escape", cx);
        window.render_frame(cx);
        window.click(check(&ids[0]), cx);
        window.click_with_modifiers(check(&ids[2]), gpui_kit::Modifiers::shift(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("3 Kontakte ausgewählt"));
        window.click(row(&ids[1]), cx);
        window.render_frame(cx);
        window.click("contacts-selection-all", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("3 Kontakte ausgewählt"));
        assert!(window.try_find("contacts-selection-all").is_none());
    })
    .unwrap();
    cx.update(|cx| assert_eq!(contacts(&main, cx).read(cx).checked().len(), 3));

    // "Write to all" starts one message to every chosen contact.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("contacts-selection-write", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!(draft.to.len(), 3);
        assert!(draft.to.iter().any(|a| a.email == format!("bea-{tag}@kastell.test")));
    });

    // A plain click opens one contact and ends the choice.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-discard", cx);
        window.render_frame(cx);
        window.click("nav-contacts", cx);
        window.render_frame(cx);
        window.click("contacts-selection-clear", cx);
        window.render_frame(cx);
        assert!(window.try_find("contacts-selection").is_none());
        window.click(gpui_kit::SharedString::from(format!("contact-{}", ids[0])), cx);
        window.render_frame(cx);
        assert!(window.try_find("contact-card").is_some());

        // The shortcuts of the mail list work here too.
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-selection").label(), Some("3 Kontakte ausgewählt"));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("contacts-selection").is_none());
    })
    .unwrap();
    // Shift chooses the range from the open contact.
    cx.update(|cx| {
        let view = contacts(&main, cx);
        let last = view.read(cx).visible(cx).last().map(|c| c.id.clone()).unwrap();
        let shift = kastell_desktop::list_selection::RowClick { shift: true, ..Default::default() };
        view.update(cx, |view, cx| view.click_row(last, shift, cx));
        assert_eq!(view.read(cx).checked().len(), 3);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("contacts-selection-delete", cx);
        window.render_frame(cx);
        window.click("contacts-selection-delete-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = contacts(&main, cx);
            let view = view.read(cx);
            view.checked().is_empty() && view.contacts().iter().all(|c| !ids.contains(&c.id))
        })
    });
}

/// Contacts: an address book is shared from the panel next to "New",
/// switched to editing and shared no more.
#[gpui_kit::test]
fn shares_an_address_book_from_the_contacts(cx: &mut TestAppContext) {
    let _sharing = sharing_lock();
    let Some((state, _account)) = stalwart_account() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let (window, main) = open_main_window_with(cx, state);
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).contacts_view().cloned().unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-contacts", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| main.read(cx).contacts_view().is_some_and(|v| !v.read(cx).address_books().is_empty()))
    });
    let settled = |cx: &mut TestAppContext, shares: usize| {
        cx.update(|cx| {
            let view = view(&main, cx);
            let view = view.read(cx);
            !view.is_busy() && (view.shares().len() == shares || view.error().is_some())
        })
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("contacts-share", cx);
        window.render_frame(cx);
        assert_eq!(window.find("contacts-sharing").label(), Some("Adressbuch teilen"));
        window.click("contacts-share-email", cx);
        window.input(&peer_email, cx);
        window.click("contacts-share-add-read", cx);
    })
    .unwrap();
    wait_until(cx, |cx| settled(cx, 1));
    cx.update(|cx| assert_eq!(view(&main, cx).read(cx).error(), None, "sharing failed"));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("contacts-share-rights-0").label(), Some("Darf ansehen"));
        window.click("contacts-share-rights-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        settled(cx, 1)
            && cx.update(|cx| {
                view(&main, cx)
                    .read(cx)
                    .shares()
                    .first()
                    .is_some_and(|(_, r)| *r == kastell_core::model::ShareRights::Write)
            })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("contacts-share-rights-0").label(), Some("Darf bearbeiten"));
        window.click("contacts-share-remove-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| settled(cx, 0));
    cx.update(|cx| assert_eq!(view(&main, cx).read(cx).error(), None));
}
