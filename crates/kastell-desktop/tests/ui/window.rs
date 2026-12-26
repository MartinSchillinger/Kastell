//! The window around it all: sidebar, settings, themes, updates,
//! notifications, shortcuts, toasts, storage, files and closing.

use super::*;

/// Kastell draws the title bar in the theme's colors where the window
/// lets it (Windows, macOS, Linux with client-side decorations); otherwise
/// the system's bar stays and there is no second one.
#[gpui_kit::test]
fn the_title_bar_follows_the_theme(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let drawn = kastell_desktop::title_bar::is_drawn(window);
        assert_eq!(window.try_find("window-title").is_some(), drawn);
        if drawn {
            assert_eq!(window.find("window-title").label(), Some("Kastell"));
            assert!(window.find("title-bar").visible());
        }
    })
    .unwrap();
}

/// A newer version shows a bar at the top; "Later" hides it.
#[gpui_kit::test]
fn offers_a_newer_version(cx: &mut TestAppContext) {
    use kastell_desktop::update::FIRST_CHECK_DELAY;
    let mut state = AppState::in_memory();
    let (server, source) = update_server(&state, "99.0.0", "0.1.0");
    state.updates = Some(source);
    let (window, main) = open_main_window_with(cx, state);
    cx.executor().advance_clock(FIRST_CHECK_DELAY);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).update_status().is_some()));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let banner = window.find("update-banner");
        assert_eq!(banner.role(), Some(Role::Status));
        assert_eq!(banner.label(), Some("Kastell 99.0.0 ist verfügbar."));
        // The test program is not an installed copy, so it links to the download page.
        assert_eq!(window.find("update-install").label(), Some("Zur Download-Seite"));
        window.click("update-later", cx);
        window.render_frame(cx);
        assert!(window.try_find("update-banner").is_none());
    })
    .unwrap();
    drop(server);
}

/// The sidebar is dragged wider at its right edge, and a double click on
/// the edge puts it back.
#[gpui_kit::test]
fn sidebar_width_can_be_dragged(cx: &mut TestAppContext) {
    use gpui_kit::point;
    use kastell_desktop::layout::PaneWidths;
    use kastell_desktop::settings_file::SettingsFile;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (window, _) = open_main_window_sized(cx, AppState::in_memory(), size(px(1600.), px(900.)));
    cx.update(|cx| cx.set_global(SettingsFile::open(path.clone())));
    let compose_width = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("compose-button").bounds().size.width
        })
        .unwrap()
    };
    let start = compose_width(cx);
    cx.update_window(window.into(), |_, window, cx| {
        let button = window.within("new-button").find("popup").bounds();
        let edge = point(button.right() + px(10.), button.center().y);
        window.drag(edge, point(edge.x + px(80.), edge.y), cx);
        window.render_frame(cx);
    })
    .unwrap();
    // The edge follows the pointer, give or take where on the edge it was grabbed.
    let grown = compose_width(cx) - start;
    assert!(grown > px(77.) && grown < px(83.), "grew by {grown:?}");
    let width = cx.update(|cx| cx.global::<PaneWidths>().sidebar);
    assert!(width > px(320.));
    // Saved once the drag is over for a moment, or when Kastell quits.
    assert!(!path.exists());
    cx.update(kastell_desktop::layout::save_now);
    assert_eq!(SettingsFile::open(path.clone()).load::<PaneWidths>().sidebar, width);
    std::fs::remove_file(&path).unwrap();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(SettingsFile::open(path.clone()).load::<PaneWidths>().sidebar, width);

    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        let button = window.within("new-button").find("popup").bounds();
        let position = point(button.right() + px(10.), button.center().y);
        for click_count in [1, 2] {
            let (modifiers, button) = (Modifiers::default(), MouseButton::Left);
            let down = MouseDownEvent { button, position, modifiers, click_count, first_mouse: false };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            let up = MouseUpEvent { button, position, modifiers, click_count };
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
    assert_eq!(compose_width(cx), start);
}

/// The navigation bar opens to show the names of its entries, by mouse,
/// keyboard and command palette; the columns make room, and the choice is saved.
#[gpui_kit::test]
fn the_navigation_bar_opens_and_closes(cx: &mut TestAppContext) {
    use kastell_desktop::commands::ToggleNavigation;
    use kastell_desktop::layout::{MIN_WINDOW, NavigationBar};
    use kastell_desktop::settings_file::SettingsFile;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let state = AppState::in_memory_with_accounts(&[offline_gmail_account()]);
    let (window, main) = open_main_window_sized(cx, state, MIN_WINDOW);
    cx.update(|cx| cx.set_global(SettingsFile::open(path.clone())));
    let saved = || SettingsFile::open(path.clone()).load::<NavigationBar>().open;
    let edges = |window: &Window| {
        let compose = window.find("compose-button").bounds();
        (window.find("navigation").bounds().right(), compose.left(), compose.size.width)
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let toggle = window.find("nav-toggle");
        assert_eq!((toggle.label(), toggle.role()), (Some("Menü ausklappen"), Some(Role::Button)));
        assert_eq!(window.find("nav-mail").bounds().size.width, px(40.));
        let closed = edges(window);

        window.click("nav-toggle", cx);
        window.render_frame(cx);
        assert!(saved());
        assert_eq!(window.find("nav-toggle").label(), Some("Menü einklappen"));
        for entry in ["nav-search", "nav-mail", "nav-contacts", "nav-calendar", "nav-toggle", "nav-settings"] {
            assert!(window.find(entry).bounds().size.width > px(130.), "{entry} has room for its name");
        }
        assert_eq!(window.find("nav-mail").label(), Some("E-Mail"));
        // The sidebar moves over and keeps its width, even in the smallest window.
        let open = edges(window);
        assert_eq!(open.0 - closed.0, px(104.));
        assert_eq!((open.1 - closed.1, open.2), (px(104.), closed.2));

        // The entries work as before, and the bar stays open.
        window.click("nav-contacts", cx);
        window.render_frame(cx);
        assert_eq!(main.read(cx).section(), kastell_desktop::main_window::Section::Contacts);
        assert_eq!(window.find("navigation").bounds().right(), open.0);
        window.click("nav-mail", cx);
        window.render_frame(cx);

        // Tab: search, mail, contacts, calendar, then the button that closes the bar.
        let root = gpui_kit::Focusable::focus_handle(main.read(cx), cx);
        window.focus(&root, cx);
        window.render_frame(cx);
        for _ in 0..5 {
            window.press("tab", cx);
        }
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(edges(window), closed);
        assert!(!saved());

        // What the palette runs.
        window.focus(&root, cx);
        window.render_frame(cx);
        window.dispatch_action(Box::new(ToggleNavigation), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(saved());
}

/// Light or dark can be pinned in the sidebar; "system" follows the OS again.
#[gpui_kit::test]
fn appearance_can_be_pinned(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;
    use kastell_desktop::theme::{self, Appearance};
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("appearance").label(), Some("Darstellung"));
        window.click("appearance-dark", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(theme::appearance(cx), Appearance::Dark);
        assert!(cx.theme().mode.is_dark());
        let (_, dark) = theme::themes();
        assert_eq!(dark.colors.primary.as_deref(), Some("#8fb0ec"));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("appearance-light", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(theme::appearance(cx), Appearance::Light);
        assert!(!cx.theme().mode.is_dark());
    });
    cx.update_window(window.into(), |_, window, cx| window.click("appearance-system", cx)).unwrap();
    cx.update(|cx| assert_eq!(theme::appearance(cx), Appearance::System));
}

/// The sidebar lists every account with its folders below it; there is no
/// account switcher any more. A folder starred on hover appears among the
/// favorites at the top and opens from there; an account folds away.
#[gpui_kit::test]
fn sidebar_shows_accounts_with_folders_and_favorites(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some()));
    let inbox = cx.update(|cx| {
        let entry = main.read(cx).accounts().iter().find(|e| e.account.id == account.id).unwrap().clone();
        entry.mailboxes.iter().find(|m| m.role == Some(kastell_core::model::MailboxRole::Inbox)).unwrap().clone()
    });
    let id = |name: String| gpui_kit::SharedString::from(name);
    let row = id(format!("mailbox-{}-{}", account.id, inbox.id));
    let favorite = id(format!("favorite-{}-{}", account.id, inbox.id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("navigation").role(), Some(Role::Navigation));
        assert!(window.find("nav-settings").visible());
        assert!(window.try_find("account-switcher").is_none(), "the account switcher is gone");
        assert_eq!(
            window.find(id(format!("account-{}", account.id))).label(),
            Some(account.email.to_string().as_str())
        );
        assert!(window.try_find(row.clone()).is_some(), "the folders sit under their account");
        assert!(window.try_find("favorites-empty").is_some(), "no favorites yet");
        let star = id(format!("mailbox-star-{}-{}", account.id, inbox.id));
        assert!(window.try_find(star.clone()).is_none(), "the star shows on hover only");
        window.hover(row.clone(), cx);
        window.render_frame(cx);
        window.click(star, cx);
        window.render_frame(cx);
        assert!(window.try_find("favorites-empty").is_none());
        assert_eq!(window.find("favorites").role(), Some(Role::List));
        assert!(window.try_find(favorite.clone()).is_some(), "the starred folder is a favorite");
    })
    .unwrap();
    cx.update(|cx| {
        assert!(kastell_desktop::sidebar_settings::sidebar_settings(cx).is_favorite(account.id, &inbox.id));
    });
    // A click on the favorite opens the folder; the star there takes it out.
    cx.update_window(window.into(), |_, window, cx| {
        window.click(favorite.clone(), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = main.read(cx).mail_view().expect("a folder is open").read(cx);
        assert_eq!(view.mailbox_id(), inbox.id);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.hover(favorite.clone(), cx);
        window.render_frame(cx);
        window.click(id(format!("favorite-star-{}-{}", account.id, inbox.id)), cx);
        window.render_frame(cx);
        assert!(window.try_find(favorite.clone()).is_none());
        assert!(window.try_find("favorites-empty").is_some());
        // The account folds its folders away and shows them again.
        let header = id(format!("account-{}", account.id));
        window.click(header.clone(), cx);
        window.render_frame(cx);
        assert!(window.try_find(row.clone()).is_none(), "folded away");
        window.click(header, cx);
        window.render_frame(cx);
        assert!(window.try_find(row.clone()).is_some(), "shown again");
    })
    .unwrap();
}

/// The gear opens the settings: their menu replaces the sidebar, so no
/// mail shows next to them, and the mail button closes them again.
#[gpui_kit::test]
fn settings_replace_the_sidebar(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::SettingsPage;
    use kastell_desktop::theme::{self, Appearance};
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("compose-button").visible());
        window.click("nav-settings", cx);
        window.render_frame(cx);
        assert!(window.try_find("compose-button").is_none(), "the sidebar makes room for the settings menu");
        assert_eq!(window.find("settings-nav").label(), Some("Einstellungen"));
        assert_eq!(window.find("appearance-page").label(), Some("Darstellung"));
        window.click("appearance-option-dark", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(main.read(cx).settings_page(), Some(SettingsPage::Appearance));
        assert_eq!(theme::appearance(cx), Appearance::Dark);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("appearance-option-system", cx);
        window.click("nav-mail", cx);
        window.render_frame(cx);
        assert!(window.find("compose-button").visible());
        assert!(window.try_find("settings-nav").is_none());
    })
    .unwrap();
    cx.update(|cx| assert_eq!(main.read(cx).settings_page(), None));
}

/// Themes like in an IDE: a click picks one for its mode and shows it,
/// "customize" makes an editable copy whose changes show at once, and theme
/// files go in and out as JSON.
#[gpui_kit::test]
fn themes_can_be_picked_customized_imported_and_exported(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;
    use gpui_kit::component::theme::try_parse_color;
    use kastell_desktop::main_window::SettingsPage;
    use kastell_desktop::theme::{self, Appearance};
    use kastell_desktop::themes;
    // Tall enough that both galleries fit without scrolling.
    without_motion(cx);
    let (window, main) = open_main_window_sized(cx, AppState::in_memory(), size(px(1280.), px(1600.)));
    cx.update_window(window.into(), |_, window, cx| {
        theme::set_appearance(Appearance::Dark, window, cx);
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        window.click("settings-nav-themes", cx);
        window.render_frame(cx);
        assert_eq!(window.find("themes-page").label(), Some("Themes"));
        assert_eq!(window.find("themes-dark").role(), Some(Role::RadioGroup));
        assert_eq!(window.find("theme-kastell-dark").label(), Some("Kastell Dark"));
        assert_eq!(window.find("theme-monokai").label(), Some("Monokai"));
        assert_eq!(window.find("theme-one-dark-pro").label(), Some("One Dark Pro"));
        assert!(window.find("theme-github-light").visible());
        window.click("theme-monokai", cx);
        window.render_frame(cx);
        assert_eq!(window.find("theme-monokai").selected(), Some(true));
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(main.read(cx).settings_page(), Some(SettingsPage::Themes));
        assert_eq!(themes::library(cx).active(gpui_kit::component::theme::ThemeMode::Dark).id, "monokai");
        assert_eq!(cx.theme().background, try_parse_color("#272822").unwrap());
    });

    // A light theme picked while Kastell is pinned to dark moves the pin.
    cx.update_window(window.into(), |_, window, cx| {
        window.click("theme-github-light", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(theme::appearance(cx), Appearance::Light);
        assert_eq!(cx.theme().background, try_parse_color("#ffffff").unwrap());
    });

    // Customizing a built-in theme edits a copy, live.
    cx.update_window(window.into(), |_, window, cx| {
        theme::set_appearance(Appearance::Dark, window, cx);
        window.render_frame(cx);
        window.click("theme-edit-monokai", cx);
        window.render_frame(cx);
        assert_eq!(window.find("theme-editor").label(), Some("Monokai (angepasst) bearbeiten"));
        assert!(window.find("theme-colors-sidebar").visible());
        let themes = main.read(cx).themes_view().unwrap().clone();
        let id = themes.read(cx).editing().unwrap().clone();
        assert_eq!(id, "monokai-angepasst");
        themes
            .update(cx, |view, cx| view.set_color(&id, "background", try_parse_color("#101010").unwrap(), window, cx));
        window.click("theme-name", cx);
        window.press("end", cx);
        window.input(" Nacht", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let library = themes::library(cx);
        let copy = library.get("monokai-angepasst").unwrap();
        assert_eq!(copy.name(), "Monokai (angepasst) Nacht");
        assert!(!copy.built_in);
        assert_eq!(library.active(gpui_kit::component::theme::ThemeMode::Dark).id, "monokai-angepasst");
        assert_eq!(cx.theme().background, try_parse_color("#101010").unwrap());
        assert_eq!(library.get("monokai").unwrap().preview.background, try_parse_color("#272822").unwrap());
    });

    // Export the copy, import it again: it arrives under a new name.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("nacht.json");
    cx.update_window(window.into(), |_, window, cx| {
        window.click("theme-editor-done", cx);
        window.render_frame(cx);
        assert!(window.find("themes-page").visible());
        let themes = main.read(cx).themes_view().unwrap().clone();
        themes.update(cx, |view, cx| {
            view.export_to("monokai-angepasst", &file, cx);
            view.import_from(&file, cx);
        });
        window.render_frame(cx);
        assert!(window.find("theme-monokai-angepasst-nacht-2").visible());
    })
    .unwrap();
    cx.update(|cx| {
        let imported = themes::library(cx).get("monokai-angepasst-nacht-2").unwrap();
        assert_eq!(imported.name(), "Monokai (angepasst) Nacht 2");
        assert_eq!(imported.preview.background, try_parse_color("#101010").unwrap());
    });

    // Deleting asks once more; the picked theme falls back to Kastell's own.
    cx.update_window(window.into(), |_, window, cx| {
        window.click("theme-remove-monokai-angepasst", cx);
        window.render_frame(cx);
        assert_eq!(window.find("theme-remove-monokai-angepasst").label(), Some("Wirklich löschen?"));
        window.click("theme-remove-monokai-angepasst", cx);
        window.render_frame(cx);
        assert!(window.try_find("theme-monokai-angepasst").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(themes::library(cx).active(gpui_kit::component::theme::ThemeMode::Dark).id, themes::DEFAULT_DARK);
        assert_eq!(cx.theme().primary, try_parse_color("#8fb0ec").unwrap());
    });
}

/// Every account has its own pages in the settings menu.
#[gpui_kit::test]
fn settings_menu_lists_the_pages_of_each_account(cx: &mut TestAppContext) {
    use kastell_desktop::account_settings::AccountPage;
    use kastell_desktop::main_window::SettingsPage;
    let Some((state, account)) = stalwart_account() else { return };
    without_motion(cx);
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, &account, "identities", cx);
        window.render_frame(cx);
        assert!(window.try_find("compose-button").is_none());
        assert!(window.try_find("message-list").is_none(), "no mail next to the settings");
        for page in ["identities", "vacation", "filters", "assistants", "account"] {
            assert!(window.find(gpui_kit::SharedString::from(format!("settings-nav-{}-{page}", account.id))).visible());
        }
        assert!(window.find("identities").visible());
        assert!(window.find("add-account-button").visible(), "accounts are added in the settings");
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-assistants", account.id)), cx);
        window.render_frame(cx);
        assert!(window.find("mcp-settings").visible());
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(main.read(cx).settings_page(), Some(SettingsPage::Account(account.id, AccountPage::Assistants)));
        assert_eq!(main.read(cx).settings_view().unwrap().read(cx).page(), AccountPage::Assistants);
    });

    // Back in the mail, a folder is always open: the inbox by default.
    cx.update_window(window.into(), |_, window, cx| window.click("nav-mail", cx)).unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        cx.update(|cx| main.read(cx).mail_view().is_some())
    });
    cx.update(|cx| {
        let main = main.read(cx);
        let entry = main.accounts().iter().find(|e| e.account.id == account.id).unwrap();
        let inbox = entry.mailboxes.iter().find(|m| m.role == Some(kastell_core::model::MailboxRole::Inbox)).unwrap();
        assert_eq!(main.mail_view().unwrap().read(cx).mailbox_id(), inbox.id);
    });
}

/// With the window closed, Kastell keeps announcing new mail, and the
/// notification brings the window back with the conversation.
#[gpui_kit::test]
fn announces_new_mail_without_a_window(cx: &mut TestAppContext) {
    use kastell_desktop::background;
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    let (window, main) = open_main_window_with(cx, state.clone());
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| !v.read(cx).listing().is_empty())));
    cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    drop(main);
    cx.run_until_parked();
    cx.update(background::start);
    assert!(cx.update(|cx| background::is_running(cx)));
    std::thread::sleep(std::time::Duration::from_millis(700));

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Im Hintergrund {tag}");
    deliver(&state, &account, &inbox, &subject);
    let shown = |cx: &mut TestAppContext| {
        cx.shown_system_notifications().into_iter().find(|n| n.body.as_ref() == subject.as_str())
    };
    wait_until(cx, |cx| shown(cx).is_some());
    let notification = shown(cx).unwrap();

    cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse {
        tag: notification.tag.clone(),
        action_id: None,
    });
    let reopened = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            cx.try_global::<kastell_desktop::MainWindowHandle>()
                .and_then(|h| h.0.clone())
                .and_then(|(_, view)| view.upgrade())
        })
    };
    wait_until(cx, |cx| {
        reopened(cx).is_some_and(|main| {
            cx.update(|cx| {
                main.read(cx).mail_view().is_some_and(|v| {
                    v.read(cx)
                        .open_thread()
                        .is_some_and(|t| t.emails.iter().any(|e| e.subject.as_deref() == Some(subject.as_str())))
                })
            })
        })
    });
    assert!(!cx.update(|cx| background::is_running(cx)), "the window takes over");
}

#[gpui_kit::test]
fn new_mail_is_announced_and_opens_from_the_notification(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    let (window, main) = open_main_window_with(cx, state.clone());
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| !v.read(cx).listing().is_empty())));
    gpui_kit::VisualTestContext::from_window(window.into(), cx).deactivate_window();
    // The push connection opens in the background, and a message that
    // arrives before it is up is only found by the next poll. So deliver
    // again, with a new subject, until one is announced through push.
    let shown = |cx: &mut TestAppContext, subject: &str| {
        cx.shown_system_notifications().into_iter().find(|n| n.body.as_ref() == subject)
    };
    let mut subject = String::new();
    for attempt in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(700));
        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        subject = format!("Hinweis {tag}");
        deliver(&state, &account, &inbox, &subject);
        if wait_for(cx, std::time::Duration::from_secs(8), |cx| shown(cx, &subject).is_some()) {
            break;
        }
        assert!(attempt < 4, "no notification for new mail after five deliveries");
    }
    let notification = shown(cx, &subject).unwrap();
    assert_eq!(notification.title.as_ref(), "Grace");

    // Kastell is in the settings; the click brings back the conversation.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
    })
    .unwrap();
    cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse {
        tag: notification.tag.clone(),
        action_id: None,
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let main = main.read(cx);
            main.settings_view().is_none()
                && main.mail_view().is_some_and(|v| {
                    v.read(cx)
                        .open_thread()
                        .is_some_and(|t| t.emails.iter().any(|e| e.subject.as_deref() == Some(subject.as_str())))
                })
        })
    });
}

/// The palette ends with its list instead of reaching down to the edge of
/// the window.
#[gpui_kit::test]
fn the_command_palette_is_as_tall_as_its_content(cx: &mut TestAppContext) {
    let state = AppState::in_memory_with_accounts(&[offline_imap_account()]);
    let (window, _main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(if cfg!(target_os = "macos") { "cmd-k" } else { "ctrl-k" }, cx);
        window.render_frame(cx);
        let palette = window.find("command-palette").bounds();
        assert!(palette.size.height > px(200.), "the list is there: {palette:?}");
        assert!(palette.bottom() < window.viewport_size().height - px(100.), "nothing empty below it: {palette:?}");
    })
    .unwrap();
}

/// Shortcuts and the command palette reach the app's commands.
#[gpui_kit::test]
fn shortcuts_and_the_command_palette_run_commands(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::Section;
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| !v.read(cx).listing().is_empty())));
    let primary = |key: &str| if cfg!(target_os = "macos") { format!("cmd-{key}") } else { format!("ctrl-{key}") };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("3"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(main.read(cx).section(), Section::Calendar));
    cx.update_window(window.into(), |_, window, cx| {
        window.press(&primary("2"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(main.read(cx).section(), Section::Contacts));
    // Other tests add mail at the same time, so the first conversation is
    // taken right before the shortcut.
    let mut first = String::new();
    cx.update_window(window.into(), |_, window, cx| {
        window.press(&primary("1"), cx);
        window.render_frame(cx);
        first = main.read(cx).mail_view().unwrap().read(cx).rows()[0].0.email.thread_id.clone();
        window.press("alt-down", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(main.read(cx).section(), Section::Mail));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| v.read(cx).open_thread().is_some())));
    cx.update(|cx| {
        let view = main.read(cx).mail_view().unwrap().read(cx);
        assert_eq!(view.open_thread().unwrap().thread_id, first, "alt-down opens the first");
    });

    // The palette finds commands by name and runs them.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("k"), cx);
        window.render_frame(cx);
        assert_eq!(window.find("command-palette").label(), Some("Befehle"));
        window.input("Neuer Kontakt", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none(), "running a command closes the palette");
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), Section::Contacts);
        assert!(main.read(cx).contacts_view().unwrap().read(cx).editor().is_some());
    });

    // Escape closes the palette without running anything.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("shift-p"), cx);
        window.render_frame(cx);
        assert!(window.find("command-palette").visible());
        window.press("escape", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        // Shortcuts keep working afterwards.
        window.press(&primary("1"), cx);
        window.press(&primary("n"), cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update(|cx| {
        let view = main.read(cx).mail_view().unwrap().read(cx);
        assert_eq!(view.open_thread().map(|t| t.thread_id.as_str()), Some(first.as_str()));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-discard", cx);
    })
    .unwrap();
}

/// The settings show the version and look for updates on request; a version
/// put off with "Later" is offered again.
#[gpui_kit::test]
fn checks_for_updates_from_the_settings(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::{SettingsPage, UpdateCheck};
    let mut state = AppState::in_memory();
    let (server, source) = update_server(&state, "0.4.0", "0.4.0");
    state.updates = Some(source);
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.executor().allow_parking();
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::About, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("about-version").label(), Some("Kastell 0.4.0"));
        assert!(window.try_find("update-check-status").is_none());
        window.click("check-updates", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| *main.read(cx).update_check() != UpdateCheck::Checking));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let status = window.find("update-check-status");
        assert_eq!(status.role(), Some(Role::Status));
        assert_eq!(status.label(), Some("Kastell ist auf dem neuesten Stand."));
        assert!(window.try_find("about-install").is_none());
    })
    .unwrap();

    // A newer version shows up; "Later" hides the banner, the button finds it again.
    let (newer, source) = update_server(&state, "0.5.0", "0.4.0");
    cx.update(|cx| cx.global_mut::<AppState>().updates = Some(source));
    cx.update_window(window.into(), |_, window, cx| window.click("check-updates", cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).update_status().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("update-check-status").label(), Some("Kastell 0.5.0 ist verfügbar."));
        assert_eq!(window.find("about-install").label(), Some("Zur Download-Seite"));
        window.click("update-later", cx);
        window.render_frame(cx);
        assert!(window.try_find("about-install").is_none());
        window.click("check-updates", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).update_status().is_some()));

    // A server that cannot be reached says so.
    drop(newer);
    drop(server);
    cx.update(|cx| {
        let updates = cx.global_mut::<AppState>().updates.as_mut().unwrap();
        updates.manifest = "http://127.0.0.1:9/latest.json".parse().unwrap();
    });
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.dismiss_update(cx));
        window.click("check-updates", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| matches!(main.read(cx).update_check(), UpdateCheck::Failed(_))));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = window.find("update-check-status").label().unwrap().to_owned();
        assert!(label.starts_with("Die Suche nach Updates hat nicht geklappt"), "{label}");
    })
    .unwrap();
}

/// Walks every view of the window and checks that each control can be found
/// and named by assistive technology, and that the keyboard reaches them.
#[gpui_kit::test]
fn every_view_is_accessible(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::SettingsPage;
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| !v.read(cx).listing().is_empty())));
    let primary = |key: &str| if cfg!(target_os = "macos") { format!("cmd-{key}") } else { format!("ctrl-{key}") };
    let mut problems = Vec::new();
    let mut audit = |cx: &mut TestAppContext, view: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            problems.extend(accessibility_problems(window, view));
        })
        .unwrap();
    };

    // Tab walks the rail from the top and Enter presses the focused entry.
    let mut sections = Vec::new();
    // The search comes first; it opens a dialog.
    for presses in 2..=4 {
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.show_mail(cx));
            window.render_frame(cx);
            let root = gpui_kit::Focusable::focus_handle(main.read(cx), cx);
            window.focus(&root, cx);
            window.render_frame(cx);
            for _ in 0..presses {
                window.press("tab", cx);
            }
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        sections.push(cx.update(|cx| main.read(cx).section()));
    }
    use kastell_desktop::main_window::Section;
    assert_eq!(sections, [Section::Mail, Section::Contacts, Section::Calendar]);
    cx.update(|cx| main.update(cx, |main, cx| main.show_mail(cx)));

    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.open_global_search(window, cx));
    })
    .unwrap();
    audit(cx, "search");
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.close_global_search(window, cx));
    })
    .unwrap();

    audit(cx, "mail");
    cx.update_window(window.into(), |_, window, cx| window.click("nav-toggle", cx)).unwrap();
    audit(cx, "open navigation bar");
    cx.update_window(window.into(), |_, window, cx| window.click("nav-toggle", cx)).unwrap();
    // List items are operable only where Kastell makes them so, like the
    // conversations; an attachment card in the reader is not.
    cx.update_window(window.into(), |_, window, _cx| {
        use gpui_kit::test::TestQueryExt;
        let rows: Vec<_> = window
            .find_all_by_role(Role::ListItem)
            .into_iter()
            .filter(|row| row.path().last().is_some_and(|id| format!("{id:?}").contains("\"thread-")))
            .collect();
        assert!(!rows.is_empty());
        for row in rows {
            assert!(!matches!(row.try_focused(), Ok(None)), "conversation not reachable: {:?}", row.path());
        }
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| window.press("alt-down", cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some_and(|v| v.read(cx).open_thread().is_some())));
    audit(cx, "reader");
    super::access_keys::alt(cx, window);
    audit(cx, "access keys");
    super::access_keys::release(cx, window);
    cx.update_window(window.into(), |_, window, cx| window.press(&primary("n"), cx)).unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    audit(cx, "compose");
    cx.update_window(window.into(), |_, window, cx| window.click("compose-discard", cx)).unwrap();

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("2"), cx)
    })
    .unwrap();
    audit(cx, "contacts");
    cx.update_window(window.into(), |_, window, cx| {
        let contacts = main.read(cx).contacts_view().unwrap().clone();
        contacts.update(cx, |view, cx| view.new_contact(window, cx));
    })
    .unwrap();
    audit(cx, "contact editor");

    cx.update_window(window.into(), |_, window, cx| window.press(&primary("3"), cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    audit(cx, "calendar");
    cx.update_window(window.into(), |_, window, cx| {
        let calendar = main.read(cx).calendar_view().unwrap().clone();
        calendar.update(cx, |view, cx| view.new_event(window, cx));
    })
    .unwrap();
    audit(cx, "event editor");

    wait_until(cx, |cx| cx.update(|cx| main.read(cx).current_account().is_some_and(|a| main.read(cx).has_files(a.id))));
    cx.update_window(window.into(), |_, window, cx| window.press(&primary("4"), cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).files_view().is_some_and(|v| !v.read(cx).is_loading())));
    audit(cx, "files");
    cx.update_window(window.into(), |_, window, cx| {
        let files = main.read(cx).files_view().unwrap().clone();
        files.update(cx, |view, cx| view.ask_new_folder(window, cx));
    })
    .unwrap();
    audit(cx, "new folder dialog");
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx)).unwrap();
    assert!(cx.update(|cx| main.read(cx).files_view().unwrap().read(cx).dialog().is_none()), "Escape closes it");

    for page in [
        SettingsPage::Appearance,
        SettingsPage::Themes,
        SettingsPage::Language,
        SettingsPage::Window,
        SettingsPage::Shortcuts,
        SettingsPage::About,
    ] {
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.show_settings(page, window, cx));
        })
        .unwrap();
        audit(cx, &format!("{page:?}"));
    }
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Themes, window, cx));
        let themes = main.read(cx).themes_view().unwrap().clone();
        themes.update(cx, |view, cx| view.customize("nord", window, cx));
    })
    .unwrap();
    audit(cx, "theme editor");
    cx.update_window(window.into(), |_, window, cx| window.press(&primary(","), cx)).unwrap();
    for page in kastell_desktop::account_settings::AccountPage::ALL {
        cx.update_window(window.into(), |_, window, cx| {
            let account = main.read(cx).current_account().unwrap().id;
            main.update(cx, |main, cx| main.show_settings(SettingsPage::Account(account, page), window, cx));
        })
        .unwrap();
        wait_until(cx, |cx| cx.update(|cx| !main.read(cx).settings_view().unwrap().read(cx).is_busy()));
        cx.run_until_parked();
        audit(cx, page.id());
    }

    cx.update_window(window.into(), |_, window, cx| {
        window.press(&primary("1"), cx);
        window.render_frame(cx);
        window.press(&primary("k"), cx);
    })
    .unwrap();
    audit(cx, "palette");
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx)).unwrap();
    cx.update_window(window.into(), |_, window, cx| window.press("f1", cx)).unwrap();
    audit(cx, "shortcuts");
    cx.update_window(window.into(), |_, window, cx| window.press("f1", cx)).unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.press(&primary("a"), cx);
        window.press(&primary("shift-v"), cx);
        window.render_frame(cx);
        assert!(window.try_find("move-dialog").is_some());
    })
    .unwrap();
    audit(cx, "move dialog");
    cx.update_window(window.into(), |_, window, cx| window.press("escape", cx)).unwrap();

    cx.update_window(window.into(), |_, window, cx| main.update(cx, |main, cx| main.open_add_account(window, cx)))
        .unwrap();
    audit(cx, "add account");

    assert!(problems.is_empty(), "accessibility problems:\n{}", problems.join("\n"));
}

/// The account page shows how much of the server's space the account uses.
#[gpui_kit::test]
fn shows_the_storage_quota(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, &account, "account", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).quotas().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("account-storage").label(), Some("Speicherplatz auf dem Server"));
        let usage = window.find("storage-usage-0").label().unwrap().to_owned();
        assert!(usage.contains("von 1,1 GB belegt"), "{usage}");
        assert!(window.try_find("storage-warning-0").is_none(), "far from full");
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-security", account.id)), cx);
    })
    .unwrap();
    // The security page says whether stored mail is encrypted.
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).storage_encryption().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let status = window.find("security-storage-status").label().unwrap().to_owned();
        assert!(status.contains("verschlüsselt"), "{status}");
        click_on_page(window, "security-storage-open", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let page = main.read(cx).settings_view().unwrap().read(cx).page();
        assert_eq!(page, kastell_desktop::account_settings::AccountPage::Encryption, "the button leads there");
        let marked = main.read(cx).settings_page();
        assert!(
            matches!(marked, Some(kastell_desktop::main_window::SettingsPage::Account(_, own)) if own == page),
            "the menu follows: {marked:?}"
        );
    });
}

/// Once an account's storage is 80 % full, the sidebar shows it under the
/// account's name; a click opens the account details with the storage card.
#[gpui_kit::test]
fn sidebar_shows_when_storage_runs_out(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    let meter = gpui_kit::SharedString::from(format!("storage-meter-{}", account.id));
    let quota = |used| kastell_core::model::Quota {
        id: "a".into(),
        resource_type: "octets".into(),
        used,
        hard_limit: Some(1000),
        soft_limit: None,
        warn_limit: None,
        name: None,
        types: Vec::new(),
    };
    cx.update(|cx| main.update(cx, |main, cx| main.set_storage_quota(account.id, quota(500), cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(meter.clone()).is_none(), "half full is no news");
    })
    .unwrap();
    cx.update(|cx| main.update(cx, |main, cx| main.set_storage_quota(account.id, quota(856), cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(meter.clone()).label(), Some("85 % des Speicherplatzes belegt"));
        window.click(meter.clone(), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let settings = main.read(cx).settings_view().expect("the account settings are open");
        assert_eq!(settings.read(cx).page(), kastell_desktop::account_settings::AccountPage::Account);
    });
}

/// Errors and confirmations from any view end up as toasts in the window.
#[gpui_kit::test]
fn toasts_show_errors_and_confirmations(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    cx.update(|cx| {
        kastell_desktop::toast::success("Gespeichert.", cx);
        let error = kastell_core::Error::SecondFactorRequired;
        kastell_desktop::toast::failed("error-generic", &error, cx);
        // The same error twice is shown once.
        kastell_desktop::toast::failed("error-generic", &error, cx);
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        let notes = window.notifications(cx);
        assert_eq!(notes.len(), 2);
    })
    .unwrap();
    cx.update(|cx| {
        let text = kastell_desktop::toast::error_text(&kastell_core::Error::SecondFactorRequired, cx);
        assert!(text.contains("App-Passwort"), "{text}");
    });
}

/// A state over a database file, and a second connection to it to break
/// something there.
pub(crate) fn breakable_state(
    accounts: &[kastell_core::account::Account],
) -> (tempfile::TempDir, AppState, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kastell.db");
    let store = kastell_core::store::Store::open(&path).unwrap();
    for account in accounts {
        store.save_account(account).unwrap();
    }
    let connection = rusqlite::Connection::open(&path).unwrap();
    (dir, AppState::with_store(store), connection)
}

/// One broken account is reported, and the others work as usual.
#[gpui_kit::test]
fn a_broken_account_does_not_hide_the_others(cx: &mut TestAppContext) {
    let (good, broken) = (offline_imap_account(), offline_gmail_account());
    let (_dir, state, database) = breakable_state(&[good.clone(), broken.clone()]);
    database.execute("UPDATE accounts SET data = '{}' WHERE id = ?1", [broken.id.to_string()]).unwrap();
    let (window, main) = open_main_window_with(cx, state);
    cx.update(|cx| {
        let shown: Vec<_> = main.read(cx).accounts().iter().map(|entry| entry.account.id).collect();
        assert_eq!(shown, [good.id]);
        cx.set_global(kastell_desktop::MainWindowHandle(Some((window.into(), main.downgrade()))));
    });
    // The other message says that the offline account cannot sign in.
    wait_until(cx, |cx| toast_count(cx, window) == 2);
    let left: i64 = database.query_row("SELECT count(*) FROM accounts", [], |row| row.get(0)).unwrap();
    assert_eq!(left, 2, "it is not deleted");
}

/// If the database cannot be read, the user hears about it instead of
/// seeing an empty list, and an account that could not be removed stays.
#[gpui_kit::test]
fn database_errors_are_shown(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let (_dir, state, database) = breakable_state(std::slice::from_ref(&account));
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    // The offline account cannot sign in.
    wait_until(cx, |cx| toast_count(cx, window) == 1);

    database.execute_batch("ALTER TABLE accounts RENAME TO elsewhere").unwrap();
    cx.update(|cx| main.update(cx, |main, cx| main.remove_account(account.id, cx)));
    assert_eq!(toast_count(cx, window), 2);
    cx.update(|cx| {
        assert_eq!(main.read(cx).accounts().len(), 1, "it was not removed, so it still shows");
        assert!(cx.global::<AppState>().sync.running().contains(&account.id), "and is kept in sync");
    });

    database.execute_batch("ALTER TABLE elsewhere RENAME TO accounts; DROP TABLE contacts").unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_contacts(window, cx));
    })
    .unwrap();
    assert!(toast_count(cx, window) > 2);
}

/// What Kastell refuses and what goes wrong at the server or on the disk
/// comes in words the user can act on, without technical terms.
#[gpui_kit::test]
fn errors_say_what_to_do(cx: &mut TestAppContext) {
    use kastell_core::{Error, NotAllowed};
    open_main_window(cx);
    let database = |code| Error::Database(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None));
    let jmap = |kind: &str, description: &str| Error::Jmap { kind: kind.into(), description: description.into() };
    let status = |status| Error::HttpStatus { status, url: "https://mail.example.org/jmap".into() };
    let cases = [
        (Error::NotAllowed(NotAllowed::OwnAppPassword), "App-Passwort"),
        (Error::NotAllowed(NotAllowed::SystemFolder), "Posteingang"),
        (Error::NotAllowed(NotAllowed::HasSubfolders), "Unterordner"),
        (Error::NotAllowed(NotAllowed::OwnAddress), "eigene Adresse"),
        (Error::NotAllowed(NotAllowed::ForeignFolder), "jemand anderem"),
        (Error::NotAllowed(NotAllowed::NoWritableCalendar), "keinen Kalender"),
        (Error::NotAllowed(NotAllowed::NoWritableAddressBook), "kein Adressbuch"),
        (Error::NotAllowed(NotAllowed::NotInvited), "Einladung"),
        (jmap("forbidden", "read only"), "Der Server erlaubt das nicht. read only"),
        (jmap("mailboxHasChild", ""), "Unterordner"),
        (status(403), "Der Server erlaubt das nicht."),
        (status(429), "zu viele Anfragen"),
        (status(503), "(Fehler 503)"),
        (Error::Io(std::io::ErrorKind::StorageFull.into()), "Speicherplatz"),
        (database(rusqlite::ffi::SQLITE_FULL), "Speicherplatz"),
        (database(rusqlite::ffi::SQLITE_BUSY), "anderes Programm"),
        (database(rusqlite::ffi::SQLITE_CORRUPT), "beschädigt"),
    ];
    cx.update(|cx| {
        for (error, expected) in cases {
            let text = kastell_desktop::toast::error_text(&error, cx);
            assert!(text.contains(expected), "{error:?}: {text}");
            assert!(!text.contains("example.org") && !text.contains("not allowed"), "{text}");
        }
    });
}

/// The settings let the user turn on the detailed log and find the files.
#[gpui_kit::test]
fn log_settings_on_the_about_page(cx: &mut TestAppContext) {
    use kastell_desktop::main_window::SettingsPage;
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::About, window, cx));
        window.render_frame(cx);
        assert!(window.find("log-folder").label().unwrap().starts_with("Ordner: "));
        assert!(window.find("log-open-folder").visible());
        assert!(!kastell_desktop::logging::verbose(cx));
        window.click("log-verbose", cx);
        assert!(kastell_desktop::logging::verbose(cx));
    })
    .unwrap();
}

/// With a tray icon, closing the window asks first. "Abbrechen" keeps the
/// window; a remembered answer is not asked again.
#[gpui_kit::test]
fn closing_the_window_asks_and_remembers(cx: &mut TestAppContext) {
    use kastell_desktop::closing::{self, CloseBehavior};
    let (window, main) = open_main_window(cx);
    cx.update(|cx| cx.set_global(closing::RunsInTray));
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close(), "the window waits for the answer");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let dialog = window.find("close-dialog");
        assert_eq!(dialog.role(), Some(Role::Dialog));
        assert_eq!(dialog.label(), Some("Kastell schließen?"));
        window.click("close-cancel", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(cx.update(|cx| main.read(cx).close_prompt.is_none()));
    assert_eq!(cx.update(|cx| closing::close_behavior(cx)), CloseBehavior::Ask);

    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("close-remember", cx);
        window.render_frame(cx);
        window.click("close-tray", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| closing::close_behavior(cx)), CloseBehavior::Tray);
    assert!(cx.update(|cx| cx.windows().is_empty()), "the window went to the tray");
}

/// The settings page changes what closing does; without a tray icon the
/// window simply closes.
#[gpui_kit::test]
fn close_behavior_is_chosen_in_the_settings(cx: &mut TestAppContext) {
    use kastell_desktop::closing::{self, CloseBehavior};
    use kastell_desktop::main_window::SettingsPage;
    let (window, main) = open_main_window(cx);
    cx.update(|cx| cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell"));
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Window, window, cx));
        window.render_frame(cx);
        assert!(window.find("window-settings-page").visible());
        assert_eq!(window.find("close-option-ask").selected(), Some(true));
        window.click("close-option-quit", cx);
        window.render_frame(cx);
        assert_eq!(window.find("close-option-quit").selected(), Some(true));
        window.click("notify-test", cx);
    })
    .unwrap();
    assert_eq!(cx.update(|cx| closing::close_behavior(cx)), CloseBehavior::Quit);
    cx.run_until_parked();
    assert!(cx.shown_system_notifications().iter().any(|n| n.tag.as_ref() == kastell_desktop::notifications::TEST_TAG));
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(visual.simulate_close(), "no tray: closing quits as before");
}

/// The settings change the language at once and remember it. The system's
/// language is the default.
#[gpui_kit::test]
fn the_language_is_chosen_in_the_settings(cx: &mut TestAppContext) {
    use kastell_desktop::language_settings::{self, LanguageChoice, LanguageSettings};
    use kastell_desktop::main_window::SettingsPage;
    use kastell_desktop::settings_file::SettingsFile;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    without_motion(cx);
    let (window, main) = open_main_window(cx);
    cx.update(|cx| cx.set_global(SettingsFile::open(path.clone())));
    cx.update_window(window.into(), |_, window, cx| {
        window.click("nav-settings", cx);
        window.render_frame(cx);
        window.click("settings-nav-language", cx);
        window.render_frame(cx);
        assert_eq!(main.read(cx).settings_page(), Some(SettingsPage::Language));
        assert_eq!(window.find("language-page").label(), Some("Sprache"));
        assert_eq!(window.find("language-option-system").selected(), Some(true));
        assert_eq!(window.find("language-option-en").label(), Some("English"));
        window.click("language-option-en", cx);
        window.render_frame(cx);
        assert_eq!(window.find("language-page").label(), Some("Language"));
        assert_eq!(window.find("settings-nav").label(), Some("Settings"));
        assert_eq!(window.find("language-option-en").selected(), Some(true));
        assert_eq!(window.find("language-option-system").selected(), Some(false));
        assert_eq!(window.find("language-option-de").label(), Some("Deutsch"), "everyone finds their own language");
    })
    .unwrap();
    assert_eq!(SettingsFile::open(path.clone()).load::<LanguageSettings>().choice.as_str(), "en");

    // The next start speaks it from the beginning.
    cx.update(|cx| {
        cx.set_global(I18n::new("de"));
        language_settings::init(&SettingsFile::open(path.clone()), cx);
        assert_eq!(cx.global::<I18n>().language(), "en");
        language_settings::set_language(LanguageChoice::System, cx);
        assert_eq!(cx.global::<I18n>().language(), I18n::from_system().language());
        assert_eq!(SettingsFile::open(path).load::<LanguageSettings>().choice, LanguageChoice::System);
    });
}

/// A choice that cannot be saved still applies, and the user hears that it
/// will not last.
#[gpui_kit::test]
fn says_when_the_language_is_not_saved(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    use kastell_desktop::language_settings::{self, LanguageChoice};
    use kastell_desktop::settings_file::SettingsFile;
    let dir = tempfile::tempdir().unwrap();
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    cx.update(|cx| {
        // A folder is in the way of the file.
        cx.set_global(SettingsFile::open(dir.path().to_path_buf()));
        language_settings::set_language(LanguageChoice::parse("en"), cx);
        assert_eq!(cx.global::<I18n>().language(), "en");
    });
    cx.run_until_parked();
    let notes = cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap();
    assert_eq!(notes, 1);
}

/// Views that stay open behind the settings change their language too, and
/// keep what the user is writing in them.
#[gpui_kit::test]
fn open_views_follow_the_language_and_keep_their_input(cx: &mut TestAppContext) {
    use kastell_desktop::language_settings::{self, LanguageChoice};
    use kastell_desktop::main_window::SettingsPage;
    let Some((state, _account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    let choose = |id: &str, cx: &mut TestAppContext| {
        let choice = LanguageChoice::parse(id);
        cx.update(|cx| language_settings::set_language(choice, cx));
        cx.run_until_parked();
    };
    let placeholder = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find(id).placeholder().map(str::to_owned)
        })
        .unwrap()
    };
    let (de, en) = (I18n::new("de"), I18n::new("en"));
    choose("de", cx);
    assert_eq!(placeholder("search", cx), Some(de.t("search-placeholder")));
    cx.update_window(window.into(), |_, window, cx| window.click("nav-calendar", cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).calendar_view().is_some_and(|v| !v.read(cx).is_loading())));
    cx.update_window(window.into(), |_, window, cx| {
        let calendar = main.read(cx).calendar_view().unwrap().clone();
        calendar.update(cx, |view, cx| view.new_event(window, cx));
        window.render_frame(cx);
        window.click("calendar-title", cx);
        window.input("Zahnarzt", cx);
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Language, window, cx));
        window.render_frame(cx);
        window.click("language-option-en", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.click("nav-calendar", cx);
        window.render_frame(cx);
        assert_eq!(window.find("calendar-title").label(), Some(en.t("calendar-event-title").as_str()));
        assert_eq!(window.find("calendar-title").value(), Some("Zahnarzt"), "the open event is still there");
        window.click("nav-mail", cx);
    })
    .unwrap();
    assert_eq!(placeholder("search", cx), Some(en.t("search-placeholder")));
}

/// The file storage: the rail shows it for accounts whose server has one;
/// folders are created, opened, renamed and deleted, files uploaded (with
/// a question when the name is taken), and the server search finds them.
#[gpui_kit::test]
fn keeps_files_on_the_server(cx: &mut TestAppContext) {
    use kastell_desktop::files_view::{Dialog, FilesView};
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).has_files(account.id)));
    let view = |main: &Entity<MainWindow>, cx: &gpui_kit::App| -> Entity<FilesView> {
        main.read(cx).files_view().cloned().expect("the files view is open")
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-files", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !view(&main, cx).read(cx).is_loading()));
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let folder_name = format!("UI {tag}");

    // A new folder.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("files-new-folder", cx);
        window.render_frame(cx);
        let input = view(&main, cx).read(cx).dialog_input().cloned().unwrap();
        input.update(cx, |input, cx| input.set_value(folder_name.clone(), window, cx));
        window.click("files-dialog-confirm", cx);
    })
    .unwrap();
    let folder = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).files().iter().find(|f| f.name == folder_name).map(|f| f.id.clone()))
    };
    wait_until(cx, |cx| folder(cx).is_some());
    let folder_id = folder(cx).unwrap();

    // Opened with a double click; empty.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = gpui_kit::SharedString::from(format!("file-row-{folder_id}"));
        window.click(row.clone(), cx);
        window.render_frame(cx);
        view(&main, cx).update(cx, |view, cx| view.open(&folder_id, cx));
        window.render_frame(cx);
        assert_eq!(view(&main, cx).read(cx).folder(), Some(folder_id.as_str()));
        assert!(window.find("files-empty").label().unwrap().contains("leer"));
    })
    .unwrap();

    // Upload, then the same name again: asked, both kept.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.txt");
    std::fs::write(&path, format!("Gesucht {tag}")).unwrap();
    let in_folder = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).listed().into_iter().map(|f| f.name).collect::<Vec<_>>())
    };
    cx.update(|cx| view(&main, cx).update(cx, |view, cx| view.upload(vec![path.clone()], cx)));
    wait_until(cx, |cx| in_folder(cx) == ["plan.txt"]);
    cx.update(|cx| view(&main, cx).update(cx, |view, cx| view.upload(vec![path.clone()], cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(matches!(view(&main, cx).read(cx).dialog(), Some(Dialog::Clash { .. })));
        assert!(window.find("files-dialog").label().unwrap().contains("plan.txt"));
        window.click("files-clash-keep", cx);
    })
    .unwrap();
    wait_until(cx, |cx| in_folder(cx).len() == 2);

    // Rename the second.
    let second = cx.update(|cx| {
        view(&main, cx).read(cx).listed().into_iter().find(|f| f.name != "plan.txt").map(|f| f.id).unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("file-row-{second}")), cx);
        window.render_frame(cx);
        assert!(window.try_find("files-actions").is_some());
        window.click("files-rename", cx);
        window.render_frame(cx);
        let input = view(&main, cx).read(cx).dialog_input().cloned().unwrap();
        input.update(cx, |input, cx| input.set_value("kopie.txt", window, cx));
        window.click("files-dialog-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        let mut names = in_folder(cx);
        names.sort();
        names == ["kopie.txt", "plan.txt"]
    });

    // The server finds the content.
    let found = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).results().is_some_and(|r| r.iter().any(|f| f.name == "plan.txt")))
    };
    for _ in 0..20 {
        cx.update(|cx| view(&main, cx).update(cx, |view, cx| view.search(&tag, cx)));
        wait_until(cx, |cx| cx.update(|cx| !view(&main, cx).read(cx).is_loading()));
        if found(cx) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(found(cx), "the search finds the file by its content");

    // Back to the top, delete the folder with what is in it.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("files-crumb-top", cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("file-row-{folder_id}")), cx);
        window.render_frame(cx);
        window.click("files-delete", cx);
        window.render_frame(cx);
        assert!(window.find("files-dialog").label().unwrap().contains("mit allem darin"));
        window.click("files-dialog-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| folder(cx).is_none());
}

/// A message that Kastell held back for "Undo send", due in `secs`.
fn held_message(account: &kastell_core::account::Account, secs: i64) -> kastell_core::store::OutboxEntry {
    kastell_core::store::OutboxEntry {
        id: format!("held:{secs}"),
        account: account.id,
        subject: "Rechnung".into(),
        message: kastell_core::backend::HeldMessage { copy: "copy".into(), envelope: "{}".into(), raw: Some(vec![]) },
        send_at: jiff::Timestamp::now().as_millisecond() + secs * 1000,
        attempts: 0,
    }
}

/// A message that could not be sent after the undo time is not only a line
/// in the log: the window says so, or the system while there is no window.
#[gpui_kit::test]
fn a_message_that_was_not_sent_is_announced(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    let account = offline_gmail_account();
    let state = || {
        AppState::in_memory_with_store(|store| {
            store.save_account(&account).unwrap();
            store.add_to_outbox(&held_message(&account, 0)).unwrap();
        })
    };
    let in_window = state();
    let (window, _) = open_main_window_with(cx, in_window.clone());
    wait_until(cx, |cx| {
        cx.run_until_parked();
        !in_window.core.outbox().is_busy()
            && cx.update_window(window.into(), |_, window, cx| !window.notifications(cx).is_empty()).unwrap()
    });
    wait_until(cx, |cx| {
        cx.run_until_parked();
        in_window.core.outbox().take_undelivered().unwrap().is_empty()
    });

    // As when Kastell goes into the tray: an open window would show the
    // message itself.
    cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    let in_tray = state();
    cx.update(|cx| {
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
        cx.set_global(in_tray);
        kastell_desktop::background::start(cx);
    });
    wait_until(cx, |cx| {
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        shown.iter().any(|n| {
            n.title.as_ref() == "Nachricht nicht gesendet" && n.body.starts_with("„Rechnung“ wurde nicht gesendet")
        })
    });
    cx.update(kastell_desktop::background::stop);
}

/// Without a tray icon, closing the window ends Kastell: messages still in
/// their undo time go out first.
#[gpui_kit::test]
fn closing_waits_for_held_messages(cx: &mut TestAppContext) {
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.add_to_outbox(&held_message(&account, 600)).unwrap();
    });
    let (window, _) = open_main_window_with(cx, state.clone());
    assert!(state.core.outbox().is_busy());
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close(), "Kastell still has something to do");
    wait_until(cx, |_| !state.core.outbox().is_busy());
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    assert!(visual.simulate_close());
}

/// When the database does not open, a window says why. After an update was
/// undone, it leads to the newest version.
#[gpui_kit::test]
fn says_why_kastell_cannot_start(cx: &mut TestAppContext) {
    use kastell_core::Error;
    use kastell_desktop::startup_error::StartupError;
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
    });
    let mut open = |error: Error| {
        let window = cx.open_window(size(px(520.), px(260.)), |window: &mut Window, cx: &mut Context<Root>| {
            let view = cx.new(|cx| StartupError::new(&error, window, cx));
            Root::new(view, window, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("startup-error-quit").visible());
            let text = window.find("startup-error").label().unwrap().to_owned();
            (text, window.try_find("startup-error-download").is_some())
        })
        .unwrap()
    };
    let (text, download) = open(Error::DatabaseTooNew { found: 99, known: 16 });
    assert!(text.contains("neueren Version von Kastell") && download, "{text}");
    let (text, download) = open(Error::Io(std::io::Error::other("disk on fire")));
    assert!(text.contains("disk on fire") && !download, "{text}");
    // It uses the text size chosen in the settings as well.
    cx.update(|cx| {
        use gpui_kit::component::ActiveTheme;
        use kastell_desktop::text_size::{TextSize, TextSizeSetting};
        assert_eq!(cx.theme().font_size, px(14.));
        cx.set_global(TextSizeSetting { size: TextSize::Large });
    });
    let window = cx.open_window(size(px(650.), px(325.)), |window: &mut Window, cx: &mut Context<Root>| {
        let error = Error::Io(std::io::Error::other("disk on fire"));
        let view = cx.new(|cx| StartupError::new(&error, window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::component::ActiveTheme;
        window.render_frame(cx);
        assert_eq!(cx.theme().font_size, px(17.5));
        assert!(window.find("startup-error-quit").visible());
    })
    .unwrap();
}

/// The settings change the text size at once and remember it. Rows and
/// buttons grow with the text, whatever theme is picked afterwards.
#[gpui_kit::test]
fn the_text_size_is_chosen_in_the_settings(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;
    use kastell_desktop::settings_file::SettingsFile;
    use kastell_desktop::text_size::{TextSize, TextSizeSetting, text_size};
    use kastell_desktop::{theme, themes};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    cx.update(|cx| {
        cx.set_global(themes::ThemeLibrary::load(dir.path().join("themes"), &SettingsFile::open(path.clone())));
    });
    let (window, _) = open_main_window_sized(cx, AppState::in_memory(), size(px(1600.), px(900.)));
    cx.update(|cx| cx.set_global(SettingsFile::open(path.clone())));
    let font_size = |cx: &mut TestAppContext| cx.update(|cx| cx.theme().font_size);
    let choose = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).selected(), Some(true), "{id}");
        })
        .unwrap();
    };
    let heights = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            ["settings-nav-appearance", "nav-settings", "text-size-options"]
                .map(|id| f32::from(window.find(id).bounds().size.height))
        })
        .unwrap()
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        assert_eq!(window.find("text-size-options").label(), Some("Schriftgröße"));
        assert_eq!(window.find("text-size-large").label(), Some("Groß"));
        assert_eq!(window.find("text-size-medium").selected(), Some(true), "the size of the theme is the default");
    })
    .unwrap();
    assert_eq!(font_size(cx), px(14.));
    let medium = heights(cx);

    choose("text-size-large", cx);
    assert_eq!(font_size(cx), px(17.5));
    for (large, medium) in heights(cx).into_iter().zip(medium) {
        assert!(large > medium * 1.15, "{large} is not much more than {medium}");
    }
    assert_eq!(SettingsFile::open(path.clone()).load::<TextSizeSetting>().size, TextSize::Large);

    // It holds in both modes, and for themes with a font size of their own
    // or none, in any order.
    let sizes = r##"{"name": "Sizes", "themes": [
        {"name": "Big", "mode": "light", "font.size": 16, "colors": {}},
        {"name": "Silent", "mode": "light", "colors": {}}
    ]}"##;
    let ids = cx.update(|cx| cx.global_mut::<themes::ThemeLibrary>().import(sizes).unwrap());
    let pick = |id: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| theme::pick_theme(id, window, cx).unwrap()).unwrap();
        font_size(cx)
    };
    choose("appearance-option-dark", cx);
    assert_eq!(font_size(cx), px(17.5));
    choose("appearance-option-light", cx);
    assert_eq!(font_size(cx), px(17.5));
    assert_eq!(pick(&ids[0], cx), px(20.));
    let silent = pick(&ids[1], cx);
    assert_eq!(pick(&ids[1], cx), silent, "the size does not grow each time");
    assert_eq!(pick("kastell-light", cx), px(17.5));

    choose("text-size-small", cx);
    assert_eq!(font_size(cx), px(14.) * 0.9);
    choose("text-size-medium", cx);
    assert_eq!(font_size(cx), px(14.));
    assert_eq!(heights(cx), medium, "medium is as before");
    assert_eq!(cx.update(|cx| text_size(cx)), TextSize::Medium);
}

/// Column widths are remembered as they are at the medium size, so that they
/// stay in proportion when the text size changes.
#[gpui_kit::test]
fn columns_keep_their_proportion_with_large_text(cx: &mut TestAppContext) {
    use gpui_kit::point;
    use kastell_desktop::layout::{PaneWidths, SIDEBAR_DEFAULT};
    use kastell_desktop::text_size::{TextSize, set_text_size};
    let (window, _) = open_main_window_sized(cx, AppState::in_memory(), size(px(1800.), px(1000.)));
    let button = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.within("new-button").find("popup").bounds()
        })
        .unwrap()
    };
    let resize = |size: TextSize, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| set_text_size(size, window, cx)).unwrap();
    };
    let medium = button(cx).right();
    resize(TextSize::Large, cx);
    let large = button(cx);
    assert!((large.right() - medium * 1.25).abs() < px(3.), "{:?} for {medium:?}", large.right());
    cx.update_window(window.into(), |_, window, cx| {
        let edge = point(large.right() + px(12.5), large.center().y);
        window.drag(edge, point(edge.x + px(50.), edge.y), cx);
        window.render_frame(cx);
    })
    .unwrap();
    let grown = button(cx).right() - large.right();
    assert!(grown > px(46.) && grown < px(54.), "the edge follows the pointer: {grown:?}");
    let saved = cx.update(|cx| cx.global::<PaneWidths>().sidebar) - SIDEBAR_DEFAULT;
    assert!(saved > px(36.) && saved < px(44.), "saved as {saved:?} more");
}
