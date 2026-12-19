//! Integration tests against a real Stalwart server.
//!
//! Start one with `scripts/stalwart-test-server.sh` and export the variables
//! it prints. Without them the tests are skipped.

use std::sync::Arc;

use kastell_core::Error;
use kastell_core::account::EmailAddress;
use kastell_core::discovery::{Discoverer, NoSrv, SignIn};
use kastell_core::http::{self, HttpOptions};
use kastell_core::jmap::capability;
use kastell_core::model::MailboxRole;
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
    let result = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), "wrong-password".into())
        .await;
    assert!(matches!(result, Err(Error::Unauthorized)), "got {result:?}");
    assert!(kastell.accounts().unwrap().is_empty());
}

mod mail {
    use super::*;
    use kastell_core::jmap::{Credentials, JmapClient, MethodCall};
    use kastell_core::model::keyword;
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

    /// Folders: create one with a subfolder, rename, mark all read, delete
    /// (messages go to the trash first); system folders stay as they are.
    #[tokio::test]
    async fn manages_folders() {
        let Some(server) = server() else { return };
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        let client = client(&server).await;
        let tag = uuid_like();
        let (parent, _) = kastell.create_mailbox(&account, &format!("Projekte {tag}"), None).await.unwrap();
        let (child, mailboxes) =
            kastell.create_mailbox(&account, &format!("Kunde {tag}"), Some(&parent)).await.unwrap();
        assert_eq!(mailboxes.iter().find(|m| m.id == child).unwrap().parent_id.as_deref(), Some(parent.as_str()));

        let message = create_email(&client, &child, &format!("Ordner {tag}"), "x", &format!("<f{tag}@k>"), None).await;
        assert_eq!(kastell.mark_mailbox_read(&account, &child).await.unwrap(), 1);
        assert!(!client.emails_with_bodies(std::slice::from_ref(&message)).await.unwrap()[0].is_unread());

        let renamed = kastell.rename_mailbox(&account, &child, &format!("Kundin {tag}")).await.unwrap();
        assert_eq!(renamed.iter().find(|m| m.id == child).unwrap().name, format!("Kundin {tag}"));
        assert!(kastell.delete_mailbox(&account, &parent).await.is_err(), "a folder with subfolders stays");
        let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
        assert!(kastell.rename_mailbox(&account, &inbox, "Anders").await.is_err(), "system folders keep their name");

        let left = kastell.delete_mailbox(&account, &child).await.unwrap();
        assert!(left.iter().all(|m| m.id != child));
        let trash = kastell.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
        let moved = client.emails_with_bodies(std::slice::from_ref(&message)).await.unwrap();
        assert!(moved[0].is_in(&trash), "the message went to the trash");
        kastell.delete_mailbox(&account, &parent).await.unwrap();
    }

    /// Quick filters and the listing without conversations, in a mailbox of
    /// its own so other tests' messages don't get in the way.
    #[tokio::test]
    async fn lists_with_quick_filters_and_without_grouping() {
        use kastell_core::list_view::{ListOptions, QuickFilter};
        let Some(server) = server() else { return };
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        let client = client(&server).await;
        let tag = uuid_like();
        let mail_account = client.mail_account_id().unwrap();
        let call = MethodCall(
            "Mailbox/set".into(),
            json!({"accountId": mail_account, "create": {"m": {"name": format!("Liste {tag}")}}}),
            "m".into(),
        );
        let responses = client.call(&[capability::CORE, capability::MAIL], &[call]).await.unwrap();
        let mailbox = responses[0].1["created"]["m"]["id"].as_str().unwrap().to_owned();

        let first_id = format!("<a{tag}@kastell.test>");
        let first = create_email(&client, &mailbox, &format!("Liste {tag}"), "Eins", &first_id, None).await;
        let reply = create_email(
            &client,
            &mailbox,
            &format!("Re: Liste {tag}"),
            "Zwei",
            &format!("<b{tag}@k>"),
            Some(&first_id),
        )
        .await;
        kastell.set_read(&account, std::slice::from_ref(&reply), true).await.unwrap();
        client.set_keyword(std::slice::from_ref(&first), keyword::FLAGGED, true).await.unwrap();

        let list = |filter, grouped| {
            let (kastell, account, mailbox) = (&kastell, &account, &mailbox);
            async move {
                let entries =
                    kastell.list_mailbox(account, mailbox, ListOptions { filter, grouped }, 50).await.unwrap();
                entries.into_iter().map(|e| (e.email.id, e.thread_size)).collect::<Vec<_>>()
            }
        };
        assert_eq!(list(QuickFilter::All, true).await, vec![(reply.clone(), 2)], "one entry per conversation");
        let single = list(QuickFilter::All, false).await;
        assert_eq!(single.len(), 2, "every message: {single:?}");
        assert!(single.iter().all(|(_, size)| *size == 1));
        assert_eq!(list(QuickFilter::Unread, false).await, vec![(first.clone(), 1)]);
        assert_eq!(list(QuickFilter::Flagged, false).await, vec![(first.clone(), 1)]);
        assert_eq!(list(QuickFilter::Unread, true).await.len(), 1, "the conversation has an unread message");

        let call = MethodCall(
            "Mailbox/set".into(),
            json!({"accountId": mail_account, "destroy": [mailbox], "onDestroyRemoveEmails": true}),
            "d".into(),
        );
        client.call(&[capability::CORE, capability::MAIL], &[call]).await.unwrap();
    }

    #[tokio::test]
    async fn searches_moves_flags_and_deletes_conversations() {
        let Some(server) = server() else { return };
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        let role = |role| kastell.mailbox_with_role(&account, role);
        let (inbox, trash) = (role(MailboxRole::Inbox).await.unwrap(), role(MailboxRole::Trash).await.unwrap());
        let drafts = role(MailboxRole::Drafts).await.unwrap();
        let client = client(&server).await;
        let tag = uuid_like();
        let word = format!("zebra{tag}");
        create_email(
            &client,
            &inbox,
            &format!("Suche {tag}"),
            &format!("Text mit {word}"),
            &format!("<{tag}@k>"),
            None,
        )
        .await;

        let mut found = Vec::new();
        for _ in 0..40 {
            found = kastell.search(&account, &word, 20).await.unwrap();
            if !found.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        assert_eq!(found.len(), 1, "full-text search finds the body text");
        let thread = vec![found[0].email.thread_id.clone()];
        assert!(kastell.search(&account, &format!("nichtda{tag}"), 20).await.unwrap().is_empty());

        let changed = kastell.set_threads_keyword(&account, &thread, keyword::FLAGGED, true).await.unwrap();
        assert_eq!(changed.len(), 1);
        kastell.set_threads_keyword(&account, &thread, keyword::SEEN, true).await.unwrap();
        kastell.set_threads_keyword(&account, &thread, keyword::SEEN, false).await.unwrap();
        let members = client.thread_members(&thread).await.unwrap();
        assert!(members[0].is_flagged() && members[0].is_unread());

        // Move somewhere else and back, then delete twice: trash, then gone.
        kastell.sync_listing(&account, &inbox, 200).await.unwrap();
        kastell.move_threads(&account, &thread, &inbox, &drafts).await.unwrap();
        let cached = kastell.cached_listing(account.id, &inbox, 200).unwrap();
        assert!(cached.iter().all(|e| e.email.thread_id != thread[0]), "cache updated at once");
        assert!(client.thread_members(&thread).await.unwrap()[0].is_in(&drafts));
        kastell.move_threads(&account, &thread, &drafts, &inbox).await.unwrap();

        // Spam and back: keywords for the server's training, and the folder.
        let junk = role(MailboxRole::Junk).await.unwrap();
        kastell.mark_junk(&account, &thread, &inbox, true).await.unwrap();
        let member = client.thread_members(&thread).await.unwrap().remove(0);
        assert!(member.is_in(&junk) && !member.is_in(&inbox));
        assert!(member.keywords.contains_key(keyword::JUNK) && !member.keywords.contains_key(keyword::NOT_JUNK));
        kastell.mark_junk(&account, &thread, &junk, false).await.unwrap();
        let member = client.thread_members(&thread).await.unwrap().remove(0);
        assert!(member.is_in(&inbox) && !member.is_in(&junk));
        assert!(member.keywords.contains_key(keyword::NOT_JUNK) && !member.keywords.contains_key(keyword::JUNK));

        kastell.delete_threads(&account, &thread, &inbox).await.unwrap();
        let members = client.thread_members(&thread).await.unwrap();
        assert!(members[0].is_in(&trash) && !members[0].is_in(&inbox));
        kastell.delete_threads(&account, &thread, &trash).await.unwrap();
        assert!(client.thread_members(&thread).await.unwrap().is_empty(), "destroyed in the trash");
        assert!(kastell.search_local(account.id, &word, 20).unwrap().len() <= 1);
        assert!(
            kastell.search(&account, &word, 20).await.map(|f| f.is_empty()).unwrap_or(true),
            "mail deleted on the server is not offered by the local index"
        );
        assert!(kastell.search_local(account.id, &word, 20).unwrap().is_empty(), "and leaves it");
    }

    #[tokio::test]
    async fn push_and_delta_sync_report_new_mail() {
        let Some(server) = server() else { return };
        let kastell =
            Arc::new(Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default())));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        assert!(kastell.sync_changes(&account).await.unwrap().reset, "first sync only records the state");
        assert!(!kastell.sync_changes(&account).await.unwrap().reset, "then it syncs changes");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watcher = tokio::spawn({
            let (kastell, account) = (kastell.clone(), account.clone());
            async move { kastell.watch(account, tx).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
        let client = client(&server).await;
        let tag = uuid_like();
        let id = create_email(&client, &inbox, &format!("Push {tag}"), "neu", &format!("<{tag}@k>"), None).await;

        let notified = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await;
        assert_eq!(notified.unwrap(), Some(account.id), "push reports the change");
        let outcome = kastell.sync_changes(&account).await.unwrap();
        assert!(outcome.changed.contains(&id));

        client.destroy_emails(std::slice::from_ref(&id)).await.unwrap();
        let outcome = kastell.sync_changes(&account).await.unwrap();
        assert!(outcome.destroyed.contains(&id));

        drop(rx);
        watcher.abort();
    }

    /// The sync engine catches up quietly on start, announces mail that
    /// arrives by push, and runs a round on request.
    #[tokio::test]
    async fn sync_engine_follows_push_and_syncs_on_request() {
        use kastell_core::sync::{SyncEngine, SyncEvent, SyncReason};
        let Some(server) = server() else { return };
        let kastell =
            Arc::new(Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default())));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        let engine = SyncEngine::new(kastell.clone(), tokio::runtime::Handle::current());
        let mut events = engine.subscribe();
        let next_finished = async |events: &mut tokio::sync::broadcast::Receiver<SyncEvent>| {
            let mut mail = None;
            loop {
                match events.recv().await.unwrap() {
                    SyncEvent::Mail { created, announce, mailboxes, .. } => mail = Some((created, announce, mailboxes)),
                    SyncEvent::Finished { reason, errors, .. } => return (reason, errors, mail),
                    _ => {}
                }
            }
        };
        let wait = std::time::Duration::from_secs(20);

        engine.start(&account);
        let (reason, errors, mail) = tokio::time::timeout(wait, next_finished(&mut events)).await.unwrap();
        assert_eq!(reason, SyncReason::Start);
        assert!(errors.is_empty(), "{errors:?}");
        let (_, announce, mailboxes) = mail.expect("mail was synced");
        assert!(!announce, "the first round catches up quietly");
        assert!(mailboxes.iter().any(|m| m.role == Some(MailboxRole::Inbox)));
        let status = engine.status(account.id);
        assert!(!status.running && status.last_synced.is_some() && status.error.is_none());

        // Let the push connection come up, then deliver a message.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
        let client = client(&server).await;
        let tag = uuid_like();
        let id = create_email(&client, &inbox, &format!("Engine {tag}"), "neu", &format!("<{tag}@k>"), None).await;
        let found = tokio::time::timeout(wait, async {
            loop {
                let (_, _, mail) = next_finished(&mut events).await;
                if let Some((created, announce, _)) = mail
                    && created.iter().any(|e| e.id == id)
                {
                    return announce;
                }
            }
        })
        .await
        .expect("push brought the new message");
        assert!(found, "mail arriving by push is announced");

        engine.sync_now(account.id);
        let reason = tokio::time::timeout(wait, async {
            loop {
                let (reason, _, _) = next_finished(&mut events).await;
                if reason == SyncReason::Manual {
                    return reason;
                }
            }
        })
        .await
        .expect("sync now runs a round");
        assert_eq!(reason, SyncReason::Manual);

        engine.stop(account.id);
        assert!(engine.running().is_empty());
        client.destroy_emails(std::slice::from_ref(&id)).await.unwrap();
    }

    /// Both transports report a new message: the WebSocket Stalwart offers
    /// and the event source Kastell falls back to.
    #[tokio::test]
    async fn push_arrives_over_websocket_and_event_source() {
        use kastell_core::jmap::PushTransport;
        let Some(server) = server() else { return };
        let client = Arc::new(client(&server).await);
        assert!(client.websocket_url().is_some(), "Stalwart offers push over a WebSocket");
        let inbox = {
            let kastell =
                Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
            let email = EmailAddress::parse(&server.email).unwrap();
            let account = kastell
                .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
                .await
                .unwrap();
            kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap()
        };
        let mail_account = client.mail_account_id().unwrap();
        for transport in [PushTransport::WebSocket, PushTransport::EventSource] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let listener = tokio::spawn({
                let (client, mail_account) = (client.clone(), mail_account.clone());
                async move {
                    client
                        .listen_over(Some(transport), |change| {
                            if change.touches(&mail_account, &["Email"]) {
                                let _ = tx.send(());
                            }
                        })
                        .await
                }
            });
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let tag = uuid_like();
            let id = create_email(&client, &inbox, &format!("Push {tag}"), "neu", &format!("<{tag}@k>"), None).await;
            let notified = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await;
            assert_eq!(notified.ok().flatten(), Some(()), "{transport:?} reports the new message");
            listener.abort();
            client.destroy_emails(std::slice::from_ref(&id)).await.unwrap();
        }
    }

    /// The same mailbox over IMAP: folders, conversations, flags, moves and
    /// changes, with the messages created over JMAP.
    #[tokio::test]
    async fn reads_mail_over_imap() {
        use kastell_core::list_view::{ListOptions, QuickFilter};
        let Some(server) = server() else { return };
        let Some(mail_server) = imap_server() else { return };

        let client = client(&server).await;
        let tag = uuid_like();
        let mail_account = client.mail_account_id().unwrap();
        let call = MethodCall(
            "Mailbox/set".into(),
            json!({"accountId": mail_account, "create": {"m": {"name": format!("IMAP {tag}")}}}),
            "m".into(),
        );
        let responses = client.call(&[capability::CORE, capability::MAIL], &[call]).await.unwrap();
        let folder = responses[0].1["created"]["m"]["id"].as_str().unwrap().to_owned();
        let first_id = format!("i{tag}@kastell.test");
        let first = create_email(&client, &folder, &format!("IMAP {tag}"), "Eins", &first_id, None).await;
        create_email(&client, &folder, &format!("Re: IMAP {tag}"), "Zwei", &format!("j{tag}@k"), Some(&first_id)).await;

        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
            .accepting_invalid_certs(true);
        let email = EmailAddress::parse(&server.email).unwrap();
        let wrong_password = format!("{}-falsch", server.password);
        let wrong =
            kastell.add_imap_account(email.clone(), mail_server.clone(), server.email.clone(), wrong_password).await;
        assert!(matches!(wrong, Err(Error::Unauthorized)), "a wrong password is refused");
        let account =
            kastell.add_imap_account(email, mail_server, server.email.clone(), server.password.clone()).await.unwrap();
        assert!(!account.is_jmap());
        assert!(!kastell.capabilities(&account).await.unwrap().calendars);

        let mailboxes = kastell.sync_mailboxes(&account).await.unwrap();
        let role = |role| mailboxes.iter().find(|m| m.role == Some(role)).map(|m| m.id.clone());
        let (inbox, trash) = (role(MailboxRole::Inbox).unwrap(), role(MailboxRole::Trash).unwrap());
        let imap_folder = mailboxes.iter().find(|m| m.name == format!("IMAP {tag}")).unwrap().id.clone();
        assert!(kastell.sync_changes(&account).await.unwrap().reset, "the first sync starts over");

        let list = |grouped| {
            let (kastell, account, folder) = (&kastell, &account, &imap_folder);
            async move {
                let options = ListOptions { filter: QuickFilter::All, grouped };
                kastell.list_mailbox(account, folder, options, 50).await.unwrap()
            }
        };
        let grouped = list(true).await;
        assert_eq!(grouped.len(), 1, "one entry per conversation: {grouped:?}");
        assert_eq!(grouped[0].thread_size, 2);
        let expected =
            if grouped[0].email.subject.as_deref().is_some_and(|s| s.starts_with("Re:")) { "Zwei" } else { "Eins" };
        assert_eq!(grouped[0].email.preview, expected, "the preview comes from the start of the text");
        assert!(grouped[0].email.is_unread());
        assert_eq!(list(false).await.len(), 2);

        // The search index fetches the texts of the listed mail once, and
        // then finds the conversation without the server.
        assert!(kastell.fill_search_index(&account, 100).await.unwrap() >= 2);
        assert_eq!(kastell.fill_search_index(&account, 100).await.unwrap(), 0);
        let local = kastell.search_local(account.id, &format!("zwei IMAP {tag}"), 20).unwrap();
        assert_eq!(local.len(), 1, "offline search finds the conversation by its text");
        // Small messages come whole, so the conversation opens from the cache.
        let cached = kastell.cached_thread(account.id, &grouped[0].email.thread_id).unwrap();
        let texts: Vec<_> = cached.iter().map(|e| e.text().unwrap_or_default()).collect();
        assert_eq!(texts, ["Eins", "Zwei"]);

        let thread = kastell.open_thread(&account, &grouped[0].email.thread_id).await.unwrap();
        let texts: Vec<_> = thread.iter().map(|e| e.text().unwrap_or_default()).collect();
        assert_eq!(texts, ["Eins", "Zwei"]);
        assert_eq!(thread[0].sender().unwrap().display(), "Ada Lovelace");
        assert!(thread.iter().all(|e| e.is_unread()));

        let threads = [grouped[0].email.thread_id.clone()];
        kastell.set_threads_keyword(&account, &threads, keyword::SEEN, true).await.unwrap();
        assert!(
            !client.emails_with_bodies(std::slice::from_ref(&first)).await.unwrap()[0].is_unread(),
            "seen over JMAP"
        );
        // Known messages are refreshed by their flags alone.
        assert!(!list(true).await[0].email.is_unread(), "the list shows them read");

        let found = kastell.search(&account, &format!("IMAP {tag}"), 20).await.unwrap();
        assert!(!found.is_empty(), "search finds the conversation");

        // A new message in the inbox shows up as a change.
        let new = create_email(
            &client,
            &inbox_jmap(&client).await,
            &format!("Neu {tag}"),
            "Drei",
            &format!("<n{tag}@k>"),
            None,
        )
        .await;
        let outcome = kastell.sync_changes(&account).await.unwrap();
        assert!(outcome.created.iter().any(|e| e.subject.as_deref() == Some(&format!("Neu {tag}"))), "{outcome:?}");

        kastell.move_threads(&account, &threads, &imap_folder, &trash).await.unwrap();
        let moved = client.emails_with_bodies(std::slice::from_ref(&first)).await;
        assert!(moved.map(|m| m.is_empty() || !m[0].is_in(&folder)).unwrap_or(true), "the message left the folder");
        assert!(list(true).await.is_empty());
        assert_ne!(inbox, trash);

        client.destroy_emails(std::slice::from_ref(&new)).await.unwrap();
        let call = MethodCall(
            "Mailbox/set".into(),
            json!({"accountId": mail_account, "destroy": [folder], "onDestroyRemoveEmails": true}),
            "d".into(),
        );
        client.call(&[capability::CORE, capability::MAIL], &[call]).await.unwrap();
    }

    /// IDLE: a new message in the inbox wakes the account's watcher.
    #[tokio::test]
    async fn imap_push_reports_new_mail() {
        let Some(server) = server() else { return };
        let Some(mail_server) = imap_server() else { return };
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
            .accepting_invalid_certs(true);
        let email = EmailAddress::parse(&server.email).unwrap();
        let account =
            kastell.add_imap_account(email, mail_server, server.email.clone(), server.password.clone()).await.unwrap();
        let (notify, mut changes) = tokio::sync::mpsc::unbounded_channel();
        let client = client(&server).await;
        let inbox = inbox_jmap(&client).await;
        let tag = uuid_like();
        let arrives = async {
            // Give the watcher time to start waiting.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let id = create_email(&client, &inbox, &format!("Push {tag}"), "x", &format!("p{tag}@k"), None).await;
            let woke = tokio::time::timeout(std::time::Duration::from_secs(15), changes.recv()).await;
            client.destroy_emails(&[id]).await.unwrap();
            woke
        };
        tokio::select! {
            () = kastell.watch(account.clone(), notify) => panic!("the watcher stopped"),
            woke = arrives => assert_eq!(woke.expect("pushed in time"), Some(account.id)),
        }
    }

    async fn inbox_jmap(client: &JmapClient) -> String {
        client.mailboxes().await.unwrap().into_iter().find(|m| m.role == Some(MailboxRole::Inbox)).unwrap().id
    }

    fn uuid_like() -> String {
        format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
    }
}

mod sending {
    use super::*;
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
        kastell.save_identity(&account, &default).await.unwrap();
        let alias = Identity { id: String::new(), email: "alias@kastell.test".into(), ..default.clone() };
        let alias = kastell.save_identity(&account, &alias).await.unwrap();
        assert!(alias.may_delete && !alias.id.is_empty());
        assert_eq!(kastell.identities(&account).await.unwrap().len(), 2);
        assert!(kastell.delete_identity(&account, &default.id).await.is_err(), "the own address stays");
        kastell.delete_identity(&account, &alias.id).await.unwrap();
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
            .import_smime_identity(
                account.id,
                &p12,
                std::fs::read_to_string(testdata.join("martin.pw")).unwrap().trim(),
            )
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
        let own = kastell.create_openpgp_key(&account).unwrap();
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
            .save_identity(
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

        identity.text_signature = Some(format!("Neu {tag}"));
        kastell.save_identity(&account, &identity).await.unwrap();
        let listed = kastell.identities(&account).await.unwrap();
        let found = listed.iter().find(|i| i.id == identity.id).unwrap();
        assert_eq!(found.text_signature.as_deref(), Some(format!("Neu {tag}").as_str()));
        assert_eq!(Draft::new(found).body, format!("\n\n-- \nNeu {tag}"));

        kastell.delete_identity(&account, &identity.id).await.unwrap();
        assert!(kastell.identities(&account).await.unwrap().iter().all(|i| i.id != identity.id));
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
        };
        kastell.save_vacation(&account, &vacation).await.unwrap();
        assert_eq!(kastell.vacation(&account).await.unwrap(), vacation);
        kastell.save_vacation(&account, &Vacation::default()).await.unwrap();
        assert!(!kastell.vacation(&account).await.unwrap().is_enabled);

        let tag = tag();
        let target = kastell.mailbox_with_role(&account, MailboxRole::Trash).await.unwrap();
        let rules = vec![Rule {
            field: RuleField::Subject,
            value: format!("Filter {tag}"),
            move_to: Some(RuleMailbox { id: target.clone(), name: "Trash".into() }),
            mark_read: true,
            flag: true,
        }];
        kastell.save_filters(&account, &rules).await.unwrap();
        let filters = kastell.filters(&account).await.unwrap();
        assert_eq!(filters.rules, rules);
        assert!(filters.active);
        assert_eq!(filters.other_active, None);

        let subject = format!("Filter {tag}");
        let draft = draft_to_self(&kastell, &account, &server, &subject).await;
        kastell.send(&account, &draft, 0).await.unwrap();
        let filed = wait_for(&kastell, &account, MailboxRole::Trash, &subject).await;
        assert!(filed.keywords.contains_key("$seen"), "marked as read");
        assert!(filed.keywords.contains_key("$flagged"), "flagged");

        // Without rules the script stays but is switched off.
        kastell.save_filters(&account, &[]).await.unwrap();
        let filters = kastell.filters(&account).await.unwrap();
        assert!(filters.rules.is_empty());
        assert!(!filters.active);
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
        };
        kastell.save_vacation(&account, &vacation).await.unwrap();
        assert_eq!(kastell.vacation(&account).await.unwrap(), vacation);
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
        kastell.save_filters(&account, &rules).await.unwrap();
        let filters = kastell.filters(&account).await.unwrap();
        assert_eq!(filters.rules, rules);
        assert!(filters.active);
        assert_eq!(kastell.vacation(&account).await.unwrap(), vacation, "saving rules keeps the vacation");

        let subject = format!("Sieve {tag}");
        let draft = draft_to_self(&kastell, &account, &server, &subject).await;
        kastell.send(&account, &draft, 0).await.unwrap();
        let filed = wait_for(&kastell, &account, MailboxRole::Trash, &subject).await;
        assert!(filed.keywords.contains_key("$seen"), "marked as read");

        kastell.save_vacation(&account, &Vacation::default()).await.unwrap();
        kastell.save_filters(&account, &[]).await.unwrap();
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
            None => kastell.create_openpgp_key(&account).unwrap(),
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
        let credentials = kastell_core::jmap::Credentials::Basic {
            username: server.email.clone(),
            password: server.password.clone(),
        };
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
}

mod files {
    use super::*;
    use kastell_core::account::Account;
    use kastell_core::compose::{Attachment, Draft};
    use kastell_core::model::{Address, FileKind, OnExists};

    fn tag() -> String {
        format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
    }

    async fn signed_in(server: &Server) -> (Kastell, Account) {
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        (kastell, account)
    }

    /// Folders and files on the server: create, upload, name clashes,
    /// rename, move, search the content, download, delete.
    #[tokio::test]
    async fn keeps_files_and_folders_on_the_server() {
        let Some(server) = server() else { return };
        let (kastell, account) = signed_in(&server).await;
        assert!(kastell.has_files(&account).await.unwrap(), "Stalwart has file storage");
        kastell.sync_files(&account).await.unwrap();

        let tag = tag();
        let folder = kastell.create_file_folder(&account, None, &format!("Ablage {tag}")).await.unwrap();
        assert_eq!(folder.kind, FileKind::Directory);
        let text = format!("Inhalt {tag}");
        let file = kastell
            .upload_file(&account, Some(&folder.id), "notiz.txt", text.clone().into_bytes(), OnExists::Fail)
            .await
            .unwrap();
        assert_eq!(file.parent_id.as_deref(), Some(folder.id.as_str()));
        assert_eq!(file.size, text.len() as u64);
        assert_eq!(file.media_type.as_deref(), Some("text/plain"));
        let cached = kastell.cached_files(account.id).unwrap();
        assert!(cached.iter().any(|f| f.id == file.id && f.name == "notiz.txt"), "cached after the upload");

        // The same name again: refused, or stored next to it.
        let clash = kastell.upload_file(&account, Some(&folder.id), "notiz.txt", b"x".to_vec(), OnExists::Fail).await;
        assert!(matches!(clash, Err(kastell_core::Error::FileExists { .. })), "{clash:?}");
        let second = kastell
            .upload_file(&account, Some(&folder.id), "notiz.txt", b"x".to_vec(), OnExists::Rename)
            .await
            .unwrap();
        assert_ne!(second.name, "notiz.txt");

        // Rename and move.
        kastell.rename_file(&account, &second.id, "zweite.txt").await.unwrap();
        let inner = kastell.create_file_folder(&account, Some(&folder.id), "Innen").await.unwrap();
        kastell.move_files(&account, std::slice::from_ref(&second.id), Some(&inner.id)).await.unwrap();
        let moved = kastell.cached_files(account.id).unwrap().into_iter().find(|f| f.id == second.id).unwrap();
        assert_eq!((moved.name.as_str(), moved.parent_id.as_deref()), ("zweite.txt", Some(inner.id.as_str())));

        // The server searches the content too; indexing may take a moment.
        let mut found = Vec::new();
        for _ in 0..40 {
            found = kastell.search_files(&account, &tag, 20).await.unwrap();
            if found.iter().any(|f| f.id == file.id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        assert!(found.iter().any(|f| f.id == file.id), "{found:?}");

        // Download, in one go and to a file.
        assert_eq!(kastell.file_content(&account, &file).await.unwrap(), text.as_bytes());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notiz.txt");
        kastell.download_file(&account, &file, &path).await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // A broken-off download is continued where it stopped.
        std::fs::write(dir.path().join("weiter.txt.part"), &text.as_bytes()[..4]).unwrap();
        kastell.download_file(&account, &file, &dir.path().join("weiter.txt")).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("weiter.txt")).unwrap(), text);

        // Changes made elsewhere arrive with the next sync.
        let other = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let elsewhere = other
            .add_password_account(
                EmailAddress::parse(&server.email).unwrap(),
                server.session_url.clone(),
                server.email.clone(),
                server.password.clone(),
            )
            .await
            .unwrap();
        other.create_file_folder(&elsewhere, Some(&folder.id), "Von woanders").await.unwrap();
        assert!(kastell.sync_files(&account).await.unwrap());
        assert!(kastell.cached_files(account.id).unwrap().iter().any(|f| f.name == "Von woanders"));

        // Deleting a folder takes everything in it.
        kastell.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
        let left = kastell.cached_files(account.id).unwrap();
        assert!(!left.iter().any(|f| [&folder.id, &file.id, &second.id, &inner.id].contains(&&f.id)), "{left:?}");
    }

    /// Attachments go into the file storage without a download, and files
    /// go out as attachments without an upload.
    #[tokio::test]
    async fn moves_attachments_between_mail_and_files() {
        let Some(server) = server() else { return };
        let (kastell, account) = signed_in(&server).await;
        let tag = tag();
        let identity =
            kastell.identities(&account).await.unwrap().into_iter().find(|i| i.email == server.email).unwrap();

        // A file of the storage as an attachment.
        let folder = kastell.create_file_folder(&account, None, &format!("Mail {tag}")).await.unwrap();
        let text = format!("Dateiinhalt {tag}");
        let file = kastell
            .upload_file(&account, Some(&folder.id), "bericht.txt", text.clone().into_bytes(), OnExists::Fail)
            .await
            .unwrap();
        let mut draft = Draft::new(&identity);
        draft.to = vec![Address { name: None, email: server.email.clone() }];
        draft.subject = format!("Aus Dateien {tag}");
        draft.attachments.push(kastell.file_as_attachment(&file).unwrap());
        kastell.send(&account, &draft, 0).await.unwrap();

        let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
        let mut received = None;
        for _ in 0..40 {
            let listing = kastell.sync_listing(&account, &inbox, 100).await.unwrap();
            received = listing.into_iter().find(|e| e.email.subject == Some(draft.subject.clone())).map(|e| e.email);
            if received.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let received = received.expect("the mail arrived");
        let thread = kastell.open_thread(&account, &received.thread_id).await.unwrap();
        let message = thread.iter().find(|e| e.is_in(&inbox)).unwrap();
        let part = message.attachments.first().expect("the file came along");
        assert_eq!(part.name.as_deref(), Some("bericht.txt"));

        // And back into the storage, as a new file.
        let attachment = Attachment {
            blob_id: part.blob_id.clone().unwrap(),
            name: part.name.clone().unwrap(),
            media_type: part.media_type.clone(),
            size: part.size,
        };
        let saved = kastell.save_attachment_to_files(&account, &attachment, Some(&folder.id)).await.unwrap();
        assert_ne!(saved.id, file.id);
        assert_ne!(saved.name, "bericht.txt", "the name was taken, so it got another");
        assert_eq!(kastell.file_content(&account, &saved).await.unwrap(), text.as_bytes());
        kastell.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
    }
}

mod contacts {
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
        assert!(
            peer.cached_address_books(peer_account.id).unwrap().iter().all(|b| b.owner.is_empty()),
            "no longer shared"
        );
        assert!(peer.cached_contacts(peer_account.id).unwrap().iter().all(|c| c.owner.is_empty()));
    }
}

mod calendars {
    use super::*;
    use jiff::tz::TimeZone;
    use kastell_core::model::{Event, EventDraft, Repeat};

    async fn signed_in(server: &Server) -> (Kastell, kastell_core::account::Account) {
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let email = EmailAddress::parse(&server.email).unwrap();
        let account = kastell
            .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
            .await
            .unwrap();
        (kastell, account)
    }

    fn find<'a>(list: &'a [Event], id: &str) -> Option<&'a Event> {
        list.iter().find(|e| e.id == id)
    }

    #[tokio::test]
    async fn creates_repeats_moves_and_deletes_events() {
        let Some(server) = server() else { return };
        let (kastell, account) = signed_in(&server).await;
        let (other, other_account) = signed_in(&server).await;
        assert!(kastell.sync_calendars(&account).await.unwrap(), "the first sync loads everything");
        other.sync_calendars(&other_account).await.unwrap();
        let calendars = kastell.cached_calendars(account.id).unwrap();
        assert!(!calendars.is_empty());

        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let draft = EventDraft {
            title: format!("Teamrunde {tag}"),
            calendar_id: String::new(),
            all_day: false,
            start: "2026-12-14T10:00:00".parse().unwrap(),
            end: "2026-12-14T11:30:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: "Raum 3".into(),
            description: "Wochenplanung".into(),
            repeat: Repeat::Weekly,
        };
        let created = kastell.save_event(&account, None, &draft).await.unwrap();
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        let saved = EventDraft::from_event(&created, &berlin);
        assert_eq!(saved.calendar_id, calendars[0].id, "new events go to the default calendar");
        assert_eq!(EventDraft { calendar_id: String::new(), ..saved }, draft);

        // Kastell expands the weekly rule itself.
        let from = "2026-12-01T00:00:00Z".parse().unwrap();
        let to = "2027-01-01T00:00:00Z".parse().unwrap();
        assert_eq!(created.occurrences(from, to, &berlin).len(), 3);

        // Another copy of Kastell sees the event after a sync.
        assert!(other.sync_calendars(&other_account).await.unwrap());
        assert!(find(&other.cached_events(other_account.id).unwrap(), &created.id).is_some());

        let moved = EventDraft { repeat: Repeat::Never, all_day: true, ..draft.clone() };
        let updated = kastell.save_event(&account, Some(&created), &moved).await.unwrap();
        assert!(updated.is_all_day());
        assert_eq!(updated.repeat(), Repeat::Never);
        assert_eq!(updated.description(), "Wochenplanung");

        kastell.delete_event(&account, &created.id).await.unwrap();
        assert!(find(&kastell.cached_events(account.id).unwrap(), &created.id).is_none());
        assert!(other.sync_calendars(&other_account).await.unwrap());
        assert!(find(&other.cached_events(other_account.id).unwrap(), &created.id).is_none());
    }

    /// Calendars can be added, renamed, coloured, hidden, switched off and
    /// deleted with their events. (Changing the default calendar is left
    /// out: other tests rely on it while they run.)
    #[tokio::test]
    async fn manages_calendars() {
        use kastell_core::model::CalendarChange;
        let Some(server) = server() else { return };
        let (kastell, account) = signed_in(&server).await;
        kastell.sync_calendars(&account).await.unwrap();
        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let name = format!("Verein {tag}");
        let id = kastell.create_calendar(&account, &name, Some("#3366cc"), false).await.unwrap();
        let cached = |kastell: &Kastell| kastell.cached_calendars(account.id).unwrap().into_iter().find(|c| c.id == id);
        let calendar = cached(&kastell).expect("the new calendar is cached");
        assert_eq!((calendar.name.as_str(), calendar.color.as_deref()), (name.as_str(), Some("#3366cc")));
        assert!(!calendar.is_default);
        assert!(calendar.shows_events() && calendar.may_delete());

        let change = CalendarChange {
            name: Some(format!("Sportverein {tag}")),
            color: Some("#aa3300".into()),
            is_visible: Some(false),
            is_subscribed: Some(false),
            sort_order: Some(7),
        };
        kastell.update_calendar(&account, "", &id, &change).await.unwrap();
        let calendar = cached(&kastell).unwrap();
        assert_eq!(calendar.name, format!("Sportverein {tag}"));
        assert_eq!(calendar.color.as_deref(), Some("#aa3300"));
        assert!(!calendar.is_visible && !calendar.is_subscribed && !calendar.shows_events());
        assert_eq!(calendar.sort_order, 7);

        let draft = EventDraft {
            title: format!("Training {tag}"),
            calendar_id: id.clone(),
            all_day: false,
            start: "2027-01-12T18:00:00".parse().unwrap(),
            end: "2027-01-12T19:30:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: String::new(),
            repeat: Repeat::Never,
        };
        let event = kastell.save_event(&account, None, &draft).await.unwrap();
        kastell.delete_calendar(&account, &id).await.unwrap();
        assert!(cached(&kastell).is_none());
        assert!(find(&kastell.cached_events(account.id).unwrap(), &event.id).is_none(), "its events are gone too");
    }

    /// A calendar shared with another user shows up in their Kastell, they
    /// can add events to it, and it goes again when sharing ends.
    #[tokio::test]
    async fn shares_calendars_with_another_user() {
        let _sharing = SHARING.lock().await;
        use kastell_core::model::ShareRights;
        let Some(server) = server() else { return };
        let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
        let peer_server = Server { email: peer_email.clone(), ..server.clone() };
        let (kastell, account) = signed_in(&server).await;
        kastell.sync_calendars(&account).await.unwrap();
        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let name = format!("Familie {tag}");
        let id = kastell.create_calendar(&account, &name, None, false).await.unwrap();
        kastell.share_calendar(&account, &id, &peer_email, Some(ShareRights::Write)).await.unwrap();
        let mine = kastell.cached_calendars(account.id).unwrap().into_iter().find(|c| c.id == id).unwrap();
        let shares = mine.share_with.clone().unwrap_or_default();
        assert_eq!(shares.len(), 1, "shared with one user");
        let names = kastell.principal_names(&account, &shares.keys().cloned().collect::<Vec<_>>()).await.unwrap();
        assert_eq!(names.values().next().map(String::as_str), Some(peer_email.as_str()));
        assert_eq!(ShareRights::from_json(shares.values().next().unwrap()), ShareRights::Write);

        // The other user sees it, owned by the first, and adds an event.
        let (peer, peer_account) = signed_in(&peer_server).await;
        peer.sync_calendars(&peer_account).await.unwrap();
        let shared = peer
            .cached_calendars(peer_account.id)
            .unwrap()
            .into_iter()
            .find(|c| c.name == name)
            .expect("the shared calendar shows up");
        assert!(!shared.owner.is_empty());
        assert_eq!(shared.owner_name, server.email);
        assert!(shared.may_write());
        let draft = EventDraft {
            title: format!("Elternabend {tag}"),
            calendar_id: shared.id.clone(),
            all_day: false,
            start: "2027-02-03T19:00:00".parse().unwrap(),
            end: "2027-02-03T20:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: String::new(),
            repeat: Repeat::Never,
        };
        let event = peer.save_event_in(&peer_account, &shared.owner, None, &draft).await.unwrap();
        assert_eq!(event.owner, shared.owner);
        kastell.sync_calendars(&account).await.unwrap();
        let seen = kastell.cached_events(account.id).unwrap().into_iter().find(|e| e.title() == draft.title);
        assert!(seen.is_some_and(|e| e.owner.is_empty() && e.calendar_id() == id), "the owner sees it");

        // Sharing ends: a fresh session of the other user no longer has it.
        kastell.share_calendar(&account, &id, &peer_email, None).await.unwrap();
        let (peer, peer_account) = signed_in(&peer_server).await;
        peer.sync_calendars(&peer_account).await.unwrap();
        assert!(peer.cached_calendars(peer_account.id).unwrap().iter().all(|c| c.name != name));
        kastell.delete_calendar(&account, &id).await.unwrap();
    }

    /// Looking up an unknown user fails clearly.
    #[tokio::test]
    async fn sharing_with_an_unknown_user_fails() {
        let Some(server) = server() else { return };
        let (kastell, account) = signed_in(&server).await;
        kastell.sync_calendars(&account).await.unwrap();
        let calendar = kastell.cached_calendars(account.id).unwrap()[0].id.clone();
        let error = kastell
            .share_calendar(&account, &calendar, "nobody@kastell.test", Some(kastell_core::model::ShareRights::Read))
            .await
            .unwrap_err();
        assert!(matches!(error, kastell_core::Error::Jmap { ref kind, .. } if kind == "notFound"), "{error}");
    }
}

mod invitations {
    use super::*;
    use kastell_core::account::Account;
    use kastell_core::jmap::{JmapClient, MethodCall};
    use kastell_core::model::{Email, Invitation, MailboxRole, Method, Reply};
    use serde_json::{Value, json};

    const USING: &[&str] = &["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:calendars"];

    async fn signed_in(email: &str, password: &str, url: &Url) -> (Kastell, Account) {
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let address = EmailAddress::parse(email).unwrap();
        let account =
            kastell.add_password_account(address, url.clone(), email.to_owned(), password.to_owned()).await.unwrap();
        (kastell, account)
    }

    async fn calendar_set(client: &JmapClient, args: Value) -> Value {
        let mut args = args;
        args["accountId"] = json!(client.calendars_account_id().unwrap());
        args["sendSchedulingMessages"] = json!(true);
        let responses = client.call(USING, &[MethodCall("CalendarEvent/set".into(), args, "s".into())]).await.unwrap();
        serde_json::to_value(&responses[0].1).unwrap()
    }

    /// Waits for the newest message whose subject contains `text`.
    async fn wait_for_mail(kastell: &Kastell, account: &Account, text: &str, skip: &[String]) -> Email {
        let inbox = kastell.mailbox_with_role(account, MailboxRole::Inbox).await.unwrap();
        for _ in 0..60 {
            let listing = kastell.sync_listing(account, &inbox, 100).await.unwrap();
            let found = listing
                .into_iter()
                .find(|e| e.email.subject.as_deref().is_some_and(|s| s.contains(text)) && !skip.contains(&e.email.id));
            if let Some(entry) = found {
                return kastell.email(account, &entry.email.id).await.unwrap().unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        panic!("no message about {text:?} arrived");
    }

    /// Waits until the organizer's copy shows the attendee's answer.
    async fn wait_for_status(organizer: &JmapClient, uid: &str, attendee: &str, status: &str) {
        for _ in 0..60 {
            let event = organizer.event_by_uid(uid).await.unwrap().expect("the organizer has the event");
            let participants = event.data["participants"].as_object().unwrap();
            let found = participants.values().find(|p| p["calendarAddress"] == format!("mailto:{attendee}"));
            if found.and_then(|p| p["participationStatus"].as_str()) == Some(status) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        panic!("the organizer never saw {status:?}");
    }

    #[tokio::test]
    async fn answers_and_cancels_invitations() {
        let Some(server) = server() else { return };
        let Ok(peer) = std::env::var("KASTELL_TEST_PEER_EMAIL") else {
            eprintln!("KASTELL_TEST_PEER_EMAIL not set, skipping");
            return;
        };
        let (kastell, account) = signed_in(&server.email, &server.password, &server.session_url).await;
        let (bea, bea_account) = signed_in(&peer, &server.password, &server.session_url).await;
        let organizer = bea.connect(&bea_account).await.unwrap();
        let calendar = organizer.calendars().await.unwrap()[0].id.clone();
        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let (title, uid) = (format!("Planung {tag}"), format!("{tag}@kastell.test"));
        let created = calendar_set(
            &organizer,
            json!({"create": {"n": {
                "@type": "Event", "uid": uid, "calendarIds": {calendar: true}, "title": title,
                "start": "2026-12-21T10:00:00", "timeZone": "Europe/Berlin", "duration": "PT1H",
                "organizerCalendarAddress": format!("mailto:{peer}"),
                "participants": {
                    "o": {"@type": "Participant", "name": "Bea", "calendarAddress": format!("mailto:{peer}"),
                          "roles": {"owner": true, "attendee": true}, "participationStatus": "accepted"},
                    "m": {"@type": "Participant", "calendarAddress": format!("mailto:{}", server.email),
                          "roles": {"attendee": true}, "participationStatus": "needs-action", "expectReply": true}
                }
            }}}),
        )
        .await;
        let event_id = created["created"]["n"]["id"].as_str().expect("the organizer created the event").to_owned();

        // The invitation arrives and is not answered yet.
        let email = wait_for_mail(&kastell, &account, &title, &[]).await;
        let invitation: Invitation = kastell.invitation(&account, &email).await.unwrap().expect("an invitation");
        assert_eq!(invitation.method, Method::Request);
        assert_eq!(invitation.uid(), uid);
        assert_eq!(invitation.event.title(), title);
        assert_eq!(invitation.organizer(), Some(("Bea".into(), peer.clone())));
        assert!(invitation.is_open());
        assert_eq!(invitation.reply(), None);

        // Answering updates the calendar and tells the organizer.
        let answered = kastell.answer_invitation(&account, &invitation, Reply::Tentative).await.unwrap();
        assert_eq!(answered.reply(), Some(Reply::Tentative));
        wait_for_status(&organizer, &uid, &server.email, "tentative").await;

        // An invitation that is not in the calendar yet (from another server,
        // say) is added with the answer.
        kastell.delete_event(&account, &answered.existing.unwrap().id).await.unwrap();
        let invitation = kastell.invitation(&account, &email).await.unwrap().unwrap();
        assert!(invitation.existing.is_none());
        let answered = kastell.answer_invitation(&account, &invitation, Reply::Accepted).await.unwrap();
        assert_eq!(answered.reply(), Some(Reply::Accepted));
        let stored = kastell.cached_events(account.id).unwrap();
        assert!(stored.iter().any(|e| e.title() == title), "the event is in the calendar cache");
        wait_for_status(&organizer, &uid, &server.email, "accepted").await;

        // The organizer cancels; the meeting can be removed.
        calendar_set(&organizer, json!({"destroy": [event_id]})).await;
        let cancel = wait_for_mail(&kastell, &account, &title, std::slice::from_ref(&email.id)).await;
        let cancelled = kastell.invitation(&account, &cancel).await.unwrap().expect("a cancellation");
        assert_eq!(cancelled.method, Method::Cancel);
        assert!(!cancelled.is_open());
        let removed = kastell.remove_cancelled_meeting(&account, &cancelled).await.unwrap();
        assert!(removed.existing.is_none());
        assert!(kastell.connect(&account).await.unwrap().event_by_uid(&uid).await.unwrap().is_none());
    }
}

mod dav {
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
            .add_password_account(
                email.clone(),
                server.session_url.clone(),
                server.email.clone(),
                server.password.clone(),
            )
            .await
            .unwrap();
        jmap.sync_calendars(&jmap_account).await.unwrap();
        jmap.sync_contacts(&jmap_account).await.unwrap();

        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let draft = EventDraft {
            title: format!("DAV-Runde {tag}"),
            calendar_id: String::new(),
            all_day: false,
            start: "2026-12-21T10:00:00".parse().unwrap(),
            end: "2026-12-21T11:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: "Raum 5".into(),
            description: String::new(),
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
        let found =
            kastell.cached_events(account.id).unwrap().into_iter().find(title).expect("the event came over CalDAV");
        assert_eq!(found.location(), "Raum 5");
        assert_eq!(found.repeat(), Repeat::Weekly);
        assert!(calendars.iter().any(|c| c.id == found.calendar_id()));

        assert!(kastell.sync_contacts(&account).await.unwrap());
        let surname = card.surname.clone();
        let has_card = |kastell: &Kastell| {
            kastell
                .cached_contacts(account.id)
                .unwrap()
                .iter()
                .any(|c| ContactDraft::from_contact(c).surname == surname)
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

        let account =
            kastell.add_dav_account(email, servers, server.email.clone(), server.password.clone()).await.unwrap();
        assert!(!account.has_mail());
        assert_eq!(kastell.accounts().unwrap(), std::slice::from_ref(&account));
        let capabilities = kastell.capabilities(&account).await.unwrap();
        assert!(capabilities.calendars && capabilities.contacts && !capabilities.push);

        kastell.sync_calendars(&account).await.unwrap();
        assert!(!kastell.cached_calendars(account.id).unwrap().is_empty());
        kastell.sync_contacts(&account).await.unwrap();
        assert!(!kastell.cached_address_books(account.id).unwrap().is_empty());

        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let draft = EventDraft {
            title: format!("Nur-DAV {tag}"),
            calendar_id: String::new(),
            all_day: true,
            start: "2026-12-24T00:00:00".parse().unwrap(),
            end: "2026-12-25T00:00:00".parse().unwrap(),
            time_zone: None,
            location: String::new(),
            description: String::new(),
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

        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let draft = EventDraft {
            title: format!("DAV-Neu {tag}"),
            calendar_id: String::new(),
            all_day: false,
            start: "2026-12-22T14:00:00".parse().unwrap(),
            end: "2026-12-22T15:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: String::new(),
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
}

/// App passwords and two-factor sign-in, on an account of their own: with
/// two-factor on, its password stops working for everyone else.
mod security {
    use super::*;
    use kastell_core::totp::{Secret, now};

    async fn sign_in(server: &Server, email: &str) -> kastell_core::Result<(Kastell, kastell_core::account::Account)> {
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
        let address = EmailAddress::parse(email).unwrap();
        let account = kastell
            .add_password_account(address, server.session_url.clone(), email.to_owned(), server.password.clone())
            .await?;
        Ok((kastell, account))
    }

    #[tokio::test]
    async fn manages_app_passwords_and_two_factor_sign_in() {
        let Some(server) = server() else { return };
        let Ok(email) = std::env::var("KASTELL_TEST_GUARD_EMAIL") else { return };
        let (kastell, account) = sign_in(&server, &email).await.unwrap();
        assert!(kastell.supports_account_security(&account).await.unwrap());
        assert!(!kastell.two_factor_enabled(&account).await.unwrap());

        // An app password for another program: its secret shows once.
        let created = kastell.create_app_password(&account, "Thunderbird", None).await.unwrap();
        assert!(!created.secret.is_empty());
        let listed = kastell.app_passwords(&account).await.unwrap();
        assert!(listed.iter().any(|p| p.id == created.password.id && p.description == "Thunderbird"));
        kastell.delete_app_password(&account, &created.password.id).await.unwrap();
        assert!(kastell.app_passwords(&account).await.unwrap().iter().all(|p| p.id != created.password.id));

        // Two-factor: a wrong code or password changes nothing.
        let secret = Secret::generate();
        let wrong_code = format!("{:06}", (secret.code_at(now()).parse::<u32>().unwrap() + 1) % 1_000_000);
        let refused = kastell.enable_two_factor(&account, &server.password, &secret, &wrong_code, "Test").await;
        assert!(matches!(refused, Err(Error::InvalidCode)));
        let wrong_password = format!("{}-falsch", server.password);
        let code = secret.code_at(now());
        let refused = kastell.enable_two_factor(&account, &wrong_password, &secret, &code, "Test").await;
        assert!(matches!(refused, Err(Error::Unauthorized)));
        assert!(kastell.app_passwords(&account).await.unwrap().is_empty());

        // On: Kastell moves to an app password of its own and keeps working,
        // while the password alone is refused.
        let account =
            kastell.enable_two_factor(&account, &server.password, &secret, &code, "Kastell Test").await.unwrap();
        let own = account.app_password_id.clone().expect("Kastell signs in with an app password");
        assert!(kastell.two_factor_enabled(&account).await.unwrap());
        assert!(kastell.app_passwords(&account).await.unwrap().iter().any(|p| p.id == own));
        assert!(kastell.delete_app_password(&account, &own).await.is_err(), "Kastell's own stays");
        assert!(matches!(sign_in(&server, &email).await, Err(Error::SecondFactorRequired)));

        // Off again, with a current code.
        assert!(kastell.disable_two_factor(&account, &server.password, &wrong_code).await.is_err());
        kastell.disable_two_factor(&account, &server.password, &secret.code_at(now() + 30)).await.unwrap();
        assert!(!kastell.two_factor_enabled(&account).await.unwrap());
        let (other, other_account) = sign_in(&server, &email).await.expect("the password works again");
        other.delete_app_password(&other_account, &own).await.unwrap();
    }
}

mod sharing {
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
        let tag =
            format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());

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
}

mod connection_settings {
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
}
