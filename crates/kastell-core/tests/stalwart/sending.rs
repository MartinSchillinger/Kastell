use super::*;
use kastell_core::Error;
use kastell_core::account::Account;
use kastell_core::compose::{Draft, QuoteTexts};
use kastell_core::model::{Address, Email, Identity};

async fn signed_in(server: &Server) -> (Kastell, Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    (kastell, account)
}

async fn draft_to_self(kastell: &Kastell, account: &Account, server: &Server, subject: &str) -> Draft {
    let identities = kastell.identities(account).await.unwrap();
    let identity = identities.iter().find(|i| i.email == server.email).expect("an identity for the account");
    let mut draft = Draft::new(identity);
    draft.to = vec![Address { name: Some("Ich".into()), email: server.email.clone() }];
    draft.subject = subject.to_owned();
    draft.body = format!("Hallo!{}", draft.body);
    draft
}

/// Waits until a message with the subject is in the mailbox.
async fn wait_for(kastell: &Kastell, account: &Account, role: MailboxRole, subject: &str) -> Email {
    let mailbox = kastell.mailbox_with_role(account, role).await.unwrap();
    for _ in 0..40 {
        let listing = kastell.sync_listing(account, &mailbox, 100).await.unwrap();
        if let Some(entry) = listing.into_iter().find(|e| e.email.subject.as_deref() == Some(subject)) {
            return entry.email;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    panic!("{subject:?} did not arrive in {role:?}");
}

async fn in_mailbox(kastell: &Kastell, account: &Account, role: MailboxRole, email_id: &str) -> bool {
    let mailbox = kastell.mailbox_with_role(account, role).await.unwrap();
    kastell.sync_listing(account, &mailbox, 200).await.unwrap().iter().any(|e| e.email.id == email_id)
}

/// Sending from an IMAP account: SMTP, drafts and the sent copy over
/// IMAP, undo send held back in Kastell.
#[tokio::test]
async fn sends_over_smtp_and_takes_back_held_mail() {
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account =
        kastell.add_imap_account(email, mail_server, server.email.clone(), server.password.clone()).await.unwrap();
    kastell.sync_mailboxes(&account).await.unwrap();

    // Identities live on this device: the account's own address, which
    // stays, and aliases that can go again.
    let own = kastell.identities(&account).await.unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].email, server.email);
    assert!(!own[0].may_delete);
    let mut default = own[0].clone();
    default.name = "Ada".into();
    default.reply_to = Some(vec![Address { name: Some("Antworten".into()), email: "antwort@kastell.test".into() }]);
    kastell.update_identity(&account, &default, &own[0]).await.unwrap();
    let alias = Identity { id: String::new(), email: "alias@kastell.test".into(), ..default.clone() };
    let alias = kastell.create_identity(&account, &alias).await.unwrap();
    assert!(alias.may_delete && !alias.id.is_empty());
    assert_eq!(kastell.identities(&account).await.unwrap().len(), 2);
    assert!(kastell.delete_identity(&account, &default).await.is_err(), "the own address stays");
    kastell.delete_identity(&account, &alias).await.unwrap();
    assert_eq!(kastell.identities(&account).await.unwrap(), [default.clone()]);

    let subject = format!("SMTP {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notiz.txt");
    std::fs::write(&file, "Anhang-Inhalt").unwrap();
    draft.attachments.push(kastell.attach_file(&account, &file).await.unwrap());
    let first_save = kastell.save_draft(&account, &draft).await.unwrap();
    draft.saved_as = Some(first_save.clone());
    draft.saved_as = Some(kastell.save_draft(&account, &draft).await.unwrap());
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, &first_save).await, "saving replaces");
    assert!(in_mailbox(&kastell, &account, MailboxRole::Drafts, draft.saved_as.as_deref().unwrap()).await);

    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    assert!(in_mailbox(&kastell, &account, MailboxRole::Sent, &sent.email_id).await, "{sent:?}");
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, draft.saved_as.as_deref().unwrap()).await);
    let received = wait_for(&kastell, &account, MailboxRole::Inbox, &subject).await;
    let thread = kastell.open_thread(&account, &received.thread_id).await.unwrap();
    let original = thread.iter().find(|e| e.id == received.id).unwrap();
    assert_eq!(original.attachments.len(), 1);
    assert_eq!(original.attachments[0].name.as_deref(), Some("notiz.txt"));
    assert!(original.text().unwrap().starts_with("Hallo!"));
    assert_eq!(original.reply_to, default.reply_to, "answers go where the identity says");

    // Held back and taken back: it stays in drafts and never arrives.
    let held = format!("Zurück {}", tag());
    let draft = draft_to_self(&kastell, &account, &server, &held).await;
    let sent = kastell.send(&account, &draft, 30).await.unwrap();
    assert!(sent.send_at.is_some());
    assert!(in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await);
    kastell.cancel_send(&account, &sent).await.unwrap();
    assert!(kastell.cancel_send(&account, &sent).await.is_err(), "only once");
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    let listing = kastell.sync_listing(&account, &inbox, 100).await.unwrap();
    assert!(listing.iter().all(|e| e.email.subject.as_deref() != Some(held.as_str())), "not sent");
    assert!(in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await);
    kastell.discard_draft(&account, &sent.email_id).await.unwrap();

    // Held back briefly: sent once the time is up.
    let later = format!("Später {}", tag());
    let draft = draft_to_self(&kastell, &account, &server, &later).await;
    let kastell = Arc::new(kastell);
    let _engine = kastell_core::sync::SyncEngine::new(kastell.clone(), tokio::runtime::Handle::current());
    let sent = kastell.send(&account, &draft, 1).await.unwrap();
    wait_for(&kastell, &account, MailboxRole::Inbox, &later).await;
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await, "the copy is gone");
}

fn tag() -> String {
    format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

#[tokio::test]
async fn sends_with_attachment_and_replies_in_the_same_thread() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let subject = format!("Senden {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notiz.txt");
    std::fs::write(&file, "Anhang-Inhalt").unwrap();
    draft.attachments.push(kastell.attach_file(&account, &file).await.unwrap());
    draft.saved_as = Some(kastell.save_draft(&account, &draft).await.unwrap());

    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    assert!(in_mailbox(&kastell, &account, MailboxRole::Sent, &sent.email_id).await);
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await);
    let saved_draft = draft.saved_as.as_deref().unwrap();
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, saved_draft).await, "draft replaced");

    let received = wait_for(&kastell, &account, MailboxRole::Inbox, &subject).await;
    let thread = kastell.open_thread(&account, &received.thread_id).await.unwrap();
    let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    let original = thread.iter().find(|e| e.is_in(&inbox)).unwrap();
    assert_eq!(original.attachments.len(), 1);
    assert_eq!(original.attachments[0].name.as_deref(), Some("notiz.txt"));
    assert!(original.text().unwrap().starts_with("Hallo!"));

    let identity = kastell.identities(&account).await.unwrap().remove(0);
    let texts = QuoteTexts { reply_header: "{name} schrieb:".into(), forward_header: "--".into() };
    let reply = Draft::reply(original, &identity, false, &texts, "heute");
    assert_eq!(reply.subject, format!("Re: {subject}"));
    kastell.send(&account, &reply, 0).await.unwrap();
    let answer = wait_for(&kastell, &account, MailboxRole::Inbox, &reply.subject).await;
    assert_eq!(answer.thread_id, received.thread_id, "the reply joins the conversation");
}

/// An image in the text has to arrive as one, whoever puts the message
/// together: the JMAP server, or Kastell itself for IMAP and for encrypted
/// mail. The draft is opened again before it is sent, as it is in the app.
#[tokio::test]
async fn images_in_the_text_arrive_in_the_text() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    check_embedded_image(&kastell, &account, &server, false).await;
    kastell.create_openpgp_key(&account).await.unwrap();
    check_embedded_image(&kastell, &account, &server, true).await;

    let Some(servers) = imap_server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account =
        kastell.add_imap_account(email, servers, server.email.clone(), server.password.clone()).await.unwrap();
    check_embedded_image(&kastell, &account, &server, false).await;
}

async fn check_embedded_image(kastell: &Kastell, account: &Account, server: &Server, encrypt: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (photo, notes) = (dir.path().join("Grüße.png"), dir.path().join("notiz.txt"));
    // The beginning of a PNG with 32 by 16 pixels.
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x20\0\0\0\x10\x08\x06\0\0\0";
    std::fs::write(&photo, png).unwrap();
    std::fs::write(&notes, "Anhang-Inhalt").unwrap();

    let subject = format!("Bild {}", tag());
    let mut draft = draft_to_self(kastell, account, server, &subject).await;
    let (image, shown) = kastell.embed_file(&photo).await.unwrap();
    let cid = image.cid.clone().unwrap();
    let mut text = kastell_core::richtext::Document::from_text("Schau: ");
    text.insert_images(kastell_core::richtext::Pos::new(0, "Schau: ".len()), vec![shown]);
    (draft.html, draft.body) = (Some(text.to_html()), text.to_text());
    draft.attachments = vec![image, kastell.attach_file(account, &notes).await.unwrap()];
    (draft.encrypt, draft.sign) = (encrypt, encrypt);
    let check = |html: &str, files: Vec<(&str, Option<&str>)>| {
        assert!(html.contains(&format!("src=\"cid:{cid}\"")), "{html}");
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files.contains(&("Grüße.png", Some(cid.as_str()))), "{files:?}");
        assert!(files.contains(&("notiz.txt", None)), "{files:?}");
    };

    draft.saved_as = Some(kastell.save_draft(account, &draft).await.unwrap());
    if !encrypt {
        let saved = kastell.email(account, draft.saved_as.as_deref().unwrap()).await.unwrap().unwrap();
        let identities = kastell.identities(account).await.unwrap();
        draft = Draft::from_saved(&saved, &identities).unwrap();
        let files = draft.attachments.iter().map(|a| (a.name.as_str(), a.cid.as_deref())).collect();
        check(draft.html.as_deref().unwrap(), files);
    }
    let sent = kastell.send(account, &draft, 0).await.unwrap();
    if encrypt {
        let copy = kastell.email(account, &sent.email_id).await.unwrap().unwrap();
        let opened = kastell.open_protected(account, &copy).await.unwrap().expect("an encrypted message");
        let files = opened.attachments.iter().map(|a| (a.name.as_str(), a.cid.as_deref())).collect();
        check(opened.html.as_deref().unwrap(), files);
        assert!(opened.attachments.iter().any(|a| a.data == png));
        return;
    }
    let received = wait_for(kastell, account, MailboxRole::Inbox, &subject).await;
    let received = kastell.email(account, &received.id).await.unwrap().unwrap();
    let files = received.attachments.iter().map(|a| (a.name.as_deref().unwrap(), a.cid.as_deref())).collect();
    check(&received.html().unwrap(), files);
    let parts = kastell_core::html::inline_image_parts(&received);
    let [part] = parts.as_slice() else { panic!("{parts:?}") };
    let blob = part.blob_id.as_deref().unwrap();
    assert_eq!(kastell.download_attachment(account, blob, "image/png", "x").await.unwrap(), png);
}

#[tokio::test]
async fn sends_and_reads_smime_mail() {
    let Some(server) = server() else { return };
    if server.email != "martin@kastell.test" {
        eprintln!("the S/MIME test certificate is for martin@kastell.test, skipping");
        return;
    }
    let testdata = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/crypto/testdata");
    let (kastell, account) = signed_in(&server).await;
    let p12 = std::fs::read(testdata.join("martin.p12")).unwrap();
    let own = kastell
        .import_smime_identity(account.id, &p12, std::fs::read_to_string(testdata.join("martin.pw")).unwrap().trim())
        .unwrap();
    assert_eq!(kastell.smime_identity(account.id).unwrap(), Some(own.clone()));
    kastell.import_smime_certificates(&std::fs::read(testdata.join("ca.pem")).unwrap()).unwrap();

    // Signed only.
    let subject = format!("S/MIME signiert {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;
    (draft.smime, draft.sign) = (true, true);
    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    let sent_copy = kastell.email(&account, &sent.email_id).await.unwrap().unwrap();
    assert_eq!(sent_copy.subject.as_deref(), Some(subject.as_str()));
    let opened = kastell.open_protected(&account, &sent_copy).await.unwrap().expect("a signed message");
    assert!(!opened.encrypted);
    assert!(opened.signature.signed_by(&server.email), "{:?}", opened.signature);

    // Signed and encrypted; a recipient without certificate stops it.
    let subject = format!("S/MIME verschlüsselt {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;
    draft.to.push(Address { name: None, email: "nobody@kastell.test".into() });
    (draft.smime, draft.sign, draft.encrypt) = (true, true, true);
    assert_eq!(kastell.missing_certificates(&draft).unwrap(), ["nobody@kastell.test"]);
    assert!(matches!(kastell.send(&account, &draft, 0).await, Err(kastell_core::Error::Crypto(_))));
    draft.to.pop();
    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    let sent_copy = kastell.email(&account, &sent.email_id).await.unwrap().unwrap();
    assert!(!sent_copy.preview.contains("Hallo"), "the server cannot read it");
    let opened = kastell.open_protected(&account, &sent_copy).await.unwrap().expect("an encrypted message");
    assert!(opened.encrypted);
    assert!(opened.signature.signed_by(&server.email), "{:?}", opened.signature);
    assert!(opened.text.unwrap().starts_with("Hallo!"));
}

#[tokio::test]
async fn sends_and_reads_signed_and_encrypted_mail() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let own = kastell.create_openpgp_key(&account).await.unwrap();
    assert_eq!(kastell.openpgp_key(account.id).unwrap().unwrap().fingerprint(), own.fingerprint());

    // Signed only: the subject stays readable, the signature checks out.
    let subject = format!("Signiert {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;
    draft.sign = true;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("geheim.txt");
    std::fs::write(&file, "Anhang-Inhalt").unwrap();
    draft.attachments.push(kastell.attach_file(&account, &file).await.unwrap());
    draft.saved_as = Some(kastell.save_draft(&account, &draft).await.unwrap());
    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    assert!(in_mailbox(&kastell, &account, MailboxRole::Sent, &sent.email_id).await);
    let saved_draft = draft.saved_as.as_deref().unwrap();
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, saved_draft).await, "draft replaced");
    let received = wait_for(&kastell, &account, MailboxRole::Inbox, &subject).await;
    let received = kastell.email(&account, &received.id).await.unwrap().unwrap();
    let opened = kastell.open_protected(&account, &received).await.unwrap().expect("a signed message");
    assert!(!opened.encrypted);
    assert!(opened.signature.signed_by(&server.email), "{:?}", opened.signature);
    let signed = received;
    assert!(opened.text.unwrap().starts_with("Hallo!"));
    assert_eq!(opened.attachments[0].name, "geheim.txt");
    assert_eq!(opened.attachments[0].data, b"Anhang-Inhalt");

    // Encrypted and signed: the server only sees "...".
    let subject = format!("Verschlüsselt {}", tag());
    let mut draft = draft_to_self(&kastell, &account, &server, &subject).await;
    draft.to.push(Address { name: None, email: "nobody@kastell.test".into() });
    draft.sign = true;
    draft.encrypt = true;
    assert_eq!(kastell.missing_certificates(&draft).unwrap(), ["nobody@kastell.test"]);
    assert!(matches!(kastell.send(&account, &draft, 0).await, Err(kastell_core::Error::Crypto(_))));
    draft.to.pop();
    assert!(kastell.missing_certificates(&draft).unwrap().is_empty());
    let sent = kastell.send(&account, &draft, 0).await.unwrap();
    let sent_copy = kastell.email(&account, &sent.email_id).await.unwrap().unwrap();
    assert_eq!(sent_copy.subject.as_deref(), Some("..."));
    assert!(!sent_copy.preview.contains("Hallo"));
    let opened = kastell.open_protected(&account, &sent_copy).await.unwrap().expect("an encrypted message");
    assert!(opened.encrypted);
    assert_eq!(opened.subject.as_deref(), Some(subject.as_str()));
    assert!(opened.signature.signed_by(&server.email));

    // The copy in the inbox opens the same way.
    let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    let mut found = false;
    for _ in 0..40 {
        for entry in kastell.sync_listing(&account, &inbox, 100).await.unwrap() {
            if entry.email.subject.as_deref() != Some("...") {
                continue;
            }
            let email = kastell.email(&account, &entry.email.id).await.unwrap().unwrap();
            if let Ok(Some(opened)) = kastell.open_protected(&account, &email).await
                && opened.subject.as_deref() == Some(subject.as_str())
            {
                found = true;
            }
        }
        if found {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    assert!(found, "the encrypted message arrived and opens");

    // Plain mail is left alone.
    let plain = format!("Klartext {}", tag());
    let draft = draft_to_self(&kastell, &account, &server, &plain).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    let received = wait_for(&kastell, &account, MailboxRole::Inbox, &plain).await;
    let received = kastell.email(&account, &received.id).await.unwrap().unwrap();
    assert!(kastell.open_protected(&account, &received).await.unwrap().is_none());

    // Every message announces the key (Autocrypt), also plain ones; a
    // second device without the key learns it from there.
    let announced = kastell_core::crypto::autocrypt::announced(&received).expect("an Autocrypt header");
    assert_eq!(announced.fingerprint(), own.fingerprint());
    let (other, other_account) = signed_in(&server).await;
    assert!(other.certificates().unwrap().is_empty());
    other.email(&other_account, &received.id).await.unwrap();
    let learned = other.certificates().unwrap();
    assert_eq!(learned.len(), 1);
    assert_eq!(learned[0].fingerprint(), own.fingerprint());
    let mut to_me = draft_to_self(&other, &other_account, &server, "x").await;
    to_me.encrypt = true;
    assert!(other.missing_certificates(&to_me).unwrap().is_empty(), "the learned key can be used");

    // It checks the signature with it, but knows that nobody vouched for it.
    let opened = other.open_protected(&other_account, &signed).await.unwrap().expect("a signed message");
    assert!(
        matches!(&opened.signature, kastell_core::crypto::SignatureStatus::Unverified { emails, .. } if emails[0] == server.email),
        "{:?}",
        opened.signature
    );
    // The same message under someone else's name is not signed by its sender.
    let mut forged = signed;
    forged.from = Some(vec![Address { name: None, email: "boss@kastell.test".into() }]);
    let opened = kastell.open_protected(&account, &forged).await.unwrap().expect("a signed message");
    assert!(matches!(opened.signature, kastell_core::crypto::SignatureStatus::OtherSigner { .. }));
}

#[tokio::test]
async fn creates_updates_and_deletes_identities() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let tag = tag();
    // Stalwart creates the default identity on the first Identity/get,
    // but only if the account has none yet.
    kastell.identities(&account).await.unwrap();
    let mut identity = kastell
        .create_identity(
            &account,
            &kastell_core::model::Identity {
                id: String::new(),
                name: format!("Alias {tag}"),
                email: server.email.clone(),
                reply_to: None,
                bcc: None,
                text_signature: Some("Viele Grüße".into()),
                html_signature: None,
                may_delete: false,
            },
        )
        .await
        .unwrap();
    assert!(!identity.id.is_empty());

    let first = identity.clone();
    identity.text_signature = Some(format!("Neu {tag}"));
    identity = kastell.update_identity(&account, &identity, &first).await.unwrap();
    // Based on a version that is not the server's any more.
    let late = kastell.update_identity(&account, &first, &first).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    let listed = kastell.identities(&account).await.unwrap();
    let found = listed.iter().find(|i| i.id == identity.id).unwrap();
    assert_eq!(found.text_signature.as_deref(), Some(format!("Neu {tag}").as_str()));
    assert_eq!(Draft::new(found).body, format!("\n\n-- \nNeu {tag}"));

    // A formatted signature keeps its formatting, and goes with it when the
    // user takes that away again.
    let seen = identity.clone();
    identity.html_signature = Some(format!("<div><b>Neu</b> {tag}</div>"));
    let seen = kastell.update_identity(&account, &identity, &seen).await.unwrap();
    let signature = async || {
        let listed = kastell.identities(&account).await.unwrap();
        listed.into_iter().find(|i| i.id == identity.id).unwrap().html_signature.filter(|html| !html.is_empty())
    };
    assert_eq!(signature().await, identity.html_signature);
    let plain = kastell_core::model::Identity { html_signature: None, ..seen.clone() };
    let plain = kastell.update_identity(&account, &plain, &seen).await.unwrap();
    assert_eq!(signature().await, None);

    let late = kastell.delete_identity(&account, &seen).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    kastell.delete_identity(&account, &plain).await.unwrap();
    assert!(kastell.identities(&account).await.unwrap().iter().all(|i| i.id != identity.id));

    // "Undo" creates it again as it was, under another id.
    let again = kastell.undo_delete_identity(&account, &plain).await.unwrap();
    assert_eq!(kastell.undo_delete_identity(&account, &plain).await.unwrap(), again, "once");
    assert_eq!(kastell_core::model::Identity { id: plain.id.clone(), ..again.clone() }, plain);
    kastell.delete_identity(&account, &again).await.unwrap();
}

/// Kastell's filter script sorts incoming mail on the server.
#[tokio::test]
async fn filters_sort_incoming_mail_and_vacation_round_trips() {
    use kastell_core::model::{Rule, RuleField, RuleMailbox, Vacation};
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;

    // A vacation that starts far in the future, so it never answers
    // the other tests' mail.
    let vacation = Vacation {
        is_enabled: true,
        from_date: Some("2099-01-01T00:00:00Z".into()),
        to_date: Some("2099-01-15T00:00:00Z".into()),
        subject: Some("Bin weg".into()),
        text_body: Some("Ich bin im Urlaub.".into()),
        html_body: None,
    };
    let before = kastell.vacation(&account).await.unwrap();
    let saved = kastell.save_vacation(&account, &vacation, &before).await.unwrap();
    assert_eq!(saved, vacation);
    assert_eq!(kastell.vacation(&account).await.unwrap(), vacation);
    let late = kastell.save_vacation(&account, &Vacation::default(), &before).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    let off = kastell.save_vacation(&account, &Vacation::default(), &saved).await.unwrap();
    assert!(!off.is_enabled);
    assert_eq!(kastell.vacation(&account).await.unwrap(), off);

    let tag = tag();
    let target = kastell.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
    let rules = vec![Rule {
        field: RuleField::Subject,
        value: format!("Filter {tag}"),
        move_to: Some(RuleMailbox { id: target.clone(), name: "Trash".into() }),
        mark_read: true,
        flag: true,
    }];
    let before = kastell.filters(&account).await.unwrap();
    let saved = kastell.save_filters(&account, &rules, &before).await.unwrap();
    let filters = kastell.filters(&account).await.unwrap();
    assert_eq!(saved, filters);
    let late = kastell.save_filters(&account, &[], &before).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    assert_eq!(filters.rules, rules);
    assert!(filters.active);
    assert_eq!(filters.other_active, None);

    let subject = format!("Filter {tag}");
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    let filed = wait_for(&kastell, &account, MailboxRole::Trash, &subject).await;
    assert!(filed.keywords.contains_key("$seen"), "marked as read");
    assert!(filed.keywords.contains_key("$flagged"), "flagged");

    // "Undo" brings back the rules, and whether the script runs.
    let other = vec![Rule { value: format!("Anders {tag}"), ..rules[0].clone() }];
    let changed = kastell.save_filters(&account, &other, &filters).await.unwrap();
    assert_eq!(kastell.undo_filters(&account, &filters, &changed).await.unwrap(), filters);
    assert_eq!(kastell.filters(&account).await.unwrap(), filters);

    // Without rules the script stays but is switched off.
    let off = kastell.save_filters(&account, &[], &filters).await.unwrap();
    assert_eq!(kastell.filters(&account).await.unwrap(), off);
    assert!(off.rules.is_empty());
    assert!(!off.active);
    assert_eq!(kastell.undo_filters(&account, &filters, &off).await.unwrap(), filters);
    assert_eq!(kastell.undo_filters(&account, &filters, &off).await.unwrap(), filters, "a second time");
    assert_eq!(kastell.filters(&account).await.unwrap(), filters);

    // The vacation reply and the rules run together, whichever is changed.
    let before = kastell.vacation(&account).await.unwrap();
    let (away, switched_off) = kastell.change_vacation(&account, &vacation, &before).await.unwrap();
    assert_eq!(switched_off, None);
    assert_eq!(kastell.vacation(&account).await.unwrap(), away);
    assert_eq!(kastell.filters(&account).await.unwrap(), filters);
    let subject = format!("Filter {tag} mit Abwesenheit");
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    wait_for(&kastell, &account, MailboxRole::Trash, &subject).await;
    for _ in 0..2 {
        let undone = kastell.undo_vacation(&account, &before, &away, None).await.unwrap();
        assert_eq!(undone, before);
        assert_eq!(kastell.vacation(&account).await.unwrap(), before);
        assert_eq!(kastell.filters(&account).await.unwrap(), filters);
    }
    let away = kastell.save_vacation(&account, &vacation, &before).await.unwrap();
    let changed = kastell.save_filters(&account, &other, &filters).await.unwrap();
    assert_eq!(kastell.vacation(&account).await.unwrap(), away);
    kastell.undo_filters(&account, &filters, &changed).await.unwrap();
    assert_eq!(kastell.vacation(&account).await.unwrap(), away);
    let none = kastell.save_filters(&account, &[], &filters).await.unwrap();
    assert_eq!(kastell.filters(&account).await.unwrap(), none);
    assert_eq!(kastell.vacation(&account).await.unwrap(), away, "without rules");
    kastell.save_vacation(&account, &before, &away).await.unwrap();
}

/// The same over ManageSieve for an IMAP account, where the vacation
/// reply lives in Kastell's script too. Uses the peer user, so the JMAP
/// test above keeps its own script.
#[tokio::test]
async fn imap_accounts_keep_filters_and_vacation_over_managesieve() {
    use kastell_core::model::{Rule, RuleField, RuleMailbox, Vacation};
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let server = Server { email: peer_email, ..server };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account =
        kastell.add_imap_account(email, mail_server, server.email.clone(), server.password.clone()).await.unwrap();

    // The storage limit, over the IMAP QUOTA extension (RFC 9208).
    let quotas = kastell.quotas(&account).await.unwrap().expect("Stalwart has IMAP QUOTA");
    assert!(quotas.iter().all(|q| q.limit().is_some_and(|limit| limit % 1024 == 0)), "{quotas:?}");

    let vacation = Vacation {
        is_enabled: true,
        from_date: Some("2099-01-01T00:00:00Z".into()),
        to_date: Some("2099-01-15T00:00:00Z".into()),
        subject: Some("Bin weg".into()),
        text_body: Some("Ich bin \"im\" Urlaub.".into()),
        html_body: None,
    };
    let before = kastell.vacation(&account).await.unwrap();
    kastell.save_vacation(&account, &vacation, &before).await.unwrap();
    assert_eq!(kastell.vacation(&account).await.unwrap(), vacation);
    let late = kastell.save_vacation(&account, &Vacation::default(), &before).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    assert!(kastell.filters(&account).await.unwrap().active, "the script runs for the vacation reply");

    let tag = tag();
    kastell.sync_mailboxes(&account).await.unwrap();
    let target = kastell.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
    let rules = vec![Rule {
        field: RuleField::Subject,
        value: format!("Sieve {tag}"),
        move_to: Some(RuleMailbox { id: target.clone(), name: "Papierkorb".into() }),
        mark_read: true,
        flag: false,
    }];
    let before = kastell.filters(&account).await.unwrap();
    let saved = kastell.save_filters(&account, &rules, &before).await.unwrap();
    let filters = kastell.filters(&account).await.unwrap();
    assert_eq!(saved, filters);
    let late = kastell.save_filters(&account, &[], &before).await;
    assert!(matches!(late, Err(Error::ChangedElsewhere)), "{late:?}");
    assert_eq!(filters.rules, rules);
    assert!(filters.active);
    assert_eq!(kastell.vacation(&account).await.unwrap(), vacation, "saving rules keeps the vacation");

    let subject = format!("Sieve {tag}");
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    let filed = wait_for(&kastell, &account, MailboxRole::Trash, &subject).await;
    assert!(filed.keywords.contains_key("$seen"), "marked as read");

    // Rules name folders by their path there, so they follow one that
    // moves, with everything in it.
    let (projects, _) = kastell.create_mailbox(&account, &format!("Projekte {tag}"), None).await.unwrap();
    let (client, _) = kastell.create_mailbox(&account, "Müller", Some(&projects)).await.unwrap();
    let (old, _) = kastell.create_mailbox(&account, &format!("Alt {tag}"), None).await.unwrap();
    let rule = |id: &str| Rule {
        value: format!("Kunde {tag}"),
        move_to: Some(RuleMailbox { id: id.into(), name: "Müller".into() }),
        ..rules[0].clone()
    };
    kastell.save_filters(&account, &[rule(&client)], &filters).await.unwrap();
    let moved = kastell.move_mailbox(&account, &projects, &MailboxPlace::inside(Some(&old))).await.unwrap();
    let new_client = &moved.ids[&client];
    kastell.follow_in_filters(&account, &moved.ids).await.unwrap();
    assert_eq!(kastell.filters(&account).await.unwrap().rules, [rule(new_client)]);
    let subject = format!("Kunde {tag}");
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    let mut filed = false;
    for _ in 0..50 {
        let listing = kastell.sync_listing(&account, new_client, 10).await.unwrap();
        filed = listing.iter().any(|e| e.email.subject.as_deref() == Some(subject.as_str()));
        if filed {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(filed, "the rule files into the moved folder");
    for folder in [new_client, &moved.ids[&projects], &old] {
        kastell.sync_mailboxes(&account).await.unwrap();
        kastell.delete_mailbox(&account, folder).await.unwrap();
    }

    kastell.save_vacation(&account, &Vacation::default(), &vacation).await.unwrap();
    let filters = kastell.filters(&account).await.unwrap();
    let changed = kastell.save_filters(&account, &rules, &filters).await.unwrap();
    assert_eq!(kastell.undo_filters(&account, &filters, &changed).await.unwrap(), filters);
    assert_eq!(kastell.filters(&account).await.unwrap(), filters);
    kastell.save_filters(&account, &[], &filters).await.unwrap();
    let filters = kastell.filters(&account).await.unwrap();
    assert!(filters.rules.is_empty());
    assert!(!filters.active, "nothing to do: switched off");
}

#[tokio::test]
async fn undo_send_moves_the_message_back_to_drafts() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let subject = format!("Rückgängig {}", tag());
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;

    let sent = kastell.send(&account, &draft, 120).await.unwrap();
    assert!(sent.send_at.is_some(), "the server holds the message");
    kastell.cancel_send(&account, &sent).await.unwrap();
    assert!(in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await);
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Sent, &sent.email_id).await);

    kastell.discard_draft(&account, &sent.email_id).await.unwrap();
    assert!(!in_mailbox(&kastell, &account, MailboxRole::Drafts, &sent.email_id).await);
}

/// The server encrypts stored mail with the account's own key, and
/// Kastell still reads it. Runs on a user of its own, so the other
/// tests keep reading plain mail.
#[tokio::test]
async fn stores_mail_encrypted_and_shows_the_quota() {
    use kastell_core::jmap::StorageEncryption;
    use kastell_core::service::StorageKey;
    let Some(server) = server() else { return };
    let Ok(email) = std::env::var("KASTELL_TEST_VAULT_EMAIL") else { return };
    let server = Server { email, ..server };
    let (kastell, account) = signed_in(&server).await;

    let quotas = kastell.quotas(&account).await.unwrap().expect("Stalwart reports quotas");
    assert_eq!(quotas.len(), 1, "{quotas:?}");
    assert_eq!(quotas[0].limit(), Some(50 * 1024 * 1024));
    // Stalwart counts mail and files against the same limit.
    assert!(quotas[0].types.iter().any(|t| t == "FileNode"), "{quotas:?}");

    let key = match kastell.openpgp_key(account.id).unwrap() {
        Some(key) => key,
        None => kastell.create_openpgp_key(&account).await.unwrap(),
    };
    kastell.enable_storage_encryption(&account, StorageKey::OpenPgp).await.unwrap();
    // Enabling twice reuses the key the server already has.
    kastell.enable_storage_encryption(&account, StorageKey::OpenPgp).await.unwrap();
    match kastell.storage_encryption(&account).await.unwrap() {
        StorageEncryption::Enabled { fingerprints, key_type } => {
            assert!(fingerprints.iter().any(|f| f.eq_ignore_ascii_case(&key.fingerprint())), "{fingerprints:?}");
            assert!(key_type.contains("OpenPGP"), "{key_type}");
        }
        other => panic!("not enabled: {other:?}"),
    }

    let subject = format!("Tresor {}", tag());
    let draft = draft_to_self(&kastell, &account, &server, &subject).await;
    kastell.send(&account, &draft, 0).await.unwrap();
    let stored = wait_for(&kastell, &account, MailboxRole::Inbox, &subject).await;
    let stored = kastell.email(&account, &stored.id).await.unwrap().unwrap();
    let opened = kastell.open_protected(&account, &stored).await.unwrap().expect("the stored mail is encrypted");
    assert!(opened.encrypted);
    assert!(opened.text.unwrap_or_default().contains("Hallo!"));

    // The server turns it off behind Kastell's back, as Stalwart 1.0.2
    // did on the upgrade: Kastell notices and turns it back on.
    let credentials =
        kastell_core::jmap::Credentials::Basic { username: server.email.clone(), password: server.password.clone() };
    let client =
        kastell_core::jmap::JmapClient::connect(http_client(), &server.session_url, credentials).await.unwrap();
    client.disable_storage_encryption().await.unwrap();
    assert_eq!(kastell.storage_encryption(&account).await.unwrap(), StorageEncryption::TurnedOff);
    assert_eq!(kastell.storage_key(&account).unwrap(), Some(StorageKey::OpenPgp));
    kastell.restore_storage_encryption(&account).await.unwrap();
    assert!(matches!(kastell.storage_encryption(&account).await.unwrap(), StorageEncryption::Enabled { .. }));

    // Turned off in Kastell, it is off on purpose.
    kastell.disable_storage_encryption(&account).await.unwrap();
    assert_eq!(kastell.storage_encryption(&account).await.unwrap(), StorageEncryption::Disabled);
    assert_eq!(kastell.storage_key(&account).unwrap(), None);
    assert!(kastell.quotas(&account).await.unwrap().unwrap()[0].used > 0, "the mail takes space");
}

/// Saves the draft of an encrypted message and changes it, with OpenPGP and
/// S/MIME: the server never gets its text, and Kastell reads it back whole.
#[tokio::test]
async fn drafts_of_encrypted_mail_reach_the_server_encrypted() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    check_encrypted_drafts(&kastell, &account, &server, false).await;
    if server.email == "martin@kastell.test" {
        check_encrypted_drafts(&kastell, &account, &server, true).await;
    }
}

#[tokio::test]
async fn drafts_of_encrypted_mail_reach_an_imap_server_encrypted() {
    let (Some(server), Some(servers)) = (server(), imap_server()) else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account =
        kastell.add_imap_account(email, servers, server.email.clone(), server.password.clone()).await.unwrap();
    check_encrypted_drafts(&kastell, &account, &server, false).await;
}

async fn check_encrypted_drafts(kastell: &Kastell, account: &Account, server: &Server, smime: bool) {
    if smime {
        let testdata = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/crypto/testdata");
        let p12 = std::fs::read(testdata.join("martin.p12")).unwrap();
        let password = std::fs::read_to_string(testdata.join("martin.pw")).unwrap();
        kastell.import_smime_identity(account.id, &p12, password.trim()).unwrap();
    } else {
        kastell.create_openpgp_key(account).await.unwrap();
    }
    let subject = format!("Entwurf {}", tag());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("geheim.txt");
    std::fs::write(&file, "Anhang-Inhalt").unwrap();

    // First saved readable, then encryption is switched on.
    let mut draft = draft_to_self(kastell, account, server, &subject).await;
    draft.to.push(Address { name: None, email: "nobody@kastell.test".into() });
    draft.attachments.push(kastell.attach_file(account, &file).await.unwrap());
    let readable = kastell.save_draft(account, &draft).await.unwrap();
    draft.saved_as = Some(readable.clone());
    draft.attachments.push(kastell.attach_file_here(&file).await.unwrap());
    (draft.encrypt, draft.sign, draft.smime) = (true, true, smime);
    for _ in 0..2 {
        draft.saved_as = Some(kastell.save_draft(account, &draft).await.unwrap());
    }
    assert!(kastell.email(account, &readable).await.unwrap().is_none(), "the readable version is gone");
    let id = draft.saved_as.clone().unwrap();
    assert!(in_mailbox(kastell, account, MailboxRole::Drafts, &id).await);
    let saved = kastell.email(account, &id).await.unwrap().unwrap();
    let raw = kastell.message_source(account, &saved).await.unwrap().raw;
    assert!(!raw.contains("Hallo") && !raw.contains("geheim.txt") && !raw.contains("Autocrypt"), "{raw}");
    assert_eq!(raw.contains(&subject), smime, "only S/MIME cannot hide the subject");
    assert!(kastell_core::crypto::hides_content(&saved));

    let opened = kastell.open_protected(account, &saved).await.unwrap().expect("an encrypted draft");
    assert!(opened.encrypted);
    assert_eq!(opened.text.as_deref(), Some(draft.body.as_str()));
    assert_eq!(opened.html, draft.html);
    let files: Vec<_> = opened.attachments.iter().map(|a| (a.name.as_str(), a.data.as_slice())).collect();
    assert_eq!(files, [("geheim.txt", b"Anhang-Inhalt".as_slice()); 2]);

    // Switched off again, the server gets the files that only Kastell had.
    draft.encrypt = false;
    draft.sign = false;
    let id = kastell.save_draft(account, &draft).await.unwrap();
    let saved = kastell.email(account, &id).await.unwrap().unwrap();
    assert_eq!(saved.subject.as_deref(), Some(subject.as_str()));
    assert_eq!(saved.attachments.len(), 2);
    kastell.discard_draft(account, &id).await.unwrap();
}
