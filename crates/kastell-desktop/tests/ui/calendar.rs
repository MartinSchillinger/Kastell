//! The calendar.

use super::*;

/// Calendar: create a weekly event, see it in the week, edit, delete.
#[gpui_kit::test]
fn plans_edits_and_deletes_events_in_the_calendar(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let title = format!("Kalendertest {tag}");
    let (window, main) = open_main_window_with(cx, state);
    let calendar = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).calendar_view().cloned().unwrap();
    let replace = |window: &mut Window, cx: &mut gpui_kit::App, id: &'static str, text: &str| {
        window.click(id, cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(text, cx);
    };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("nav-calendar").label(), Some("Kalender"));
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("nav-calendar").selected(), Some(true));
        assert!(window.try_find("compose-button").is_none(), "no mail sidebar next to the calendar");
        assert_eq!(window.find("calendar-week").role(), Some(Role::Grid));
        window.click("calendar-new", cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-editor").label(), Some("Neuer Termin"));
        // The editor opens as a dialog over the calendar.
        assert_eq!(window.find("calendar-editor-dialog").role(), Some(Role::Dialog));
        assert!(window.try_find("calendar-week").is_some());
        assert!(window.try_find("calendar-description-plain-hint").is_none(), "JMAP keeps formatted descriptions");

        // Without a title nothing is saved.
        window.click("calendar-save", cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-error").label(), Some("Bitte gib einen Titel ein."));

        replace(window, cx, "calendar-title", &title);
        replace(window, cx, "calendar-start-date", "01.03.2027");
        replace(window, cx, "calendar-start-time", "10:00");
        replace(window, cx, "calendar-end-date", "01.03.2027");
        replace(window, cx, "calendar-end-time", "9:00");
        window.click("calendar-save", cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-error").label(), Some("Das Ende muss nach dem Beginn liegen."));

        replace(window, cx, "calendar-end-time", "11:30");
        replace(window, cx, "calendar-location", "Raum 1");
        assert_eq!(window.find("calendar-repeat").label(), Some("Nie"));
        window.click("calendar-repeat", cx);
        window.click("calendar-repeat", cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-repeat").label(), Some("Wöchentlich"));
        window.click("calendar-save", cx);
    })
    .unwrap();

    let event = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = calendar(&main, cx);
            let view = view.read(cx);
            if view.editor().is_some() {
                return None;
            }
            view.events().into_iter().find(|e| e.title() == title).cloned()
        })
    };
    wait_until(cx, |cx| event(cx).is_some());
    let saved = event(cx).unwrap();
    let id = saved.id.clone();
    assert_eq!(saved.location(), "Raum 1");
    assert_eq!(saved.repeat(), kastell_core::model::Repeat::Weekly);
    assert_eq!(saved.duration().total(jiff::Unit::Minute).unwrap(), 90.);

    // The calendar shows the week of the new event, and the series goes on.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-range").label(), Some("01.03.2027 – 07.03.2027"));
        let first = gpui_kit::SharedString::from(format!("calendar-event-{}-{id}-2027-03-01", account.id));
        assert_eq!(window.find(first).label(), Some(format!("10:00 {title}").as_str()));
        window.click("calendar-next", cx);
        window.render_frame(cx);
        let next = gpui_kit::SharedString::from(format!("calendar-event-{}-{id}-2027-03-08", account.id));
        window.click(next, cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-editor").label(), Some("Termin bearbeiten"));
        window.click("calendar-all-day", cx);
        window.render_frame(cx);
        assert!(window.try_find("calendar-start-time").is_none());
        window.click("calendar-save", cx);
    })
    .unwrap();
    wait_until(cx, |cx| event(cx).is_some_and(|e| e.is_all_day()));

    // The month view lists the picked day as cards; a card opens the
    // editor, and its close button leaves without saving.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-mode-month", cx);
        window.render_frame(cx);
        window.click("calendar-select-day-2027-03-01", cx);
        window.render_frame(cx);
        let label = format!("Ganztägig {title}");
        let card = (0..10)
            .map(|i| gpui_kit::SharedString::from(format!("calendar-agenda-{i}")))
            .find(|id| window.try_find(id.clone()).is_some_and(|c| c.label() == Some(label.as_str())))
            .expect("the event's card in the agenda");
        window.click(card, cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-editor").label(), Some("Termin bearbeiten"));
        window.click("calendar-editor-close", cx);
        window.render_frame(cx);
        assert!(window.try_find("calendar-editor-dialog").is_none());
        window.click("calendar-mode-week", cx);
    })
    .unwrap();
    cx.update(|cx| assert!(calendar(&main, cx).read(cx).editor().is_none()));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let day = gpui_kit::SharedString::from(format!("calendar-event-{}-{id}-2027-03-01", account.id));
        assert_eq!(window.find(day.clone()).label(), Some(format!("Ganztägig {title}").as_str()));
        window.click(day, cx);
        window.render_frame(cx);
        // Delete sits at the end of the dialog, which may need scrolling.
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.)));
        window.scroll("calendar-editor", down, cx);
        window.render_frame(cx);
        window.click("calendar-delete", cx);
        window.render_frame(cx);
        window.scroll("calendar-editor", down, cx);
        window.render_frame(cx);
        window.click("calendar-delete-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| calendar(&main, cx).read(cx).events().iter().all(|e| e.id != id)));
}

/// Calendar: switch between day, week, month and year, page through each
/// and jump to a date; the chosen view is remembered.
#[gpui_kit::test]
fn switches_and_pages_the_calendar_views(cx: &mut TestAppContext) {
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    let range = |window: &mut Window, cx: &mut gpui_kit::App| {
        window.render_frame(cx);
        window.find("calendar-range").label().map(str::to_owned).unwrap_or_default()
    };
    let click = |window: &mut Window, cx: &mut gpui_kit::App, id: &str| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(id.to_owned()), cx);
    };
    let alt = |digit: &str| if cfg!(target_os = "macos") { format!("cmd-alt-{digit}") } else { format!("alt-{digit}") };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-mode-week").label(), Some("Woche"));
        window.click("calendar-jump", cx);
        window.input("24.12.2026", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(range(window, cx), "21.12.2026 – 27.12.2026");
        assert_eq!(window.find("calendar-week-number").label(), Some("KW 52"));
        assert_eq!(window.find("calendar-week").role(), Some(Role::Grid));

        click(window, cx, "calendar-mode-month");
        assert_eq!(range(window, cx), "Dezember 2026");
        assert_eq!(window.find("calendar-month").role(), Some(Role::Grid));
        click(window, cx, "calendar-next");
        assert_eq!(range(window, cx), "Januar 2027");
        click(window, cx, "calendar-prev");
        click(window, cx, "calendar-prev");
        assert_eq!(range(window, cx), "November 2026");

        click(window, cx, "calendar-mode-year");
        assert_eq!(range(window, cx), "2026");
        assert_eq!(window.find("calendar-year").role(), Some(Role::Grid));
        click(window, cx, "calendar-next");
        assert_eq!(range(window, cx), "2027");
        click(window, cx, "calendar-open-month-2");
        assert_eq!(range(window, cx), "Februar 2027");

        // A day picked in the month shows in the agenda beside it, and
        // opens from there in the day view.
        click(window, cx, "calendar-select-day-2027-02-10");
        assert_eq!(range(window, cx), "Februar 2027");
        assert_eq!(window.find("calendar-agenda-date").label(), Some("Mittwoch, 10.02.2027"));
        click(window, cx, "calendar-agenda-open-day");
        assert_eq!(range(window, cx), "Mittwoch, 10.02.2027");
        assert!(window.try_find("calendar-agenda").is_none(), "no agenda next to a single day");
        assert_eq!(window.find("calendar-day").role(), Some(Role::Grid));
        click(window, cx, "calendar-next");
        assert_eq!(range(window, cx), "Donnerstag, 11.02.2027");

        // Page Down pages like the arrow, and the keys switch the view.
        window.press("pagedown", cx);
        assert_eq!(range(window, cx), "Freitag, 12.02.2027");
        window.press(&alt("2"), cx);
        assert_eq!(range(window, cx), "08.02.2027 – 14.02.2027");
        window.press("pageup", cx);
        assert_eq!(range(window, cx), "01.02.2027 – 07.02.2027");

        // A date that does not exist is refused with a hint.
        window.click("calendar-jump", cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input("31.02.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-error").label(), Some("Bitte gib ein Datum als TT.MM.JJJJ ein."));
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            kastell_desktop::calendar_settings::calendar_settings(cx).mode,
            kastell_desktop::calendar_view::CalendarMode::Week
        );
    });
}

/// Calendar: the events of every account show together, and the sidebar
/// groups the calendars by account.
#[gpui_kit::test]
fn shows_the_calendars_of_all_accounts(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let url = url::Url::parse(&std::env::var("KASTELL_TEST_JMAP_URL").unwrap()).unwrap();
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let peer = futures_block_on(state.run({
        let core = core.clone();
        async move {
            let address = kastell_core::account::EmailAddress::parse(&peer_email).unwrap();
            core.add_password_account(address, url, peer_email, password).await.unwrap()
        }
    }));
    let draft = kastell_core::model::EventDraft {
        title: format!("Bea plant {tag}"),
        calendar_id: String::new(),
        all_day: true,
        start: "2027-05-20T00:00:00".parse().unwrap(),
        end: "2027-05-20T00:00:00".parse().unwrap(),
        time_zone: None,
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: kastell_core::model::Repeat::Never,
    };
    let event = futures_block_on(state.run({
        let (core, peer) = (core.clone(), peer.clone());
        async move { core.save_event(&peer, None, &draft).await.unwrap() }
    }));

    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    cx.update(|cx| {
        let accounts = main.read(cx).calendar_view().unwrap().read(cx).accounts();
        assert!(accounts.contains(&account.id) && accounts.contains(&peer.id), "both accounts in one calendar");
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-jump", cx);
        window.input("20.05.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let peer_group = gpui_kit::SharedString::from(format!("calendar-account-{}", peer.id));
    let own_group = gpui_kit::SharedString::from(format!("calendar-account-{}", account.id));
    let element = gpui_kit::SharedString::from(format!("calendar-event-{}-{}-2027-05-20", peer.id, event.id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(own_group).is_some());
        assert!(window.find(peer_group).label().is_some_and(|l| l.contains("bea@")));
        assert_eq!(window.find(element).label(), Some(format!("Ganztägig Bea plant {tag}").as_str()));
    })
    .unwrap();
    futures_block_on(state.run(async move { core.delete_event(&peer, &event.id).await.unwrap() }));
}

/// Event dialog: the calendar sits above the title and is chosen from a
/// dropdown with each calendar's colour; the appearance settings can tint
/// the whole dialog in that colour.
#[gpui_kit::test]
fn chooses_the_calendar_of_an_event_from_a_dropdown(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Projekt {tag}");
    let calendar_id = futures_block_on(state.run({
        let (core, account, name) = (core.clone(), account.clone(), name.clone());
        async move { core.create_calendar(&account, &name, Some("#0f9d8f"), false).await.unwrap() }
    }));
    let (window, main) = open_main_window_sized(cx, state.clone(), gpui_kit::size(px(1100.), px(1200.)));
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).calendar_view().cloned().unwrap();

    // Appearance: the dialog takes the colour of its calendar.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        assert_eq!(window.find("event-dialog-tinted").checked(), Some(false));
        window.click("event-dialog-tinted", cx);
        window.render_frame(cx);
        assert_eq!(window.find("event-dialog-tinted").checked(), Some(true));
        window.click("nav-calendar", cx);
    })
    .unwrap();
    cx.update(|cx| assert!(kastell_desktop::calendar_settings::calendar_settings(cx).tinted_editor));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-new", cx);
        window.render_frame(cx);
        let choice = window.find("calendar-calendar").bounds();
        assert!(choice.bottom() <= window.find("calendar-title").bounds().top(), "the calendar comes first");
        assert_ne!(window.find("calendar-calendar").label(), Some(name.as_str()));
        window.click("calendar-calendar", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").label(), Some("Kalender wählen"));
        let item = window.within("popup-menu").find_by_label(&name);
        assert_ne!(item.checked(), Some(true), "not chosen yet");
        let id = item.path().last().cloned().unwrap();
        window.within("popup-menu").click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view(&main, cx).read(cx).editor().unwrap().calendar_id, calendar_id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-calendar").label(), Some(name.as_str()));
        window.click("calendar-cancel", cx);
    })
    .unwrap();
    futures_block_on(state.run(async move { core.delete_calendar(&account, &calendar_id).await.unwrap() }));
}

/// Event dialog: an existing event can go to a calendar of another account;
/// the dialog says it moves, and saving takes it there.
#[gpui_kit::test]
fn moves_an_event_to_a_calendar_of_another_account(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let url = url::Url::parse(&std::env::var("KASTELL_TEST_JMAP_URL").unwrap()).unwrap();
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let name = format!("Bea privat {tag}");
    let (peer, calendar_id) = futures_block_on(state.run({
        let (core, name) = (core.clone(), name.clone());
        async move {
            let address = kastell_core::account::EmailAddress::parse(&peer_email).unwrap();
            let peer = core.add_password_account(address, url, peer_email, password).await.unwrap();
            let id = core.create_calendar(&peer, &name, Some("#c2185b"), false).await.unwrap();
            (peer, id)
        }
    }));
    let title = format!("Umzug {tag}");
    let draft = kastell_core::model::EventDraft {
        title: title.clone(),
        calendar_id: String::new(),
        all_day: false,
        start: "2027-06-08T15:00:00".parse().unwrap(),
        end: "2027-06-08T16:00:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: kastell_core::model::Repeat::Never,
    };
    let event = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.save_event(&account, None, &draft).await.unwrap() }
    }));
    let (window, main) = open_main_window_sized(cx, state.clone(), gpui_kit::size(px(1100.), px(1000.)));
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).calendar_view().cloned().unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-jump", cx);
        window.input("08.06.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let element = gpui_kit::SharedString::from(format!("calendar-event-{}-{}-2027-06-08", account.id, event.id));
        window.click(element, cx);
        window.render_frame(cx);
        assert!(window.try_find("calendar-move-hint").is_none(), "nothing moves yet");
        window.click("calendar-calendar", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        // The other account's calendars are offered for an existing event.
        let item = window.within("popup-menu").find_by_label(&name);
        let id = item.path().last().cloned().unwrap();
        window.within("popup-menu").click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view(&main, cx);
        let editor = view.read(cx).editor().unwrap();
        assert_eq!(
            (editor.account, editor.calendar_id.as_str(), editor.from),
            (peer.id, calendar_id.as_str(), account.id)
        );
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("calendar-move-hint").label(),
            Some("Beim Speichern wird der Termin in diesen Kalender verschoben.")
        );
        window.click("calendar-save", cx);
    })
    .unwrap();
    let placed = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = view(&main, cx);
            let view = view.read(cx);
            let source = |id| view.sources().iter().find(|s| s.account.id == id);
            let mine = source(account.id).is_some_and(|s| s.events.iter().any(|e| e.title() == title));
            let bea = source(peer.id).and_then(|s| s.events.iter().find(|e| e.title() == title).cloned());
            (view.editor().is_none() && !mine).then_some(bea).flatten()
        })
    };
    wait_until(cx, |cx| placed(cx).is_some());
    assert_eq!(placed(cx).unwrap().calendar_id(), calendar_id);
    futures_block_on(state.run(async move { core.delete_calendar(&peer, &calendar_id).await.unwrap() }));
}

/// Calendar sidebar: add a calendar, colour, rename, hide and switch it
/// off (its events go), and delete it.
#[gpui_kit::test]
fn manages_calendars_in_the_sidebar(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Verein {tag}");
    let (window, main) = open_main_window_with(cx, state.clone());
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).calendar_view().cloned().unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    let calendar = |cx: &mut TestAppContext, name: &str| {
        cx.update(|cx| {
            let view = view(&main, cx);
            let view = view.read(cx);
            view.sources()[0].calendars.iter().find(|c| c.name.starts_with(name)).cloned()
        })
    };

    let add = gpui_kit::SharedString::from(format!("calendar-add-{}", account.id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-sidebar").role(), Some(Role::Navigation));
        window.click(add, cx);
        window.render_frame(cx);
        window.click("calendar-create-name", cx);
        window.input(&name, cx);
        window.press("enter", cx);
    })
    .unwrap();
    wait_until(cx, |cx| calendar(cx, &name).is_some());
    let created = calendar(cx, &name).unwrap();
    assert!(created.color.is_some(), "a new calendar gets a colour");
    let key = format!("{}-{}", account.id, created.id);

    // An event in the new calendar, to see it come and go.
    let draft = kastell_core::model::EventDraft {
        title: format!("Training {tag}"),
        calendar_id: created.id.clone(),
        all_day: false,
        start: "2027-04-14T18:00:00".parse().unwrap(),
        end: "2027-04-14T19:00:00".parse().unwrap(),
        time_zone: None,
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: kastell_core::model::Repeat::Never,
    };
    let event = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.save_event(&account, None, &draft).await.unwrap() }
    }));
    let element = gpui_kit::SharedString::from(format!("calendar-event-{}-{}-2027-04-14", account.id, event.id));
    cx.update(|cx| view(&main, cx).update(cx, |view, cx| view.reload_cached(cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-jump", cx);
        window.input("14.04.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let manage = gpui_kit::SharedString::from(format!("calendar-manage-{key}"));
    let visible = gpui_kit::SharedString::from(format!("calendar-visible-{key}"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(element.clone()).is_some(), "the event shows");
        window.click(manage.clone(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-color-5").label(), Some("Rot"));
        window.click("calendar-color-5", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &name).is_some_and(|c| c.color.as_deref() == Some("#d64545"))
            && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-rename", cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(&format!("Sport {tag}"), cx);
        window.click("calendar-rename-save", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &format!("Sport {tag}")).is_some() && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });

    // Hidden: the event goes; shown again: it is back.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(visible.clone(), cx);
        window.render_frame(cx);
        assert!(window.try_find(element.clone()).is_none(), "a hidden calendar hides its events");
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &format!("Sport {tag}")).is_some_and(|c| !c.is_visible)
            && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(visible.clone(), cx);
        window.render_frame(cx);
        assert!(window.try_find(element.clone()).is_some());
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &format!("Sport {tag}")).is_some_and(|c| c.is_visible)
            && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });

    // Switched off: the events go and the checkbox no longer works.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-toggle-active", cx);
        window.render_frame(cx);
        assert!(window.try_find(element.clone()).is_none());
        assert_eq!(window.find("calendar-toggle-active").label(), Some("Aktivieren"));
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &format!("Sport {tag}")).is_some_and(|c| !c.is_subscribed)
            && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-delete-calendar", cx);
        window.render_frame(cx);
        window.click("calendar-delete-calendar-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        calendar(cx, &format!("Sport {tag}")).is_none() && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });
    let events = futures_block_on(state.run(async move { core.cached_events(account.id).unwrap() }));
    assert!(events.iter().all(|e| e.id != event.id), "the calendar's events are gone");
}

/// Calendar sharing: a calendar of one account is shared to view with the
/// other; there it shows under "Shared by", and its events open read-only.
#[gpui_kit::test]
fn shares_a_calendar_with_another_user(cx: &mut TestAppContext) {
    let _sharing = sharing_lock();
    let Some((state, account)) = stalwart_account() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Team {tag}");
    let url = url::Url::parse(&std::env::var("KASTELL_TEST_JMAP_URL").unwrap()).unwrap();
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let peer = futures_block_on(state.run({
        let (core, peer_email) = (core.clone(), peer_email.clone());
        async move {
            let address = kastell_core::account::EmailAddress::parse(&peer_email).unwrap();
            core.add_password_account(address, url, peer_email, password).await.unwrap()
        }
    }));
    let calendar_id = futures_block_on(state.run({
        let (core, account, name) = (core.clone(), account.clone(), name.clone());
        async move { core.create_calendar(&account, &name, Some("#0f9d8f"), false).await.unwrap() }
    }));
    let draft = kastell_core::model::EventDraft {
        title: format!("Planung {tag}"),
        calendar_id: calendar_id.clone(),
        all_day: false,
        start: "2027-06-09T10:00:00".parse().unwrap(),
        end: "2027-06-09T11:00:00".parse().unwrap(),
        time_zone: None,
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: kastell_core::model::Repeat::Never,
    };
    let event = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.save_event(&account, None, &draft).await.unwrap() }
    }));

    let (window, main) = open_main_window_with(cx, state.clone());
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).calendar_view().cloned().unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));

    let manage = gpui_kit::SharedString::from(format!("calendar-manage-{}-{calendar_id}", account.id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(manage, cx);
        window.render_frame(cx);
        window.click("calendar-share-email", cx);
        window.input(&peer_email, cx);
        window.click("calendar-share-add-read", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = view(&main, cx);
            let view = view.read(cx);
            !view.is_busy() && (view.shares().len() == 1 || view.error().is_some())
        })
    });
    cx.update(|cx| {
        let view = view(&main, cx);
        assert_eq!(view.read(cx).error(), None, "sharing failed");
        assert_eq!(view.read(cx).shares().len(), 1);
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("calendar-share-rights-0").label(), Some("Darf ansehen"));
        let remove = window.find("calendar-share-remove-0");
        assert!(remove.label().is_some_and(|l| l.contains("bea")), "the share shows the person's name or address");
    })
    .unwrap();

    // The other account sees the calendar under "Shared by".
    cx.update(|cx| view(&main, cx).update(cx, |view, cx| view.refresh_account(peer.id, cx)));
    let shared = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = view(&main, cx);
            let view = view.read(cx);
            let source = view.sources().iter().find(|s| s.account.id == peer.id).unwrap();
            source.calendars.iter().find(|c| c.name == name && !c.owner.is_empty()).cloned()
        })
    };
    wait_until(cx, |cx| shared(cx).is_some() && !cx.update(|cx| view(&main, cx).read(cx).is_loading()));
    let theirs = shared(cx).unwrap();
    assert!(!theirs.may_write(), "shared to view only");
    let heading = gpui_kit::SharedString::from(format!("calendar-shared-{}-{}", peer.id, theirs.owner));
    let key = kastell_desktop::calendar_view::owned_key(&theirs.owner, &event.id);
    let element = gpui_kit::SharedString::from(format!("calendar-event-{}-{key}-2027-06-09", peer.id));
    // A calendar shared with the user starts switched off (JMAP:
    // isSubscribed defaults to false); the user switches it on here, while
    // its name and sharing stay with the owner.
    let manage = gpui_kit::SharedString::from(format!(
        "calendar-manage-{}-{}",
        peer.id,
        kastell_desktop::calendar_view::calendar_key(&theirs)
    ));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(heading).label().is_some_and(|l| l.starts_with("Geteilt von")));
        window.click(manage, cx);
        window.render_frame(cx);
        assert!(window.try_find("calendar-rename").is_none(), "the owner names the calendar");
        assert!(window.try_find("calendar-share-email").is_none(), "the owner shares the calendar");
        assert!(window.try_find("calendar-delete-calendar").is_none());
        if !theirs.is_subscribed {
            window.click("calendar-toggle-active", cx);
        }
    })
    .unwrap();
    wait_until(cx, |cx| {
        shared(cx).is_some_and(|c| c.is_subscribed) && !cx.update(|cx| view(&main, cx).read(cx).is_busy())
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-jump", cx);
        window.input("09.06.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(element, cx);
        window.render_frame(cx);
        assert!(window.try_find("calendar-read-only").is_some());
        assert!(window.try_find("calendar-save").is_none(), "nothing to save in a calendar shared to view");
        assert!(window.try_find("calendar-delete").is_none());
    })
    .unwrap();
    futures_block_on(state.run(async move { core.delete_calendar(&account, &calendar_id).await.unwrap() }));
}

/// An event of an hour shows its whole title even if it has a location, and
/// the agenda keeps the names of account and calendar within its card.
#[gpui_kit::test]
fn events_are_not_cut_off(cx: &mut TestAppContext) {
    use kastell_desktop::text_size::{TextSize, set_text_size};
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let calendar = format!("Projekt mit einem langen Namen für den Kalender {tag}");
    let (calendar_id, ids) = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move {
            let calendar_id = core.create_calendar(&account, &calendar, Some("#0f9d8f"), false).await.unwrap();
            let mut ids = Vec::new();
            for (hour, end) in [(10, "11:00"), (13, "13:20"), (15, "15:45")] {
                let draft = kastell_core::model::EventDraft {
                    title: "Zahnarzt".into(),
                    calendar_id: calendar_id.clone(),
                    all_day: false,
                    start: format!("2027-07-14T{hour}:00:00").parse().unwrap(),
                    end: format!("2027-07-14T{end}:00").parse().unwrap(),
                    time_zone: Some(jiff::tz::TimeZone::system().iana_name().unwrap_or("UTC").into()),
                    location: "Praxis am Markt".into(),
                    description: String::new(),
                    description_html: None,
                    repeat: kastell_core::model::Repeat::Never,
                };
                ids.push(core.save_event(&account, None, &draft).await.unwrap().id);
            }
            (calendar_id, ids)
        }
    }));
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1430.), px(1000.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-calendar", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("calendar-jump", cx);
        window.input("14.07.2027", cx);
        window.press("enter", cx);
    })
    .unwrap();
    let element = |id: &str, part: &str| {
        gpui_kit::SharedString::from(format!("calendar-event-{}-{id}-2027-07-14{part}", account.id))
    };
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(element(&ids[1], "")).is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        // At "small" the grid shrinks, but not its text.
        for size in [TextSize::Small, TextSize::Large, TextSize::Medium] {
            set_text_size(size, window, cx);
            window.render_frame(cx);
            for id in &ids {
                let block = window.find(element(id, "")).bounds();
                let title = window.find(element(id, "-title")).bounds();
                assert!(
                    title.top() >= block.top() && title.bottom() <= block.bottom() - px(0.5),
                    "{size:?}: {title:?} in {block:?}"
                );
                assert!(
                    title.size.height >= px(12.).min(block.size.height - px(4.)),
                    "{size:?}: {title:?} in {block:?}"
                );
            }
        }
        window.click("calendar-mode-month", cx);
        window.render_frame(cx);
        let agenda = window.find("calendar-agenda").bounds();
        for index in 0..ids.len() {
            let label = window.find(gpui_kit::SharedString::from(format!("calendar-agenda-{index}-calendar"))).bounds();
            assert!(label.right() < agenda.right() - px(8.), "{label:?} in {agenda:?}");
        }
    })
    .unwrap();
    futures_block_on(state.run(async move { core.delete_calendar(&account, &calendar_id).await.unwrap() }));
}
