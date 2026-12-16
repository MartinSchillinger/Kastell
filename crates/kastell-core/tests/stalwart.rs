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

mod mail {
    use super::*;
    use kastell_core::jmap::{Credentials, JmapClient, MethodCall, keyword};
    use serde_json::json;

    async fn client(server: &Server) -> JmapClient {
        let credentials = Credentials::Basic { username: server.email.clone(), password: server.password.clone() };
        JmapClient::connect(http_client(), &server.session_url, credentials).await.unwrap()
    }

    /// Creates a plain-text email directly in a mailbox and returns its id.
    async fn create_email(
        client: &JmapClient,
        mailbox: &str,
        subject: &str,
        body: &str,
        message_id: &str,
        in_reply_to: Option<&str>,
    ) -> String {
        let account = client.mail_account_id().unwrap();
        let mut email = json!({
            "mailboxIds": {mailbox: true},
            "from": [{"name": "Ada Lovelace", "email": "ada@kastell.test"}],
            "to": [{"email": server().unwrap().email}],
            "subject": subject,
            "messageId": [message_id],
            "receivedAt": "2026-12-16T12:00:00Z",
            "bodyStructure": {"type": "text/plain", "partId": "1"},
            "bodyValues": {"1": {"value": body}}
        });
        if let Some(parent) = in_reply_to {
            email["inReplyTo"] = json!([parent]);
            email["references"] = json!([parent]);
        }
        let call = MethodCall("Email/set".into(), json!({"accountId": account, "create": {"e": email}}), "c".into());
        let responses =
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
        responses[0].1["created"]["e"]["id"].as_str().unwrap_or_else(|| panic!("{:?}", responses[0].1)).to_owned()
    }

    #[tokio::test]
    async fn lists_conversations_and_opens_them() {
        let Some(server) = server() else { return };
        let client = client(&server).await;
        let inbox = client.mailboxes().await.unwrap().into_iter().find(|m| m.role == Some(MailboxRole::Inbox)).unwrap();

        let tag = uuid_like();
        let first_id = format!("<{tag}-1@kastell.test>");
        let subject = format!("Plan {tag}");
        let first = create_email(&client, &inbox.id, &subject, "Erste Nachricht", &first_id, None).await;
        let reply = create_email(
            &client,
            &inbox.id,
            &format!("Re: {subject}"),
            "Antwort",
            &format!("<{tag}-2@kastell.test>"),
            Some(&first_id),
        )
        .await;

        let page = client.mailbox_page(&inbox.id, 0, 50).await.unwrap();
        let entry = page.emails.iter().find(|e| e.subject.as_deref().is_some_and(|s| s.contains(&tag))).unwrap();
        assert_eq!(page.emails.iter().filter(|e| e.thread_id == entry.thread_id).count(), 1, "threads are collapsed");
        assert_eq!(page.thread_sizes[&entry.thread_id], 2);
        assert!(page.total.unwrap() >= 1);

        let thread = client.thread_emails(&entry.thread_id).await.unwrap();
        let ids: Vec<_> = thread.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, [first.as_str(), reply.as_str()]);
        assert_eq!(thread[0].text().as_deref(), Some("Erste Nachricht"));
        assert_eq!(thread[0].sender().unwrap().display(), "Ada Lovelace");
        assert!(thread[0].is_unread());

        client.set_keyword(std::slice::from_ref(&first), keyword::SEEN, true).await.unwrap();
        let thread = client.thread_emails(&entry.thread_id).await.unwrap();
        assert!(!thread[0].is_unread());
        assert!(thread[1].is_unread());
    }

    #[tokio::test]
    async fn service_caches_listing_and_threads() {
        let Some(server) = server() else { return };
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        let inbox = kastell.cached_mailboxes(account.id).unwrap().remove(0);
        let client = client(&server).await;
        let tag = uuid_like();
        create_email(&client, &inbox.id, &format!("Cache {tag}"), "Text", &format!("<{tag}@kastell.test>"), None).await;

        let listing = kastell.sync_listing(&account, &inbox.id, 100).await.unwrap();
        let entry = listing.iter().find(|e| e.email.subject.as_deref().is_some_and(|s| s.contains(&tag))).unwrap();
        assert_eq!(kastell.cached_listing(account.id, &inbox.id, 100).unwrap(), listing);

        let thread = kastell.open_thread(&account, &entry.email.thread_id).await.unwrap();
        assert_eq!(thread[0].text().as_deref(), Some("Text"));
        kastell.set_read(&account, &[thread[0].id.clone()], true).await.unwrap();
        let cached = kastell.cached_listing(account.id, &inbox.id, 100).unwrap();
        let entry = cached.iter().find(|e| e.email.id == thread[0].id).unwrap();
        assert!(!entry.email.is_unread(), "cache reflects the read state");
    }

    fn uuid_like() -> String {
        format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
    }
}
