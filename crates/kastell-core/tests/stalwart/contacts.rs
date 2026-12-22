use super::*;
use kastell_core::jmap::{Credentials, JmapClient};
use kastell_core::model::{Contact, ContactDraft, ContactEmail, ContactPhone, Label};

fn tag() -> String {
    format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

async fn signed_in(server: &Server) -> (Kastell, kastell_core::account::Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    (kastell, account)
}

fn find<'a>(list: &'a [Contact], id: &str) -> Option<&'a Contact> {
    list.iter().find(|c| c.id == id)
}

#[tokio::test]
async fn creates_edits_and_deletes_a_contact() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    assert!(kastell.sync_contacts(&account).await.unwrap(), "the first sync loads everything");
    assert!(!kastell.cached_address_books(account.id).unwrap().is_empty());

    let tag = tag();
    let draft = ContactDraft {
        given: "Grace".into(),
        surname: format!("Hopper {tag}"),
        organization: "Navy".into(),
        emails: vec![ContactEmail { address: format!("grace-{tag}@kastell.test"), label: Label::Work }],
        phones: vec![ContactPhone { number: "+1 555 0100".into(), label: Label::Mobile }],
        note: "Erfand den Compiler".into(),
        etag: None,
    };
    let created = kastell.save_contact(&account, None, &draft).await.unwrap();
    assert_eq!(ContactDraft::from_contact(&created), draft);
    assert!(find(&kastell.cached_contacts(account.id).unwrap(), &created.id).is_some());

    // Fields Kastell does not edit survive an update.
    let credentials = Credentials::Basic { username: server.email.clone(), password: server.password.clone() };
    let client = JmapClient::connect(http_client(), &server.session_url, credentials).await.unwrap();
    let call = kastell_core::jmap::MethodCall(
        "ContactCard/set".into(),
        serde_json::json!({
            "accountId": client.contacts_account_id().unwrap(),
            "update": {created.id.clone(): {"nicknames": {"k": {"name": "Amazing Grace"}}}}
        }),
        "s".into(),
    );
    client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:contacts"], &[call]).await.unwrap();

    let edited = ContactDraft { organization: String::new(), note: "Admiral".into(), ..draft.clone() };
    let saved = kastell.save_contact(&account, Some(&created.id), &edited).await.unwrap();
    assert_eq!(saved.organization(), None);
    assert_eq!(saved.note(), "Admiral");
    assert!(saved.card.contains_key("nicknames"), "{saved:?}");

    kastell.delete_contact(&account, &created.id).await.unwrap();
    assert!(find(&kastell.cached_contacts(account.id).unwrap(), &created.id).is_none());
}

#[tokio::test]
async fn sync_picks_up_changes_made_elsewhere() {
    let Some(server) = server() else { return };
    let (mine, account) = signed_in(&server).await;
    let (other, other_account) = signed_in(&server).await;
    mine.sync_contacts(&account).await.unwrap();

    let tag = tag();
    let draft = ContactDraft {
        given: "Ada".into(),
        surname: format!("Lovelace {tag}"),
        emails: vec![ContactEmail { address: format!("ada-{tag}@kastell.test"), label: Label::Home }],
        ..Default::default()
    };
    let created = other.save_contact(&other_account, None, &draft).await.unwrap();
    assert!(mine.sync_contacts(&account).await.unwrap());
    let cached = mine.cached_contacts(account.id).unwrap();
    assert_eq!(find(&cached, &created.id).unwrap().display_name(), format!("Ada Lovelace {tag}"));

    // Completion finds the new address by name and by address.
    let by_name = mine.suggest_recipients(&format!("lovelace {tag}"), 5).unwrap();
    assert_eq!(by_name.first().map(|a| a.email.as_str()), Some(format!("ada-{tag}@kastell.test").as_str()));
    assert_eq!(by_name[0].name.as_deref(), Some(format!("Ada Lovelace {tag}").as_str()));
    assert_eq!(mine.suggest_recipients(&format!("ada-{tag}"), 5).unwrap().len(), 1);

    other.delete_contact(&other_account, &created.id).await.unwrap();
    assert!(mine.sync_contacts(&account).await.unwrap());
    assert!(find(&mine.cached_contacts(account.id).unwrap(), &created.id).is_none());
}

/// An address book shared to edit shows up for the other user, who
/// adds a card the owner then sees; unsharing takes it away again.
#[tokio::test]
async fn shares_an_address_book_with_another_user() {
    let _sharing = SHARING.lock().await;
    use kastell_core::jmap::read_address_book_rights;
    use kastell_core::model::ShareRights;
    let Some(server) = server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let (mine, account) = signed_in(&server).await;
    mine.sync_contacts(&account).await.unwrap();
    let book = mine.cached_address_books(account.id).unwrap().into_iter().find(|b| b.owner.is_empty()).unwrap();
    mine.share_address_book(&account, &book.id, &peer_email, Some(ShareRights::Write)).await.unwrap();
    let shared_book = mine.cached_address_books(account.id).unwrap().into_iter().find(|b| b.id == book.id).unwrap();
    let shares = shared_book.share_with.clone().unwrap_or_default();
    assert_eq!(shares.len(), 1);
    assert_eq!(read_address_book_rights(shares.values().next().unwrap()), ShareRights::Write);

    let peer_server = Server { email: peer_email.clone(), ..server.clone() };
    let (peer, peer_account) = signed_in(&peer_server).await;
    peer.sync_contacts(&peer_account).await.unwrap();
    let theirs = peer
        .cached_address_books(peer_account.id)
        .unwrap()
        .into_iter()
        .find(|b| !b.owner.is_empty() && b.id == book.id)
        .expect("the shared address book shows up");
    assert_eq!(theirs.owner_name, server.email);
    assert!(theirs.may_write());

    let tag = tag();
    let draft = ContactDraft {
        given: "Ada".into(),
        surname: format!("Lovelace {tag}"),
        organization: String::new(),
        emails: vec![ContactEmail { address: format!("ada-{tag}@kastell.test"), label: Label::Work }],
        phones: Vec::new(),
        note: String::new(),
        etag: None,
    };
    let created = peer.save_contact_in(&peer_account, &theirs.owner, None, &draft).await.unwrap();
    assert_eq!(created.owner, theirs.owner);
    let cached = peer.cached_contacts(peer_account.id).unwrap();
    assert!(cached.iter().any(|c| c.id == created.id && c.owner == theirs.owner));
    mine.sync_contacts(&account).await.unwrap();
    let own = mine.cached_contacts(account.id).unwrap();
    assert!(own.iter().any(|c| c.id == created.id && c.owner.is_empty()), "the owner sees the new card");

    mine.delete_contact(&account, &created.id).await.unwrap();
    let principal = shares.keys().next().unwrap().clone();
    mine.set_address_book_share(&account, &book.id, &principal, None).await.unwrap();
    peer.sync_contacts(&peer_account).await.unwrap();
    assert!(peer.cached_address_books(peer_account.id).unwrap().iter().all(|b| b.owner.is_empty()), "no longer shared");
    assert!(peer.cached_contacts(peer_account.id).unwrap().iter().all(|c| c.owner.is_empty()));
}
