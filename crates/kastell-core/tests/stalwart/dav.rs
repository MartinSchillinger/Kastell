use super::*;
use kastell_core::model::{ContactDraft, ContactEmail, EventDraft, Label, Repeat};

/// The same user once over JMAP and once as an IMAP account, which gets
/// its calendars and contacts over CalDAV and CardDAV.
#[tokio::test]
async fn imap_accounts_read_calendars_and_contacts_over_dav() {
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let jmap = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let jmap_account = jmap
        .add_password_account(email.clone(), server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    jmap.sync_calendars(&jmap_account).await.unwrap();
    jmap.sync_contacts(&jmap_account).await.unwrap();

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let draft = EventDraft {
        title: format!("DAV-Runde {tag}"),
        calendar_id: String::new(),
        all_day: false,
        start: "2026-12-21T10:00:00".parse().unwrap(),
        end: "2026-12-21T11:00:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: "Raum 5".into(),
        description: String::new(),
        description_html: None,
        repeat: Repeat::Weekly,
    };
    let event = jmap.save_event(&jmap_account, None, &draft).await.unwrap();
    let card = ContactDraft {
        given: "Ada".into(),
        surname: format!("Lovelace {tag}"),
        emails: vec![ContactEmail { address: format!("ada-{tag}@kastell.test"), label: Label::Work }],
        ..Default::default()
    };
    let contact = jmap.save_contact(&jmap_account, None, &card).await.unwrap();

    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let account =
        kastell.add_imap_account(email, mail_server, server.email.clone(), server.password.clone()).await.unwrap();
    assert!(kastell.sync_calendars(&account).await.unwrap(), "the first sync loads everything");
    let calendars = kastell.cached_calendars(account.id).unwrap();
    assert!(!calendars.is_empty());
    let title = |e: &kastell_core::model::Event| e.title() == draft.title;
    let found = kastell.cached_events(account.id).unwrap().into_iter().find(title).expect("the event came over CalDAV");
    assert_eq!(found.location(), "Raum 5");
    assert_eq!(found.repeat(), Repeat::Weekly);
    assert!(calendars.iter().any(|c| c.id == found.calendar_id()));

    assert!(kastell.sync_contacts(&account).await.unwrap());
    let surname = card.surname.clone();
    let has_card = |kastell: &Kastell| {
        kastell.cached_contacts(account.id).unwrap().iter().any(|c| ContactDraft::from_contact(c).surname == surname)
    };
    assert!(has_card(&kastell), "the card came over CardDAV");

    // Later syncs fetch only changes: the deleted event and card go.
    jmap.delete_event(&jmap_account, &event.id).await.unwrap();
    jmap.delete_contact(&jmap_account, &contact.id).await.unwrap();
    assert!(kastell.sync_calendars(&account).await.unwrap());
    assert!(!kastell.cached_events(account.id).unwrap().iter().any(title));
    assert!(kastell.sync_contacts(&account).await.unwrap());
    assert!(!has_card(&kastell));
}

/// An account with only calendars and contacts, on the test server's
/// CalDAV and CardDAV, without mail.
#[tokio::test]
async fn dav_only_accounts_sync_calendars_and_contacts() {
    use kastell_core::account::DavServers;
    let Some(server) = server() else { return };
    let origin = Url::parse(&server.session_url.origin().ascii_serialization()).unwrap();
    let servers = DavServers { calendars: Some(origin.clone()), contacts: Some(origin) };
    let email = EmailAddress::parse(&server.email).unwrap();
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));

    // Any other password than the right one; made up each run.
    let wrong = format!("{}-not-it", server.password.len());
    let refused = kastell.add_dav_account(email.clone(), servers.clone(), server.email.clone(), wrong).await;
    assert!(matches!(refused, Err(kastell_core::Error::Unauthorized)), "a wrong password is refused");
    assert!(kastell.accounts().unwrap().is_empty(), "nothing saved");

    let account = kastell.add_dav_account(email, servers, server.email.clone(), server.password.clone()).await.unwrap();
    assert!(!account.has_mail());
    assert_eq!(kastell.accounts().unwrap(), std::slice::from_ref(&account));
    let capabilities = kastell.capabilities(&account).await.unwrap();
    assert!(capabilities.calendars && capabilities.contacts && !capabilities.push);

    kastell.sync_calendars(&account).await.unwrap();
    assert!(!kastell.cached_calendars(account.id).unwrap().is_empty());
    kastell.sync_contacts(&account).await.unwrap();
    assert!(!kastell.cached_address_books(account.id).unwrap().is_empty());

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let draft = EventDraft {
        title: format!("Nur-DAV {tag}"),
        calendar_id: String::new(),
        all_day: true,
        start: "2026-12-24T00:00:00".parse().unwrap(),
        end: "2026-12-25T00:00:00".parse().unwrap(),
        time_zone: None,
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: Repeat::Never,
    };
    let event = kastell.save_event(&account, None, &draft).await.unwrap();
    kastell.sync_calendars(&account).await.unwrap();
    assert!(kastell.cached_events(account.id).unwrap().iter().any(|e| e.title() == draft.title));
    kastell.delete_event(&account, &event.id).await.unwrap();

    // Mail asks nothing of the server and finds nothing.
    assert!(kastell.sync_mailboxes(&account).await.unwrap().is_empty());
    assert_eq!(kastell.sync_changes(&account).await.unwrap(), Default::default());
    assert!(kastell.identities(&account).await.unwrap().is_empty());
    assert_eq!(kastell.quotas(&account).await.unwrap(), None);
    assert!(kastell.filters(&account).await.is_err());
}

/// A JMAP account moves to IMAP and back without being added again;
/// its cache starts over each time.
#[tokio::test]
async fn accounts_switch_between_jmap_and_imap() {
    use kastell_core::account::{DavServers, Server};
    use kastell_core::service::ConnectionChange;
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    let jmap_inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    kastell.sync_calendars(&account).await.unwrap();
    assert!(!kastell.cached_calendars(account.id).unwrap().is_empty());

    let change = |server: Server| ConnectionChange {
        server: Some(server),
        username: account_username(&account),
        password: None,
        extra: Default::default(),
        smtp_password: None,
        sync: account.sync,
    };
    // An account with mail can't lose it.
    let dav = Server::Dav(DavServers { calendars: Some(server.session_url.clone()), contacts: None });
    assert!(kastell.update_connection(&account, change(dav), true).await.is_err());

    // A server that does not answer keeps the old protocol and cache.
    let mut closed = mail_server.clone();
    closed.imap.port = 9;
    assert!(kastell.update_connection(&account, change(Server::Imap(closed)), true).await.is_err());
    assert!(kastell.accounts().unwrap()[0].is_jmap());
    assert!(!kastell.cached_mailboxes(account.id).unwrap().is_empty());

    let imap = kastell.update_connection(&account, change(Server::Imap(mail_server)), true).await.unwrap();
    assert_eq!(imap.id, account.id);
    assert!(!imap.is_jmap());
    assert_eq!(kastell.accounts().unwrap(), std::slice::from_ref(&imap));
    assert!(kastell.cached_mailboxes(account.id).unwrap().is_empty(), "the JMAP folders are gone");
    assert!(kastell.cached_calendars(account.id).unwrap().is_empty(), "the JMAP calendars are gone");
    let imap_inbox = kastell.mailbox_with_role(&imap, MailboxRole::Inbox).await.unwrap();
    assert_ne!(imap_inbox, jmap_inbox, "IMAP names folders its own way");
    kastell.sync_changes(&imap).await.unwrap();

    let back = kastell
        .update_connection(&imap, change(Server::Jmap { session_url: server.session_url.clone() }), true)
        .await
        .unwrap();
    assert!(back.is_jmap());
    assert_eq!(kastell.mailbox_with_role(&back, MailboxRole::Inbox).await.unwrap(), jmap_inbox);
}

fn account_username(account: &kastell_core::account::Account) -> String {
    match &account.auth {
        kastell_core::account::AuthMethod::Password { username } => username.clone(),
        kastell_core::account::AuthMethod::OAuth { .. } => String::new(),
    }
}

#[tokio::test]
async fn imap_accounts_write_events_and_contacts_over_dav() {
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let email = EmailAddress::parse(&server.email).unwrap();
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let account = kastell
        .add_imap_account(email.clone(), mail_server, server.email.clone(), server.password.clone())
        .await
        .unwrap();
    kastell.sync_calendars(&account).await.unwrap();
    kastell.sync_contacts(&account).await.unwrap();
    assert!(kastell.cached_calendars(account.id).unwrap().iter().any(|c| c.may_write()));

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let draft = EventDraft {
        title: format!("DAV-Neu {tag}"),
        calendar_id: String::new(),
        all_day: false,
        start: "2026-12-22T14:00:00".parse().unwrap(),
        end: "2026-12-22T15:00:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: Repeat::Never,
    };
    let created = kastell.save_event(&account, None, &draft).await.unwrap();
    let renamed = EventDraft { title: format!("DAV-Geändert {tag}"), ..draft.clone() };
    let updated = kastell.save_event(&account, Some(&created), &renamed).await.unwrap();
    assert_eq!(updated.id, created.id);

    // The JMAP view of the same account sees the change.
    let jmap = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let jmap_account = jmap
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    jmap.sync_calendars(&jmap_account).await.unwrap();
    let titles = |kastell: &Kastell, account| {
        kastell.cached_events(account).unwrap().iter().map(|e| e.title()).collect::<Vec<_>>()
    };
    assert!(titles(&jmap, jmap_account.id).contains(&renamed.title));
    assert!(!titles(&jmap, jmap_account.id).contains(&draft.title));

    // A sync over DAV keeps the one event.
    kastell.sync_calendars(&account).await.unwrap();
    assert_eq!(titles(&kastell, account.id).iter().filter(|t| t.contains(&tag)).count(), 1);

    kastell.delete_event(&account, &updated.id).await.unwrap();
    jmap.sync_calendars(&jmap_account).await.unwrap();
    assert!(!titles(&jmap, jmap_account.id).contains(&renamed.title));

    let card = ContactDraft {
        given: "Grace".into(),
        surname: format!("Hopper {tag}"),
        emails: vec![ContactEmail { address: format!("grace-{tag}@kastell.test"), label: Label::Work }],
        ..Default::default()
    };
    let contact = kastell.save_contact(&account, None, &card).await.unwrap();
    jmap.sync_contacts(&jmap_account).await.unwrap();
    let surnames = |kastell: &Kastell, account| {
        kastell
            .cached_contacts(account)
            .unwrap()
            .iter()
            .map(|c| ContactDraft::from_contact(c).surname)
            .collect::<Vec<_>>()
    };
    assert!(surnames(&jmap, jmap_account.id).contains(&card.surname));
    kastell.delete_contact(&account, &contact.id).await.unwrap();
    jmap.sync_contacts(&jmap_account).await.unwrap();
    assert!(!surnames(&jmap, jmap_account.id).contains(&card.surname));
}
