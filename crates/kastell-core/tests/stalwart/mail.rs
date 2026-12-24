use super::*;
use kastell_core::jmap::{Credentials, JmapClient, MethodCall};
use kastell_core::model::keyword;
use kastell_core::service::Deleted;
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
    let responses = client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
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
    let (child, mailboxes) = kastell.create_mailbox(&account, &format!("Kunde {tag}"), Some(&parent)).await.unwrap();
    assert_eq!(mailboxes.iter().find(|m| m.id == child).unwrap().parent_id.as_deref(), Some(parent.as_str()));

    let message = create_email(&client, &child, &format!("Ordner {tag}"), "x", &format!("<f{tag}@k>"), None).await;
    assert_eq!(kastell.mark_mailbox_read(&account, &child).await.unwrap(), 1);
    assert!(!client.emails_with_bodies(std::slice::from_ref(&message)).await.unwrap()[0].is_unread());

    let renamed = kastell.rename_mailbox(&account, &child, &format!("Kundin {tag}")).await.unwrap();
    assert_eq!(renamed.mailboxes.iter().find(|m| m.id == child).unwrap().name, format!("Kundin {tag}"));
    assert!(kastell.delete_mailbox(&account, &parent).await.is_err(), "a folder with subfolders stays");
    let inbox = kastell.mailbox_with_role(&account, MailboxRole::Inbox).await.unwrap();
    assert!(kastell.rename_mailbox(&account, &inbox, "Anders").await.is_err(), "system folders keep their name");

    // Order and nesting are on the server: another device sees them, too.
    let last = |parent: Option<&str>| MailboxPlace { parent: parent.map(Into::into), spot: MailboxSpot::Last };
    let first = MailboxPlace { parent: None, spot: MailboxSpot::Before(parent.clone()) };
    let (sibling, _) = kastell.create_mailbox(&account, &format!("Anfang {tag}"), Some(&parent)).await.unwrap();
    kastell.move_mailbox(&account, &sibling, &last(Some(&parent))).await.unwrap();
    let ids = |list: &[Mailbox]| list.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let listed = ids(&client.mailboxes().await.unwrap());
    let at = |list: &[String], id: &str| list.iter().position(|m| m == id).unwrap();
    assert_eq!(at(&listed, &child) + 1, at(&listed, &sibling), "after the other one");
    let out = kastell.move_mailbox(&account, &sibling, &first).await.unwrap().mailboxes;
    assert_eq!(out.iter().find(|m| m.id == sibling).unwrap().parent_id, None);
    let server_side = client.mailboxes().await.unwrap();
    assert_eq!(ids(&server_side), ids(&out));
    assert_eq!(at(&ids(&out), &sibling) + 1, at(&ids(&out), &parent));
    kastell.delete_mailbox(&account, &sibling).await.unwrap();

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
    let reply =
        create_email(&client, &mailbox, &format!("Re: Liste {tag}"), "Zwei", &format!("<b{tag}@k>"), Some(&first_id))
            .await;
    kastell.set_read(&account, std::slice::from_ref(&reply), true).await.unwrap();
    client.set_keyword(std::slice::from_ref(&first), keyword::FLAGGED, true).await.unwrap();

    let list = |filter, grouped| {
        let (kastell, account, mailbox) = (&kastell, &account, &mailbox);
        async move {
            let entries = kastell.list_mailbox(account, mailbox, ListOptions { filter, grouped }, 50).await.unwrap();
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

    // Pinning keeps a conversation on top, however old: the server lists it
    // on its own, and the cache knows it for the next start.
    let thread = kastell.cached_listing(account.id, &mailbox, 1).unwrap()[0].email.thread_id.clone();
    let changed =
        kastell.set_threads_keyword(&account, std::slice::from_ref(&thread), keyword::PINNED, true).await.unwrap();
    assert_eq!(changed.len(), 2, "every message of the conversation");
    let pinned = kastell.list_pinned(&account, &mailbox, true).await.unwrap();
    assert_eq!(
        pinned.iter().map(|e| (e.email.id.clone(), e.thread_size)).collect::<Vec<_>>(),
        vec![(reply.clone(), 2)]
    );
    assert_eq!(kastell.list_pinned(&account, &mailbox, false).await.unwrap().len(), 2);
    let cached = kastell.cached_pinned(account.id, &mailbox, true).unwrap();
    assert_eq!(cached.iter().map(|e| e.email.thread_id.clone()).collect::<Vec<_>>(), vec![thread.clone()]);
    assert_eq!(cached[0].thread_size, 2);
    assert_eq!(kastell.cached_pinned(account.id, &mailbox, false).unwrap().len(), 2);
    kastell.set_threads_keyword(&account, std::slice::from_ref(&thread), keyword::PINNED, false).await.unwrap();
    assert!(kastell.list_pinned(&account, &mailbox, true).await.unwrap().is_empty());
    assert!(kastell.cached_pinned(account.id, &mailbox, true).unwrap().is_empty());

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
    create_email(&client, &inbox, &format!("Suche {tag}"), &format!("Text mit {word}"), &format!("<{tag}@k>"), None)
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

    let deleted = kastell.delete_threads(&account, &thread, &inbox).await.unwrap();
    let members = client.thread_members(&thread).await.unwrap();
    assert!(members[0].is_in(&trash) && !members[0].is_in(&inbox));
    let Deleted::ToTrash(trashed) = deleted else { panic!("{deleted:?}") };
    assert!(trashed.can_be_restored());
    assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 1);
    let members = client.thread_members(&thread).await.unwrap();
    assert!(members[0].is_in(&inbox) && !members[0].is_in(&trash), "undone");
    kastell.delete_threads(&account, &thread, &inbox).await.unwrap();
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
    // Push may already have started the next round, so only the result of
    // the first one is certain here.
    let status = engine.status(account.id);
    assert!(status.last_synced.is_some() && status.error.is_none(), "{status:?}");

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
        let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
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
    assert!(!client.emails_with_bodies(std::slice::from_ref(&first)).await.unwrap()[0].is_unread(), "seen over JMAP");
    // Known messages are refreshed by their flags alone.
    assert!(!list(true).await[0].email.is_unread(), "the list shows them read");

    // A pin set over IMAP is the same keyword over JMAP, and lists on its own.
    kastell.set_threads_keyword(&account, &threads, keyword::PINNED, true).await.unwrap();
    assert!(client.emails_with_bodies(std::slice::from_ref(&first)).await.unwrap()[0].is_pinned(), "pinned over JMAP");
    let pinned = kastell.list_pinned(&account, &imap_folder, true).await.unwrap();
    assert_eq!(pinned.len(), 1, "{pinned:?}");
    assert!(pinned[0].email.is_pinned());
    kastell.set_threads_keyword(&account, &threads, keyword::PINNED, false).await.unwrap();
    assert!(kastell.list_pinned(&account, &imap_folder, true).await.unwrap().is_empty());

    let found = kastell.search(&account, &format!("IMAP {tag}"), 20).await.unwrap();
    assert!(!found.is_empty(), "search finds the conversation");

    // A new message in the inbox shows up as a change.
    let new =
        create_email(&client, &inbox_jmap(&client).await, &format!("Neu {tag}"), "Drei", &format!("<n{tag}@k>"), None)
            .await;
    let outcome = kastell.sync_changes(&account).await.unwrap();
    assert!(outcome.created.iter().any(|e| e.subject.as_deref() == Some(&format!("Neu {tag}"))), "{outcome:?}");

    // Undone, although the messages have new ids in the trash.
    let deleted = kastell.delete_threads(&account, &threads, &imap_folder).await.unwrap();
    assert!(list(true).await.is_empty());
    let Deleted::ToTrash(trashed) = deleted else { panic!("{deleted:?}") };
    assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 2);
    assert_eq!(list(false).await.len(), 2);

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
