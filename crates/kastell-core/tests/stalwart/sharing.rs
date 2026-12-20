use super::*;
use kastell_core::compose::Draft;
use kastell_core::list_view::ListOptions;
use kastell_core::model::MailboxShare;

async fn signed_in(server: &Server) -> (Kastell, kastell_core::account::Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    (kastell, account)
}

/// A folder shared with another user shows up in their Kastell as an
/// account of its own, with its mail, and goes again when sharing ends.
#[tokio::test]
async fn shares_folders_with_another_user() {
    let _sharing = SHARING.lock().await;
    let Some(server) = server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let peer_server = Server { email: peer_email.clone(), ..server.clone() };
    let (kastell, account) = signed_in(&server).await;
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());

    // Folders left over from a failed run would keep the share alive.
    for old in kastell.sync_mailboxes(&account).await.unwrap() {
        if old.name.starts_with("Team ") {
            kastell.delete_mailbox(&account, &old.id).await.unwrap();
        }
    }

    // A folder with one message in it, shared to read.
    let name = format!("Team {tag}");
    let (folder, _) = kastell.create_mailbox(&account, &name, None).await.unwrap();
    let identity = kastell.identities(&account).await.unwrap().remove(0);
    let mut draft = Draft::new(&identity);
    draft.subject = format!("Protokoll {tag}");
    let draft_id = kastell.save_draft(&account, &draft).await.unwrap();
    let saved = kastell.email(&account, &draft_id).await.unwrap().expect("the draft");
    let drafts = kastell.cached_mailboxes(account.id).unwrap();
    let drafts = drafts.iter().find(|m| m.role == Some(MailboxRole::Drafts)).unwrap().id.clone();
    kastell.move_threads(&account, std::slice::from_ref(&saved.thread_id), &drafts, &folder).await.unwrap();
    let mailboxes = kastell.share_mailbox(&account, &folder, &peer_email, Some(MailboxShare::Read)).await.unwrap();
    let shared_folder = mailboxes.iter().find(|m| m.id == folder).unwrap();
    assert!(shared_folder.may_share());
    let shares = shared_folder.shares();
    assert_eq!(shares.len(), 1, "shared with one user");
    assert_eq!(shares[0].1, MailboxShare::Read);

    // The other user gets it as an account of its own.
    let (peer, peer_account) = signed_in(&peer_server).await;
    peer.sync_mailboxes(&peer_account).await.unwrap();
    assert!(peer.sync_shared_accounts(&peer_account).await.unwrap(), "a shared account is added");
    let shared = peer
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.shared.as_ref().is_some_and(|s| s.owner == server.email))
        .expect("the shared account");
    assert_eq!(shared.shared.as_ref().unwrap().parent, peer_account.id);
    let theirs = peer.sync_mailboxes(&shared).await.unwrap();
    let seen = theirs.iter().find(|m| m.name == name).expect("the shared folder");
    let listing = peer.list_mailbox(&shared, &seen.id, ListOptions::default(), 50).await.unwrap();
    assert!(listing.iter().any(|e| e.email.subject.as_deref() == Some(draft.subject.as_str())));
    assert!(!peer.sync_shared_accounts(&peer_account).await.unwrap(), "nothing new the second time");
    // Mail from there is written as the user; the folder cannot be passed on.
    let own = peer.identities(&peer_account).await.unwrap();
    let via_shared = peer.identities(&shared).await.unwrap();
    assert_eq!(own.iter().map(|i| &i.id).collect::<Vec<_>>(), via_shared.iter().map(|i| &i.id).collect::<Vec<_>>());
    assert!(peer.share_mailbox(&shared, &seen.id, &server.email, Some(MailboxShare::Read)).await.is_err());

    // Over IMAP the folder shows under the server's shared namespace,
    // below folders that only hold others and cannot be opened.
    if let Some(mail_server) = imap_server() {
        let imap = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
            .accepting_invalid_certs(true);
        let address = EmailAddress::parse(&peer_email).unwrap();
        let imap_account =
            imap.add_imap_account(address, mail_server, peer_email.clone(), server.password.clone()).await.unwrap();
        let folders = imap.sync_mailboxes(&imap_account).await.unwrap();
        let folder = folders.iter().find(|m| m.name == name).expect("the shared folder over IMAP");
        let owner = folders.iter().find(|m| Some(&m.id) == folder.parent_id.as_ref()).expect("the owner's folder");
        assert!(!owner.may_read(), "the owner's folder only holds others");
        assert!(folder.may_read());
        let listing = imap.list_mailbox(&imap_account, &folder.id, ListOptions::default(), 50).await.unwrap();
        assert!(listing.iter().any(|e| e.email.subject.as_deref() == Some(draft.subject.as_str())));
    }

    // Sharing ends: the account goes, and the user's own stays.
    kastell.share_mailbox(&account, &folder, &peer_email, None).await.unwrap();
    peer.sync_mailboxes(&peer_account).await.unwrap();
    assert!(peer.sync_shared_accounts(&peer_account).await.unwrap(), "the shared account is removed");
    let left = peer.accounts().unwrap();
    assert!(left.iter().all(|a| a.id != shared.id));
    assert!(left.iter().any(|a| a.id == peer_account.id));
    kastell.delete_mailbox(&account, &folder).await.unwrap();
}
