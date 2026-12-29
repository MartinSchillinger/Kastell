//! Integration tests against a real Stalwart server.
//!
//! Start one with `scripts/stalwart-test-server.sh` and export the variables
//! it prints. Without them the tests are skipped, unless
//! `KASTELL_TEST_REQUIRE_SERVER` is set, as it is in CI.

use std::sync::Arc;

use kastell_core::Error;
use kastell_core::account::EmailAddress;
use kastell_core::discovery::{Discoverer, NoSrv, SignIn};
use kastell_core::http::{self, HttpOptions};
use kastell_core::jmap::capability;
use kastell_core::model::{Mailbox, MailboxPlace, MailboxRole, MailboxSpot};
use kastell_core::secrets::MemoryStore;
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use url::Url;

#[derive(Clone)]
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

/// Everything the script prints. A test skips itself if one it needs is
/// missing.
const VARIABLES: &[&str] = &[
    "KASTELL_TEST_JMAP_URL",
    "KASTELL_TEST_EMAIL",
    "KASTELL_TEST_PASSWORD",
    "KASTELL_TEST_PEER_EMAIL",
    "KASTELL_TEST_VAULT_EMAIL",
    "KASTELL_TEST_GUARD_EMAIL",
    "KASTELL_TEST_IMAP",
    "KASTELL_TEST_SMTP",
    "KASTELL_TEST_SIEVE",
];

/// Where the server has to be there, no test may skip itself unnoticed: not
/// here, nor in the other crates, which read the same variables.
#[test]
fn the_server_is_there_where_it_is_required() {
    if std::env::var_os("KASTELL_TEST_REQUIRE_SERVER").is_none() {
        return;
    }
    let missing: Vec<_> = VARIABLES.iter().filter(|name| std::env::var(name).unwrap_or_default().is_empty()).collect();
    assert!(missing.is_empty(), "tests would skip themselves without {missing:?}");
}

/// The IMAP and SMTP servers of the same test server, if the script
/// printed them.
fn imap_server() -> Option<kastell_core::account::ImapServers> {
    use kastell_core::account::{Endpoint, ImapServers, Security};
    let endpoint = |name| {
        let Ok(value) = std::env::var(name) else {
            eprintln!("{name} not set, skipping the IMAP test");
            return None;
        };
        let (host, port) = value.rsplit_once(':').expect("host:port");
        Some(Endpoint { host: host.to_owned(), port: port.parse().unwrap(), security: Security::Tls })
    };
    Some(ImapServers { imap: endpoint("KASTELL_TEST_IMAP")?, smtp: endpoint("KASTELL_TEST_SMTP")? })
}

/// Tests that change whom something is shared with run one at a time:
/// each share changes which accounts the other user's session lists.
static SHARING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn http_client() -> http::HttpClient {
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

/// Stalwart grants a dynamically registered client only the scopes it
/// registered with. Checked with the device endpoint, which validates the
/// scopes the same way as the browser sign-in but needs no browser.
#[tokio::test]
async fn registered_client_may_request_mail_scopes() {
    let Some(server) = server() else { return };
    let http = http_client();
    let origin = Url::parse(&server.session_url.origin().ascii_serialization()).unwrap();
    let metadata = kastell_core::oauth::fetch_metadata(&http, &origin).await.unwrap().unwrap();
    let redirect = Url::parse("http://127.0.0.1:9/callback").unwrap();
    let registration = metadata.registration_endpoint.as_ref().unwrap();
    let scopes = metadata.scopes();
    assert!(scopes.contains(&"urn:ietf:params:oauth:scope:mail"));
    let client_id = kastell_core::oauth::register_client(&http, registration, &redirect, &scopes).await.unwrap();

    let device = origin.join("/auth/device").unwrap();
    let answer: serde_json::Value = http
        .post(device)
        .form(&[("client_id", client_id.as_str()), ("scope", scopes.join(" ").as_str())])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(answer.get("device_code").is_some(), "scopes rejected: {answer}");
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
    assert_eq!(mailboxes.first().and_then(|m| m.role), Some(MailboxRole::Inbox));
    assert!(mailboxes.iter().any(|m| m.role == Some(MailboxRole::Sent)));

    let synced = kastell.sync_mailboxes(&account).await.unwrap();
    assert_eq!(synced.len(), mailboxes.len());
}

#[tokio::test]
async fn wrong_password_is_rejected() {
    let Some(server) = server() else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let wrong = uuid::Uuid::new_v4().to_string();
    let result = kastell.add_password_account(email, server.session_url.clone(), server.email.clone(), wrong).await;
    // Not the result itself in the message: it holds the account.
    assert!(matches!(result, Err(Error::Unauthorized)), "a wrong password must be rejected");
    assert!(kastell.accounts().unwrap().is_empty());
}

#[path = "stalwart/mail.rs"]
mod mail;

#[path = "stalwart/sending.rs"]
mod sending;

#[path = "stalwart/receipts.rs"]
mod receipts;

#[path = "stalwart/files.rs"]
mod files;

#[path = "stalwart/contacts.rs"]
mod contacts;

#[path = "stalwart/calendars.rs"]
mod calendars;

#[path = "stalwart/invitations.rs"]
mod invitations;

#[path = "stalwart/dav.rs"]
mod dav;

#[path = "stalwart/security.rs"]
mod security;

#[path = "stalwart/sharing.rs"]
mod sharing;

#[path = "stalwart/connection_settings.rs"]
mod connection_settings;
