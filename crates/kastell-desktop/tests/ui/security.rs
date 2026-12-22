//! Encryption, keys and sign-in security.

use super::*;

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

/// Saves the draft of an encrypted message with a file and a remote image as
/// a device with a new key does. Returns the drafts folder and the draft.
fn save_encrypted_draft(state: &AppState, account: &kastell_core::account::Account, subject: &str) -> (String, String) {
    use kastell_core::compose::Draft;
    let (core, account) = (state.core.clone(), account.clone());
    core.create_openpgp_key(&account).unwrap();
    let subject = subject.to_owned();
    futures_block_on(state.run(async move {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("zahlen.csv");
        std::fs::write(&file, "a;b").unwrap();
        let identity = core.identities(&account).await?.remove(0);
        let draft = Draft {
            to: vec![identity.address()],
            subject,
            body: "Streng geheim".into(),
            html: Some("<p>Streng <b>geheim</b> <img src=\"https://tracker.example/p.gif\"></p>".into()),
            attachments: vec![core.attach_file_here(&file).await?],
            encrypt: true,
            sign: true,
            ..Draft::new(&identity)
        };
        let drafts = core.mailbox_with_role(&account, kastell_core::model::MailboxRole::Drafts).await?;
        Ok::<_, kastell_core::Error>((drafts, core.save_draft(&account, &draft).await?))
    }))
    .unwrap()
}

/// Opens a draft in the reader and waits until Kastell opened its content,
/// or could not.
fn open_draft(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    main: &Entity<MainWindow>,
    mailbox: String,
    id: &str,
) -> kastell_desktop::mail_view::Protected {
    use kastell_desktop::mail_view::Protected;
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(mailbox), cx);
    })
    .unwrap();
    let mut thread = None;
    wait_until(cx, |cx| {
        thread = cx.update(|cx| {
            let view = mail_view(main, cx).read(cx);
            view.listing().iter().find(|e| e.email.id == id).map(|e| e.email.thread_id.clone())
        });
        thread.is_some()
    });
    cx.update(|cx| mail_view(main, cx).update(cx, |view, cx| view.select_thread(thread.unwrap(), cx)));
    let mut state = None;
    wait_until(cx, |cx| {
        state = cx.update(|cx| mail_view(main, cx).read(cx).protection(0).cloned());
        matches!(state, Some(Protected::Opened(_) | Protected::Failed(_)))
    });
    state.unwrap()
}

/// The draft of an encrypted message lies on the server encrypted. The
/// reader opens it without loading images from the internet, and the pane
/// goes on with everything it had.
#[gpui_kit::test]
fn goes_on_with_an_encrypted_draft(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::Protected;
    let Some((state, account)) = stalwart_account() else { return };
    let subject = format!("Entwurf {}", kastell_core::oauth::Pkce::generate().verifier);
    let (drafts, id) = save_encrypted_draft(&state, &account, &subject);
    let (window, main) = open_main_window_with(cx, state.clone());
    let opened = open_draft(cx, window, &main, format!("mailbox-{}-{drafts}", account.id), &id);
    assert!(matches!(opened, Protected::Opened(_)), "{opened:?}");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("reader").label(), Some(subject.as_str()));
        let refused = window.find("images-refused").label().unwrap().to_owned();
        assert!(refused.starts_with("1 externe Bilder werden nicht geladen"), "{refused}");
        assert!(window.try_find("load-images").is_none(), "nothing to click by mistake");
        // Not even when another message of the conversation may load them.
        mail_view(&main, cx).update(cx, |view, cx| view.load_remote_images(cx));
        window.render_frame(cx);
        assert!(window.try_find("images-refused").is_some());
        mail_view(&main, cx).update(cx, |view, cx| view.open_in_browser(0, cx));
        let page = mail_view(&main, cx).read(cx).last_browser_page().unwrap().to_owned();
        assert!(std::fs::read_to_string(page).unwrap().contains("img-src data:;"));
        window.click("edit-draft-0", cx);
    })
    .unwrap();
    let compose = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = main.read(cx).compose_view()?.read(cx);
            (*view.status() == compose_view::Status::Editing).then(|| view.current_draft(cx))
        })
    };
    wait_until(cx, |cx| compose(cx).is_some());
    let draft = compose(cx).unwrap();
    assert!(draft.encrypt && draft.sign, "it stays an encrypted message");
    assert_eq!(draft.subject, subject);
    assert!(draft.body.contains("Streng geheim"), "{:?}", draft.body);
    assert_eq!(draft.saved_as.as_deref(), Some(id.as_str()));
    assert_eq!(draft.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["zahlen.csv"]);

    // Saved again, it is still encrypted, with the file.
    cx.update(|cx| {
        let view = main.read(cx).compose_view().unwrap().clone();
        view.update(cx, |view, cx| view.save(cx));
    });
    wait_until(cx, |cx| compose(cx).is_some_and(|draft| draft.saved_as.is_some_and(|new| new != id)));
    let saved = compose(cx).unwrap().saved_as.unwrap();
    let (core, own) = (state.core.clone(), account.clone());
    let opened = futures_block_on(state.run(async move {
        let email = core.email(&own, &saved).await?.expect("the draft");
        let opened = core.open_protected(&own, &email).await?;
        core.discard_draft(&own, &saved).await?;
        Ok::<_, kastell_core::Error>(opened)
    }));
    let opened = opened.unwrap().expect("an encrypted draft");
    assert!(opened.encrypted);
    assert_eq!(opened.attachments[0].data, b"a;b");
}

/// A draft that this device cannot decrypt cannot be edited: saving it would
/// replace it with an empty one.
#[gpui_kit::test]
fn an_encrypted_draft_of_another_device_stays_as_it_is(cx: &mut TestAppContext) {
    use kastell_desktop::mail_view::Protected;
    let Some((other_device, account)) = stalwart_account() else { return };
    let subject = format!("Entwurf {}", kastell_core::oauth::Pkce::generate().verifier);
    let (drafts, id) = save_encrypted_draft(&other_device, &account, &subject);
    let (state, account) = stalwart_account().unwrap();
    let (window, main) = open_main_window_with(cx, state.clone());
    let opened = open_draft(cx, window, &main, format!("mailbox-{}-{drafts}", account.id), &id);
    assert!(matches!(opened, Protected::Failed(_)), "{opened:?}");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("edit-draft-0", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert!(main.read(cx).compose_view().is_none());
        assert!(!gpui_kit::component::WindowExt::notifications(window, cx).is_empty(), "it says why");
    })
    .unwrap();
    let core = state.core.clone();
    let there = futures_block_on(state.run(async move {
        let there = core.email(&account, &id).await?.is_some();
        core.discard_draft(&account, &id).await?;
        Ok::<_, kastell_core::Error>(there)
    }));
    assert!(there.unwrap());
}
