use super::*;
use kastell_core::account::ExtraServers;
use kastell_core::service::ConnectionChange;

/// Stalwart describes all its servers in one file
/// (draft-ietf-mailmaint-pacc), which Kastell reads.
#[tokio::test]
async fn stalwart_serves_a_provider_configuration() {
    let Some(server) = server() else { return };
    let origin = Url::parse(&server.session_url.origin().ascii_serialization()).unwrap();
    let url = origin.join("/.well-known/user-agent-configuration.json").unwrap();
    let body = http_client().get(url).send().await.unwrap().bytes().await.unwrap();
    let config = kastell_core::pacc::parse(&body).expect("a provider configuration");
    let jmap = config.jmap.expect("JMAP");
    assert!(config.imap.is_some() && config.submission.is_some(), "IMAP and SMTP");
    assert!(config.caldav.is_some() && config.carddav.is_some(), "CalDAV and CardDAV");
    assert!(config.sieve.is_some(), "ManageSieve");
    assert!(config.password);
    assert!(config.oauth_issuer.is_some());
    let discoverer = Discoverer::new(http_client(), NoSrv);
    assert!(discoverer.probe(&jmap).await.is_ok(), "the JMAP address in it works");
}

/// Changed connection settings are tried before they are saved: a
/// wrong SMTP sign-in keeps the old settings.
#[tokio::test]
async fn imap_connection_changes_are_checked() {
    let Some(server) = server() else { return };
    let Some(mail_server) = imap_server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_imap_account(email, mail_server.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    let change = |smtp_username: Option<&str>, smtp_password: Option<&str>| ConnectionChange {
        server: Some(kastell_core::account::Server::Imap(mail_server.clone())),
        username: server.email.clone(),
        password: None,
        extra: ExtraServers { smtp_username: smtp_username.map(str::to_owned), ..ExtraServers::default() },
        smtp_password: smtp_password.map(str::to_owned),
        sync: kastell_core::account::SyncSettings { push: true, poll_minutes: 2 },
    };
    let wrong = kastell.update_connection(&account, change(Some("niemand@kastell.test"), Some("x")), true).await;
    assert!(matches!(wrong, Err(Error::Unauthorized)), "{wrong:?}");
    assert_eq!(kastell.accounts().unwrap(), vec![account.clone()], "nothing changed");

    let right = change(Some(&server.email), Some(&server.password));
    let saved = kastell.update_connection(&account, right, true).await.unwrap();
    assert_eq!(saved.sync.poll_minutes, 2);
    assert_eq!(saved.extra.smtp_username.as_deref(), Some(server.email.as_str()));
    assert!(!kastell.sync_mailboxes(&saved).await.unwrap().is_empty(), "still connected");
}
