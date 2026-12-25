//! Reading, finding and organising mail.

use super::*;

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
    let dot = cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        let entry = view.listing().iter().find(|e| e.email.thread_id == thread_id).unwrap();
        gpui_kit::SharedString::from(format!("unread-{}", entry.email.id))
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(dot.clone()).label(), Some("Ungelesen"));
        // The dot belongs to the left end of the row, which chooses it.
        window.click(dot.clone(), cx);
        assert_eq!(mail_view(&main, cx).read(cx).checked(), std::slice::from_ref(&thread_id));
        window.render_frame(cx);
        assert!(window.try_find(dot.clone()).is_some(), "the checkbox does not take the place of the dot");
        window.click(dot.clone(), cx);
        assert!(mail_view(&main, cx).read(cx).checked().is_empty());
        for density in kastell_desktop::list_settings::Density::ALL {
            mail_view(&main, cx).update(cx, |view, cx| view.set_density(density, cx));
            window.render_frame(cx);
            assert!(window.find(dot.clone()).visible(), "no dot in {density:?}");
        }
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
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(dot.clone()).is_none(), "a read message has no dot");
    })
    .unwrap();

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
        assert_eq!(
            window.find("compose-to-pill-0").label(),
            Some("Newsletter <news@kastell.test>, nicht in deinen Kontakten")
        );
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
        show_account_page(window, &account, "vacation", cx);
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
        body.update(cx, |body, cx| body.set_text("", cx));
        window.click("vacation-save", cx);
        window.render_frame(cx);
        assert_eq!(window.find("vacation-error").label(), Some("Bitte gib einen Text für die Antwort ein."));
        replace(window, cx, "vacation-from".into(), "01.01.2099");
        replace(window, cx, "vacation-to".into(), "15.01.2099");
        replace(window, cx, "vacation-subject".into(), &format!("Weg {tag}"));
        body.update(cx, |body, cx| body.set_text("Bin im Urlaub.", cx));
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
        assert_eq!(
            window.find(gpui_kit::SharedString::from(format!("filter-move-{new}"))).label(),
            Some("In „Papierkorb“ verschieben")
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
    assert_eq!(rule.move_to.as_ref().map(|m| &m.name), Some(&trash.name), "the server keeps its own name");
    assert!(rule.mark_read && !rule.flag);
    assert!(filters.active);

    // Clean up: no vacation reply and no rules for the other tests.
    futures_block_on(runner.run(async move {
        let vacation = core.vacation(&account).await.unwrap();
        core.save_vacation(&account, &kastell_core::model::Vacation::default(), &vacation).await.unwrap();
        let filters = core.filters(&account).await.unwrap();
        core.save_filters(&account, &[], &filters).await.unwrap();
    }));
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
        // The menu covers rows; a click in it must not reach them.
        window.render_frame(cx);
        for entry in mail_view(&main, cx).read(cx).listing().to_vec() {
            let row = gpui_kit::SharedString::from(format!("thread-{}", entry.email.thread_id));
            assert_eq!(window.find(row).selected(), Some(false), "the menu opened the message below it");
        }
        window.click("list-single", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_loading()));
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.density(), Density::Compact);
        assert!(!view.options().grouped);
        assert!(view.listing().iter().all(|e| e.thread_size == 1));
        assert!(view.open_thread().is_none());
        assert!(view.listing().iter().any(|e| e.email.id == starred && e.email.is_unread()));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        // The menu still covers the rows; a click anywhere else closes it.
        window.click("search", cx);
        window.render_frame(cx);
        assert!(!mail_view(&main, cx).read(cx).is_view_menu_open());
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

    // The scrollbar has a gutter of its own: the rows end before it, so it
    // never covers their dates and icons.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let area = window.find("message-scroll").bounds();
        let row = window.find(first.clone()).bounds();
        let gutter = gpui_kit::component::scroll::Scrollbar::width();
        assert!(row.right() <= area.right() - gutter, "row {row:?} reaches into the scrollbar of {area:?}");
        assert!(row.right() >= area.right() - gutter - px(1.), "the rows still fill the list: {row:?} in {area:?}");
    })
    .unwrap();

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
                    {"type": "text/plain", "blobId": blob.blob_id, "name": "../rechnung.txt", "disposition": "attachment"},
                    {"type": "text/plain", "blobId": blob.blob_id, "name": "rechnung.exe", "disposition": "attachment"}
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
    let folder = opened.parent().unwrap().parent().unwrap();
    assert!(folder.starts_with(std::env::temp_dir()), "{opened:?}");
    assert!(opened.metadata().unwrap().permissions().readonly());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o077, 0, "nobody else can look into it");
    }
    assert_eq!(opened.file_name().unwrap(), "_rechnung.txt", "no way out of the folder");
    assert_eq!(std::fs::read(&opened).unwrap(), content);

    // A file that could be a program only opens after a warning.
    let risky = |cx: &mut TestAppContext| cx.update(|cx| mail_view(&main, cx).read(cx).risky_attachment(0));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("attachment-open-0-1", cx);
        window.render_frame(cx);
        let warning = window.find("attachment-risky-0").label().unwrap().to_owned();
        assert!(warning.starts_with("„rechnung.exe“ ist eine Datei vom Typ „.exe“."), "{warning}");
        window.click("attachment-risky-cancel-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("attachment-risky-0").is_none());
    })
    .unwrap();
    assert_eq!(risky(cx), None);
    let last = cx.update(|cx| mail_view(&main, cx).read(cx).last_attachment().map(std::path::Path::to_owned));
    assert_eq!(last.as_ref(), Some(&opened), "nothing was opened");
    cx.update_window(window.into(), |_, window, cx| {
        window.click("attachment-open-0-1", cx);
        window.render_frame(cx);
        window.click("attachment-risky-open-0", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| mail_view(&main, cx).read(cx).last_attachment().is_some_and(|p| p.ends_with("rechnung.exe")))
    });
    assert_eq!(risky(cx), None);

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

    // While conversations are chosen, a click on a row takes it out or adds
    // it, on its text and beside its checkbox, and opens nothing.
    let row = |id: &str| gpui_kit::SharedString::from(format!("thread-{id}"));
    let edge = gpui_kit::point(gpui_kit::px(4.), gpui_kit::px(4.));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(row(&b), cx);
        window.render_frame(cx);
        window.click_at(row(&a), edge, cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.checked(), [c.clone(), a.clone()]);
        assert!(view.open_thread().is_none());
    });

    // Taking out the last one ends the choice. The left end of a row starts
    // a new one, and Shift on a checkbox chooses everything in between.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(row(&a), cx);
        window.click(row(&c), cx);
        window.render_frame(cx);
        assert!(window.try_find("selection-bar").is_none());
        window.click_at(row(&c), edge, cx);
        window.render_frame(cx);
        window.click_with_modifiers(check(&a), gpui_kit::Modifiers::shift(), cx);
    })
    .unwrap();
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        assert_eq!(view.checked(), [c.clone(), b.clone(), a.clone()]);
        assert!(view.open_thread().is_none());
    });

    // What was chosen does not stay chosen behind the results of a search.
    cx.update_window(window.into(), |_, window, cx| {
        let view = mail_view(&main, cx).clone();
        view.update(cx, |view, cx| view.search_for(&tag, window, cx));
        assert!(view.read(cx).checked().is_empty());
        view.update(cx, |view, cx| view.select_all(cx));
        view.update(cx, |view, cx| view.clear_search(window, cx));
        assert!(view.read(cx).checked().is_empty());
        view.update(cx, |view, cx| view.select_all(cx));
    })
    .unwrap();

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
    // Tall enough that the appearance page fits without scrolling.
    let (window, main) = open_main_window_sized(cx, state.clone(), size(px(1100.), px(1000.)));

    // Choose "Reply" in addition to the default star and bin.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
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
        assert_eq!(chosen, [QuickAction::Reply, QuickAction::Flag, QuickAction::Pin, QuickAction::Delete]);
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
/// The pin quick action keeps a conversation above all newer ones, set
/// apart, until it is taken off again.
#[gpui_kit::test]
fn pins_conversations_to_the_top(cx: &mut TestAppContext) {
    use kastell_core::model::MailboxRole;
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let (old, new) = (format!("Alt {tag}"), format!("Neu {tag}"));
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let account = account.clone();
        async move { core.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap() }
    }));
    deliver(&state, &account, &inbox, &old);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    deliver(&state, &account, &inbox, &new);
    let (window, main) = open_main_window_with(cx, state.clone());
    let entry = |cx: &mut TestAppContext, subject: &str| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            view.listing().iter().find(|e| e.email.subject.as_deref() == Some(subject)).cloned()
        })
    };
    wait_until(cx, |cx| entry(cx, &old).is_some() && entry(cx, &new).is_some());
    let old_entry = entry(cx, &old).unwrap();
    let (thread, email_id) = (old_entry.email.thread_id.clone(), old_entry.email.id.clone());
    let first_row = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            view.rows().first().map(|(e, pinned)| (e.email.thread_id.clone(), *pinned))
        })
    };
    assert_ne!(first_row(cx).map(|(t, _)| t), Some(thread.clone()), "newer mail comes first");

    let row = gpui_kit::SharedString::from(format!("thread-{thread}"));
    let pin = gpui_kit::SharedString::from(format!("quick-pin-{thread}"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.hover(row.clone(), cx);
        window.render_frame(cx);
        window.click(pin.clone(), cx);
    })
    .unwrap();
    wait_until(cx, |cx| first_row(cx) == Some((thread.clone(), true)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::SharedString::from(format!("pinned-{email_id}"))).is_some());
    })
    .unwrap();
    // The server keeps the pin, so it is still on top after a refresh.
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.refresh(cx)));
    std::thread::sleep(std::time::Duration::from_millis(300));
    wait_until(cx, |cx| first_row(cx) == Some((thread.clone(), true)));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.hover(row.clone(), cx);
        window.render_frame(cx);
        window.click(pin.clone(), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !mail_view(&main, cx).read(cx).is_pinned(&thread)));
    assert_ne!(first_row(cx).map(|(t, _)| t), Some(thread.clone()), "back in its place");
}

#[gpui_kit::test]
fn answers_a_meeting_invitation(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let title = format!("Planung {tag}");
    // A meeting tomorrow: a fixed date would put it in the past one day.
    let start = jiff::Timestamp::now() + jiff::ToSpan::hours(24);
    let ical = |at: jiff::Timestamp| at.strftime("%Y%m%dT%H%M%SZ").to_string();
    let ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Kastell test//EN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
         UID:{tag}@example.org\r\nDTSTAMP:20261217T120000Z\r\nDTSTART:{}\r\nDTEND:{}\r\n\
         SUMMARY:{title}\r\nLOCATION:Raum 4\r\nORGANIZER;CN=Grace:mailto:grace@example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        ical(start),
        ical(start + jiff::ToSpan::hours(1)),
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

/// A click on the one-time code of a message copies it, and so do the menu
/// of the message and the shortcut. Other messages offer no code.
#[gpui_kit::test]
fn copies_the_code_of_a_message(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let mail = |subject: String, body: &str| {
                serde_json::json!({
                    "mailboxIds": {inbox.clone(): true},
                    "from": [{"name": "Beispieldienst", "email": "login@kastell.test"}],
                    "subject": subject,
                    "receivedAt": jiff::Timestamp::now().to_string(),
                    "bodyStructure": {"type": "text/html", "partId": "1"},
                    "bodyValues": {"1": {"value": body}}
                })
            };
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {
                "code": mail(format!("Anmeldung {tag}"), "<p>482 913</p><p>ist dein Sicherheitscode.</p>"),
                "order": mail(format!("Bestellung {tag}"), "<p>482913</p><p>ist deine Bestellnummer.</p>")
            }});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            inbox
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("mailbox-{}-{inbox}", account.id)), cx);
    })
    .unwrap();
    let open = |cx: &mut TestAppContext, subject: String| {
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
        // Not with a click on the row: mail of other tests may have pushed
        // it out of sight.
        cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread(thread.clone(), cx)));
        wait_until(cx, |cx| {
            cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some_and(|t| t.thread_id == thread))
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    let copied = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("vorher".into()));
        text
    };
    // Clicks into the first line of the message, this far from its left edge.
    let click_line = |cx: &mut TestAppContext, x: f32| {
        cx.update_window(window.into(), |_, window, cx| {
            let body = mail_view(&main, cx).read(cx).body(0).unwrap().read(cx).bounds();
            let message = window.find("message-0").bounds();
            let offset = body.origin + gpui_kit::point(px(x), px(10.)) - message.origin;
            window.click_at("message-0", offset, cx);
        })
        .unwrap();
    };
    let shortcut = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.press(if cfg!(target_os = "macos") { "cmd-shift-c" } else { "ctrl-shift-c" }, cx);
        })
        .unwrap();
    };

    open(cx, format!("Anmeldung {tag}"));
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("vorher".into()));
    assert_eq!(copied(cx), "vorher", "nothing is copied without a click");
    click_line(cx, 15.);
    assert_eq!(copied(cx), "482913", "a click on the code");
    // Digits and icon copy, the empty rest of the line does not.
    let mut spots = Vec::new();
    for x in (0..160_u8).step_by(4) {
        click_line(cx, f32::from(x));
        spots.push(copied(cx) == "482913");
    }
    assert!(spots.iter().filter(|hit| **hit).count() >= 12, "digits and icon copy: {spots:?}");
    assert_eq!(spots.last(), Some(&false), "the rest of the line does not: {spots:?}");
    shortcut(cx);
    assert_eq!(copied(cx), "482913", "the shortcut");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("message-0", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let item = window.within("popup-menu").find_by_label("Sicherheitscode kopieren");
        window.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    assert_eq!(copied(cx), "482913", "the menu of the message");

    open(cx, format!("Bestellung {tag}"));
    click_line(cx, 15.);
    shortcut(cx);
    assert_eq!(copied(cx), "vorher", "an order number is no code");
}

/// The context menu of a message copies its text, shows its source and
/// opens it in the browser; "Details" in the header lists the main facts
/// and, under "Erweiterte Details", every header field.
#[gpui_kit::test]
fn message_menu_details_and_source(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::{SourceState, SourceTab};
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
                "subject": format!("Quelle {tag}"),
                "header:X-Kastell-Probe:asText": format!("probe-{tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/html", "partId": "1"},
                "bodyValues": {"1": {"value": format!("<p style=\"color:#123456\">Hallo {tag}</p>")}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            inbox
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    let subject = format!("Quelle {tag}");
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
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));

    // "Details" lists the main facts, up to the folder.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let toggle = window.find("details-toggle-0");
        assert_eq!(toggle.label(), Some("Details"));
        assert_eq!(toggle.expanded(), Some(false));
        assert!(window.try_find("details-0").is_none());
        window.click("details-toggle-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("details-0").label(), Some("Details der Nachricht"));
        assert_eq!(window.find("details-toggle-0").label(), Some("Details ausblenden"));
        assert_eq!(window.find("details-toggle-0").expanded(), Some(true));
        let from = window.find("details-0-reader-from");
        assert_eq!(from.label(), Some("Von: Ada <ada@kastell.test>"));
        assert!(window.try_find("details-0-details-folders").is_some());
        assert!(window.try_find("details-0-details-keywords").is_none());
        assert!(window.try_find("header-0-0").is_none());
        assert!(mail_view(&main, cx).read(cx).source(0).is_none(), "the source is not loaded before it is asked for");

        // "Erweiterte Details" adds the keywords and, once loaded, every
        // header field.
        let advanced = window.find("details-advanced-0");
        assert_eq!(advanced.label(), Some("Erweiterte Details"));
        assert_eq!(advanced.expanded(), Some(false));
        window.click("details-advanced-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("details-advanced-0").expanded(), Some(true));
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| matches!(mail_view(&main, cx).read(cx).source(0), Some(SourceState::Loaded(_))))
    });
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        let Some(SourceState::Loaded(source)) = view.source(0) else { unreachable!() };
        assert_eq!(source.header("X-Kastell-Probe").next(), Some(format!("probe-{tag}").as_str()));
        assert!(source.html.as_deref().is_some_and(|h| h.contains("color:#123456")), "{:?}", source.html);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("details-0-reader-from").is_some(), "the main facts stay");
        let probe = format!("X-Kastell-Probe: probe-{tag}");
        assert!(window.within("details-0").try_find_by_label(&probe).is_some(), "every header field is listed");

        // Hidden and shown again, the details start with the main facts.
        window.click("details-toggle-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("details-0").is_none());
        window.click("details-toggle-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("details-advanced-0").expanded(), Some(false));
        assert!(window.try_find("header-0-0").is_none());
    })
    .unwrap();

    // The menu: nothing selected yet, so "Copy" waits for "Select all".
    let open_menu = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click("message-0", cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let click_item = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let item = window.within("popup-menu").find_by_label(label);
            window.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    open_menu(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").label(), Some("Aktionen für die Nachricht"));
        let menu = window.within("popup-menu");
        assert_eq!(menu.find_by_label("Kopieren").disabled(), Some(true));
        for label in ["Alles auswählen", "Antworten", "Details ausblenden", "Quelltext anzeigen", "Im Browser öffnen"]
        {
            assert!(menu.try_find_by_label(label).is_some(), "{label} is in the menu");
        }
    })
    .unwrap();
    click_item(cx, "Alles auswählen");
    open_menu(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.within("popup-menu").find_by_label("Kopieren").disabled(), Some(true));
    })
    .unwrap();
    click_item(cx, "Kopieren");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert_eq!(copied, format!("Hallo {tag}"));

    // Text selected with the mouse copies with Ctrl+C.
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("vorher".into()));
    cx.update_window(window.into(), |_, window, cx| {
        window.click("details-toggle-0", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let bounds = mail_view(&main, cx).read(cx).body(0).unwrap().read(cx).bounds();
        let from = bounds.origin + gpui_kit::point(px(1.), px(4.));
        let to = gpui_kit::point(bounds.right() - px(1.), bounds.bottom() - px(2.));
        window.drag(from, to, cx);
        window.render_frame(cx);
        window.press(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" }, cx);
    })
    .unwrap();
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert_eq!(copied, format!("Hallo {tag}"));

    // The source: the HTML as written, then the whole message.
    open_menu(cx);
    click_item(cx, "Quelltext anzeigen");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("source-dialog").label(), Some(format!("Quelltext: {subject}").as_str()));
        let view = mail_view(&main, cx).read(cx);
        let dialog = view.source_dialog().unwrap();
        assert_eq!(dialog.tab(), SourceTab::Html);
        assert!(
            dialog.text(cx).contains(&format!("<p style=\"color:#123456\">Hallo {tag}</p>")),
            "{}",
            dialog.text(cx)
        );
        window.click("source-tab-raw", cx);
        window.render_frame(cx);
        let view = mail_view(&main, cx).read(cx);
        let text = view.source_dialog().unwrap().text(cx);
        assert!(text.contains(&format!("X-Kastell-Probe: probe-{tag}")), "{text}");
        assert!(text.contains(&format!("Subject: {subject}")), "{text}");
        window.click("source-close", cx);
        window.render_frame(cx);
        assert!(window.try_find("source-dialog").is_none());
    })
    .unwrap();

    // The browser gets the message as a page of its own, scripts off.
    open_menu(cx);
    click_item(cx, "Im Browser öffnen");
    let page = cx.update(|cx| mail_view(&main, cx).read(cx).last_browser_page().map(std::path::Path::to_path_buf));
    let page = std::fs::read_to_string(page.expect("a page was written")).unwrap();
    assert!(page.contains("script-src 'none'"), "{page}");
    assert!(page.contains(&format!("<title>{subject}</title>")), "{page}");
    assert!(page.contains("color:#123456"), "the sender's styles stay: {page}");
}

/// Offline the main facts still show, the advanced details say what went
/// wrong, and opening them again tries once more.
#[gpui_kit::test]
fn advanced_details_say_when_the_headers_cannot_be_loaded(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::SourceState;
    use serde_json::json;
    let account = offline_imap_account();
    let folders: Vec<kastell_core::model::Mailbox> =
        serde_json::from_value(json!([{"id": "INBOX", "name": "Inbox", "role": "inbox"}])).unwrap();
    let email: kastell_core::model::Email = serde_json::from_value(json!({
        "id": "a", "blobId": "a", "threadId": "a", "mailboxIds": {"INBOX": true}, "keywords": {"$seen": true},
        "from": [{"name": "Ada", "email": "ada@example.org"}], "subject": "Offline",
        "receivedAt": "2026-12-24T12:00:00Z", "textBody": [{"partId": "1", "type": "text/plain"}],
        "bodyValues": {"1": {"value": "Hallo"}},
    }))
    .unwrap();
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
        store.save_emails(account.id, std::slice::from_ref(&email), true).unwrap();
    });
    let (window, main) = open_main_window_with(cx, state);
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.select_thread("a".into(), cx)));
    let click = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    let wait_for_failure = |cx: &mut TestAppContext| {
        wait_until(cx, |cx| {
            cx.update(|cx| matches!(mail_view(&main, cx).read(cx).source(0), Some(SourceState::Failed(_))))
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let error = window.find("details-headers-error-0");
            assert!(error.label().is_some_and(|l| l.starts_with("Der Quelltext")), "{:?}", error.label());
            assert!(window.try_find("details-0-details-folders").is_some(), "the main facts stay");
        })
        .unwrap();
    };
    click(cx, "details-toggle-0");
    cx.update(|cx| assert!(mail_view(&main, cx).read(cx).source(0).is_none()));
    click(cx, "details-advanced-0");
    wait_for_failure(cx);

    click(cx, "details-advanced-0");
    click(cx, "details-advanced-0");
    cx.update(|cx| assert_eq!(mail_view(&main, cx).read(cx).source(0), Some(&SourceState::Loading)));
    wait_for_failure(cx);
}

/// Right-clicking a link in a message opens a menu for the link: other
/// actions for web pages, email addresses and phone numbers, also for linked
/// images and while text is selected. Anywhere else, and from the keyboard,
/// the menu of the message opens.
#[gpui_kit::test]
fn links_have_a_menu_of_their_own(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let core = state.core.clone();
    let inbox = futures_block_on(state.run({
        let (account, tag) = (account.clone(), tag.clone());
        async move {
            let inbox = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Inbox).await.unwrap();
            let client = core.connect(&account).await.unwrap();
            let body = "<p>Nur Text</p>\
                <p><a href=\"https://shop.example/a?x=1&amp;y=2\">Rechnung ansehen</a></p>\
                <p><a href=\"mailto:ada@example.org?subject=Hallo%20Ada\">Schreib mir</a></p>\
                <p><a href=\"tel:+4930%20123\">Ruf an</a></p>\
                <p><a href=\"https://shop.example/bild\"><img alt=\"Angebot\" width=\"200\" height=\"60\" \
                src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==\"></a></p>";
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox.clone(): true},
                "from": [{"name": "Ada", "email": "ada@kastell.test"}],
                "subject": format!("Links {tag}"),
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/html", "partId": "1"},
                "bodyValues": {"1": {"value": body}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
            inbox
        }
    }));
    let (window, main) = open_main_window_with(cx, state);
    let subject = format!("Links {tag}");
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
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("thread-{thread}")), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));

    // The menu a right click at `y` in the body opens: its name and items.
    let menu_at = |cx: &mut TestAppContext, y: f32| -> (String, Vec<String>) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let at = mail_view(&main, cx).read(cx).body(0).unwrap().read(cx).bounds().origin
                + gpui_kit::point(px(8.), px(y));
            window.simulate_mouse_move(at, cx);
            window.render_frame(cx);
            let press = gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Right,
                position: at,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(press), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let name = window.find("popup-menu").label().unwrap_or_default().to_owned();
            let menu = window.within("popup-menu");
            let labels = [
                "Im Browser öffnen",
                "Link kopieren",
                "Linkadresse kopieren",
                "E-Mail schreiben",
                "E-Mail-Adresse kopieren",
                "Anrufen",
                "Telefonnummer kopieren",
                "Kopieren",
                "Antworten",
            ];
            (name, labels.iter().filter(|l| menu.try_find_by_label(l).is_some()).map(|l| l.to_string()).collect())
        })
        .unwrap()
    };
    let close = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let choose = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let item = window.within("popup-menu").find_by_label(label);
            window.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let copied = |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();

    // Where the lines are, by what their menus offer.
    let bottom = cx.update(|cx| mail_view(&main, cx).read(cx).body(0).unwrap().read(cx).bounds().size.height);
    let mut lines: Vec<(f32, (String, Vec<String>))> = Vec::new();
    let mut y = 4.;
    while px(y) < bottom {
        let menu = menu_at(cx, y);
        if lines.last().is_none_or(|(_, last)| *last != menu) {
            lines.push((y, menu));
        }
        close(cx);
        y += 8.;
    }
    let line = |items: &[&str]| -> Vec<f32> {
        lines.iter().filter(|(_, (_, found))| found == items).map(|(y, _)| *y + 2.).collect()
    };
    let page = line(&["Im Browser öffnen", "Link kopieren", "Linkadresse kopieren"]);
    let [text, image] = page[..] else { panic!("two links to pages: {lines:?}") };
    let [mail] = line(&["E-Mail schreiben", "E-Mail-Adresse kopieren"])[..] else { panic!("{lines:?}") };
    let [phone] = line(&["Anrufen", "Telefonnummer kopieren"])[..] else { panic!("{lines:?}") };
    assert_eq!(lines[0].1, ("Aktionen für die Nachricht".into(), lines[0].1.1.clone()));
    assert!(lines[0].1.1.contains(&"Antworten".to_owned()), "{lines:?}");

    // Web pages, as text and as an image.
    assert_eq!(menu_at(cx, text).0, "Aktionen für den Link");
    choose(cx, "Im Browser öffnen");
    assert_eq!(cx.opened_url().as_deref(), Some("https://shop.example/a?x=1&y=2"));
    menu_at(cx, text);
    choose(cx, "Linkadresse kopieren");
    assert_eq!(copied(cx), "https://shop.example/a?x=1&y=2");
    menu_at(cx, image);
    choose(cx, "Link kopieren");
    assert_eq!(copied(cx), "https://shop.example/bild", "programs without rich text get the address");

    // Phone numbers and email addresses.
    menu_at(cx, phone);
    choose(cx, "Telefonnummer kopieren");
    assert_eq!(copied(cx), "+4930 123");
    menu_at(cx, mail);
    choose(cx, "E-Mail-Adresse kopieren");
    assert_eq!(copied(cx), "ada@example.org");

    // Selected text does not hide the menu of a link and can be copied.
    cx.update_window(window.into(), |_, window, cx| {
        mail_view(&main, cx).update(cx, |view, cx| view.select_body(0, window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    let selected = menu_at(cx, text);
    assert_eq!(selected.0, "Aktionen für den Link");
    assert_eq!(selected.1, ["Im Browser öffnen", "Link kopieren", "Linkadresse kopieren", "Kopieren"]);
    choose(cx, "Kopieren");
    assert!(copied(cx).contains("Nur Text"), "{}", copied(cx));

    // From the keyboard, the menu is for the message.
    cx.update_window(window.into(), |_, window, cx| {
        window.press("shift-f10", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popup-menu").label(), Some("Aktionen für die Nachricht"));
    })
    .unwrap();
    close(cx);

    // Writing opens the compose pane with what the link asks for.
    menu_at(cx, mail);
    choose(cx, "E-Mail schreiben");
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).compose_view().is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose").label(), Some("Hallo Ada"));
    })
    .unwrap();
}
