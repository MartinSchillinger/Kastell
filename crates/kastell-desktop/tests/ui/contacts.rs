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

/// An account without a connection (see [`offline_imap_account`]), with
/// contacts in the cache: Ada with two addresses and a number, Bea with one address, Cleo
/// with none, and Dora in an address book shared only for reading.
pub(crate) fn offline_contacts() -> (AppState, kastell_core::account::Account) {
    let account = offline_imap_account();
    let contact = |id: &str, name: &str, card: serde_json::Value| -> kastell_core::model::Contact {
        let mut json = serde_json::json!({
            "id": id,
            "addressBookIds": {"b": true},
            "name": {"components": [{"kind": "given", "value": name}, {"kind": "surname", "value": "Menü"}]}
        });
        json.as_object_mut().unwrap().extend(card.as_object().unwrap().clone());
        serde_json::from_value(json).unwrap()
    };
    let own = [
        contact(
            "ada",
            "Ada",
            serde_json::json!({
                "emails": {
                    "1": {"address": "ada@example.org", "contexts": {"private": true}},
                    "2": {"address": "ada@work.example", "contexts": {"work": true}}
                },
                "phones": {"1": {"number": "+49 30 1234", "contexts": {"work": true}}}
            }),
        ),
        contact("bea", "Bea", serde_json::json!({"emails": {"1": {"address": "bea@example.org"}}})),
        contact("cleo", "Cleo", serde_json::json!({})),
    ];
    let shared = contact("dora", "Dora", serde_json::json!({"kastellOwner": "x"}));
    let book: kastell_core::model::AddressBook = serde_json::from_value(serde_json::json!({
        "id": "b", "name": "Team", "kastellOwner": "x", "kastellOwnerName": "team@example.org",
        "myRights": {"mayRead": true, "mayWrite": false, "mayShare": false, "mayDelete": false}
    }))
    .unwrap();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_contacts(account.id, "", &own).unwrap();
        store.replace_address_books(account.id, "x", &[book]).unwrap();
        store.replace_contacts(account.id, "x", &[shared]).unwrap();
    });
    (state, account)
}

/// Opens the context menu of a contact in the list.
fn open_contact_menu(cx: &mut TestAppContext, window: WindowHandle<Root>, key: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(gpui_kit::SharedString::from(format!("contact-{key}")), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
}

/// Presses an item of the open context menu.
fn press_menu_item(cx: &mut TestAppContext, window: WindowHandle<Root>, label: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        let item = window.within("popup-menu").find_by_label(label);
        window.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
}

/// Whether an item of the open context menu can be pressed; `None` if it is
/// not there.
fn menu_item_enabled(cx: &mut TestAppContext, window: WindowHandle<Root>, label: &str) -> Option<bool> {
    cx.update_window(window.into(), |_, window, _| {
        window.within("popup-menu").try_find_by_label(label).map(|item| item.disabled() != Some(true))
    })
    .unwrap()
}

/// The context menu of a contact offers what its card allows, and of a
/// chosen one what works on all of them.
#[gpui_kit::test]
fn context_menu_of_contacts(cx: &mut TestAppContext) {
    let (state, _account) = offline_contacts();
    let (window, main) = open_main_window_with(cx, state);
    let contacts = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).contacts_view().cloned().unwrap();
    let press = |cx: &mut TestAppContext, keys: &[&str]| {
        for key in keys {
            cx.update_window(window.into(), |_, window, cx| {
                window.press(key, cx);
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    };
    let clipboard = |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    let show = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.show_contacts(window, cx));
            window.render_frame(cx);
        })
        .unwrap();
    };
    show(cx);

    // One address, no number: nothing to choose, nothing to copy a number of.
    open_contact_menu(cx, window, "bea");
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("popup-menu").label(), Some("Aktionen für den Kontakt"));
    })
    .unwrap();
    assert_eq!(menu_item_enabled(cx, window, "E-Mail schreiben"), Some(true));
    assert_eq!(menu_item_enabled(cx, window, "Telefonnummer kopieren"), None);
    press_menu_item(cx, window, "E-Mail-Adresse kopieren");
    assert_eq!(clipboard(cx), "bea@example.org");

    // Several addresses: a submenu asks which one.
    open_contact_menu(cx, window, "ada");
    press_menu_item(cx, window, "Telefonnummer kopieren");
    assert_eq!(clipboard(cx), "+49 30 1234");
    open_contact_menu(cx, window, "ada");
    press(cx, &["down", "down", "right", "down", "enter"]);
    assert_eq!(clipboard(cx), "ada@work.example");

    // Without an address there is nobody to write to, and a contact shared
    // only for reading stays as it is.
    open_contact_menu(cx, window, "cleo");
    assert_eq!(menu_item_enabled(cx, window, "E-Mail schreiben"), Some(false));
    assert_eq!(menu_item_enabled(cx, window, "Bearbeiten"), Some(true));
    press(cx, &["escape"]);
    let dora = cx.update(|cx| {
        let view = contacts(&main, cx);
        view.read(cx)
            .contacts()
            .iter()
            .find(|c| c.id == "dora")
            .map(kastell_desktop::contacts_view::contact_key)
            .unwrap()
    });
    open_contact_menu(cx, window, &dora);
    assert_eq!(menu_item_enabled(cx, window, "Bearbeiten"), Some(false));
    assert_eq!(menu_item_enabled(cx, window, "Kontakt löschen"), Some(false));
    press(cx, &["escape"]);

    // "Edit" opens the form of that contact, not of the one shown.
    open_contact_menu(cx, window, "cleo");
    press_menu_item(cx, window, "Bearbeiten");
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(window.find("contact-editor").label(), Some("Kontakt bearbeiten"));
        assert_eq!(window.find("contact-given").value(), Some("Cleo"));
        window.click("contact-cancel", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // The menu of a chosen contact works on all of them; that of another
    // one leaves the choice alone.
    cx.update_window(window.into(), |_, window, cx| {
        window.click("contact-check-ada", cx);
        window.render_frame(cx);
        window.click("contact-check-bea", cx);
        window.render_frame(cx);
    })
    .unwrap();
    open_contact_menu(cx, window, "bea");
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("popup-menu").label(), Some("Aktionen für die ausgewählten Kontakte"));
    })
    .unwrap();
    assert_eq!(menu_item_enabled(cx, window, "Bearbeiten"), None);
    press_menu_item(cx, window, "E-Mail-Adressen kopieren");
    assert_eq!(clipboard(cx), "Ada Menü <ada@example.org>, Bea Menü <bea@example.org>");
    // What the window reports without the question is not about it: on
    // Windows, the system's buttons in the title bar are out of Tab's reach.
    let before = cx.update_window(window.into(), |_, window, _| accessibility_problems(window, "contacts")).unwrap();
    open_contact_menu(cx, window, "cleo");
    press_menu_item(cx, window, "Kontakt löschen");
    cx.update_window(window.into(), |_, window, cx| {
        let dialog = window.find("contact-delete-dialog");
        assert_eq!((dialog.role(), dialog.label()), (Some(Role::Dialog), Some("Kontakt löschen")));
        assert_eq!(accessibility_problems(window, "contacts"), before);
        // Escape closes the question only, and the shortcuts still work.
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("contact-delete-dialog").is_none());
        assert_eq!(window.find("contacts-selection").label(), Some("2 Kontakte ausgewählt"));
    })
    .unwrap();

    // Writing to one of the addresses, or to all who are chosen.
    let written_to = |cx: &mut TestAppContext| -> Vec<String> {
        wait_until(cx, |cx| {
            cx.update(|cx| {
                main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
            })
        });
        let to = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).to);
        to.into_iter().map(|a| a.email).collect()
    };
    open_contact_menu(cx, window, "ada");
    press_menu_item(cx, window, "E-Mail an alle schreiben");
    assert_eq!(written_to(cx), ["ada@example.org", "bea@example.org"]);
    show(cx);
    press(cx, &["escape"]);
    open_contact_menu(cx, window, "ada");
    press(cx, &["down", "right", "down", "enter"]);
    assert_eq!(written_to(cx), ["ada@work.example"]);
}

/// Deleting from the context menu asks first, starting at the answer that
/// deletes nothing. Offline, it says so and the contact stays.
#[gpui_kit::test]
fn deleting_from_the_context_menu_asks_and_reports_failures(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    let (state, account) = offline_contacts();
    let core = state.core.clone();
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| main.update(cx, |main, cx| main.show_contacts(window, cx)))
        .unwrap();
    let busy = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).contacts_view().unwrap().read(cx).is_busy());

    // With the keyboard: the key that chose "Delete" does not answer the
    // question, and Enter then means "Cancel".
    open_contact_menu(cx, window, "bea");
    cx.update_window(window.into(), |_, window, cx| {
        window.press("up", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.try_find("contact-delete-dialog").is_some(), "the question is still open");
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.try_find("contact-delete-dialog").is_none());
    })
    .unwrap();
    assert!(!busy(cx), "nothing is deleted");

    // The failed first sync has reported itself; count from there.
    let notes = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap()
    };
    let before = notes(cx);
    open_contact_menu(cx, window, "bea");
    press_menu_item(cx, window, "Kontakt löschen");
    cx.update_window(window.into(), |_, window, cx| window.click("contact-delete-dialog-confirm", cx)).unwrap();
    assert!(busy(cx));
    wait_until(cx, |cx| !busy(cx));
    assert!(notes(cx) > before, "the failure is shown");
    assert!(core.cached_contacts(account.id).unwrap().iter().any(|c| c.id == "bea"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("contact-bea").is_some());
    })
    .unwrap();
}

/// Deletes one contact, then the chosen ones, from the context menu, on the
/// server too.
#[gpui_kit::test]
fn deletes_contacts_from_the_context_menu(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let mut ids = Vec::new();
    for name in ["Ada", "Bea", "Cleo", "Dora"] {
        let draft = kastell_core::model::ContactDraft {
            given: name.into(),
            surname: format!("Weg {tag}"),
            ..Default::default()
        };
        let contact = futures_block_on(state.run({
            let (core, account) = (core.clone(), account.clone());
            async move { core.save_contact(&account, None, &draft).await }
        }))
        .unwrap();
        ids.push(contact.id);
    }
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_contacts(window, cx));
        window.render_frame(cx);
        window.click("contact-search", cx);
        window.input(&format!("Weg {tag}"), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("contact-{}", ids[0])), cx);
    })
    .unwrap();
    let left = |cx: &mut TestAppContext, count: usize| {
        wait_until(cx, |cx| {
            cx.update(|cx| {
                let view = main.read(cx).contacts_view().unwrap().read(cx);
                !view.is_busy() && view.visible(cx).len() == count
            })
        });
    };
    let confirm = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.click("contact-delete-dialog-confirm", cx)).unwrap();
    };

    open_contact_menu(cx, window, &ids[0]);
    press_menu_item(cx, window, "Kontakt löschen");
    confirm(cx);
    left(cx, 3);
    // The open contact is gone, so the next one opens.
    cx.update(|cx| {
        let view = main.read(cx).contacts_view().unwrap().read(cx);
        assert_eq!(view.selected().map(|c| c.id.as_str()), Some(ids[1].as_str()));
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for id in &ids[1..3] {
            window.click(gpui_kit::SharedString::from(format!("contact-check-{id}")), cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
    open_contact_menu(cx, window, &ids[2]);
    press_menu_item(cx, window, "Kontakte löschen");
    confirm(cx);
    left(cx, 1);

    futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.sync_contacts(&account).await }
    }))
    .unwrap();
    let kept: Vec<String> =
        core.cached_contacts(account.id).unwrap().into_iter().map(|c| c.id).filter(|id| ids.contains(id)).collect();
    assert_eq!(kept, ids[3..]);
}

/// When the open contact is deleted, here or on another device, the next one
/// that the search shows opens, not its neighbour in the address book.
#[gpui_kit::test]
fn a_deleted_contact_gives_way_to_another_result_of_the_search(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    // Every other contact matches the search.
    let contacts: Vec<kastell_core::model::Contact> = ["ada", "bea", "cleo", "dora", "emil", "finn", "gina", "hans"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let domain = if index % 2 == 0 { "match.example" } else { "other.example" };
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": {"components": [{"kind": "given", "value": id}]},
                "emails": {"1": {"address": format!("{id}@{domain}")}}
            }))
            .unwrap()
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kastell.db");
    let store = kastell_core::store::Store::open(&path).unwrap();
    store.save_account(&account).unwrap();
    store.replace_contacts(account.id, "", &contacts).unwrap();
    let (window, main) = open_main_window_with(cx, AppState::with_store(store));
    let other_device = rusqlite::Connection::open(&path).unwrap();
    // Without a server, only a contact that is gone from the cache already
    // can be deleted.
    let forget = |id: &str| assert_eq!(other_device.execute("DELETE FROM contacts WHERE id = ?1", [id]).unwrap(), 1);
    let open = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).contacts_view().unwrap().read(cx).selected().map(|c| c.id.clone()))
    };
    let delete_open = |cx: &mut TestAppContext| {
        let id = open(cx).unwrap();
        forget(&id);
        open_contact_menu(cx, window, &id);
        press_menu_item(cx, window, "Kontakt löschen");
        cx.update_window(window.into(), |_, window, cx| window.click("contact-delete-dialog-confirm", cx)).unwrap();
        wait_until(cx, |cx| cx.update(|cx| !main.read(cx).contacts_view().unwrap().read(cx).is_busy()));
    };
    let choose = |cx: &mut TestAppContext, id: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(gpui_kit::SharedString::from(format!("contact-{id}")), cx);
        })
        .unwrap();
    };
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_contacts(window, cx));
        window.render_frame(cx);
        window.click("contact-search", cx);
        window.input("match.example", cx);
    })
    .unwrap();

    choose(cx, "ada");
    delete_open(cx);
    assert_eq!(open(cx).as_deref(), Some("cleo"), "the next result");

    forget("cleo");
    cx.update(|cx| main.read(cx).contacts_view().unwrap().clone().update(cx, |view, cx| view.reload_cached(cx)));
    assert_eq!(open(cx).as_deref(), Some("emil"), "the next result after a sync");

    choose(cx, "gina");
    delete_open(cx);
    assert_eq!(open(cx).as_deref(), Some("emil"), "the one before the last result");

    delete_open(cx);
    assert_eq!(open(cx), None, "no result is left");
}
