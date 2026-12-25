//! Adding, changing, switching and removing accounts.

use super::setting_saved::{notice, says};
use super::*;

#[gpui_kit::test]
fn first_start_shows_welcome_and_add_account(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("empty-state").visible());
        let logo = window.find("welcome-logo");
        assert!(logo.visible());
        assert_eq!(logo.role(), Some(Role::Image));
        assert_eq!(logo.label(), Some("Kastell"));
        window.click("add-first-account", cx);
        let dialog = window.find("add-account");
        assert_eq!(dialog.role(), Some(Role::Dialog));
        assert_eq!(dialog.label(), Some("Konto hinzufügen"));
    })
    .unwrap();
    cx.update(|cx| assert!(main.read(cx).is_adding_account()));
}

#[gpui_kit::test]
fn invalid_email_shows_translated_error(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        window.click("add-account-button", cx);
        window.click("email", cx);
        window.input("kein-at-zeichen", cx);
        window.click("continue", cx);
        let error = window.find("error");
        assert_eq!(error.role(), Some(Role::Alert));
        assert_eq!(error.label(), Some("Das ist keine gültige E-Mail-Adresse."));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cancel_closes_the_dialog(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("add-account-button").is_none(), "accounts are added in the settings");
        window.click("nav-settings", cx);
        window.render_frame(cx);
        window.click("add-account-button", cx);
        window.click("cancel", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("add-account").is_none());
        assert!(window.find("settings-nav").visible());
    })
    .unwrap();
    cx.update(|cx| assert!(!main.read(cx).is_adding_account()));
}

/// Clicks in the dialog and beside it stay there: neither the button that
/// lies under the dialog nor the navigation around it is pressed.
#[gpui_kit::test]
fn clicks_do_not_reach_what_lies_below_the_dialog(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let opened = cx.update(|cx| main.read(cx).add_account_view().unwrap().entity_id());
    cx.update_window(window.into(), |_, window, cx| {
        let below = window.find("add-first-account").bounds().center();
        assert!(window.find("add-account").bounds().contains(&below), "the button lies under the dialog");
        window.click("add-first-account", cx);
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let main = main.read(cx);
        assert_eq!(main.add_account_view().map(|view| view.entity_id()), Some(opened), "the dialog was not reopened");
        assert_eq!(main.settings_page(), None, "the settings stay closed");
    });
}

#[gpui_kit::test]
fn the_dialog_offers_kinds_of_account(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-kinds").role(), Some(Role::RadioGroup));
        assert_eq!(window.find("account-kind-automatic").selected(), Some(true));
        window.click("account-kind-microsoft", cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-kind-microsoft").selected(), Some(true));
        window.click("account-kind-imap", cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-kind-imap").selected(), Some(true));
    })
    .unwrap();
    cx.update(|cx| {
        let kind = main.read(cx).add_account_view().unwrap().read(cx).flow().kind();
        assert_eq!(kind, kastell_desktop::flow::AccountKind::Imap);
    });
}

/// An Outlook.com address goes straight to "Sign in with Microsoft". The
/// sign-in itself needs a browser and a real Microsoft account (the core
/// tests run it against a stand-in for Graph); a build without Kastell's
/// app registration says so.
#[gpui_kit::test]
fn microsoft_addresses_sign_in_with_microsoft(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.click("email", cx);
        window.input("ada@outlook.com", cx);
        window.click("continue", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("microsoft-sign-in").is_some()
        })
        .unwrap()
    });
    if kastell_core::microsoft::MicrosoftOAuth::configured().is_some() {
        return;
    }
    cx.update_window(window.into(), |_, window, cx| {
        window.click("microsoft-sign-in", cx);
        window.render_frame(cx);
        let error = window.find("error");
        assert_eq!(error.role(), Some(Role::Alert));
        assert!(error.label().unwrap().contains("ohne Microsoft-Anmeldung"));
        assert_ne!(window.find("back").disabled(), Some(true), "back to the address");
    })
    .unwrap();
}

/// Enters an address in the dialog and waits until `field` is asked for.
fn enter_address(cx: &mut TestAppContext, window: WindowHandle<Root>, address: &str, field: &'static str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.click("email", cx);
        window.input(address, cx);
        window.click("continue", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(field).is_some()
        })
        .unwrap()
    });
}

/// GMX keeps IMAP off until it is allowed in the web mail. The dialog says
/// so before the sign-in and, instead of "check your password", after a
/// refused one. The sign-in itself is played, because it needs GMX.
#[gpui_kit::test]
fn the_dialog_says_what_the_provider_needs(cx: &mut TestAppContext) {
    use kastell_core::Error;
    let (window, main) = open_main_window(cx);
    enter_address(cx, window, "ada@gmx.de", "password");
    cx.update_window(window.into(), |_, window, cx| {
        let hint = window.find("provider-hint");
        assert_eq!(hint.role(), Some(Role::Note));
        assert!(hint.label().unwrap().starts_with("GMX lässt Mailprogramme erst zu"));
        assert!(window.try_find("error").is_none());
        assert_eq!(window.find("provider-help").label(), Some("Hilfeseite öffnen (GMX)"));
        window.click("provider-help", cx);
    })
    .unwrap();
    assert_eq!(cx.opened_url().as_deref(), Some("https://hilfe.gmx.net/pop-imap/einschalten.html"));

    let view = cx.update(|cx| main.read(cx).add_account_view().unwrap().clone());
    let answer = |cx: &mut TestAppContext, error: Error| {
        view.update(cx, |view, cx| {
            view.flow_mut().start_password_sign_in().unwrap();
            view.flow_mut().sign_in_finished(Err(error));
            cx.notify();
        });
        cx.run_until_parked();
    };
    answer(cx, Error::Unauthorized);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let hint = window.find("provider-hint");
        assert_eq!(hint.role(), Some(Role::Alert));
        let label = hint.label().unwrap();
        assert!(label.starts_with("Anmeldung bei GMX abgelehnt.") && label.contains("POP3/IMAP"), "{label}");
        assert!(window.try_find("error").is_none(), "said once");
        assert!(window.find("provider-help").visible());
        assert!(window.find("sign-in").visible(), "it can be tried again");
    })
    .unwrap();

    // Being offline is not GMX's doing: the error stands on its own.
    answer(cx, Error::Io(std::io::Error::other("offline")));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("provider-hint").role(), Some(Role::Note));
        assert!(window.find("error").label().unwrap().contains("offline"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_dialog_explains_providers_without_a_server(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    enter_address(cx, window, "ada@tuta.com", "server");
    cx.update_window(window.into(), |_, window, _| {
        assert!(window.find("provider-hint").label().unwrap().starts_with("Tuta lässt"));
        assert!(window.try_find("error").is_none(), "no second message that nothing was found");
    })
    .unwrap();
}

/// Adds an account through the dialog against a real Stalwart server.
/// Runs only when `KASTELL_TEST_JMAP_URL` is set (see scripts/stalwart-test-server.sh).
#[gpui_kit::test]
fn adds_a_stalwart_account_through_the_dialog(cx: &mut TestAppContext) {
    let (Ok(url), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_JMAP_URL"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return;
    };
    let host = url::Url::parse(&url).unwrap().host_str().unwrap().to_owned();
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let (window, main) = open_main_window_with(cx, state);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.click("email", cx);
        window.input(&email, cx);
        window.click("continue", cx);
    })
    .unwrap();

    // The test domain has no DNS records, so Kastell asks for the server.
    let server_field_shown = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("server").is_some()
        })
        .unwrap()
    };
    wait_until(cx, server_field_shown);
    cx.update_window(window.into(), |_, window, cx| {
        window.click("server", cx);
        window.input(&host, cx);
        window.click("check-server", cx);
    })
    .unwrap();

    // Stalwart offers OAuth, which comes first. Choose the password instead.
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("oauth").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("use-password", cx);
        window.render_frame(cx);
        assert_eq!(window.find("username").value(), Some(email.as_str()), "username is pre-filled");
        window.click("password", cx);
        window.input(&password, cx);
        window.click("sign-in", cx);
    })
    .unwrap();
    finish_summary(cx, window);

    wait_until(cx, |cx| cx.update(|cx| !main.read(cx).accounts().is_empty()));
    cx.update(|cx| {
        let main = main.read(cx);
        assert!(!main.is_adding_account());
        assert_eq!(main.accounts()[0].account.sync.poll_minutes, 5);
        let entry = &main.accounts()[0];
        assert_eq!(entry.account.email.to_string(), email);
        assert!(entry.mailboxes.iter().any(|m| m.role == Some(kastell_core::model::MailboxRole::Inbox)));
    });
}

/// Adds an IMAP account with the servers typed in by hand, as for a
/// provider that Kastell cannot find on its own.
#[gpui_kit::test]
fn adds_an_imap_account_by_hand(cx: &mut TestAppContext) {
    let (Ok(imap), Ok(smtp), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_IMAP"),
        std::env::var("KASTELL_TEST_SMTP"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_IMAP not set, skipping");
        return;
    };
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.click("email", cx);
        window.input(&email, cx);
        window.click("continue", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("enter-imap").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("enter-imap", cx);
        window.render_frame(cx);
        let (imap_host, imap_port) = imap.rsplit_once(':').unwrap_or((&imap, ""));
        let (smtp_host, smtp_port) = smtp.rsplit_once(':').unwrap_or((&smtp, ""));
        window.click("imap", cx);
        window.input(imap_host, cx);
        window.click("imap-port", cx);
        window.input(imap_port, cx);
        window.click("smtp", cx);
        window.input(smtp_host, cx);
        window.click("smtp-port", cx);
        window.input(smtp_port, cx);
        window.click("use-imap", cx);
        window.render_frame(cx);
        assert_eq!(window.find("username").value(), Some(email.as_str()), "username is pre-filled");
        window.click("password", cx);
        window.input(&password, cx);
        window.click("sign-in", cx);
    })
    .unwrap();
    finish_summary(cx, window);

    wait_until(cx, |cx| cx.update(|cx| !main.read(cx).accounts().is_empty()));
    cx.update(|cx| {
        let entry = &main.read(cx).accounts()[0];
        assert!(!entry.account.is_jmap(), "an IMAP account");
        assert!(entry.mailboxes.iter().any(|m| m.role == Some(kastell_core::model::MailboxRole::Inbox)));
    });
}

/// Adds a sender address with a signature in the account settings, then
/// deletes it again and removes the account from Kastell.
#[gpui_kit::test]
fn edits_identities_and_removes_the_account(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, &account, "identities", cx);
    })
    .unwrap();
    let settings_ready =
        |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).settings_view().is_some_and(|v| !v.read(cx).is_busy()));
    wait_until(cx, settings_ready);
    let before = cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).identities().len());
    assert!(before >= 1);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("account-settings").label(),
            Some(format!("Einstellungen für {}", account.email).as_str())
        );
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-5000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click("new-identity-email", cx);
        window.input(&account.email.to_string(), cx);
        window.click("add-identity", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = main.read(cx).settings_view().unwrap().read(cx);
            !view.is_busy() && view.identities().len() == before + 1
        })
    });

    let new = before; // index of the added identity
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-5000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("identity-reply-to-{new}")), cx);
        window.input("Team <team@kastell.test>", cx);
        window.click(gpui_kit::SharedString::from(format!("identity-signature-{new}")), cx);
        window.input(&format!("Gruß {tag}"), cx);
        window.click(gpui_kit::SharedString::from(format!("identity-save-{new}")), cx);
    })
    .unwrap();
    wait_until(cx, settings_ready);
    let identity_id = cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).identities()[new].id.clone());
    let core = state.core.clone();
    let server_identities = {
        let account = account.clone();
        move || {
            let (core, account) = (core.clone(), account.clone());
            futures_block_on(state.run(async move { core.identities(&account).await.unwrap() }))
        }
    };
    let saved = server_identities().into_iter().find(|i| i.id == identity_id).expect("identity on the server");
    assert_eq!(saved.text_signature.as_deref(), Some(format!("Gruß {tag}").as_str()));
    let reply_to = saved.reply_to.unwrap_or_default();
    assert_eq!(reply_to.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(), ["team@kastell.test"]);

    cx.update_window(window.into(), |_, window, cx| {
        window.click(gpui_kit::SharedString::from(format!("identity-delete-{new}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).identities().len() == before));
    assert!(server_identities().iter().all(|i| i.id != identity_id));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-account", account.id)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-details").label(), Some("Kontodaten"));
        assert!(window.try_find("identities").is_none(), "one page at a time");
        window.render_frame(cx);
        window.click("remove-account", cx);
        window.render_frame(cx);
        window.click("remove-account-confirm", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("empty-state").visible(), "back to the welcome screen");
    })
    .unwrap();
    cx.update(|cx| assert!(main.read(cx).accounts().is_empty()));
}

/// The connection page shows the servers found when the account was
/// added and saves changes, after a check or without one.
#[gpui_kit::test]
fn connection_settings_override_the_found_servers(cx: &mut TestAppContext) {
    use kastell_desktop::connection_settings::Status;
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    // Tall enough to show the whole page.
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1100.), px(1600.)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, &account, "connection", cx);
        window.render_frame(cx);
        assert!(
            window.try_find(gpui_kit::SharedString::from(format!("settings-nav-{}-filters", account.id))).is_none(),
            "Gmail has no Sieve"
        );
        assert_eq!(window.find("connection-imap").value(), Some("127.0.0.1"));
        assert_eq!(window.find("connection-imap-port").value(), Some("9"));
        assert_eq!(window.find("connection-imap-security-tls").selected(), Some(true));
        assert_eq!(window.find("connection-poll-15").selected(), Some(true));
        window.click("connection-smtp-security-starttls", cx);
        window.click("connection-smtp-port", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
        window.input("587", cx);
        window.click("connection-poll-5", cx);
        window.click("connection-push", cx);
        window.click("connection-save", cx);
    })
    .unwrap();
    let view = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).connection_view().unwrap().clone())
    };
    let page = view(cx);
    // Kastell knows no password for this account: the check fails.
    wait_until(cx, |cx| cx.update(|cx| matches!(page.read(cx).status(), Status::Failed(_))));
    let sync = kastell_core::account::SyncSettings { push: false, poll_minutes: 5 };
    let only_sync = kastell_core::account::Account { sync, ..account.clone() };
    assert_eq!(state.core.accounts().unwrap()[0], only_sync, "the servers are not saved yet");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("connection-status").role(), Some(Role::Alert));
        window.click("connection-save-anyway", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| *page.read(cx).status() == Status::Idle));
    assert_eq!(notice(cx, window), says("Einstellungen gespeichert.", false));
    let saved = state.core.accounts().unwrap()[0].clone();
    let Some(kastell_core::account::ImapServers { smtp, .. }) = saved.imap_servers() else { panic!() };
    assert_eq!((smtp.port, smtp.security), (587, kastell_core::account::Security::StartTls));
    assert_eq!(saved.sync, sync);
    cx.update(|cx| assert_eq!(main.read(cx).accounts()[0].account.sync.poll_minutes, 5, "the window knows"));
}

/// A Gmail account offers to sign in to Google for its calendars and
/// contacts, on the account page of its settings.
#[gpui_kit::test]
fn gmail_accounts_offer_google_calendars_and_contacts(cx: &mut TestAppContext) {
    use kastell_core::google::GoogleOAuth;
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let (window, _) = open_main_window_with(cx, state);
    open_account_page(window, &account, cx);
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("google-dav").label(), Some("Google-Kalender und -Kontakte"));
        let status = window.find("google-dav-status").label().unwrap_or_default().to_owned();
        if GoogleOAuth::configured().is_some() {
            assert!(status.starts_with("Nicht verbunden"), "{status}");
        } else {
            assert_eq!(status, "Diese Version von Kastell hat keinen Zugang zu Google.");
        }
        assert!(window.find("google-dav-connect").visible());
        assert!(window.try_find("google-dav-disconnect").is_none());
    })
    .unwrap();
}

/// A Gmail account signed in to Google for calendars and contacts can be
/// disconnected again.
#[gpui_kit::test]
fn gmail_accounts_disconnect_google_calendars_and_contacts(cx: &mut TestAppContext) {
    use kastell_core::google::GoogleOAuth;
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    // As after the sign-in in the browser.
    let mut google = GoogleOAuth::new("test-client", None);
    let nowhere = url::Url::parse("https://127.0.0.1:9/").unwrap();
    google.revocation_endpoint = nowhere.join("revoke").unwrap();
    google.caldav = nowhere.join("caldav/").unwrap();
    google.carddav = nowhere.join("carddav/").unwrap();
    let tokens =
        kastell_core::oauth::Tokens { access_token: "at".into(), refresh_token: Some("rt".into()), expires_at: None };
    let account = state.core.finish_dav_sign_in(&account, google.access(&account), tokens).unwrap();

    let (window, main) = open_main_window_with(cx, state.clone());
    open_account_page(window, &account, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(
            window.find("google-dav-status").label(),
            Some("Verbunden. Kalender und Kontakte werden abgeglichen.")
        );
        window.click("google-dav-disconnect", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| main.read(cx).accounts().iter().any(|e| e.account.id == account.id && e.account.dav.is_none()))
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("google-dav-connect").visible());
        assert!(window.try_find("google-dav-error").is_none());
    })
    .unwrap();
    assert_eq!(notice(cx, window), says("Einstellungen gespeichert.", false));
    assert!(state.core.accounts().unwrap()[0].dav.is_none(), "saved without the sign-in");
}

/// An account with only calendars and contacts, on a server where nothing
/// listens: it has no folders in the mail sidebar, no mail settings, and
/// its connection page shows its two servers instead of a protocol choice.
#[gpui_kit::test]
fn calendar_and_contact_accounts_stay_out_of_mail(cx: &mut TestAppContext) {
    use kastell_core::account::{Account, AuthMethod, DavServers, EmailAddress, Server};
    let dav = Account::new(
        EmailAddress::parse("martin@example.org").unwrap(),
        Server::Dav(DavServers {
            calendars: Some(url::Url::parse("https://127.0.0.1:9/dav/").unwrap()),
            contacts: None,
        }),
        AuthMethod::Password { username: "martin".into() },
    );
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&dav));
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1200.)));
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), kastell_desktop::main_window::Section::Calendar, "nothing to read");
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-mail", cx);
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::SharedString::from(format!("account-{}", dav.id))).is_none());
        assert_eq!(window.find("compose-button").disabled(), Some(true), "no account to send from");
        show_account_page(window, &dav, "connection", cx);
        window.render_frame(cx);
        for page in ["identities", "security", "filters", "vacation", "encryption"] {
            let id = gpui_kit::SharedString::from(format!("settings-nav-{}-{page}", dav.id));
            assert!(window.try_find(id).is_none(), "no {page} page");
        }
        assert!(window.find("connection-dav-calendars").visible(), "the connection page");
        assert_eq!(window.find("connection-dav-calendars").value(), Some("https://127.0.0.1:9/dav/"));
        assert!(window.try_find("connection-protocol").is_none(), "no protocol to switch to");
        assert!(window.try_find("connection-push").is_none(), "CalDAV has no push");
    })
    .unwrap();
}

/// Adds an account with only calendars and contacts through "Advanced",
/// against the CalDAV and CardDAV of the Stalwart test server.
#[gpui_kit::test]
fn adds_a_calendar_and_contacts_account_through_the_dialog(cx: &mut TestAppContext) {
    let (Ok(url), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_JMAP_URL"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return;
    };
    let origin = url::Url::parse(&url).unwrap().origin().ascii_serialization();
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.render_frame(cx);
        assert!(window.try_find("account-kind-dav").is_none(), "folded away under Advanced");
        window.click("account-kinds-advanced", cx);
        window.render_frame(cx);
        window.click("account-kind-dav", cx);
        window.click("email", cx);
        window.input(&email, cx);
        window.click("continue", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("dav-calendars").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("dav-calendars", cx);
        window.input(&origin, cx);
        window.click("dav-contacts", cx);
        window.input(&origin, cx);
        assert_eq!(window.find("username").value(), Some(email.as_str()), "username is pre-filled");
        window.click("password", cx);
        window.input(&password, cx);
        window.click("sign-in", cx);
    })
    .unwrap();
    finish_summary(cx, window);

    wait_until(cx, |cx| cx.update(|cx| !main.read(cx).accounts().is_empty()));
    let account = cx.update(|cx| main.read(cx).accounts()[0].account.clone());
    assert!(!account.has_mail());
    assert_eq!(account.sync.poll_minutes, 5);
    cx.update(|cx| {
        assert_eq!(main.read(cx).section(), kastell_desktop::main_window::Section::Calendar);
    });
    let core = cx.update(|cx| cx.global::<AppState>().core.clone());
    wait_until(cx, |_| !core.cached_calendars(account.id).unwrap_or_default().is_empty());
}

/// Moves a JMAP account to IMAP on its connection page: the account stays,
/// its folders come again from IMAP.
#[gpui_kit::test]
fn switches_an_account_from_jmap_to_imap(cx: &mut TestAppContext) {
    use kastell_desktop::connection_settings::Status;
    let Some((state, account)) = stalwart_account() else { return };
    let (Ok(imap), Ok(smtp)) = (std::env::var("KASTELL_TEST_IMAP"), std::env::var("KASTELL_TEST_SMTP")) else {
        eprintln!("KASTELL_TEST_IMAP not set, skipping");
        return;
    };
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1100.), px(1600.)));
    wait_until(cx, |cx| cx.update(|cx| !main.read(cx).accounts()[0].mailboxes.is_empty()));
    let jmap_ids: Vec<String> =
        cx.update(|cx| main.read(cx).accounts()[0].mailboxes.iter().map(|m| m.id.clone()).collect());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, &account, "connection", cx);
        window.render_frame(cx);
        assert_eq!(window.find("connection-protocol-jmap").selected(), Some(true));
        window.click("connection-protocol-imap", cx);
        window.render_frame(cx);
        assert!(window.find("connection-switch-hint").visible(), "says what happens");
    })
    .unwrap();
    let page = cx.update(|cx| main.read(cx).settings_view().unwrap().read(cx).connection_view().unwrap().clone());
    // The test domain has no DNS: the search finds nothing to fill in.
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("connection-save").is_some_and(|button| button.disabled() != Some(true))
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        let (imap_host, imap_port) = imap.rsplit_once(':').unwrap();
        let (smtp_host, smtp_port) = smtp.rsplit_once(':').unwrap();
        for (field, value) in [
            ("connection-imap", imap_host),
            ("connection-imap-port", imap_port),
            ("connection-smtp", smtp_host),
            ("connection-smtp-port", smtp_port),
        ] {
            window.click(field, cx);
            window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
            window.input(value, cx);
        }
        window.click("connection-save", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| *page.read(cx).status() == Status::Idle));
    let text = notice(cx, window).expect("a notice").0;
    assert!(text.contains("neue Protokoll"), "{text}");
    let saved = state.core.accounts().unwrap()[0].clone();
    assert_eq!(saved.id, account.id);
    assert!(!saved.is_jmap(), "an IMAP account now");
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let mailboxes = &main.read(cx).accounts()[0].mailboxes;
            mailboxes.iter().any(|m| m.role == Some(kastell_core::model::MailboxRole::Inbox))
                && !mailboxes.iter().any(|m| jmap_ids.contains(&m.id))
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(gpui_kit::SharedString::from(format!("settings-nav-{}-filters", account.id))).is_some(),
            "filters over ManageSieve"
        );
    })
    .unwrap();
}

/// The settings menu lists the accounts under a heading of their own, all
/// folded away until the user opens one.
#[gpui_kit::test]
fn the_settings_menu_folds_and_unfolds_accounts(cx: &mut TestAppContext) {
    use kastell_desktop::account_settings::AccountPage;
    use kastell_desktop::main_window::SettingsPage;
    let accounts = [offline_gmail_account(), offline_imap_account()];
    let state = AppState::in_memory_with_accounts(&accounts);
    let (window, main) = open_main_window_with(cx, state);
    let id = |text: String| gpui_kit::SharedString::from(text);
    let header = |i: usize| id(format!("settings-account-{}", accounts[i].id));
    let page = |i: usize| id(format!("settings-nav-{}-connection", accounts[i].id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.render_frame(cx);
        assert!(window.find("appearance-page").visible(), "the settings open on a general page");
        for (i, label) in ["kastell.test@gmail.com, Gmail", "ada@example.org, IMAP"].into_iter().enumerate() {
            assert_eq!(window.find(header(i)).label(), Some(label), "says how it connects");
            assert!(window.try_find(page(i)).is_none(), "folded away at first");
        }

        window.click(header(0), cx);
        window.render_frame(cx);
        assert!(window.find(page(0)).visible());
        assert!(window.try_find(page(1)).is_none(), "each account folds on its own");
        assert!(window.find("appearance-page").visible(), "unfolding opens no page");

        window.click(page(0), cx);
        window.render_frame(cx);
        window.click(header(0), cx);
        window.render_frame(cx);
        assert!(window.try_find(page(0)).is_none());
        assert!(window.find("connection-imap").visible(), "folding keeps the open page");

        // A page reached from elsewhere, such as the storage bar.
        main.update(cx, |main, cx| {
            main.show_settings(SettingsPage::Account(accounts[1].id, AccountPage::Account), window, cx);
        });
        window.render_frame(cx);
        assert!(window.find(page(1)).visible(), "the menu shows where the page is");
    })
    .unwrap();
}

/// Accounts get a name of their own, which the sidebar shows at once. A
/// blank one goes back to the address.
#[gpui_kit::test]
fn accounts_can_be_renamed(cx: &mut TestAppContext) {
    let account = offline_imap_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    let core = state.core.clone();
    // Tall enough for the last page of the account in the menu.
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(900.)));
    let row = gpui_kit::SharedString::from(format!("account-{}", account.id));
    let saved_name = || core.accounts().unwrap()[0].display_name.clone();
    let rename = |name: &str, window: &mut Window, cx: &mut gpui_kit::App| {
        show_account_page(window, &account, "account", cx);
        window.click("account-name", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
        window.press("backspace", cx);
        window.input(name, cx);
    };
    // Only the active window notices when a field is left.
    cx.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(row.clone()).label(), Some("ada@example.org"), "named after the address");
        rename("  Arbeit ", window, cx);
        assert_eq!(saved_name(), "ada@example.org", "not while typing");
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.press("tab", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("account-name").value(), Some("Arbeit"));
        assert_eq!(saved_name(), "Arbeit");
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.click("nav-mail", cx);
        window.render_frame(cx);
        assert_eq!(window.find(row.clone()).label(), Some("Arbeit, ada@example.org"));

        rename("", window, cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("account-name").value(), Some("ada@example.org"));
        assert_eq!(saved_name(), "ada@example.org");
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        // The name cannot be saved: the user hears about it and keeps the text.
        rename("Privat", window, cx);
        core.remove_account(account.id).unwrap();
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-name").value(), Some("Privat"));
        assert_eq!(main.read(cx).accounts()[0].account.display_name, "ada@example.org");
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::component::WindowExt;
        assert!(!window.notifications(cx).is_empty(), "the failure is not only in the log");
    })
    .unwrap();
}
