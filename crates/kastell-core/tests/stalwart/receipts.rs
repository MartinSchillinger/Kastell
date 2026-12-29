use super::*;
use kastell_core::account::Account;
use kastell_core::compose::Draft;
use kastell_core::model::{Address, Email};
use kastell_core::receipt::{ReceiptAnswer, ReceiptPolicy, ReceiptTexts};

fn kastell() -> Kastell {
    Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true)
}

async fn sign_in(kastell: &Kastell, server: &Server, address: &str) -> Account {
    let (url, password) = (server.session_url.clone(), server.password.clone());
    let email = EmailAddress::parse(address).unwrap();
    kastell.add_password_account(email, url, address.to_owned(), password).await.unwrap()
}

async fn arrived(kastell: &Kastell, account: &Account, subject: &str) -> Email {
    let inbox = kastell.mailbox_with_role(account, MailboxRole::Inbox).await.unwrap();
    for _ in 0..60 {
        let listing = kastell.sync_listing(account, &inbox, 100).await.unwrap();
        if let Some(entry) = listing.into_iter().find(|e| e.email.subject.as_deref() == Some(subject)) {
            let thread = kastell.open_thread(account, &entry.email.thread_id).await.unwrap();
            return thread.into_iter().find(|e| e.id == entry.email.id).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    panic!("{subject:?} did not arrive");
}

/// Bea asks for a receipt; Ada's Kastell sends it over JMAP and over SMTP.
#[tokio::test]
async fn a_receipt_comes_back_to_who_asked_for_it() {
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let (bea, ada) = (kastell(), kastell());
    let bea_account = sign_in(&bea, &server, &peer_email).await;
    let over_jmap = sign_in(&ada, &server, &server.email).await;
    let over_imap = kastell();
    let imap_account = over_imap
        .add_imap_account(
            EmailAddress::parse(&server.email).unwrap(),
            mail_server,
            server.email.clone(),
            server.password.clone(),
        )
        .await
        .unwrap();
    over_imap.sync_mailboxes(&imap_account).await.unwrap();

    for (ada, account) in [(&ada, &over_jmap), (&over_imap, &imap_account)] {
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let identity = bea.identities(&bea_account).await.unwrap().remove(0);
        let mut draft = Draft::new(&identity);
        draft.to = vec![Address { name: None, email: server.email.clone() }];
        draft.subject = format!("Frage {tag}");
        draft.body = "Kommst du?".into();
        draft.request_receipt = true;
        // The wish survives being saved.
        let id = bea.save_draft(&bea_account, &draft).await.unwrap();
        let saved = bea.email(&bea_account, &id).await.unwrap().unwrap();
        assert!(Draft::from_saved(&saved, &[identity]).unwrap().request_receipt);
        bea.send(&bea_account, &draft, 0).await.unwrap();

        let question = arrived(ada, account, &draft.subject).await;
        let (_, request) = ada.receipt_requests(account, std::slice::from_ref(&question)).unwrap().remove(0);
        assert_eq!(request.to.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(), [peer_email.as_str()]);
        assert!(!request.automatic, "the user is asked by default");
        ada.set_receipts(account.id, ReceiptPolicy::Send, ReceiptPolicy::Ask).unwrap();
        let (_, request) = ada.receipt_requests(account, std::slice::from_ref(&question)).unwrap().remove(0);
        assert!(request.automatic, "Stalwart notes where the message came from: {:?}", question.return_path);

        let texts = ReceiptTexts { subject: format!("Gelesen: Frage {tag}"), body: "Angezeigt.".into() };
        ada.answer_receipt(account, &question, &request, ReceiptAnswer::Send(texts.clone())).await.unwrap();
        let receipt = arrived(&bea, &bea_account, &texts.subject).await;
        assert!(receipt.attachments.iter().any(|a| a.media_type == "message/disposition-notification"), "{receipt:?}");
        assert!(bea.receipt_requests(&bea_account, &[receipt]).unwrap().is_empty());

        // Another device of Ada's does not ask again, and no copy stays.
        let again = arrived(ada, account, &draft.subject).await;
        assert!(again.has_keyword("$mdnsent"), "{:?}", again.keywords);
        for role in [MailboxRole::Drafts, MailboxRole::Sent] {
            let folder = ada.mailbox_with_role(account, role).await.unwrap();
            let listing = ada.sync_listing(account, &folder, 50).await.unwrap();
            assert!(listing.iter().all(|e| e.email.subject.as_ref() != Some(&texts.subject)), "a copy in {role:?}");
        }
    }
}
