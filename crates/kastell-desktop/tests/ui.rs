//! UI integration tests: real views in a headless window, driven by
//! simulated clicks and typing.

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Context, Entity, Role, TestAppContext, Window, WindowHandle, px, size};
use kastell_desktop::compose_view;
use kastell_desktop::i18n::I18n;
use kastell_desktop::main_window::MainWindow;
use kastell_desktop::state::AppState;

fn open_main_window(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_with(cx, AppState::in_memory())
}

fn open_main_window_with(cx: &mut TestAppContext, state: AppState) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_sized(cx, state, size(px(1100.), px(720.)))
}

fn open_main_window_sized(
    cx: &mut TestAppContext,
    state: AppState,
    window_size: gpui_kit::Size<gpui_kit::Pixels>,
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    // With an account the window syncs from a real server at once; its
    // results arrive from the core's Tokio threads at any time.
    if !state.core.accounts().unwrap_or_default().is_empty() {
        cx.executor().allow_parking();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
        cx.set_global(state);
        kastell_desktop::commands::bind_keys(cx);
    });
    let mut content = None;
    let window = cx.open_window(window_size, |window: &mut Window, cx: &mut Context<Root>| {
        let view = cx.new(|cx| MainWindow::new(window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.expect("window built"))
}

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
fn compose_needs_an_account(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-button").disabled(), Some(true));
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
        assert_eq!(window.find("account-kind-microsoft").selected(), Some(false), "not available yet");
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

/// Waits for core work running on Tokio, outside GPUI's test scheduler.
#[track_caller]
fn wait_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    cx.executor().allow_parking();
    // Generous: CI runs the UI tests in parallel against one shared server.
    for _ in 0..600 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for the core (from {})", std::panic::Location::caller());
}

/// Like [`wait_until`], but gives up after `limit` and says whether `done`
/// came true.
fn wait_for(
    cx: &mut TestAppContext,
    limit: std::time::Duration,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) -> bool {
    cx.executor().allow_parking();
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        cx.run_until_parked();
        if done(cx) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// Waits for the summary after signing in and finishes the dialog there.
fn finish_summary(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("finish").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.find("poll-minutes").visible(), "the interval can be chosen");
        window.click("poll-5", cx);
        window.click("finish", cx);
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

/// Shows the images an HTML mail embeds with `cid:` URLs: they load with
/// the conversation, without the remote-image banner.
#[gpui_kit::test]
fn shows_embedded_images(cx: &mut TestAppContext) {
    let (Ok(url), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_JMAP_URL"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return;
    };
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let session_url = url::Url::parse(&url).unwrap();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let png = b"\x89PNG\r\n\x1a\nKastell".to_vec();

    let core = state.core.clone();
    let (account, inbox) = futures_block_on(state.run({
        let (email, password, tag, png) = (email.clone(), password.clone(), tag.clone(), png.clone());
        async move {
            let address = kastell_core::account::EmailAddress::parse(&email).unwrap();
            let account =
                core.add_password_account(address, session_url.clone(), email.clone(), password).await.unwrap();
            let inbox = core.cached_mailboxes(account.id).unwrap().remove(0);
            let client = core.connect(&account).await.unwrap();
            let logo = client.upload(png, "image/png").await.unwrap();
            let body = format!("<p>Signatur {tag}</p><img src=\"cid:logo-{tag}@kastell.test\" alt=\"Logo\">");
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.id.clone(): true},
                "from": [{"name": "Bea", "email": "bea@kastell.test"}],
                "to": [{"email": email}],
                "subject": format!("Logo {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "multipart/related", "subParts": [
                    {"type": "text/html", "partId": "1"},
                    {"type": "image/png", "blobId": logo.blob_id, "cid": format!("logo-{tag}@kastell.test"),
                     "disposition": "inline", "name": "logo.png"}
                ]},
                "bodyValues": {"1": {"value": body}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            (account, inbox)
        }
    }));

    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{}", account.id, inbox.id)), cx);
    })
    .unwrap();
    let subject = format!("Logo {tag}");
    let thread_id = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = main.read(cx).mail_view().cloned().unwrap();
            let view = view.read(cx);
            let found = view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str()));
            if let Some(entry) = found {
                *thread_id.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread_id = thread_id.into_inner();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread_id}")), cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().unwrap().read(cx).inline_images_loaded() == 1));
    cx.update(|cx| {
        let view = main.read(cx).mail_view().unwrap().read(cx);
        let thread = view.open_thread().unwrap();
        let shown =
            kastell_desktop::reader::message_view_with(&thread.emails[0], thread.remote_images, &thread.inline_images);
        let kastell_desktop::reader::Body::Html(html) = shown.body else { panic!("an HTML body") };
        let expected = kastell_core::html::data_url("image/png", &png);
        assert!(html.html.contains(&format!("src=\"{expected}\"")), "{}", html.html);
        assert_eq!(html.blocked_images, 0);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("images-blocked").is_none());
    })
    .unwrap();
}

/// Reads a conversation with a tracking pixel: the list shows it, the reader
/// blocks the remote image until the user allows it, and it gets marked read.
#[gpui_kit::test]
fn reads_a_conversation_and_blocks_remote_images(cx: &mut TestAppContext) {
    let (Ok(url), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_JMAP_URL"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return;
    };
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let session_url = url::Url::parse(&url).unwrap();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());

    // Set up the account and a message through the core, outside the UI.
    let core = state.core.clone();
    let (account, inbox) = futures_block_on(state.run({
        let (email, password, tag) = (email.clone(), password.clone(), tag.clone());
        async move {
            let address = kastell_core::account::EmailAddress::parse(&email).unwrap();
            let account =
                core.add_password_account(address, session_url.clone(), email.clone(), password).await.unwrap();
            let inbox = core.cached_mailboxes(account.id).unwrap().remove(0);
            let client = core.connect(&account).await.unwrap();
            let body = format!("<p>Hallo {tag}</p><img src=\"https://tracker.example/{tag}.gif\">");
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.id.clone(): true},
                "from": [{"name": "Newsletter", "email": "news@kastell.test"}],
                "to": [{"email": email}],
                "subject": format!("Angebot {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/html", "partId": "1"},
                "bodyValues": {"1": {"value": body}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            (account, inbox)
        }
    }));

    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{}", account.id, inbox.id)), cx);
    })
    .unwrap();

    let subject = format!("Angebot {tag}");
    let thread_id = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = main.read(cx).mail_view().cloned().unwrap();
            let view = view.read(cx);
            let found = view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str()));
            if let Some(entry) = found {
                assert!(entry.email.is_unread());
                *thread_id.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread_id = thread_id.into_inner();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread_id}")), cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().unwrap().read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("reader").label(), Some(subject.as_str()));
        let banner = window.find("images-blocked");
        assert_eq!(banner.label(), Some("1 externe Bilder wurden blockiert, um dich vor Tracking zu schützen."));
        window.click("load-images", cx);
        window.render_frame(cx);
        assert!(window.try_find("images-blocked").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        let view = main.read(cx).mail_view().unwrap().read(cx);
        let entry = view.listing().iter().find(|e| e.email.thread_id == thread_id).unwrap();
        assert!(!entry.email.is_unread(), "opening marks the message as read");
    });

    // Reply: the compose pane opens addressed to the sender, with the quote.
    cx.update_window(window.into(), |_, window, cx| {
        window.click("reply-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose").label(), Some(format!("Re: {subject}").as_str()));
        assert_eq!(window.find("compose-to").value(), Some("Newsletter <news@kastell.test>"));
    })
    .unwrap();
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert!(draft.body.contains("schrieb Newsletter:"), "{}", draft.body);
        assert!(draft.body.contains(&format!("> Hallo {tag}")), "{}", draft.body);
    });

    // A click on the sender opens the contacts; as there is no contact for
    // the address yet, a new one with the name and address is started.
    cx.update_window(window.into(), |_, window, cx| window.click("compose-close", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sender-0").label(), Some("Newsletter"));
        assert_eq!(window.find("sender-0").role(), Some(Role::Link));
        window.click("sender-0", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("nav-contacts").selected(), Some(true));
        assert_eq!(window.find("contact-editor").label(), Some("Neuer Kontakt"));
        assert_eq!(window.find("contact-given").value(), Some("Newsletter"));
        assert_eq!(window.find("contact-email-0").value(), Some("news@kastell.test"));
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

/// Adds a sender address with a signature in the account settings, then
/// deletes it again and removes the account from Kastell.
#[gpui_kit::test]
fn edits_identities_and_removes_the_account(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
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

/// A Gmail account on port 9, where nothing listens: mail, calendar and
/// sign-out requests fail at once instead of reaching Google.
fn offline_gmail_account() -> kastell_core::account::Account {
    use kastell_core::account::{Account, AuthMethod, EmailAddress, Endpoint, ImapServers, Security, Server};
    let endpoint = |port| Endpoint { host: "127.0.0.1".into(), port, security: Security::Tls };
    Account::new(
        EmailAddress::parse("kastell.test@gmail.com").unwrap(),
        Server::Imap(ImapServers { imap: endpoint(9), smtp: endpoint(9) }),
        AuthMethod::Password { username: "kastell.test@gmail.com".into() },
    )
}

fn open_account_page(window: WindowHandle<Root>, account: &kastell_core::account::Account, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-account", account.id)), cx);
        window.render_frame(cx);
    })
    .unwrap();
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
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        assert!(
            window.try_find(gpui_kit::SharedString::from(format!("settings-nav-{}-filters", account.id))).is_none(),
            "Gmail has no Sieve"
        );
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-connection", account.id)), cx);
        window.render_frame(cx);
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
    assert_eq!(state.core.accounts().unwrap()[0], account, "nothing saved yet");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("connection-status").role(), Some(Role::Alert));
        window.click("connection-save-anyway", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| *page.read(cx).status() == Status::Saved));
    let saved = state.core.accounts().unwrap()[0].clone();
    let Some(kastell_core::account::ImapServers { smtp, .. }) = saved.imap_servers() else { panic!() };
    assert_eq!((smtp.port, smtp.security), (587, kastell_core::account::Security::StartTls));
    assert_eq!(saved.sync, kastell_core::account::SyncSettings { push: false, poll_minutes: 5 });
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
    assert!(state.core.accounts().unwrap()[0].dav.is_none(), "saved without the sign-in");
}

/// Opens the account to AI assistants in the settings and copies the setup
/// for Claude Desktop.
#[gpui_kit::test]
fn sets_assistant_access_per_account(cx: &mut TestAppContext) {
    use kastell_core::mcp::Access;
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).settings_view().is_some_and(|v| !v.read(cx).is_busy())));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-assistants", account.id)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("mcp-settings").label(), Some("Zugriff für Assistenten"));
        let description = window.find("mcp-access-description");
        assert_eq!(
            description.label(),
            Some("Assistenten dürfen Nachrichten, Termine, Kontakte und Dateien lesen und suchen.")
        );
        assert!(window.find("mcp-config").label().is_some_and(|c| c.contains("kastell-mcp")));
        window.click("mcp-access-draft", cx);
        window.render_frame(cx);
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click("mcp-copy-config", cx);
    })
    .unwrap();
    assert_eq!(state.core.mcp_access(account.id).unwrap(), Access::Draft);
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.contains("\"mcpServers\""), "{copied}");

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("mcp-access-off", cx);
        window.render_frame(cx);
        assert!(window.try_find("mcp-config").is_none(), "no setup help while off");
    })
    .unwrap();
    assert_eq!(state.core.mcp_access(account.id).unwrap(), Access::Off);
    cx.update(|cx| assert_eq!(main.read(cx).settings_view().unwrap().read(cx).mcp_access(), Access::Off));
}

/// An assistant asks to send and to delete; the user declines the first
/// and allows the second in the bar at the top of the window.
#[gpui_kit::test]
fn asks_before_an_assistant_sends_or_deletes(cx: &mut TestAppContext) {
    use kastell_core::mcp::{Action, RequestStatus};
    use kastell_desktop::main_window::MCP_POLL;
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    let ask = |action: Action| {
        let core = state.core.clone();
        let id = account.id;
        state.run(async move { core.confirm(id, action, std::time::Duration::from_secs(60)).await.unwrap() })
    };
    let banner_shows = |cx: &mut TestAppContext, count: usize| {
        cx.executor().allow_parking();
        for _ in 0..100 {
            cx.executor().advance_clock(MCP_POLL);
            cx.run_until_parked();
            if cx.update(|cx| main.read(cx).mcp_requests().len()) == count {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("expected {count} request(s)");
    };

    let send = ask(Action::Send { draft_id: "d".into(), to: vec!["ada@example.com".into()], subject: "Hallo".into() });
    banner_shows(cx, 1);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let banner = window.find("mcp-request");
        assert_eq!(banner.role(), Some(Role::Alert));
        let expected = format!("Ein KI-Assistent möchte „Hallo“ an ada@example.com senden ({}).", account.email);
        assert_eq!(banner.label(), Some(expected.as_str()));
        window.click("mcp-deny", cx);
    })
    .unwrap();
    assert_eq!(futures_block_on(send), RequestStatus::Denied);

    let delete = ask(Action::Delete { thread_id: "t".into(), mailbox_id: "a".into(), subject: "Alt".into() });
    banner_shows(cx, 1);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let expected = format!("Ein KI-Assistent möchte „Alt“ löschen ({}).", account.email);
        assert_eq!(window.find("mcp-request").label(), Some(expected.as_str()));
        window.click("mcp-approve", cx);
        window.render_frame(cx);
        assert!(window.try_find("mcp-request").is_none(), "the bar is gone");
    })
    .unwrap();
    assert_eq!(futures_block_on(delete), RequestStatus::Approved);
}

/// Finds a message with the search field, flags it and moves it to another
/// folder with the reader's toolbar, then deletes it.
#[gpui_kit::test]
fn searches_and_organises_conversations(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let word = format!("giraffe{tag}");
    let core = state.core.clone();
    let (inbox, junk, trash) = futures_block_on(state.run({
        let (account, word) = (account.clone(), word.clone());
        async move {
            use kastell_core::model::MailboxRole;
            let inbox = core.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
            let junk = core.mailbox_with_role(&account, MailboxRole::Junk).await.unwrap();
            let trash = core.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "from": [{"email": "zoo@kastell.test"}],
                "subject": format!("Tiere {word}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": format!("Die {word} ist groß.")}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            (inbox, junk, trash)
        }
    }));

    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
        window.render_frame(cx);
        window.click("search", cx);
        window.input(&word, cx);
        window.press("enter", cx);
    })
    .unwrap();
    // Stalwart indexes new mail for full-text search in the background, so
    // under load the first search can come back empty: search again then,
    // like a person would.
    let thread_id = std::cell::RefCell::new(String::new());
    let mut polls = 0;
    wait_until(cx, |cx| {
        polls += 1;
        let found = cx.update(|cx| {
            let view = mail_view(&main, cx);
            let view = view.read(cx);
            assert!(view.is_searching());
            if let [entry] = view.listing() {
                *thread_id.borrow_mut() = entry.email.thread_id.clone();
                return true;
            }
            false
        });
        if !found && polls % 20 == 0 {
            cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.run_search(cx)));
        }
        found
    });
    let thread_id = thread_id.into_inner();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread_id}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("thread-flag", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            mail_view(&main, cx).read(cx).open_thread().is_some_and(|t| t.emails.iter().any(|e| e.is_flagged()))
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("thread-move", cx);
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::SharedString::from(format!("move-to-{inbox}"))).is_none(), "not to itself");
        window.click(gpui_kit::SharedString::from(format!("move-to-{junk}")), cx);
    })
    .unwrap();
    cx.update(|cx| assert!(mail_view(&main, cx).read(cx).open_thread().is_none(), "the reader closes at once"));

    let members = || {
        let (core, account, ids) = (state.core.clone(), account.clone(), vec![thread_id.clone()]);
        futures_block_on(
            state.run(async move { core.connect(&account).await.unwrap().thread_members(&ids).await.unwrap() }),
        )
    };
    let mut moved = false;
    for _ in 0..40 {
        let now = members();
        if now[0].is_in(&junk) {
            assert!(now[0].is_flagged() && !now[0].is_in(&inbox));
            moved = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(moved, "moved to junk on the server");

    // Delete from the search results: it goes to the trash.
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).listing().is_empty()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread_id}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("thread-delete", cx);
    })
    .unwrap();
    let mut trashed = false;
    for _ in 0..40 {
        if members()[0].is_in(&trash) {
            trashed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(trashed);
    cx.update_window(window.into(), |_, window, cx| {
        window.click("search-clear", cx);
    })
    .unwrap();
    cx.update(|cx| assert!(!mail_view(&main, cx).read(cx).is_searching()));
}

/// New mail shows up in the open mailbox by itself, through push.
#[gpui_kit::test]
fn new_mail_appears_through_push(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).listing().is_empty()));
    // Give the push connection a moment to open.
    std::thread::sleep(std::time::Duration::from_millis(700));

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Push {tag}");
    let core = state.core.clone();
    futures_block_on(state.run({
        let (account, inbox, subject) = (account.clone(), inbox.clone(), subject.clone());
        async move {
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox: true},
                "from": [{"email": "push@kastell.test"}],
                "subject": subject,
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": "neu"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
        }
    }));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            mail_view(&main, cx).read(cx).listing().iter().any(|e| e.email.subject.as_deref() == Some(subject.as_str()))
        })
    });
}

/// The action bar runs across list and reader; "Sync now" syncs the
/// account at once.
#[gpui_kit::test]
fn syncs_now_from_the_action_bar(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).listing().is_empty()));
    // The first round after start ends before the button is tried.
    wait_until(cx, |_| state.sync.status(account.id).last_synced.is_some());
    let before = state.sync.status(account.id).last_synced.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("list-bar").is_some(), "the list's part of the bar");
        assert!(window.try_find("reader-bar").is_some(), "the reader's part runs through while nothing is open");
        window.click("sync-now", cx);
    })
    .unwrap();
    wait_until(cx, |_| state.sync.status(account.id).last_synced.is_some_and(|at| at > before));

    // With a conversation open, its actions fill the reader's part.
    let first = cx.update(|cx| mail_view(&main, cx).read(cx).listing()[0].email.thread_id.clone());
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(first, cx)));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("thread-toolbar").is_some());
        assert!(window.try_find("thread-reply").is_some());
        assert!(window.try_find("reader-bar").is_none());
    })
    .unwrap();
}

fn mail_view(main: &Entity<MainWindow>, cx: &gpui_kit::App) -> Entity<kastell_desktop::mail_view::MailView> {
    main.read(cx).mail_view().cloned().expect("a mailbox is open")
}

/// An app state with the Stalwart test account, when the server is configured.
fn stalwart_account() -> Option<(AppState, kastell_core::account::Account)> {
    stalwart_account_of("KASTELL_TEST_EMAIL")
}

/// Signs in to the test server as the user the variable `email` names.
fn stalwart_account_of(email: &str) -> Option<(AppState, kastell_core::account::Account)> {
    let (Ok(url), Ok(email), Ok(password)) =
        (std::env::var("KASTELL_TEST_JMAP_URL"), std::env::var(email), std::env::var("KASTELL_TEST_PASSWORD"))
    else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return None;
    };
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let core = state.core.clone();
    let session_url = url::Url::parse(&url).unwrap();
    // The result is unwrapped here, not inside the core task: a panic
    // there never reaches the test (see `futures_block_on`).
    let account = futures_block_on(state.run(async move {
        let address = kastell_core::account::EmailAddress::parse(&email).unwrap();
        core.add_password_account(address, session_url, email, password).await
    }))
    .expect("signing in to the Stalwart test server");
    Some((state, account))
}

/// Waits for a core task. A task that panics never reports back (the app
/// does not wake GPUI from a dying task), so give up after two minutes
/// instead of hanging the whole test run.
#[track_caller]
fn futures_block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    let caller = std::panic::Location::caller();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        assert!(std::time::Instant::now() < deadline, "a core task never finished (from {caller}); did it panic?");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Tests that change whom something is shared with run one at a time:
/// the server updates the other user's access for each change.
static SHARING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn sharing_lock() -> std::sync::MutexGuard<'static, ()> {
    SHARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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

/// Light or dark can be pinned in the sidebar; "system" follows the OS again.
/// The sidebar is dragged wider at its right edge, and a double click on
/// the edge puts it back.
#[gpui_kit::test]
fn sidebar_width_can_be_dragged(cx: &mut TestAppContext) {
    use gpui_kit::point;
    let (window, _) = open_main_window_sized(cx, AppState::in_memory(), size(px(1600.), px(900.)));
    let compose_width = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("compose-button").bounds().size.width
        })
        .unwrap()
    };
    let start = compose_width(cx);
    cx.update_window(window.into(), |_, window, cx| {
        let button = window.find("compose-button").bounds();
        let edge = point(button.right() + px(10.), button.center().y);
        window.drag(edge, point(edge.x + px(80.), edge.y), cx);
        window.render_frame(cx);
    })
    .unwrap();
    // The edge follows the pointer, give or take where on the edge it was grabbed.
    let grown = compose_width(cx) - start;
    assert!(grown > px(77.) && grown < px(83.), "grew by {grown:?}");
    cx.update(|cx| assert!(cx.global::<kastell_desktop::layout::PaneWidths>().sidebar > px(320.)));

    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        let button = window.find("compose-button").bounds();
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
        assert!(window.find(id(format!("account-settings-{}", account.id))).visible());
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
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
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
        let shift = gpui_kit::Modifiers { shift: true, ..Default::default() };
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

/// Mail folders: one account shares a folder from its menu; the other
/// gets it as an account of its own, "Shared by", with only a few settings.
#[gpui_kit::test]
fn shares_a_mail_folder_with_another_user(cx: &mut TestAppContext) {
    use kastell_desktop::account_settings::AccountPage;
    use kastell_desktop::main_window::SettingsPage;
    let _sharing = sharing_lock();
    let Some((state, account)) = stalwart_account() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Projekt {tag}");
    let url = url::Url::parse(&std::env::var("KASTELL_TEST_JMAP_URL").unwrap()).unwrap();
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let peer = futures_block_on(state.run({
        let (core, peer_email) = (core.clone(), peer_email.clone());
        async move {
            let address = kastell_core::account::EmailAddress::parse(&peer_email).unwrap();
            core.add_password_account(address, url, peer_email, password).await.unwrap()
        }
    }));
    let folder = futures_block_on(state.run({
        let (core, account, name) = (core.clone(), account.clone(), name.clone());
        async move { core.create_mailbox(&account, &name, None).await.unwrap().0 }
    }));

    let (window, main) = open_main_window_with(cx, state.clone());
    let dialog = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).share_folder().cloned().unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| main.read(cx).accounts().iter().any(|e| e.mailboxes.iter().any(|m| m.id == folder)))
    });
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.open_share_folder(account.id, &folder, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("folder-share-dialog").label(), Some(format!("„{name}“ freigeben").as_str()));
        window.click("folder-share-email", cx);
        window.input(&peer_email, cx);
        window.click("folder-share-add-write", cx);
    })
    .unwrap();
    let settled = |cx: &mut TestAppContext, count: usize| {
        cx.update(|cx| {
            let view = dialog(&main, cx);
            let view = view.read(cx);
            !view.is_busy() && (view.mailbox().shares().len() == count || view.error().is_some())
        })
    };
    wait_until(cx, |cx| settled(cx, 1));
    cx.update(|cx| assert_eq!(dialog(&main, cx).read(cx).error(), None, "sharing failed"));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("folder-share-rights-0").label(), Some("Darf bearbeiten"));
        assert!(window.find("folder-share-0").label().is_some_and(|l| l.contains("bea")));
        window.click("folder-share-rights-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        settled(cx, 1)
            && cx.update(|cx| {
                dialog(&main, cx).read(cx).mailbox().shares()[0].1 == kastell_core::model::MailboxShare::Read
            })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("folder-share-close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("folder-share-dialog").is_none());
    })
    .unwrap();

    // The other account gets the folder as an account of its own.
    cx.update(|cx| main.update(cx, |main, cx| main.sync_all(cx)));
    let shared = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            main.read(cx)
                .accounts()
                .iter()
                .find(|e| {
                    e.account.shared.as_ref().is_some_and(|s| s.parent == peer.id)
                        && e.mailboxes.iter().any(|m| m.name == name)
                })
                .map(|e| e.account.clone())
        })
    };
    wait_until(cx, |cx| shared(cx).is_some());
    let theirs = shared(cx).unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = format!("Geteilt von {}", account.email);
        assert_eq!(
            window.find(gpui_kit::SharedString::from(format!("account-{}", theirs.id))).label(),
            Some(label.as_str())
        );
        main.update(cx, |main, cx| {
            main.show_settings(SettingsPage::Account(theirs.id, AccountPage::Account), window, cx)
        });
        window.render_frame(cx);
        let nav = |page: &str| gpui_kit::SharedString::from(format!("settings-nav-{}-{page}", theirs.id));
        assert!(window.try_find(nav("account")).is_some());
        assert!(window.try_find(nav("identities")).is_none(), "written as the user's own account");
        assert!(window.try_find(nav("vacation")).is_none());
        assert!(window.try_find("remove-account").is_none(), "it goes when sharing ends");
    })
    .unwrap();
    futures_block_on(state.run(async move { core.delete_mailbox(&account, &folder).await.unwrap() }));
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
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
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

/// Vacation reply and filters are edited in the account's settings and
/// written to the server.
#[gpui_kit::test]
fn edits_vacation_reply_and_filters(cx: &mut TestAppContext) {
    use kastell_desktop::mail_rules::Status;
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let runner = state.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let (window, main) = open_main_window_with(cx, state);
    let settings = |main: &Entity<MainWindow>, cx: &gpui_kit::App| main.read(cx).settings_view().cloned().unwrap();
    let replace = |window: &mut Window, cx: &mut gpui_kit::App, id: gpui_kit::SharedString, text: &str| {
        window.click(id, cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(text, cx);
    };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-vacation", account.id)), cx);
    })
    .unwrap();
    let vacation_ready = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            settings(&main, cx)
                .read(cx)
                .vacation_view()
                .is_some_and(|v| matches!(v.read(cx).status(), Status::Ready | Status::Saved))
        })
    };
    wait_until(cx, vacation_ready);
    let body = cx.update(|cx| settings(&main, cx).read(cx).vacation_view().unwrap().read(cx).body().clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("vacation").label(), Some("Abwesenheit"));
        window.click("vacation-enabled", cx);
        // Turned on without a text: not saved.
        body.update(cx, |body, cx| body.set_value("", window, cx));
        window.click("vacation-save", cx);
        window.render_frame(cx);
        assert_eq!(window.find("vacation-error").label(), Some("Bitte gib einen Text für die Antwort ein."));
        replace(window, cx, "vacation-from".into(), "01.01.2099");
        replace(window, cx, "vacation-to".into(), "15.01.2099");
        replace(window, cx, "vacation-subject".into(), &format!("Weg {tag}"));
        body.update(cx, |body, cx| body.set_value("Bin im Urlaub.", window, cx));
        window.click("vacation-save", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            settings(&main, cx).read(cx).vacation_view().is_some_and(|v| *v.read(cx).status() == Status::Saved)
        })
    });
    let saved = futures_block_on(runner.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.vacation(&account).await.unwrap() }
    }));
    assert!(saved.is_enabled);
    assert_eq!(saved.subject, Some(format!("Weg {tag}")));
    assert_eq!(saved.text_body.as_deref(), Some("Bin im Urlaub."));
    assert!(saved.from_date.as_deref().is_some_and(|d| d.starts_with("2098-12-31") || d.starts_with("2099-01-01")));

    // Filters: a rule without an action is refused, then one that moves mail.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-filters", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            settings(&main, cx)
                .read(cx)
                .filters_view()
                .is_some_and(|v| matches!(v.read(cx).status(), Status::Ready | Status::Saved))
        })
    });
    let before = cx.update(|cx| settings(&main, cx).read(cx).filters_view().unwrap().read(cx).rows().len());
    let new = before;
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("filters").label(), Some("Filter"));
        window.click("filter-add", cx);
        window.render_frame(cx);
        replace(window, cx, format!("filter-value-{new}").into(), &format!("ui-{tag}"));
        window.click("filters-save", cx);
        window.render_frame(cx);
        assert!(window.find("filters-error").label().unwrap().starts_with("Jede Regel braucht"));
        assert_eq!(window.find(gpui_kit::SharedString::from(format!("filter-field-{new}"))).label(), Some("Absender"));
        window.click(gpui_kit::SharedString::from(format!("filter-field-{new}")), cx);
        window.click(gpui_kit::SharedString::from(format!("filter-field-{new}")), cx);
        window.render_frame(cx);
        assert_eq!(window.find(gpui_kit::SharedString::from(format!("filter-field-{new}"))).label(), Some("Betreff"));
        window.click(gpui_kit::SharedString::from(format!("filter-move-{new}")), cx);
        window.render_frame(cx);
        assert_eq!(window.find(gpui_kit::SharedString::from(format!("filter-folders-{new}"))).role(), Some(Role::List));
    })
    .unwrap();
    let trash = cx.update(|cx| {
        let entry = main.read(cx).accounts().iter().find(|e| e.account.id == account.id).unwrap().clone();
        entry.mailboxes.iter().find(|m| m.role == Some(kastell_core::model::MailboxRole::Trash)).unwrap().clone()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click(gpui_kit::SharedString::from(format!("filter-folder-{new}-{}", trash.id)), cx);
        window.click(gpui_kit::SharedString::from(format!("filter-read-{new}")), cx);
        window.render_frame(cx);
        let label = format!("In „{}“ verschieben", trash.name);
        assert_eq!(
            window.find(gpui_kit::SharedString::from(format!("filter-move-{new}"))).label(),
            Some(label.as_str())
        );
        window.click("filters-save", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            settings(&main, cx).read(cx).filters_view().is_some_and(|v| *v.read(cx).status() == Status::Saved)
        })
    });
    let filters = futures_block_on(runner.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.filters(&account).await.unwrap() }
    }));
    let rule = filters.rules.iter().find(|r| r.value == format!("ui-{tag}")).expect("the rule is on the server");
    assert_eq!(rule.field, kastell_core::model::RuleField::Subject);
    assert_eq!(rule.move_to.as_ref().map(|m| m.id.as_str()), Some(trash.id.as_str()));
    assert!(rule.mark_read && !rule.flag);
    assert!(filters.active);

    // Clean up: no vacation reply and no rules for the other tests.
    futures_block_on(runner.run(async move {
        core.save_vacation(&account, &kastell_core::model::Vacation::default()).await.unwrap();
        core.save_filters(&account, &[]).await.unwrap();
    }));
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

/// New mail is announced while Kastell is in the background, and the
/// notification opens the conversation.
/// Puts a message from Grace into the inbox, as if it had arrived.
fn deliver(state: &AppState, account: &kastell_core::account::Account, inbox: &str, subject: &str) {
    let core = state.core.clone();
    futures_block_on(state.run({
        let (account, inbox, subject) = (account.clone(), inbox.to_owned(), subject.to_owned());
        async move {
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox: true},
                "from": [{"name": "Grace", "email": "grace@kastell.test"}],
                "subject": subject,
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": "neu"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
        }
    }));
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
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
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
        first = main.read(cx).mail_view().unwrap().read(cx).listing()[0].email.thread_id.clone();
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

/// A release channel that offers `offered`, for a copy of version `current`.
fn update_server(
    state: &AppState,
    offered: &str,
    current: &str,
) -> (wiremock::MockServer, kastell_desktop::update::UpdateSource) {
    let offered = offered.to_owned();
    let server = futures_block_on(state.run(async move {
        let server = wiremock::MockServer::start().await;
        let package = format!("{}/kastell-package", server.uri());
        let signature = include_str!("fixtures/update-package.bin.sig").trim();
        let platforms: serde_json::Map<String, serde_json::Value> =
            ["linux-x86_64", "linux-aarch64", "macos-x86_64", "macos-aarch64", "windows-x86_64", "windows-aarch64"]
                .into_iter()
                .map(|p| {
                    (p.to_owned(), serde_json::json!({ "url": package, "signature": signature, "format": "nsis" }))
                })
                .collect();
        wiremock::Mock::given(wiremock::matchers::path("/latest.json"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "version": offered, "platforms": platforms })),
            )
            .mount(&server)
            .await;
        server
    }));
    let source = kastell_desktop::update::UpdateSource {
        manifest: format!("{}/latest.json", server.uri()).parse().unwrap(),
        public_key: include_str!("fixtures/update-test-key.pub").trim().to_owned(),
        current_version: current.parse().unwrap(),
    };
    (server, source)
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

/// Problems a screen reader or keyboard user would meet in the current
/// frame: controls without an accessible name or out of the keyboard's
/// reach, and observed elements without a role.
fn accessibility_problems(window: &Window, view: &str) -> Vec<String> {
    use gpui_kit::test::TestQueryExt;
    const NAMED: &[Role] = &[
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::Switch,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::SearchInput,
        Role::ComboBox,
        Role::MenuItem,
        Role::MenuItemCheckBox,
        Role::MenuItemRadio,
        Role::Link,
        Role::Tab,
        Role::TreeItem,
        Role::ListItem,
        Role::ListBoxOption,
        Role::Dialog,
        Role::AlertDialog,
        Role::Menu,
        Role::Tree,
        Role::List,
        Role::RadioGroup,
        Role::Navigation,
        Role::Image,
    ];
    const OPERABLE: &[Role] = &[
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::Switch,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::SearchInput,
        Role::ComboBox,
        Role::MenuItem,
        Role::MenuItemCheckBox,
        Role::MenuItemRadio,
        Role::Link,
        Role::Tab,
        Role::TreeItem,
        Role::ListBoxOption,
    ];
    window
        .elements()
        .into_iter()
        .filter(|element| element.visible())
        // The command palette's list is gpui-component's own; the dialog
        // around it is Kastell's and is checked.
        .filter(|element| !element.path().contains(&"gpui_component::command::command::Command".into()))
        // A text field's frame takes its semantics from the editor inside it;
        // looking it up by ID resolves them.
        .map(|element| match (element.role(), element.path().last()) {
            (None, Some(id)) => {
                window.find_all(id.clone()).into_iter().find(|found| found.path() == element.path()).unwrap_or(element)
            }
            _ => element,
        })
        .filter_map(|element| {
            let unnamed = element.label().is_none_or(|label| label.trim().is_empty());
            match element.role() {
                None => Some(format!("{view}: no role: {:?}", element.path())),
                Some(role) if NAMED.contains(&role) && unnamed => {
                    Some(format!("{view}: {role:?} without a name: {:?}", element.path()))
                }
                // A focus binding Kastell does not track itself shows as an
                // error here, which still means the keyboard reaches it.
                Some(role)
                    if OPERABLE.contains(&role)
                        && element.disabled() != Some(true)
                        && matches!(element.try_focused(), Ok(None)) =>
                {
                    Some(format!("{view}: {role:?} not reachable with the keyboard: {:?}", element.path()))
                }
                _ => None,
            }
        })
        .collect()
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
    for presses in 1..=3 {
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

    audit(cx, "mail");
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

    for page in [SettingsPage::Appearance, SettingsPage::Themes, SettingsPage::Window, SettingsPage::About] {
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
            let settings = main.read(cx).settings_view().unwrap().clone();
            settings.update(cx, |view, cx| view.set_page(page, window, cx));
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

    cx.update_window(window.into(), |_, window, cx| main.update(cx, |main, cx| main.open_add_account(window, cx)))
        .unwrap();
    audit(cx, "add account");

    assert!(problems.is_empty(), "accessibility problems:\n{}", problems.join("\n"));
}

/// The view options of the list: quick filters, density and grouping.
#[gpui_kit::test]
fn list_view_options_filter_and_regroup(cx: &mut TestAppContext) {
    use kastell_core::list_view::{ListOptions, QuickFilter};
    use kastell_desktop::list_settings::Density;
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let (inbox, starred) = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "keywords": {"$flagged": true},
                "from": [{"email": "stern@kastell.test"}],
                "subject": format!("Stern {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": "wichtig"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            let responses =
                client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            (inbox, responses[0].1["created"]["e"]["id"].as_str().unwrap().to_owned())
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("list-filter").role(), Some(Role::TabList));
        assert_eq!(window.find("list-filter-all").selected(), Some(true));
        window.click("list-filter-flagged", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.options(), ListOptions { filter: QuickFilter::Flagged, grouped: true });
        assert!(view.listing().iter().all(|e| e.email.is_flagged()), "only flagged conversations");
        assert!(view.listing().iter().any(|e| e.email.id == starred));
    });

    // The view menu: density and one row per message.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("list-filter-flagged").selected(), Some(true));
        window.click("list-view-options", cx);
        window.render_frame(cx);
        assert_eq!(window.find("list-view-menu").role(), Some(Role::Menu));
        assert_eq!(window.find("list-density-medium").role(), Some(Role::MenuItemRadio));
        window.click("list-density-compact", cx);
        window.click("list-single", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.density(), Density::Compact);
        assert!(!view.options().grouped);
        assert!(view.listing().iter().all(|e| e.thread_size == 1));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = gpui_kit::SharedString::from(format!("list-email-{starred}"));
        assert_eq!(window.find(row.clone()).label(), Some(format!("Stern {tag}").as_str()));
        window.click(row, cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));

    // The choice holds for the next mailbox, too.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("list-filter-all", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let settings = kastell_desktop::list_settings::list_settings(cx);
        assert_eq!(settings.density, Density::Compact);
        assert_eq!(settings.options, ListOptions { filter: QuickFilter::All, grouped: false });
    });
}

/// A long folder shows its first page, and the next one below once the
/// end of the list is reached.
#[gpui_kit::test]
fn loads_older_conversations_at_the_end_of_the_list(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::{Older, PAGE_SIZE};
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let count = PAGE_SIZE + 5;
    let folder = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let client = core.connect(&account).await.unwrap();
            let mail = client.mail_account_id().unwrap().to_owned();
            let caps = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
            let create = serde_json::json!({"accountId": mail, "create": {"m": {"name": format!("Lang {tag}")}}});
            let call = kastell_core::jmap::MethodCall("Mailbox/set".into(), create, "m".into());
            let responses = client.call(&caps, &[call]).await.unwrap();
            let folder = responses[0].1["created"]["m"]["id"].as_str().unwrap().to_owned();
            let start = jiff::Timestamp::now();
            let emails: serde_json::Map<String, serde_json::Value> = (0..count)
                .map(|i| {
                    let received = start - jiff::SignedDuration::from_mins(i as i64);
                    (
                        format!("e{i}"),
                        serde_json::json!({
                            "mailboxIds": {folder.clone(): true},
                            "from": [{"email": "alt@kastell.test"}],
                            "subject": format!("Nummer {i} {tag}"),
                            "receivedAt": received.to_string(),
                            "bodyStructure": {"type": "text/plain", "partId": "1"},
                            "bodyValues": {"1": {"value": "alt"}}
                        }),
                    )
                })
                .collect();
            let call = kastell_core::jmap::MethodCall(
                "Email/set".into(),
                serde_json::json!({"accountId": mail, "create": emails}),
                "c".into(),
            );
            client.call(&caps, &[call]).await.unwrap();
            core.sync_mailboxes(&account).await.unwrap();
            folder
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{folder}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    let first = cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.listing().len(), PAGE_SIZE);
        assert_eq!(view.older(), Older::Maybe);
        gpui_kit::SharedString::from(format!("thread-{}", view.listing()[0].email.thread_id))
    });

    // Scrolled to the end, the list loads the next page by itself.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-100_000.)));
        window.scroll(first.clone(), down, cx);
        window.render_frame(cx);
        assert_eq!(window.find("list-older").role(), Some(Role::Button));
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).older() == Older::None));
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.listing().len(), count, "the older ones come below");
        assert_eq!(view.older(), Older::None);
        let last = view.listing().last().unwrap().email.subject.clone().unwrap_or_default();
        assert_eq!(last, format!("Nummer {} {tag}", count - 1), "newest first, the oldest at the end");
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("list-older").is_none(), "nothing more to load");
    })
    .unwrap();
}

/// Attachments in the reader: open writes a temporary copy for the system
/// app, save writes the chosen file; both are buttons with a label.
/// With a file storage on the server, an attachment goes into one of its
/// folders, and from there into a new message without a new upload.
#[gpui_kit::test]
fn opens_and_saves_attachments(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let content = format!("Rechnung {tag}\n").into_bytes();
    let core = state.core.clone();
    let (inbox, email_id) = futures_block_on(state.run({
        let (account, tag, content) = (account.clone(), tag.clone(), content.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let blob = client.upload(content, "text/plain").await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "from": [{"email": "buchhaltung@kastell.test"}],
                "subject": format!("Anhang {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "multipart/mixed", "subParts": [
                    {"type": "text/plain", "partId": "1"},
                    {"type": "text/plain", "blobId": blob.blob_id, "name": "../rechnung.txt", "disposition": "attachment"}
                ]},
                "bodyValues": {"1": {"value": "Siehe Anhang"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            let responses =
                client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            let id = responses[0].1["created"]["e"]["id"].as_str().unwrap_or_else(|| panic!("{:?}", responses[0].1));
            (inbox, id.to_owned())
        }
    }));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    let thread = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            let found = view.listing().iter().find(|e| e.email.id == email_id);
            if let Some(entry) = found {
                *thread.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread = thread.into_inner();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread, cx)));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("attachment-0-0").label(), Some("../rechnung.txt"));
        assert_eq!(window.find("attachment-save-0-0").label(), Some("Speichern unter …"));
        window.click("attachment-open-0-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).last_attachment().is_some()));
    let opened = cx.update(|cx| mail_view(&main, cx).read(cx).last_attachment().unwrap().to_owned());
    assert!(opened.starts_with(std::env::temp_dir().join("kastell-attachments")), "{opened:?}");
    assert_eq!(opened.file_name().unwrap(), "_rechnung.txt", "no way out of the folder");
    assert_eq!(std::fs::read(&opened).unwrap(), content);

    let target = std::env::temp_dir().join(format!("kastell-saved-{tag}.txt"));
    let path = target.clone();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.save_attachment_to(0, 0, path, cx)));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).last_attachment() == Some(target.as_path())));
    assert_eq!(std::fs::read(&target).unwrap(), content);
    std::fs::remove_file(&target).ok();

    // Into a folder of the file storage, then from there into a new message.
    use kastell_desktop::file_picker::PickFor;
    let folder = futures_block_on(state.run({
        let (core, account, name) = (state.core.clone(), account.clone(), format!("Anhänge {tag}"));
        async move { core.create_file_folder(&account, None, &name).await.unwrap() }
    }));
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).has_files(account.id)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("attachment-files-0-0").label(), Some("In Dateien speichern"));
        window.click("attachment-files-0-0", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let picker = main.read(cx).file_picker().cloned().expect("the picker is open");
        assert_eq!(picker.read(cx).purpose(), PickFor::Save);
        assert_eq!(window.find("file-picker").label(), Some("In Dateien speichern"));
    })
    .unwrap();
    let picker_loaded = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            main.read(cx).file_picker().is_some_and(|p| p.read(cx).listed().iter().any(|f| f.id == folder.id))
        })
    };
    wait_until(cx, picker_loaded);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("file-pick-{}", folder.id)), cx);
        window.render_frame(cx);
        let picker = main.read(cx).file_picker().cloned().unwrap();
        assert_eq!(picker.read(cx).folder(), Some(folder.id.as_str()));
        window.click("file-picker-confirm", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(main.read(cx).file_picker().is_none(), "closes after the choice");
    })
    .unwrap();
    let saved = |_: &mut TestAppContext| {
        let files = state.core.cached_files(account.id).unwrap();
        files.into_iter().find(|f| f.parent_id.as_deref() == Some(folder.id.as_str()) && f.name == "_rechnung.txt")
    };
    wait_until(cx, |cx| saved(cx).is_some());
    let saved = saved(cx).unwrap();
    assert_eq!(saved.size, content.len() as u64);

    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.compose(compose_view::ComposeMode::New, window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(main.read(cx).compose_view().unwrap().read(cx).has_files());
        window.click("compose-attach-files", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let picker = main.read(cx).file_picker().cloned().expect("the picker is open");
        assert_eq!(picker.read(cx).purpose(), PickFor::Attach);
        assert_eq!(window.find("file-picker-confirm").disabled(), Some(true), "nothing chosen yet");
    })
    .unwrap();
    wait_until(cx, picker_loaded);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("file-pick-{}", folder.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("file-pick-{}", saved.id)), cx);
        window.render_frame(cx);
        let picker = main.read(cx).file_picker().cloned().unwrap();
        assert_eq!(picker.read(cx).chosen(), vec![saved.id.clone()]);
        window.click("file-picker-confirm", cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let compose = main.read(cx).compose_view().cloned().unwrap();
        let attachments = compose.read(cx).draft().attachments.clone();
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].name, "_rechnung.txt");
        assert_eq!(attachments[0].blob_id, saved.blob_id.clone().unwrap(), "no new upload");
    })
    .unwrap();
    let core = state.core.clone();
    futures_block_on(
        state.run(async move { core.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap() }),
    );
}

/// Several conversations: Ctrl adds one, Shift a range; the panel moves them
/// all. A conversation dragged onto a folder moves there.
#[gpui_kit::test]
fn selects_several_conversations_and_drags_them_to_folders(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
    let (source, target, ids) = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let client = core.connect(&account).await.unwrap();
            let mail = client.mail_account_id().unwrap();
            let call = kastell_core::jmap::MethodCall(
                "Mailbox/set".into(),
                serde_json::json!({"accountId": mail, "create": {
                    "s": {"name": format!("Quelle {tag}")}, "t": {"name": format!("Ziel {tag}")}
                }}),
                "m".into(),
            );
            let responses = client.call(&using, &[call]).await.unwrap();
            let created = &responses[0].1["created"];
            let (source, target) =
                (created["s"]["id"].as_str().unwrap().to_owned(), created["t"]["id"].as_str().unwrap().to_owned());
            let mut ids = Vec::new();
            for (i, name) in ["A", "B", "C"].iter().enumerate() {
                let create = serde_json::json!({"accountId": mail, "create": {"e": {
                    "mailboxIds": {source.clone(): true},
                    "from": [{"email": "liste@kastell.test"}],
                    "subject": format!("{name} {tag}"),
                    "receivedAt": format!("2026-12-17T10:0{i}:00Z"),
                    "bodyStructure": {"type": "text/plain", "partId": "1"},
                    "bodyValues": {"1": {"value": "x"}}
                }}});
                let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
                let responses = client.call(&using, &[call]).await.unwrap();
                ids.push(responses[0].1["created"]["e"]["threadId"].as_str().unwrap().to_owned());
            }
            core.sync_mailboxes(&account).await.unwrap();
            (source, target, ids)
        }
    }));
    let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    let row = |id: &str| gpui_kit::SharedString::from(format!("thread-{id}"));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{source}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).listing().len() == 3));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(row(&c), cx);
        let secondary = gpui_kit::Modifiers::secondary_key(cx);
        window.click_with_modifiers(row(&a), secondary, cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).checked(), [c.clone(), a.clone()]));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("selection").label(), Some("2 Unterhaltungen ausgewählt"));
        assert_eq!(window.find(row(&a)).selected(), Some(true));
        window.click_with_modifiers(row(&b), gpui_kit::Modifiers::shift(), cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).checked(), [b.clone(), a.clone()], "range from A to B"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("selection-move-to-{target}")), cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert!(view.checked().is_empty());
        assert_eq!(
            view.listing().iter().map(|e| e.email.thread_id.clone()).collect::<Vec<_>>(),
            std::slice::from_ref(&c)
        );
    });

    // Drag the last one onto the target folder.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(row(&c), gpui_kit::SharedString::from(format!("mailbox-{}-{target}", account.id)), cx);
    })
    .unwrap();
    cx.update(|cx| assert!(mail_view(&main, cx).read(cx).listing().is_empty()));
    let core = state.core.clone();
    wait_until(cx, |_| {
        let (core, account, target) = (core.clone(), account.clone(), target.clone());
        let moved = futures_block_on(
            state.run(async move { core.list_mailbox(&account, &target, Default::default(), 10).await.unwrap().len() }),
        );
        moved == 3
    });
    let core = state.core.clone();
    futures_block_on(state.run(async move {
        let client = core.connect(&account).await.unwrap();
        let call = kastell_core::jmap::MethodCall(
            "Mailbox/set".into(),
            serde_json::json!({"accountId": client.mail_account_id().unwrap(),
                "destroy": [source, target], "onDestroyRemoveEmails": true}),
            "d".into(),
        );
        client.call(&using, &[call]).await.unwrap();
    }));
}

/// Checkboxes make the choice visible: one chooses all, one per row adds a
/// conversation without opening it, and the bar over the list acts on all
/// of them. Ctrl+A chooses all, Escape clears, shortcuts act on the choice.
#[gpui_kit::test]
fn chooses_conversations_with_checkboxes_and_acts_on_all(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
    let (source, ids) = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let client = core.connect(&account).await.unwrap();
            let mail = client.mail_account_id().unwrap();
            let call = kastell_core::jmap::MethodCall(
                "Mailbox/set".into(),
                serde_json::json!({"accountId": mail, "create": {"s": {"name": format!("Auswahl {tag}")}}}),
                "m".into(),
            );
            let responses = client.call(&using, &[call]).await.unwrap();
            let source = responses[0].1["created"]["s"]["id"].as_str().unwrap().to_owned();
            let mut ids = Vec::new();
            for (i, name) in ["A", "B", "C"].iter().enumerate() {
                let create = serde_json::json!({"accountId": mail, "create": {"e": {
                    "mailboxIds": {source.clone(): true},
                    "from": [{"email": "liste@kastell.test"}],
                    "subject": format!("{name} {tag}"),
                    "receivedAt": format!("2026-12-19T10:0{i}:00Z"),
                    "bodyStructure": {"type": "text/plain", "partId": "1"},
                    "bodyValues": {"1": {"value": "x"}}
                }}});
                let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
                let responses = client.call(&using, &[call]).await.unwrap();
                ids.push(responses[0].1["created"]["e"]["threadId"].as_str().unwrap().to_owned());
            }
            core.sync_mailboxes(&account).await.unwrap();
            (source, ids)
        }
    }));
    let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    let check = |id: &str| gpui_kit::SharedString::from(format!("check-thread-{id}"));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{source}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).listing().len() == 3));

    // Nothing chosen: the rows show their avatar, the list its filters.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(check(&a)).is_none());
        assert!(window.try_find("selection-bar").is_none());
        window.click("select-all", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).checked(), [c.clone(), b.clone(), a.clone()]));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("selection-bar").label(), Some("3 Unterhaltungen ausgewählt"));
        assert!(window.try_find("list-filter").is_none(), "the bar takes the place of the filters");
        // All are unread, so the bar offers to mark them read.
        assert!(window.try_find("bulk-unread").is_none());
        window.click("bulk-read", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).listing().iter().all(|e| !e.email.is_unread())));
    cx.update(|cx| {
        assert_eq!(mail_view(&main, cx).read(cx).checked().len(), 3, "the choice stays for the next action")
    });

    // A row's checkbox takes one out without opening it.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("bulk-unread").visible());
        window.click(check(&a), cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.checked(), [c.clone(), b.clone()]);
        assert!(view.open_thread().is_none());
    });

    // Escape clears the choice, Ctrl+A chooses all again.
    let primary = |key: &str| if cfg!(target_os = "macos") { format!("cmd-{key}") } else { format!("ctrl-{key}") };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert!(mail_view(&main, cx).read(cx).checked().is_empty()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("a"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).checked().len(), 3));

    // The star shortcut stars every chosen conversation, the bar then
    // offers to take the stars away; delete empties the list.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(&primary("shift-l"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).listing().iter().all(|e| e.email.is_flagged())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("bulk-unflag").visible());
        window.click("bulk-delete", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert!(view.listing().is_empty());
        assert!(view.checked().is_empty());
    });

    let core = state.core.clone();
    futures_block_on(state.run(async move {
        let client = core.connect(&account).await.unwrap();
        let call = kastell_core::jmap::MethodCall(
            "Mailbox/set".into(),
            serde_json::json!({"accountId": client.mail_account_id().unwrap(),
                "destroy": [source], "onDestroyRemoveEmails": true}),
            "d".into(),
        );
        client.call(&using, &[call]).await.unwrap();
    }));
}

/// Context menus: a row offers the mail actions (answering opens the
/// conversation first), a folder offers creating, renaming and deleting.
#[gpui_kit::test]
fn context_menus_for_mail_and_folders(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::ReplyKind;
    use kastell_desktop::main_window::FolderAction;
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "from": [{"name": "Ada", "email": "ada@kastell.test"}],
                "subject": format!("Menü {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": "Hallo"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            inbox
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    let subject = format!("Menü {tag}");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    let thread = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            let found = view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str()));
            if let Some(entry) = found {
                *thread.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread = thread.into_inner();
    // Other tests deliver mail to the same inbox; push then re-sorts the list
    // under the pointer now and then, and the click misses. Try again.
    let mut opened = false;
    for _ in 0..5 {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(gpui_kit::SharedString::from(format!("thread-{thread}")), cx);
        })
        .unwrap();
        cx.run_until_parked();
        opened = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.try_find("popup-menu").is_some()
            })
            .unwrap();
        if opened {
            break;
        }
    }
    assert!(opened, "the context menu opens");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").label(), Some("Aktionen für die Unterhaltung"));
        window.press("escape", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).menu_targets(&thread), std::slice::from_ref(&thread)));

    // "Reply" on a conversation that is not open yet opens it, then answers.
    cx.update(|cx| {
        mail_view(&main, cx).update(cx, |view, cx| view.answer_thread(thread.clone(), ReplyKind::Reply, cx))
    });
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).compose_view().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose").label(), Some(format!("Re: {subject}").as_str()));
        window.click("compose-discard", cx);
    })
    .unwrap();
    cx.run_until_parked();

    // Folders: the menu, then create, rename and delete through the dialog.
    let folder = format!("Ordner {tag}");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").label(), Some("Ordner-Aktionen"));
        window.press("escape", cx);
        main.update(cx, |main, cx| {
            main.open_folder_dialog(account.id, FolderAction::Create { parent: Some(inbox.clone()) }, window, cx)
        });
        window.render_frame(cx);
        assert_eq!(window.find("folder-dialog").label(), Some("Neuer Unterordner"));
        window.click("folder-confirm", cx);
        window.render_frame(cx);
        assert_eq!(window.find("folder-error").label(), Some("Bitte gib einen Namen ein."));
        window.click("folder-name", cx);
        window.input(&folder, cx);
        window.click("folder-confirm", cx);
    })
    .unwrap();
    let find = |main: &Entity<MainWindow>, cx: &gpui_kit::App, name: &str| {
        main.read(cx).accounts()[0].mailboxes.iter().find(|m| m.name == name).cloned()
    };
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).folder_dialog().is_none() && find(&main, cx, &folder).is_some()));
    let created = cx.update(|cx| find(&main, cx, &folder).unwrap());
    assert_eq!(created.parent_id.as_deref(), Some(inbox.as_str()));

    // Subfolders start folded away; the arrow next to their parent opens and
    // folds them, and a folded parent counts their unread mail.
    let sub_row = gpui_kit::SharedString::from(format!("mailbox-{}-{}", account.id, created.id));
    let arrow = gpui_kit::SharedString::from(format!("mailbox-fold-{}-{inbox}", account.id));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(sub_row.clone()).is_none(), "subfolders start folded away");
        assert_eq!(window.find(arrow.clone()).role(), Some(Role::Button));
        assert_eq!(window.find(arrow.clone()).expanded(), Some(false));
        window.click(arrow.clone(), cx);
        window.render_frame(cx);
        assert!(window.try_find(sub_row.clone()).is_some(), "the arrow shows the subfolders");
        assert_eq!(window.find(arrow.clone()).expanded(), Some(true));
        assert!(main.read(cx).mail_view().is_none_or(|v| v.read(cx).mailbox_id() == inbox), "no other folder opened");
        window.click(arrow.clone(), cx);
        window.render_frame(cx);
        assert!(window.try_find(sub_row.clone()).is_none(), "and folds them away again");
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!kastell_desktop::sidebar_settings::sidebar_settings(cx).is_expanded(account.id, &inbox));
    });

    let renamed = format!("Umbenannt {tag}");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let action = FolderAction::Rename { id: created.id.clone(), name: folder.clone() };
        main.update(cx, |main, cx| main.open_folder_dialog(account.id, action, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("folder-name").value(), Some(folder.as_str()));
        window.click("folder-name", cx);
        window.press("ctrl-a", cx);
        window.input(&renamed, cx);
        window.press("enter", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| find(&main, cx, &renamed).is_some()));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let action = FolderAction::Delete { id: created.id.clone(), name: renamed.clone() };
        main.update(cx, |main, cx| main.open_folder_dialog(account.id, action, window, cx));
        window.render_frame(cx);
        assert!(window.try_find("folder-name").is_none());
        window.click("folder-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| find(&main, cx, &renamed).is_none() && main.read(cx).folder_dialog().is_none()));
}

/// An OpenPGP key is created in the settings; a message to oneself goes out
/// encrypted, opens decrypted in the reader, and is answered encrypted.
#[gpui_kit::test]
fn creates_a_key_and_sends_encrypted_mail(cx: &mut TestAppContext) {
    use kastell_desktop::encryption_settings::Notice;
    use kastell_desktop::mail_view::Protected;
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Vertraulich {tag}");
    let dir = tempfile::tempdir().unwrap();
    let (window, main) = open_main_window_with(cx, state.clone());
    let encryption = |main: &Entity<MainWindow>, cx: &gpui_kit::App| {
        main.read(cx).settings_view().unwrap().read(cx).encryption_view().cloned().unwrap()
    };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-encryption", account.id)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("crypto-key").label(), Some("Dein Schlüssel"));
        assert!(window.try_find("crypto-fingerprint").is_none());
        window.click("crypto-create-key", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| encryption(&main, cx).read(cx).key().is_some()));
    let fingerprint = cx.update(|cx| encryption(&main, cx).read(cx).key().unwrap().fingerprint());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let shown = window.find("crypto-fingerprint").label().unwrap().replace(' ', "");
        assert_eq!(shown, fingerprint);
        assert_eq!(window.find("crypto-notice").label(), Some("Der Schlüssel wurde erstellt."));
    })
    .unwrap();

    // Public key and backup go to files; the backup needs a password.
    let view = cx.update(|cx| encryption(&main, cx));
    let public = dir.path().join("public.asc");
    cx.update(|cx| view.update(cx, |view, cx| view.export_public_to(public.clone(), cx)));
    assert!(std::fs::read_to_string(&public).unwrap().contains("BEGIN PGP PUBLIC KEY BLOCK"));
    let backup = dir.path().join("backup.asc");
    cx.update(|cx| view.update(cx, |view, cx| view.export_backup_to(backup.clone(), cx)));
    cx.update(|cx| assert!(matches!(view.read(cx).notice(), Some(Notice::Failed(_)))));
    assert!(!backup.exists());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("crypto-backup-passphrase", cx);
        window.input("sicher-123", cx);
    })
    .unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.export_backup_to(backup.clone(), cx)));
    let saved = kastell_core::crypto::openpgp::SecretKey::parse(&std::fs::read(&backup).unwrap()).unwrap();
    assert!(saved.unlocks_with("sicher-123"));

    // Someone else's public key is imported, listed and removed again.
    let other = kastell_core::crypto::openpgp::SecretKey::generate("Bea", "bea@kastell.test", "x").unwrap();
    let other_file = dir.path().join("bea.asc");
    std::fs::write(&other_file, other.certificate().armored().unwrap()).unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.import_certificates_from(vec![other_file.clone()], cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("certificate-0").label(), Some("Bea <bea@kastell.test>"));
        assert!(window.find_all("certificate-0").len() == 1);
        assert_eq!(window.find("crypto-notice").label(), Some("Importierte Schlüssel: 1"));
        window.click("certificate-remove-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("certificate-0").is_none());
    })
    .unwrap();

    // Writing: encryption needs keys for everyone.
    cx.update_window(window.into(), |_, window, cx| {
        window.click("nav-mail", cx);
        window.render_frame(cx);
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
        assert_ne!(window.find("compose-encrypt").disabled(), Some(true));
        window.click("compose-to", cx);
        window.input(&format!("{}, bea@kastell.test", account.email), cx);
        window.click("compose-subject", cx);
        window.input(&subject, cx);
        window.click("compose-body", cx);
        window.input("Streng geheim", cx);
        window.click("compose-encrypt", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("compose-missing-keys").label(),
            Some("Für diese Empfänger fehlt ein öffentlicher Schlüssel: bea@kastell.test")
        );
        window.click("compose-find-keys", cx);
    })
    .unwrap();
    // The test domain publishes no keys, so the search finds nothing.
    let compose = cx.update(|cx| main.read(cx).compose_view().cloned().unwrap());
    wait_until(cx, |cx| cx.update(|cx| !compose.read(cx).is_finding_keys()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("compose-error").label(),
            Some(
                "Kein Schlüssel gefunden für: bea@kastell.test. Bitte den Schlüssel in den Einstellungen importieren."
            )
        );
        window.click("compose-send", cx);
        window.render_frame(cx);
        assert!(window.find("compose-error").label().unwrap().contains("bea@kastell.test"));
        window.click("compose-to", cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(&account.email.to_string(), cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("compose-missing-keys").is_none());
        window.click("compose-send", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).toast().is_some()));
    let sent = cx.update(|cx| main.read(cx).toast().unwrap().undo.as_ref().unwrap().1.clone());
    let email = futures_block_on(state.run({
        let (core, account, id) = (core.clone(), account.clone(), sent.email_id.clone());
        async move { core.email(&account, &id).await.unwrap().unwrap() }
    }));
    assert_eq!(email.subject.as_deref(), Some("..."), "the server never sees the subject");

    // Reading: the reader decrypts and says so.
    let inbox = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some()));
    let thread = email.thread_id.clone();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread, cx)));
    wait_until(cx, |cx| {
        cx.update(|cx| matches!(mail_view(&main, cx).read(cx).protection(0), Some(Protected::Opened(_))))
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("reader").label(), Some(subject.as_str()));
        assert_eq!(
            window.find("protection-0").label().map(str::to_owned),
            Some(format!("Verschlüsselt und signiert von {}", account.email))
        );
    })
    .unwrap();

    // Answering an encrypted message encrypts the answer.
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.reply(false, cx)));
    wait_until(cx, editing);
    cx.update(|cx| {
        let compose = main.read(cx).compose_view().unwrap().read(cx);
        let draft = compose.current_draft(cx);
        assert!(draft.encrypt && draft.sign);
        assert_eq!(draft.subject, format!("Re: {subject}"));
        assert!(draft.body.contains("> Streng geheim"));
    });
}

/// An S/MIME certificate is imported from a .p12 file; a message to oneself
/// goes out signed and encrypted with it and opens decrypted in the reader.
#[gpui_kit::test]
fn imports_an_smime_certificate_and_sends_encrypted_mail(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::Protected;
    let Some((state, account)) = stalwart_account() else { return };
    let core = state.core.clone();
    let p12 = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../kastell-core/src/crypto/testdata/martin.p12");
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("S/MIME {tag}");
    let (window, main) = open_main_window_with(cx, state.clone());
    let encryption = |main: &Entity<MainWindow>, cx: &gpui_kit::App| {
        main.read(cx).settings_view().unwrap().read(cx).encryption_view().cloned().unwrap()
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-encryption", account.id)), cx);
        window.render_frame(cx);
        assert!(window.try_find("smime-subject").is_none());
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click("smime-password", cx);
        window.input("martin-pw", cx);
    })
    .unwrap();
    let view = cx.update(|cx| encryption(&main, cx));
    cx.update(|cx| view.update(cx, |view, cx| view.import_smime_from(p12.clone(), cx)));
    cx.update(|cx| assert!(view.read(cx).smime().is_some_and(|c| c.has_email(&account.email.to_string()))));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("smime-subject").is_some());
        window.click("nav-mail", cx);
        window.render_frame(cx);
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
        // S/MIME is the only scheme of this account, so there is no switch.
        assert!(window.try_find("compose-smime").is_none());
        assert_ne!(window.find("compose-encrypt").disabled(), Some(true));
        assert!(window.try_find("compose-find-keys").is_none());
        window.click("compose-to", cx);
        window.input(&account.email.to_string(), cx);
        window.click("compose-subject", cx);
        window.input(&subject, cx);
        window.click("compose-body", cx);
        window.input("Nur für mich", cx);
        window.click("compose-encrypt", cx);
        window.render_frame(cx);
        assert!(window.try_find("compose-missing-keys").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert!(draft.smime && draft.sign && draft.encrypt);
    });
    cx.update_window(window.into(), |_, window, cx| window.click("compose-send", cx)).unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).toast().is_some()));
    let sent = cx.update(|cx| main.read(cx).toast().unwrap().undo.as_ref().unwrap().1.clone());
    let email = futures_block_on(state.run({
        let (core, account, id) = (core.clone(), account.clone(), sent.email_id.clone());
        async move { core.email(&account, &id).await.unwrap().unwrap() }
    }));
    // S/MIME keeps the subject visible.
    assert_eq!(email.subject.as_deref(), Some(subject.as_str()));

    let inbox = futures_block_on(state.run({
        let (core, account) = (core.clone(), account.clone());
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some()));
    let thread = email.thread_id.clone();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread, cx)));
    wait_until(cx, |cx| {
        cx.update(|cx| matches!(mail_view(&main, cx).read(cx).protection(0), Some(Protected::Opened(_))))
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = window.find("protection-0").label().map(str::to_owned).unwrap();
        assert!(label.starts_with("Verschlüsselt"), "{label}");
    })
    .unwrap();

    // The answer uses S/MIME again.
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.reply(false, cx)));
    wait_until(cx, editing);
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert!(draft.smime && draft.encrypt && draft.sign);
    });
}

/// Under the mouse a row swaps its time for quick actions; the settings
/// choose which ones show.
#[gpui_kit::test]
fn shows_quick_actions_under_the_mouse(cx: &mut TestAppContext) {
    use kastell_core::model::MailboxRole;
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Schnell {tag}");
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap() }
    }));
    deliver(&state, &account, &inbox, &subject);
    let (window, main) = open_main_window_with(cx, state.clone());

    // Choose "Reply" in addition to the default star and bin.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click("settings-nav-appearance", cx);
        window.render_frame(cx);
        assert!(window.try_find("quick-actions-settings").is_some());
        window.click("quick-action-option-reply", cx);
        window.render_frame(cx);
        window.click("nav-mail", cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    cx.update(|cx| {
        let chosen: Vec<_> = kastell_desktop::list_settings::list_settings(cx).quick_actions.iter().collect();
        use kastell_desktop::list_settings::QuickAction;
        assert_eq!(chosen, [QuickAction::Reply, QuickAction::Flag, QuickAction::Delete]);
    });
    let found = std::cell::RefCell::new(None);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            let entry = view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str())).cloned();
            let done = entry.is_some();
            *found.borrow_mut() = entry;
            done
        })
    });
    let entry = found.into_inner().unwrap();
    let (thread, email_id) = (entry.email.thread_id.clone(), entry.email.id.clone());
    let row = format!("thread-{thread}");
    let id = |name: &str| gpui_kit::SharedString::from(format!("{name}-{thread}"));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::SharedString::from(format!("list-date-{email_id}"))).is_some());
        assert!(window.try_find(id("quick-actions")).is_none());
        window.hover(gpui_kit::SharedString::from(row.clone()), cx);
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::SharedString::from(format!("list-date-{email_id}"))).is_none());
        assert!(window.try_find(id("quick-reply")).is_some());
        assert!(window.try_find(id("quick-reply-all")).is_none());
        window.click(id("quick-flag"), cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).hovered_row(), Some(row.as_str())));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            mail_view(&main, cx).read(cx).listing().iter().any(|e| e.email.thread_id == thread && e.email.is_flagged())
        })
    });
    // The button acts on the row without opening the conversation.
    cx.update(|cx| assert!(mail_view(&main, cx).read(cx).open_thread().is_none()));

    // Leaving the row brings the time back.
    cx.update_window(window.into(), |_, window, cx| {
        window.hover("search", cx);
        window.render_frame(cx);
        assert!(window.try_find(id("quick-actions")).is_none());
        assert!(window.try_find(gpui_kit::SharedString::from(format!("list-date-{email_id}"))).is_some());
        window.hover(gpui_kit::SharedString::from(row.clone()), cx);
        window.render_frame(cx);
        window.click(id("quick-delete"), cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!mail_view(&main, cx).read(cx).listing().iter().any(|e| e.email.thread_id == thread));
    });
    let in_trash = futures_block_on(state.run({
        let (core, account, thread) = (state.core.clone(), account.clone(), thread.clone());
        async move {
            let trash = core.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            for _ in 0..40 {
                let members = client.thread_members(std::slice::from_ref(&thread)).await.unwrap();
                if members.iter().any(|e| e.is_in(&trash)) {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            false
        }
    }));
    assert!(in_trash, "the bin moves the conversation to the trash");
}

/// An invitation shows as a card; answering it adds the meeting to the
/// calendar with the answer.
#[gpui_kit::test]
fn answers_a_meeting_invitation(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let title = format!("Planung {tag}");
    let ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Kastell test//EN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
         UID:{tag}@example.org\r\nDTSTAMP:20261217T120000Z\r\nDTSTART:20261221T090000Z\r\nDTEND:20261221T100000Z\r\n\
         SUMMARY:{title}\r\nLOCATION:Raum 4\r\nORGANIZER;CN=Grace:mailto:grace@example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        account.email
    );
    let core = state.core.clone();
    let (inbox, email_id) = futures_block_on(state.run({
        let (account, title) = (account.clone(), title.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let blob = client.upload(ics.into_bytes(), "text/calendar").await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "from": [{"name": "Grace", "email": "grace@example.org"}],
                "subject": format!("Einladung: {title}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "multipart/mixed", "subParts": [
                    {"type": "text/plain", "partId": "1"},
                    {"type": "text/calendar", "blobId": blob.blob_id, "name": "invite.ics"}
                ]},
                "bodyValues": {"1": {"value": "Kommst du?"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            let responses =
                client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            let id = responses[0].1["created"]["e"]["id"].as_str().unwrap_or_else(|| panic!("{:?}", responses[0].1));
            (inbox, id.to_owned())
        }
    }));
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    let thread = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let found = mail_view(&main, cx).read(cx).listing().iter().find(|e| e.email.id == email_id).cloned();
            if let Some(entry) = &found {
                *thread.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread = thread.into_inner();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread, cx)));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).invitation(0).is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("invitation-0").label(), Some(format!("Einladung: {title}").as_str()));
        assert_eq!(window.find("invitation-status-0").label(), Some("Noch nicht beantwortet."));
        assert_eq!(window.find("invitation-accept-0").label(), Some("Zusagen"));
        window.click("invitation-accept-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            !view.is_answering() && view.invitation(0).and_then(|i| i.reply()).is_some()
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("invitation-status-0").label(), Some("Du hast zugesagt."));
    })
    .unwrap();
    let events = state.core.cached_events(account.id).unwrap();
    let event = events.iter().find(|e| e.title() == title).expect("the meeting is in the calendar");
    assert_eq!(event.location(), "Raum 4");

    let (core, id) = (state.core.clone(), event.id.clone());
    futures_block_on(state.run(async move { core.delete_event(&account, &id).await.unwrap() }));
}

/// "Report spam" moves a conversation to the junk folder with `$junk`;
/// there, "Not spam" brings it back with `$notjunk`.
#[gpui_kit::test]
fn reports_spam_and_brings_it_back(cx: &mut TestAppContext) {
    use kastell_core::model::MailboxRole;
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let subject = format!("Gewinnspiel {tag}");
    let core = state.core.clone();
    let (inbox, junk) = futures_block_on(state.run({
        let account = account.clone();
        async move {
            let inbox = core.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
            let junk = core.mailbox_with_role(&account, MailboxRole::Junk).await.unwrap();
            (inbox, junk)
        }
    }));
    deliver(&state, &account, &inbox, &subject);
    let (window, main) = open_main_window_with(cx, state.clone());

    // Opens the mailbox and the conversation with the subject.
    let open = |cx: &mut TestAppContext, mailbox: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{mailbox}", account.id)), cx);
        })
        .unwrap();
        let thread = std::cell::RefCell::new(String::new());
        wait_until(cx, |cx| {
            cx.update(|cx| {
                let view = mail_view(&main, cx).read(cx);
                let found =
                    view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str())).cloned();
                if let Some(entry) = &found {
                    *thread.borrow_mut() = entry.email.thread_id.clone();
                }
                found.is_some()
            })
        });
        let thread = thread.into_inner();
        cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread.clone(), cx)));
        wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
        thread
    };
    // The keywords of the conversation's message, once it is in `mailbox`.
    let wait_in = |mailbox: &str, thread: &str| {
        let core = state.core.clone();
        let (account, mailbox, thread) = (account.clone(), mailbox.to_owned(), thread.to_owned());
        futures_block_on(state.run(async move {
            let client = core.connect(&account).await.unwrap();
            for _ in 0..40 {
                let members = client.thread_members(std::slice::from_ref(&thread)).await.unwrap();
                if let Some(email) = members.into_iter().find(|e| e.is_in(&mailbox)) {
                    return email.keywords;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("the conversation did not arrive in {mailbox}");
        }))
    };

    let thread = open(cx, &inbox);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("thread-junk").label(), Some("Als Spam melden"));
        window.click("thread-junk", cx);
    })
    .unwrap();
    let keywords = wait_in(&junk, &thread);
    assert!(keywords.contains_key("$junk") && !keywords.contains_key("$notjunk"));

    open(cx, &junk);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("thread-not-junk").label(), Some("Kein Spam"));
        window.click("thread-not-junk", cx);
    })
    .unwrap();
    let keywords = wait_in(&inbox, &thread);
    assert!(keywords.contains_key("$notjunk") && !keywords.contains_key("$junk"));
}

/// The account page shows how much of the server's space the account uses.
#[gpui_kit::test]
fn shows_the_storage_quota(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-account", account.id)), cx);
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
        window.click("security-storage-open", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let page = main.read(cx).settings_view().unwrap().read(cx).page();
        assert_eq!(page, kastell_desktop::account_settings::AccountPage::Encryption, "the button leads there");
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

/// The encryption page lets the server store incoming mail encrypted with
/// the account's own key, after a confirmation, and turns it off again.
/// Runs on a user of its own, so the other tests keep reading plain mail.
#[gpui_kit::test]
fn encrypts_stored_mail_with_the_own_key(cx: &mut TestAppContext) {
    use kastell_core::jmap::StorageEncryption;
    let Some((state, account)) = stalwart_account_of("KASTELL_TEST_VAULT_EMAIL") else { return };
    // A run that stopped half-way may have left it on.
    let core = state.core.clone();
    let off = account.clone();
    futures_block_on(state.run(async move { core.disable_storage_encryption(&off).await })).unwrap();
    let (window, main) = open_main_window_with(cx, state);
    let encryption = |main: &Entity<MainWindow>, cx: &gpui_kit::App| {
        main.read(cx).settings_view().unwrap().read(cx).encryption_view().cloned().unwrap()
    };
    let storage = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = encryption(&main, cx);
            let view = view.read(cx);
            (!view.is_storage_busy()).then(|| view.storage().cloned()).flatten()
        })
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-encryption", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| storage(cx) == Some(StorageEncryption::Disabled));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("storage-encryption").is_some());
        assert!(window.try_find("storage-enable-openpgp").is_none(), "needs a key first");
        window.click("crypto-create-key", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| encryption(&main, cx).read(cx).key().is_some()));
    let fingerprint = cx.update(|cx| encryption(&main, cx).read(cx).key().unwrap().fingerprint());
    assert!(cx.update(|cx| encryption(&main, cx).read(cx).suggests_storage()), "a new key suggests encrypting");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-5000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click("storage-enable-openpgp", cx);
        window.render_frame(cx);
        assert!(window.find("storage-confirm-text").visible(), "asks about a backup first");
        window.click("storage-confirm", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        let failed = cx.update(|cx| {
            matches!(
                encryption(&main, cx).read(cx).notice(),
                Some(kastell_desktop::encryption_settings::Notice::Failed(_))
            )
        });
        failed || matches!(storage(cx), Some(StorageEncryption::Enabled { .. }))
    });
    cx.update(|cx| {
        let view = encryption(&main, cx);
        let notice = view.read(cx).notice().cloned();
        assert!(!matches!(notice, Some(kastell_desktop::encryption_settings::Notice::Failed(_))), "{notice:?}");
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let status = window.find("storage-status").label().unwrap().replace(' ', "");
        assert!(status.contains(&fingerprint), "{status}");
        assert!(window.try_find("storage-foreign-key").is_none(), "Kastell holds the key");
        window.click("storage-disable", cx);
    })
    .unwrap();
    wait_until(cx, |cx| storage(cx) == Some(StorageEncryption::Disabled));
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

/// The security page turns two-factor sign-in on with a code from the QR
/// code's secret (Kastell moving to an app password of its own), creates and
/// revokes an app password, and turns two-factor off again. Runs on a user
/// of its own: meanwhile its password alone is refused.
#[gpui_kit::test]
fn sets_up_two_factor_sign_in_and_app_passwords(cx: &mut TestAppContext) {
    use kastell_core::totp::now;
    use kastell_desktop::security_settings::TwoFactor;
    let Some((state, account)) = stalwart_account_of("KASTELL_TEST_GUARD_EMAIL") else { return };
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let core = state.core.clone();
    let runner = state.clone();
    let (window, main) = open_main_window_with(cx, state);
    let security = |main: &Entity<MainWindow>, cx: &gpui_kit::App| {
        main.read(cx).settings_view().unwrap().read(cx).security_view().cloned().unwrap()
    };
    let two_factor = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = security(&main, cx);
            let view = view.read(cx);
            (!view.is_busy()).then(|| view.two_factor().clone())
        })
    };
    let replace = |window: &mut Window, cx: &mut gpui_kit::App, id: &'static str, text: &str| {
        window.click(id, cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(text, cx);
    };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-security", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| two_factor(cx) == Some(TwoFactor::Off));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("security-sign-in").is_some(), "a password account can replace its password");
        window.click("two-factor-setup", cx);
        window.render_frame(cx);
        assert!(window.try_find("two-factor-qr").is_some());
    })
    .unwrap();
    let Some(TwoFactor::SettingUp(secret)) = two_factor(cx) else { panic!("setting up") };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("two-factor-secret").label(), Some(secret.grouped().as_str()));
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-5000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        replace(window, cx, "two-factor-password", &password);
        replace(window, cx, "two-factor-code", &secret.code_at(now()));
        window.click("two-factor-enable", cx);
    })
    .unwrap();
    wait_until(cx, |cx| two_factor(cx) == Some(TwoFactor::On));
    let own = cx.update(|cx| {
        let entry = main.read(cx).settings_view().unwrap().read(cx).account().clone();
        entry.app_password_id.expect("Kastell signs in with its own app password")
    });

    // An app password for the phone: shown once, then revoked.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("two-factor-on").is_some());
        replace(window, cx, "app-password-description", "Handy");
        window.click("app-password-create", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = security(&main, cx);
            let view = view.read(cx);
            view.new_secret().is_some() && view.app_passwords().iter().any(|p| p.description == "Handy")
        })
    });
    let phone = cx.update(|cx| {
        security(&main, cx).read(cx).app_passwords().iter().find(|p| p.description == "Handy").unwrap().id.clone()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("app-password-new").is_some());
        assert!(
            window.try_find(gpui_kit::SharedString::from(format!("app-password-delete-{own}"))).is_none(),
            "Kastell's own cannot be revoked here"
        );
        window.click("app-password-done", cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("app-password-delete-{phone}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = security(&main, cx);
            let view = view.read(cx);
            !view.is_busy() && view.app_passwords().iter().all(|p| p.id != phone)
        })
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        replace(window, cx, "two-factor-password", &password);
        replace(window, cx, "two-factor-code", &secret.code_at(now() + 30));
        window.click("two-factor-disable", cx);
    })
    .unwrap();
    wait_until(cx, |cx| two_factor(cx) == Some(TwoFactor::Off));
    // Leave the user as it was: without Kastell's app password.
    let cleanup = account.clone();
    futures_block_on(runner.run(async move { core.delete_app_password(&cleanup, &own).await })).unwrap();
}

/// While a conversation comes from the server, the reader shows a
/// placeholder in its shape and the row is marked at once; then the
/// conversation replaces it.
#[gpui_kit::test]
fn shows_a_placeholder_while_a_conversation_loads(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap() }
    }));
    let subject = format!("Skelett {tag}");
    deliver(&state, &account, &inbox, &subject);
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    let thread = std::cell::RefCell::new(String::new());
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            let found = view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject.as_str()));
            if let Some(entry) = found {
                *thread.borrow_mut() = entry.email.thread_id.clone();
            }
            found.is_some()
        })
    });
    let thread = thread.into_inner();
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread.clone(), cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("reader-loading").label(), Some("Lade Nachricht …"));
        assert!(window.try_find("reader").is_none(), "no old conversation under the placeholder");
    })
    .unwrap();
    assert_eq!(cx.update(|cx| mail_view(&main, cx).read(cx).opening().map(str::to_owned)), Some(thread.clone()));

    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("reader-loading").is_none());
        assert_eq!(window.find("reader").label(), Some(subject.as_str()));
    })
    .unwrap();
    assert!(cx.update(|cx| mail_view(&main, cx).read(cx).opening().is_none()));

    // Loading the open conversation again keeps it on screen.
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread, cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("reader-loading").is_none());
        assert!(window.try_find("reader").is_some());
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
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", dav.id)), cx);
        window.render_frame(cx);
        for page in ["identities", "security", "filters", "vacation", "encryption"] {
            let id = gpui_kit::SharedString::from(format!("settings-nav-{}-{page}", dav.id));
            assert!(window.try_find(id).is_none(), "no {page} page");
        }
        assert!(window.find("connection-dav-calendars").visible(), "opens on the connection page");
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
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-connection", account.id)), cx);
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
    wait_until(cx, |cx| cx.update(|cx| *page.read(cx).status() == Status::Switched));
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
