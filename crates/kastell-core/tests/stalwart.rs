//! Integration tests against a real Stalwart server.
//!
//! Start one with `scripts/stalwart-test-server.sh` and export the variables
//! it prints. Without them the tests are skipped.

use std::sync::Arc;

use kastell_core::Error;
use kastell_core::account::EmailAddress;
use kastell_core::discovery::{Discoverer, NoSrv, SignIn};
use kastell_core::http::{self, HttpOptions};
use kastell_core::jmap::{MailboxRole, capability};
use kastell_core::secrets::MemoryStore;
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use url::Url;

struct Server {
    session_url: Url,
    email: String,
    password: String,
}

fn server() -> Option<Server> {
    let get = |name| std::env::var(name).ok();
    let Some(url) = get("KASTELL_TEST_JMAP_URL") else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping Stalwart integration test");
        return None;
    };
    Some(Server {
        session_url: Url::parse(&url).expect("valid KASTELL_TEST_JMAP_URL"),
        email: get("KASTELL_TEST_EMAIL").expect("KASTELL_TEST_EMAIL"),
        password: get("KASTELL_TEST_PASSWORD").expect("KASTELL_TEST_PASSWORD"),
    })
}

fn http_client() -> reqwest::Client {
    // The test server uses a self-signed certificate.
    http::client(&HttpOptions { accept_invalid_certs: true }).unwrap()
}

#[tokio::test]
async fn discovery_finds_jmap_and_prefers_oauth() {
    let Some(server) = server() else { return };
    let discoverer = Discoverer::new(http_client(), NoSrv);
    let origin = Url::parse(&server.session_url.origin().ascii_serialization()).unwrap();

    let found = discoverer.probe(&origin).await.unwrap();
    for cap in [capability::CORE, capability::MAIL, capability::CALENDARS, capability::CONTACTS] {
        assert!(found.capabilities.iter().any(|c| c == cap), "missing {cap}");
    }
    assert!(found.prefers_oauth(), "Stalwart offers OAuth with PKCE");
    let Some(SignIn::OAuth(metadata)) = found.sign_in_options().into_iter().next() else { unreachable!() };
    assert!(metadata.registration_endpoint.is_some());
    assert!(metadata.scopes().contains(&"urn:ietf:params:oauth:scope:mail"));
}

#[tokio::test]
async fn password_sign_in_loads_mailboxes() {
    let Some(server) = server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();

    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    let mailboxes = kastell.cached_mailboxes(account.id).unwrap();
    assert_eq!(mailboxes.first().and_then(|m| m.role.clone()), Some(MailboxRole::Inbox));
    assert!(mailboxes.iter().any(|m| m.role == Some(MailboxRole::Sent)));

    let synced = kastell.sync_mailboxes(&account).await.unwrap();
    assert_eq!(synced.len(), mailboxes.len());
}

#[tokio::test]
async fn wrong_password_is_rejected() {
    let Some(server) = server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let result = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), "wrong-password".into())
        .await;
    assert!(matches!(result, Err(Error::Unauthorized)), "got {result:?}");
    assert!(kastell.accounts().unwrap().is_empty());
}
